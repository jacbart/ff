//! Shell syntax highlighting for list rows.
//!
//! Pure, like [`logview`](crate::tui::logview): text in, styled spans out, no
//! I/O and no process.
//!
//! Why this is in-process rather than a `bat` in the widget's pipe: `ff` prints
//! the item it was given, so pre-coloured input would paste escape sequences
//! onto the command line the moment you picked a row. Highlighting at *draw*
//! time keeps the stored item clean — matching, `--filter` and stdout never see
//! a span — and costs no subprocess over ten thousand history lines on every
//! `C-r`.
//!
//! Spans are char indices into the clean text, the same space match positions
//! use, so the renderer can walk both with one advancing cursor.

use crossterm::style::Color;

/// What a run of characters is, as far as the lexer can tell without running
/// the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// The word in command position: the program being run.
    Command,
    /// A control-flow word (`if`, `for`, `done`, fish's `end`, nu's `let`).
    Keyword,
    /// A quoted run, including its quotes.
    Str,
    /// `$name`, `${name}`, `$1`, and nu's `$env.VAR`.
    Variable,
    /// A `-f` or `--flag`, up to any `=`.
    Flag,
    /// Pipes, redirections, separators, grouping.
    Operator,
    /// `#` to end of line.
    Comment,
    /// A standalone numeric word.
    Number,
}

impl TokenKind {
    /// Colour for this kind.
    ///
    /// Cyan is deliberately absent: it is the match colour, and a matched
    /// character has to stay findable on top of whatever the syntax underneath
    /// it is.
    pub fn color(self) -> Color {
        match self {
            TokenKind::Command => Color::Green,
            TokenKind::Keyword => Color::Magenta,
            TokenKind::Str => Color::Yellow,
            TokenKind::Variable => Color::Blue,
            TokenKind::Number => Color::DarkYellow,
            // Dimmed rather than coloured: punctuation you read *around*, not
            // content. `Cell` has no italic, so a comment gets the same grey.
            TokenKind::Flag | TokenKind::Operator | TokenKind::Comment => Color::DarkGrey,
        }
    }
}

/// One styled run of the clean item text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntaxSpan {
    /// First char index covered.
    pub start: usize,
    /// Characters covered. Never zero.
    pub len: usize,
    pub kind: TokenKind,
}

/// Which shell's grammar to lex by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ShellDialect {
    /// `sh`, `bash` and `zsh`. They differ in plenty of ways, but not in any
    /// that this lexer distinguishes: one command line looks the same in all
    /// three.
    #[default]
    Posix,
    /// No `${…}`, and `(…)` rather than `$(…)` for command substitution.
    Fish,
    /// `$env.VAR` paths, backtick-quoted bare words, and a keyword set of its
    /// own.
    Nu,
}

impl ShellDialect {
    /// Parse a `--highlight` value.
    ///
    /// `None` for anything unrecognised so the caller can report it along with
    /// [`NAMES`](Self::NAMES).
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "sh" | "bash" | "zsh" => Some(Self::Posix),
            "fish" => Some(Self::Fish),
            "nu" | "nushell" => Some(Self::Nu),
            _ => None,
        }
    }

    /// Accepted names, for the error message.
    pub const NAMES: &'static str = "sh, bash, zsh, fish, nu";

    fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::Posix => &[
                "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case",
                "esac", "in", "function", "select", "time", "coproc",
            ],
            Self::Fish => &[
                "if", "else", "end", "for", "in", "while", "function", "switch", "case", "begin",
                "and", "or", "not", "return", "break", "continue",
            ],
            Self::Nu => &[
                "let", "mut", "const", "def", "export", "use", "if", "else", "for", "in", "loop",
                "while", "match", "try", "catch", "return", "break", "continue", "do",
            ],
        }
    }

    /// Whether `$name` may be followed by `.field`, as nu's `$env.HOME` is.
    fn dotted_variables(self) -> bool {
        matches!(self, Self::Nu)
    }

    /// Whether a double-quoted run interpolates `$name`. Nu's does not — it
    /// needs `$"…"` for that, which this lexer leaves as a plain string.
    fn interpolates_in_quotes(self) -> bool {
        !matches!(self, Self::Nu)
    }

    /// Whether a backslash escapes the closing quote of a single-quoted run.
    fn escapes_in_single_quotes(self) -> bool {
        matches!(self, Self::Fish)
    }

    /// Whether a backtick opens a quoted run (nu) rather than a command
    /// substitution (POSIX).
    fn backtick_quotes(self) -> bool {
        matches!(self, Self::Nu)
    }
}

/// Words that are structural wherever they appear, not just in command
/// position: `for f in *.rs; do … done` has to colour `in` and `done`, which
/// follow a plain word rather than a separator.
///
/// Kept to the words that are vanishingly rare as arguments. Anything else is
/// recognised only in command position, so `echo else` does not light up.
const CONNECTIVES: &[&str] = &[
    "in", "then", "do", "done", "else", "elif", "fi", "esac", "end",
];

/// Keywords after which a *command* is expected, so the next word is still in
/// command position.
const COMMAND_INTRODUCING: &[&str] = &[
    "then", "do", "else", "elif", "if", "while", "until", "not", "and", "or", "begin", "try",
    "catch", "loop", "done", "fi", "esac", "end", "time", "coproc",
];

/// Characters that end a bare word and are lexed on their own.
fn is_operator_char(ch: char) -> bool {
    matches!(ch, '|' | '&' | ';' | '<' | '>' | '(' | ')' | '{' | '}')
}

fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// One-character variables: `$?`, `$#`, `$1`, `$@`, `$*`, `$$`, `$!`, `$-`.
fn is_special_variable(ch: char) -> bool {
    ch.is_ascii_digit() || matches!(ch, '?' | '#' | '@' | '*' | '$' | '!' | '-')
}

/// A reusable shell lexer.
///
/// Holds the scratch buffer a word is read into, so highlighting one screen of
/// rows allocates nothing beyond the caller's span vector.
pub struct ShellHighlighter {
    dialect: ShellDialect,
    word: String,
}

impl ShellHighlighter {
    pub fn new(dialect: ShellDialect) -> Self {
        Self {
            dialect,
            word: String::new(),
        }
    }

    /// Lex `line` into `out`, which is cleared first.
    ///
    /// Spans come out ascending and non-overlapping, which is what lets the
    /// renderer walk them with a single advancing index.
    pub fn highlight_into(&mut self, line: &str, out: &mut Vec<SyntaxSpan>) {
        out.clear();
        let mut chars = line.chars().peekable();
        // Char index of whatever `chars.peek()` returns.
        let mut i = 0usize;
        // Whether the next bare word names a program rather than an argument.
        let mut command_pos = true;

        while let Some(&ch) = chars.peek() {
            if ch.is_whitespace() {
                chars.next();
                i += 1;
                continue;
            }

            match ch {
                // Only ever word-initial: `foo#bar` is read as one bare word,
                // because `#` does not end one.
                '#' => {
                    let start = i;
                    while chars.next().is_some() {
                        i += 1;
                    }
                    push(out, start, i - start, TokenKind::Comment);
                }
                '\'' => {
                    let start = i;
                    chars.next();
                    i += 1;
                    let escapes = self.dialect.escapes_in_single_quotes();
                    while let Some(c) = chars.next() {
                        i += 1;
                        if escapes && c == '\\' {
                            if chars.next().is_some() {
                                i += 1;
                            }
                            continue;
                        }
                        if c == '\'' {
                            break;
                        }
                    }
                    push(out, start, i - start, TokenKind::Str);
                    command_pos = false;
                }
                '"' => {
                    self.double_quoted(&mut chars, &mut i, out);
                    command_pos = false;
                }
                '`' if self.dialect.backtick_quotes() => {
                    let start = i;
                    chars.next();
                    i += 1;
                    for c in chars.by_ref() {
                        i += 1;
                        if c == '`' {
                            break;
                        }
                    }
                    push(out, start, i - start, TokenKind::Str);
                    command_pos = false;
                }
                // POSIX backtick substitution: the tick is punctuation and a
                // command follows it.
                '`' => {
                    chars.next();
                    push(out, i, 1, TokenKind::Operator);
                    i += 1;
                    command_pos = !command_pos;
                }
                '$' => {
                    command_pos = self.dollar(&mut chars, &mut i, out, command_pos);
                }
                c if is_operator_char(c) => {
                    let start = i;
                    let mut last = c;
                    while let Some(&c) = chars.peek() {
                        if !is_operator_char(c) {
                            break;
                        }
                        last = c;
                        chars.next();
                        i += 1;
                    }
                    // `2>&1`: the digits after a redirection belong to it.
                    if matches!(last, '>' | '<' | '&') {
                        while chars.peek().is_some_and(char::is_ascii_digit) {
                            chars.next();
                            i += 1;
                        }
                    }
                    push(out, start, i - start, TokenKind::Operator);
                    // A redirection is followed by a filename; a separator or
                    // an opening group is followed by a command. `{` only when
                    // the space is there: `{ ls; }` is a brace group, `{a,b}`
                    // is brace expansion and holds no command at all.
                    command_pos = match last {
                        '|' | '&' | ';' | '(' => true,
                        '{' => chars.peek().is_none_or(|c| c.is_whitespace()),
                        _ => false,
                    };
                }
                _ => {
                    command_pos = self.bare_word(&mut chars, &mut i, out, command_pos);
                }
            }
        }
    }

    /// A double-quoted run: literal text in [`TokenKind::Str`], with any
    /// interpolated variable spans carved out of it.
    fn double_quoted(
        &mut self,
        chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
        i: &mut usize,
        out: &mut Vec<SyntaxSpan>,
    ) {
        let mut run_start = *i;
        chars.next(); // the opening quote
        *i += 1;
        while let Some(&c) = chars.peek() {
            if c == '\\' {
                chars.next();
                *i += 1;
                if chars.next().is_some() {
                    *i += 1;
                }
                continue;
            }
            if c == '"' {
                chars.next();
                *i += 1;
                break;
            }
            if c == '$' && self.dialect.interpolates_in_quotes() {
                let before = *i;
                // Close the literal run, take the variable, then start a new one.
                let mut probe = chars.clone();
                let mut probe_i = *i;
                let mut probe_out = Vec::new();
                self.dollar(&mut probe, &mut probe_i, &mut probe_out, false);
                let is_variable = probe_out
                    .first()
                    .is_some_and(|s| s.kind == TokenKind::Variable);
                if is_variable {
                    push(out, run_start, before - run_start, TokenKind::Str);
                    *chars = probe;
                    *i = probe_i;
                    out.extend(probe_out);
                    run_start = *i;
                    continue;
                }
            }
            chars.next();
            *i += 1;
        }
        push(out, run_start, *i - run_start, TokenKind::Str);
    }

    /// `$`-introduced text. Returns the command position for what follows.
    fn dollar(
        &mut self,
        chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
        i: &mut usize,
        out: &mut Vec<SyntaxSpan>,
        command_pos: bool,
    ) -> bool {
        let start = *i;
        chars.next(); // the '$'
        *i += 1;
        match chars.peek().copied() {
            // `$(…)`: punctuation, and a command follows.
            Some('(') if !matches!(self.dialect, ShellDialect::Fish) => {
                chars.next();
                *i += 1;
                push(out, start, 2, TokenKind::Operator);
                true
            }
            Some('{') if !matches!(self.dialect, ShellDialect::Fish) => {
                chars.next();
                *i += 1;
                for c in chars.by_ref() {
                    *i += 1;
                    if c == '}' {
                        break;
                    }
                }
                push(out, start, *i - start, TokenKind::Variable);
                false
            }
            Some(c) if is_ident_char(c) => {
                let dotted = self.dialect.dotted_variables();
                while let Some(&c) = chars.peek() {
                    // `.` only for nu, whose `$env.HOME` is one variable.
                    if !(is_ident_char(c) || (dotted && c == '.')) {
                        break;
                    }
                    chars.next();
                    *i += 1;
                }
                push(out, start, *i - start, TokenKind::Variable);
                false
            }
            Some(c) if is_special_variable(c) => {
                chars.next();
                *i += 1;
                push(out, start, 2, TokenKind::Variable);
                false
            }
            // A bare `$`, or `$"…"`: nothing to colour.
            _ => command_pos,
        }
    }

    /// A bare word. Returns the command position for what follows.
    fn bare_word(
        &mut self,
        chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
        i: &mut usize,
        out: &mut Vec<SyntaxSpan>,
        command_pos: bool,
    ) -> bool {
        let start = *i;
        self.word.clear();
        while let Some(&c) = chars.peek() {
            // Quotes, `$` and operators all start something of their own, so a
            // word ends at them: `--msg="x"` is a flag, an `=` and a string.
            if c.is_whitespace() || is_operator_char(c) || matches!(c, '\'' | '"' | '`' | '$') {
                break;
            }
            self.word.push(c);
            chars.next();
            *i += 1;
        }
        let len = *i - start;
        if len == 0 {
            return command_pos;
        }
        let word = self.word.as_str();

        // A numeric word, unless it is the fd of a redirection -- `2>&1`.
        if word.chars().all(|c| c.is_ascii_digit()) {
            let kind = match chars.peek() {
                Some('>') | Some('<') => TokenKind::Operator,
                _ => TokenKind::Number,
            };
            push(out, start, len, kind);
            return command_pos;
        }

        // `--flag`, `--flag=value`, `-n`. A lone `-` is stdin, not a flag.
        if !command_pos && word.starts_with('-') && len > 1 {
            match word.find('=') {
                Some(eq) => {
                    let eq = word[..eq].chars().count();
                    push(out, start, eq, TokenKind::Flag);
                    push(out, start + eq, 1, TokenKind::Operator);
                }
                None => push(out, start, len, TokenKind::Flag),
            }
            return false;
        }

        // `FOO=bar cmd`: an assignment prefix leaves the command position open.
        if command_pos
            && let Some(eq) = word.find('=')
            && eq > 0
            && word[..eq].chars().all(is_ident_char)
        {
            let eq = word[..eq].chars().count();
            push(out, start, eq, TokenKind::Variable);
            push(out, start + eq, 1, TokenKind::Operator);
            return true;
        }

        let keyword =
            self.dialect.keywords().contains(&word) && (command_pos || CONNECTIVES.contains(&word));
        if keyword {
            push(out, start, len, TokenKind::Keyword);
            return COMMAND_INTRODUCING.contains(&word);
        }
        if command_pos {
            push(out, start, len, TokenKind::Command);
            return false;
        }
        false
    }
}

/// Append a span, skipping empty ones so the renderer never sees a zero-length
/// run.
fn push(out: &mut Vec<SyntaxSpan>, start: usize, len: usize, kind: TokenKind) {
    if len > 0 {
        out.push(SyntaxSpan { start, len, kind });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Render the spans as a mask under the line, so a test reads like the
    /// thing it is asserting. One letter per kind, `.` for unstyled.
    fn mask(line: &str, dialect: ShellDialect) -> String {
        let mut spans = Vec::new();
        ShellHighlighter::new(dialect).highlight_into(line, &mut spans);

        // Ascending, non-overlapping and in bounds: the renderer's single
        // advancing cursor depends on all three.
        let total = line.chars().count();
        let mut end = 0;
        for span in &spans {
            assert!(span.len > 0, "empty span in {line:?}");
            assert!(span.start >= end, "overlap at {span:?} in {line:?}");
            assert!(
                span.start + span.len <= total,
                "{span:?} past end of {line:?}"
            );
            end = span.start + span.len;
        }

        let mut out: Vec<u8> = line
            .chars()
            .map(|c| if c.is_whitespace() { b' ' } else { b'.' })
            .collect();
        for span in &spans {
            let ch = match span.kind {
                TokenKind::Command => b'C',
                TokenKind::Keyword => b'K',
                TokenKind::Str => b'S',
                TokenKind::Variable => b'V',
                TokenKind::Flag => b'F',
                TokenKind::Operator => b'O',
                TokenKind::Comment => b'#',
                TokenKind::Number => b'N',
            };
            out[span.start..span.start + span.len].fill(ch);
        }
        String::from_utf8(out).unwrap()
    }

    fn posix(line: &str) -> String {
        mask(line, ShellDialect::Posix)
    }

    #[test]
    fn the_command_word_and_its_flags() {
        assert_eq!(
            posix("git commit --amend --no-edit"),
            "CCC ...... FFFFFFF FFFFFFFFF"
        );
    }

    #[test]
    fn every_pipeline_segment_starts_a_new_command() {
        assert_eq!(
            posix("cargo test 2>&1 | grep -c ok"),
            "CCCCC .... OOOO O CCCC FF .."
        );
    }

    #[test]
    fn keywords_strings_and_variables() {
        assert_eq!(
            posix("for f in *.rs; do echo \"$f\"; done"),
            "KKK . KK ....O KK CCCC SVVSO KKKK"
        );
    }

    #[test]
    fn a_comment_runs_to_the_end_of_the_line() {
        assert_eq!(posix("make -j8 # rebuild"), "CCCC FFF #########");
    }

    #[test]
    fn a_hash_inside_a_word_is_not_a_comment() {
        assert_eq!(posix("git show HEAD#1"), "CCC .... ......");
    }

    #[test]
    fn single_quotes_take_the_whole_run() {
        assert_eq!(posix("echo 'a \"b\" c'"), "CCCC SSSSSSSSS");
    }

    #[test]
    fn a_flag_value_after_equals() {
        assert_eq!(posix("ff --prompt='x> '"), "CC FFFFFFFFOSSSSS");
    }

    #[test]
    fn an_assignment_prefix_keeps_the_command_position() {
        assert_eq!(
            posix("RUST_LOG=debug cargo run"),
            "VVVVVVVVO..... CCCCC ..."
        );
    }

    #[test]
    fn command_substitution_contains_a_command() {
        assert_eq!(posix("echo $(date +%s)"), "CCCC OOCCCC ...O");
        assert_eq!(posix("echo `date`"), "CCCC OCCCCO");
    }

    #[test]
    fn braced_and_special_variables() {
        assert_eq!(posix("echo ${HOME} $1 $? $x"), "CCCC VVVVVVV VV VV VV");
    }

    #[test]
    fn a_lone_dash_is_not_a_flag() {
        assert_eq!(posix("cat - file"), "CCC . ....");
    }

    #[test]
    fn brace_expansion_holds_no_command_but_a_brace_group_does() {
        // The space is the whole difference, and getting it wrong colours the
        // first word of every `mv f.{txt,md}` as a program.
        assert_eq!(posix("mv notes.{txt,md} out/"), "CC ......O......O ....");
        assert_eq!(posix("{ ls; }"), "O CCO O");
    }
    #[test]
    fn an_argument_that_looks_like_a_keyword_is_left_alone() {
        // Only the connectives are recognised away from command position, so an
        // ordinary argument does not light up.
        assert_eq!(posix("git case esac"), "CCC .... KKKK");
        assert_eq!(posix("echo while"), "CCCC .....");
    }

    #[test]
    fn fish_substitutes_with_bare_parens_and_has_its_own_keywords() {
        assert_eq!(
            mask("set -l d (dirname $f); end", ShellDialect::Fish),
            "CCC FF . OCCCCCCC VVOO KKK"
        );
        // `${…}` is not a fish construct, so the brace is left as text.
        assert_eq!(mask("echo ${x}", ShellDialect::Fish), "CCCC .O.O");
    }

    #[test]
    fn nu_keywords_dotted_variables_and_backtick_strings() {
        assert_eq!(
            mask("let home = $env.HOME", ShellDialect::Nu),
            "KKK .... . VVVVVVVVV"
        );
        assert_eq!(mask("ls `my dir`", ShellDialect::Nu), "CC SSSSSSSS");
        // Nu's plain double quotes do not interpolate.
        assert_eq!(mask("echo \"$x\"", ShellDialect::Nu), "CCCC SSSS");
    }

    #[test]
    fn dialect_names_parse() {
        assert_eq!(ShellDialect::parse("zsh"), Some(ShellDialect::Posix));
        assert_eq!(ShellDialect::parse("bash"), Some(ShellDialect::Posix));
        assert_eq!(ShellDialect::parse("sh"), Some(ShellDialect::Posix));
        assert_eq!(ShellDialect::parse("fish"), Some(ShellDialect::Fish));
        assert_eq!(ShellDialect::parse("nu"), Some(ShellDialect::Nu));
        assert_eq!(ShellDialect::parse("nushell"), Some(ShellDialect::Nu));
        assert_eq!(ShellDialect::parse("powershell"), None);
    }

    #[test]
    fn multibyte_text_is_indexed_by_char() {
        // Spans index chars, not bytes: the mask helper asserts the bounds.
        assert_eq!(posix("echo 'héllo wörld'"), "CCCC SSSSSSSSSSSSS");
        assert_eq!(posix("grep ünïcode"), "CCCC .......");
    }

    #[test]
    fn an_unterminated_quote_still_terminates() {
        assert_eq!(posix("echo 'oops"), "CCCC SSSSS");
        assert_eq!(posix("echo \"$x"), "CCCC SVV");
    }

    #[test]
    fn an_empty_line_produces_nothing() {
        let mut spans = vec![SyntaxSpan {
            start: 0,
            len: 1,
            kind: TokenKind::Command,
        }];
        ShellHighlighter::new(ShellDialect::Posix).highlight_into("", &mut spans);
        assert!(spans.is_empty(), "the vector has to be cleared");
    }
}
