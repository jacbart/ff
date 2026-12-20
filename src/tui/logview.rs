//! Built-in log rendering: severity for list rows, and a formatted record for
//! the preview pane.
//!
//! Two jobs, both pure. [`detect_level`] is a cheap severity sniff that runs once
//! per ingested line, so it allocates nothing and bails early. [`render`] turns a
//! single record into a wrapped, colored block of [`StyledLine`]s.
//!
//! Why this is in-process rather than a preview command: a log line *is* its own
//! content. Shelling out to render it would re-quote the line into a shell
//! command, discard any color it already carries, and still truncate --
//! `render_preview_to_buffer` draws one `StyledLine` per row and clips at the
//! pane edge. Everything here therefore pre-wraps to the pane width, which is why
//! [`render`] takes one.

use crate::tui::preview::{StyledLine, parse_ansi_output};
use crossterm::style::Color;

/// Narrowest layout the renderer will produce. A narrower pane gets this layout
/// and clips, which beats emitting one character per line.
const MIN_WIDTH: usize = 24;

/// Upper bound on the key column, so one pathological key cannot push every
/// value off the pane.
const MAX_KEY_COL: usize = 20;

/// Tabs are expanded rather than passed through: `ScreenBuffer` stores one char
/// per cell, so a real `\t` would desync the diff renderer's column accounting.
const TAB_WIDTH: usize = 4;

// === Severity ===

/// Severity of a log line, as far as it can be told from the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
    /// Nothing in the line identified a level.
    Unknown,
}

impl LogLevel {
    /// Row and label color. `None` means "leave the terminal default", which is
    /// what info-level and unclassified lines get: tinting everything would make
    /// the tint meaningless.
    pub fn color(self) -> Option<Color> {
        match self {
            LogLevel::Error => Some(Color::Red),
            LogLevel::Warn => Some(Color::Yellow),
            LogLevel::Info | LogLevel::Unknown => None,
            LogLevel::Debug | LogLevel::Trace => Some(Color::DarkGrey),
        }
    }

    /// Only errors are bold; warnings carry enough signal from the color alone.
    pub fn bold(self) -> bool {
        matches!(self, LogLevel::Error)
    }

    pub fn label(self) -> &'static str {
        match self {
            LogLevel::Error => "ERROR",
            LogLevel::Warn => "WARN",
            LogLevel::Info => "INFO",
            LogLevel::Debug => "DEBUG",
            LogLevel::Trace => "TRACE",
            LogLevel::Unknown => "",
        }
    }
}

/// Map a bare word to a level, case-insensitively. `None` for anything that is
/// not a level name.
fn level_from_word(word: &str) -> Option<LogLevel> {
    // Length is checked first so the common case -- an ordinary word -- costs a
    // comparison rather than a walk through the table.
    if !(3..=9).contains(&word.len()) {
        return None;
    }
    const ERRORS: &[&str] = &[
        "error", "err", "fatal", "crit", "critical", "panic", "severe", "emerg", "alert",
    ];
    const WARNS: &[&str] = &["warn", "warning"];
    const INFOS: &[&str] = &["info", "notice"];
    if ERRORS.iter().any(|w| word.eq_ignore_ascii_case(w)) {
        return Some(LogLevel::Error);
    }
    if WARNS.iter().any(|w| word.eq_ignore_ascii_case(w)) {
        return Some(LogLevel::Warn);
    }
    if INFOS.iter().any(|w| word.eq_ignore_ascii_case(w)) {
        return Some(LogLevel::Info);
    }
    if word.eq_ignore_ascii_case("debug") {
        return Some(LogLevel::Debug);
    }
    if word.eq_ignore_ascii_case("trace") {
        return Some(LogLevel::Trace);
    }
    None
}

/// Syslog numeric priority (journald's `PRIORITY`, 0-7).
fn level_from_priority(value: &str) -> Option<LogLevel> {
    match value.trim().parse::<u8>().ok()? {
        0..=3 => Some(LogLevel::Error),
        4 => Some(LogLevel::Warn),
        5 | 6 => Some(LogLevel::Info),
        7 => Some(LogLevel::Debug),
        _ => None,
    }
}

/// A level name or a numeric priority, whichever the value turns out to be.
fn level_from_value(value: &str) -> Option<LogLevel> {
    let trimmed = value.trim().trim_matches('"');
    level_from_word(trimmed).or_else(|| level_from_priority(trimmed))
}

/// The syslog priority names, for display next to a numeric `PRIORITY`.
fn priority_name(value: &str) -> Option<&'static str> {
    Some(match value.trim().parse::<u8>().ok()? {
        0 => "emerg",
        1 => "alert",
        2 => "crit",
        3 => "err",
        4 => "warning",
        5 => "notice",
        6 => "info",
        7 => "debug",
        _ => return None,
    })
}

/// Sniff a line's severity.
///
/// Runs on the ingest thread once per line, so it allocates nothing: structured
/// lines are probed for their level field by slicing, and everything else gets a
/// single word scan that stops at the first level name it sees. First match wins,
/// so `INFO ... error handling` reads as info -- the level token comes first.
pub fn detect_level(line: &str) -> LogLevel {
    let trimmed = line.trim_start();
    if trimmed.starts_with('{') {
        for key in LEVEL_KEYS {
            if let Some(value) = scan_json_scalar(trimmed, key)
                && let Some(level) = level_from_value(value)
            {
                return level;
            }
        }
    }
    for key in LEVEL_KEYS {
        if let Some(value) = scan_logfmt_value(trimmed, key)
            && let Some(level) = level_from_value(value)
        {
            return level;
        }
    }
    scan_level_words(trimmed)
}

/// Walk ASCII words and return the first that names a level.
fn scan_level_words(line: &str) -> LogLevel {
    let bytes = line.as_bytes();
    let mut start = None;
    for i in 0..=bytes.len() {
        let is_word = i < bytes.len() && bytes[i].is_ascii_alphabetic();
        match (is_word, start) {
            (true, None) => start = Some(i),
            (false, Some(begin)) => {
                if let Some(level) = level_from_word(&line[begin..i]) {
                    return level;
                }
                start = None;
            }
            _ => {}
        }
    }
    LogLevel::Unknown
}

/// Find `"key"` used as an object key and return its scalar value as a slice,
/// quotes stripped. Deliberately dumb -- it does not validate the surrounding
/// object, because it runs on every ingested line and a false positive only
/// costs a mis-tinted row.
fn scan_json_scalar<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let bytes = line.as_bytes();
    let k = key.as_bytes();
    let mut i = 0;
    while i + k.len() + 2 <= bytes.len() {
        if bytes[i] == b'"' && &bytes[i + 1..i + 1 + k.len()] == k && bytes[i + 1 + k.len()] == b'"'
        {
            let mut j = i + k.len() + 2;
            j = skip_ws(bytes, j);
            if bytes.get(j) != Some(&b':') {
                i += 1;
                continue;
            }
            j = skip_ws(bytes, j + 1);
            return Some(scalar_at(line, j));
        }
        i += 1;
    }
    None
}

/// Find `key=` at a word boundary and return the value, quotes stripped.
fn scan_logfmt_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let bytes = line.as_bytes();
    let k = key.as_bytes();
    let mut i = 0;
    while i + k.len() < bytes.len() {
        let boundary = i == 0 || !is_ident_byte(bytes[i - 1]);
        if boundary && bytes[i..i + k.len()].eq_ignore_ascii_case(k) && bytes[i + k.len()] == b'=' {
            return Some(scalar_at(line, i + k.len() + 1));
        }
        i += 1;
    }
    None
}

/// The scalar starting at `from`: a quoted string's contents, or everything up
/// to the next delimiter.
fn scalar_at(line: &str, from: usize) -> &str {
    let bytes = line.as_bytes();
    if bytes.get(from) == Some(&b'"') {
        let mut j = from + 1;
        while j < bytes.len() && bytes[j] != b'"' {
            j += if bytes[j] == b'\\' { 2 } else { 1 };
        }
        return &line[from + 1..j.min(bytes.len())];
    }
    let end = bytes[from..]
        .iter()
        .position(|b| matches!(b, b',' | b'}' | b']' | b' ' | b'\t'))
        .map_or(bytes.len(), |p| from + p);
    &line[from..end]
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    i
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-'
}

// === Styling ===

/// A `StyledLine` segment's style, as the one struct the renderers pass around.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Sty {
    fg: Option<Color>,
    bg: Option<Color>,
    bold: bool,
    underline: bool,
}

impl Sty {
    const PLAIN: Sty = Sty {
        fg: None,
        bg: None,
        bold: false,
        underline: false,
    };

    fn fg(color: Color) -> Sty {
        Sty {
            fg: Some(color),
            ..Sty::PLAIN
        }
    }

    /// There is no dim attribute in the cell model, so "dimmed" is grey.
    fn dim() -> Sty {
        Sty::fg(Color::DarkGrey)
    }

    fn bold(mut self) -> Sty {
        self.bold = true;
        self
    }

    fn maybe_fg(color: Option<Color>) -> Sty {
        Sty {
            fg: color,
            ..Sty::PLAIN
        }
    }
}

/// One word (or run of characters) plus the style it carries.
struct Token {
    text: String,
    sty: Sty,
}

// `&str` rather than `impl Into<String>`: one instantiation instead of one per
// argument type, and every caller already has a borrow to hand.
fn token(text: &str, sty: Sty) -> Token {
    Token {
        text: text.to_string(),
        sty,
    }
}

fn segment(text: &str, sty: Sty) -> (String, Option<Color>, Option<Color>, bool, bool) {
    (text.to_string(), sty.fg, sty.bg, sty.bold, sty.underline)
}

/// Append a segment, merging into the previous one when the style matches, so a
/// wrapped line is a handful of segments rather than one per word.
fn push_segment(line: &mut StyledLine, text: &str, sty: Sty) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = line.last_mut()
        && last.1 == sty.fg
        && last.2 == sty.bg
        && last.3 == sty.bold
        && last.4 == sty.underline
    {
        last.0.push_str(text);
        return;
    }
    line.push(segment(text, sty));
}

// === Wrapping ===

/// Pack tokens into lines of at most `width` columns, separated by single
/// spaces, with `indent` columns of hanging indent on continuation lines.
///
/// A token longer than the line is hard-split rather than left to overflow --
/// log lines are full of unbreakable tokens (paths, hashes, base64).
fn wrap_tokens(out: &mut Vec<StyledLine>, tokens: &[Token], width: usize, indent: usize) {
    let indent = indent.min(width.saturating_sub(4));
    let mut line: StyledLine = Vec::new();
    let mut col = 0usize;
    let mut first_line = true;

    for tok in tokens {
        let mut text = tok.text.as_str();
        while !text.is_empty() {
            let pad = if line.is_empty() {
                if first_line { 0 } else { indent }
            } else {
                1
            };
            let room = width.saturating_sub(col + pad);
            let len = text.chars().count();

            if room == 0 || (len > room && !line.is_empty()) {
                out.push(std::mem::take(&mut line));
                first_line = false;
                col = 0;
                continue;
            }
            // Padding takes the upcoming token's style rather than a plain one:
            // a space renders the same either way, and sharing the style lets
            // `push_segment` merge a wrapped row down to a few segments.
            if line.is_empty() && !first_line && indent > 0 {
                push_segment(&mut line, &" ".repeat(indent), tok.sty);
                col = indent;
            } else if !line.is_empty() {
                push_segment(&mut line, " ", tok.sty);
                col += 1;
            }

            if len <= width.saturating_sub(col) {
                push_segment(&mut line, text, tok.sty);
                col += len;
                text = "";
            } else {
                // Longer than a whole line even on its own: take what fits and
                // carry the rest to the next one.
                let take = width.saturating_sub(col).max(1);
                let split = text
                    .char_indices()
                    .nth(take)
                    .map_or(text.len(), |(byte, _)| byte);
                push_segment(&mut line, &text[..split], tok.sty);
                text = &text[split..];
                out.push(std::mem::take(&mut line));
                first_line = false;
                col = 0;
            }
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
}

/// Hard-wrap an already-styled line at `width`, preserving every character.
///
/// Used for input that arrived pre-colored: reflowing it on word boundaries
/// would wreck the alignment the producer went to the trouble of emitting.
fn wrap_segments(out: &mut Vec<StyledLine>, line: &StyledLine, width: usize) {
    let mut current: StyledLine = Vec::new();
    let mut col = 0usize;
    for (text, fg, bg, bold, underline) in line {
        let sty = Sty {
            fg: *fg,
            bg: *bg,
            bold: *bold,
            underline: *underline,
        };
        let mut chunk = String::new();
        for ch in expand_tabs(text).chars() {
            if col == width {
                push_segment(&mut current, &chunk, sty);
                chunk.clear();
                out.push(std::mem::take(&mut current));
                col = 0;
            }
            chunk.push(ch);
            col += 1;
        }
        push_segment(&mut current, &chunk, sty);
    }
    if !current.is_empty() {
        out.push(current);
    }
}

fn expand_tabs(text: &str) -> String {
    if !text.contains('\t') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch == '\t' {
            let pad = TAB_WIDTH - (out.chars().count() % TAB_WIDTH);
            out.push_str(&" ".repeat(pad));
        } else {
            out.push(ch);
        }
    }
    out
}

// === Field tables (JSON and logfmt share this) ===

/// Keys whose value is the record's timestamp, most specific first.
const TIME_KEYS: &[&str] = &[
    "__REALTIME_TIMESTAMP",
    "@timestamp",
    "timestamp",
    "time",
    "ts",
];
/// Keys whose value is the record's severity.
const LEVEL_KEYS: &[&str] = &["PRIORITY", "level", "lvl", "severity"];
/// Keys naming where the record came from.
const SOURCE_KEYS: &[&str] = &[
    "SYSLOG_IDENTIFIER",
    "_SYSTEMD_UNIT",
    "UNIT",
    "logger",
    "target",
];
/// Keys holding the human-readable message.
const MESSAGE_KEYS: &[&str] = &["MESSAGE", "message", "msg"];

fn lookup<'a>(fields: &'a [(&str, String)], keys: &[&str]) -> Option<(&'a str, &'a str)> {
    keys.iter().find_map(|key| {
        fields
            .iter()
            .find(|(k, _)| k == key)
            .map(|(k, v)| (*k, v.as_str()))
    })
}

fn is_hoisted(key: &str) -> bool {
    [TIME_KEYS, LEVEL_KEYS, SOURCE_KEYS, MESSAGE_KEYS]
        .iter()
        .any(|group| group.contains(&key))
}

/// Render a structured record: a short header of well-known fields, the message
/// as a wrapped block, then the remaining fields as an aligned table with
/// journald's underscore-prefixed trusted fields dimmed at the bottom.
fn render_fields(fields: &[(&str, String)], width: usize) -> Vec<StyledLine> {
    let mut out: Vec<StyledLine> = Vec::new();

    let header_col = 6; // "level " is the longest label below
    if let Some((key, value)) = lookup(fields, TIME_KEYS) {
        let shown = if key == "__REALTIME_TIMESTAMP" {
            format_micros(value)
        } else {
            value.to_string()
        };
        push_row(&mut out, "time", &shown, header_col, Sty::PLAIN, width);
    }
    if let Some((key, value)) = lookup(fields, LEVEL_KEYS) {
        let level = level_from_value(value).unwrap_or(LogLevel::Unknown);
        let shown = match (key, priority_name(value)) {
            ("PRIORITY", Some(name)) => format!("{value} ({name})"),
            _ => value.to_string(),
        };
        let sty = Sty::maybe_fg(level.color());
        let sty = if level.bold() { sty.bold() } else { sty };
        push_row(&mut out, "level", &shown, header_col, sty, width);
    }
    if let Some((_, value)) = lookup(fields, SOURCE_KEYS) {
        push_row(&mut out, "source", value, header_col, Sty::PLAIN, width);
    }

    if let Some((_, message)) = lookup(fields, MESSAGE_KEYS) {
        if !out.is_empty() {
            out.push(Vec::new());
        }
        for part in message.split('\n') {
            wrap_tokens(&mut out, &plain_tokens(part), width, 2);
        }
    }

    let rest: Vec<&(&str, String)> = fields.iter().filter(|(key, _)| !is_hoisted(key)).collect();
    if !rest.is_empty() {
        let key_col = rest
            .iter()
            .filter(|(key, _)| !key.starts_with('_'))
            .map(|(key, _)| key.chars().count())
            .max()
            .unwrap_or(4)
            .clamp(4, MAX_KEY_COL.min(width / 2));
        out.push(Vec::new());
        // Plain fields first, then journald's trusted `_` fields: they are
        // machine bookkeeping and would otherwise bury the record's own keys.
        for trusted in [false, true] {
            for (key, value) in rest.iter().filter(|(k, _)| k.starts_with('_') == trusted) {
                let sty = if trusted { Sty::dim() } else { Sty::PLAIN };
                push_row(&mut out, key, value, key_col, sty, width);
            }
        }
    }

    out
}

/// One `key  value` row, wrapped with the value column as the hanging indent.
fn push_row(
    out: &mut Vec<StyledLine>,
    key: &str,
    value: &str,
    key_col: usize,
    value_sty: Sty,
    width: usize,
) {
    // No trailing space in the key token -- `wrap_tokens` puts one between every
    // pair, so the value column lands at `key_col + 1`.
    let mut tokens = vec![token(&format!("{key:<key_col$}"), Sty::dim())];
    for word in value.split_whitespace() {
        tokens.push(token(word, value_sty));
    }
    if value.split_whitespace().next().is_none() {
        tokens.push(token("-", Sty::dim()));
    }
    wrap_tokens(out, &tokens, width, key_col + 1);
}

/// journald's `__REALTIME_TIMESTAMP` is microseconds since the epoch. Rendered
/// in UTC: local time would need `libc::localtime_r`, and `unsafe` is confined
/// to three files by hard rule 7.
fn format_micros(value: &str) -> String {
    match value.trim().parse::<i64>() {
        Ok(micros) => crate::format_epoch_utc(micros / 1_000_000),
        Err(_) => value.to_string(),
    }
}

// === JSON ===

/// Top-level key/value pairs of a JSON object, values as raw slices.
///
/// Hand-rolled because the crate has three dependencies and none of them parse
/// JSON -- the same call the repo already made for `preview.toml`. Nested
/// objects and arrays are kept verbatim rather than descended into: a log record
/// is flat in practice, and a nested blob reads fine on one row.
fn parse_json_object(text: &str) -> Option<Vec<(&str, &str)>> {
    let bytes = text.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return None;
    }
    i = skip_ws(bytes, i + 1);
    let mut out = Vec::new();
    if bytes.get(i) == Some(&b'}') {
        return Some(out);
    }
    loop {
        if bytes.get(i) != Some(&b'"') {
            return None;
        }
        let key_end = scan_json_string(bytes, i)?;
        let key = &text[i + 1..key_end - 1];
        i = skip_ws(bytes, key_end);
        if bytes.get(i) != Some(&b':') {
            return None;
        }
        i = skip_ws(bytes, i + 1);
        let value_end = scan_json_value(bytes, i)?;
        out.push((key, &text[i..value_end]));
        i = skip_ws(bytes, value_end);
        match bytes.get(i) {
            Some(b',') => i = skip_ws(bytes, i + 1),
            Some(b'}') => return Some(out),
            _ => return None,
        }
    }
}

/// Index just past the closing quote of the string starting at `from`.
fn scan_json_string(bytes: &[u8], from: usize) -> Option<usize> {
    let mut i = from + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// Index just past the value starting at `from`.
fn scan_json_value(bytes: &[u8], from: usize) -> Option<usize> {
    match bytes.get(from)? {
        b'"' => scan_json_string(bytes, from),
        open @ (b'{' | b'[') => {
            let close = if *open == b'{' { b'}' } else { b']' };
            let mut depth = 0usize;
            let mut i = from;
            while i < bytes.len() {
                match bytes[i] {
                    b'"' => i = scan_json_string(bytes, i)?,
                    b if b == *open => {
                        depth += 1;
                        i += 1;
                    }
                    b if b == close => {
                        depth -= 1;
                        i += 1;
                        if depth == 0 {
                            return Some(i);
                        }
                    }
                    _ => i += 1,
                }
            }
            None
        }
        _ => {
            let end = bytes[from..]
                .iter()
                .position(|b| matches!(b, b',' | b'}' | b']' | b' ' | b'\t'))
                .map_or(bytes.len(), |p| from + p);
            (end > from).then_some(end)
        }
    }
}

/// Turn a raw JSON value into display text: strings are unquoted and unescaped,
/// everything else is passed through as written.
fn json_value_text(raw: &str) -> String {
    if !raw.starts_with('"') {
        // journald emits non-UTF8 messages as a byte array; show it as bytes
        // rather than pretending it is text.
        return raw.to_string();
    }
    let inner = raw[1..raw.len().saturating_sub(1).max(1)].to_string();
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => {}
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(decoded) => out.push(decoded),
                    None => out.push('\u{fffd}'),
                }
            }
            Some(other) => out.push(other),
            None => break,
        }
    }
    out
}

// === logfmt ===

/// `key=value` pairs, values unquoted. Requires the line to open with a bare
/// `ident=` and to carry at least two pairs, so prose with an equals sign in it
/// is not mistaken for a record.
fn parse_logfmt(text: &str) -> Option<Vec<(&str, String)>> {
    let bytes = text.as_bytes();
    if !bytes.first().is_some_and(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let mut out: Vec<(&str, String)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && is_ident_byte(bytes[i]) {
            i += 1;
        }
        if i == key_start || bytes.get(i) != Some(&b'=') {
            return None;
        }
        let key = &text[key_start..i];
        i += 1;
        let value = if bytes.get(i) == Some(&b'"') {
            let end = scan_json_string(bytes, i)?;
            let raw = &text[i..end];
            i = end;
            json_value_text(raw)
        } else {
            let start = i;
            while i < bytes.len() && bytes[i] != b' ' {
                i += 1;
            }
            text[start..i].to_string()
        };
        out.push((key, value));
    }
    (out.len() >= 2).then_some(out)
}

// === syslog / journal short format ===

/// The fields of a `journalctl` or syslog line.
struct SyslogParts<'a> {
    time: &'a str,
    host: &'a str,
    ident: &'a str,
    pid: Option<&'a str>,
    message: &'a str,
}

/// Next whitespace-delimited token and the offset just past it.
fn next_token(text: &str, from: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let mut start = from;
    while start < bytes.len() && bytes[start] == b' ' {
        start += 1;
    }
    if start >= bytes.len() {
        return None;
    }
    let mut end = start;
    while end < bytes.len() && bytes[end] != b' ' {
        end += 1;
    }
    Some((&text[start..end], end))
}

fn is_clock(token: &str) -> bool {
    let parts: Vec<&str> = token.split(':').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

const MONTHS: &[&str] = &[
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Parse `MMM DD HH:MM:SS host ident[pid]: message` (journalctl's default) or
/// the same with a single ISO-8601 timestamp (`-o short-iso`).
fn parse_syslog(text: &str) -> Option<SyslogParts<'_>> {
    let (first, mut cursor) = next_token(text, 0)?;
    let time_end;
    let time_start = text.len() - text.trim_start().len();
    if MONTHS.iter().any(|m| m.eq_ignore_ascii_case(first)) {
        let (day, after_day) = next_token(text, cursor)?;
        if day.is_empty() || !day.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let (clock, after_clock) = next_token(text, after_day)?;
        if !is_clock(clock) {
            return None;
        }
        time_end = after_clock;
        cursor = after_clock;
    } else if first.len() >= 10
        && first.as_bytes()[4] == b'-'
        && first.as_bytes()[..4].iter().all(|b| b.is_ascii_digit())
    {
        time_end = cursor;
    } else {
        return None;
    }

    let (host, after_host) = next_token(text, cursor)?;
    if host.is_empty() || host.ends_with(':') || host.contains('[') {
        return None;
    }
    let (ident_token, after_ident) = next_token(text, after_host)?;
    let ident_token = ident_token.strip_suffix(':')?;
    let (ident, pid) = match ident_token
        .strip_suffix(']')
        .and_then(|t| t.rsplit_once('['))
    {
        Some((name, pid)) => (name, Some(pid)),
        None => (ident_token, None),
    };
    if ident.is_empty() {
        return None;
    }
    let message = text.get(after_ident..).unwrap_or("").trim_start();
    Some(SyslogParts {
        time: text[time_start..time_end].trim(),
        host,
        ident,
        pid,
        message,
    })
}

// === Plain text highlighting ===

/// Split text into styled word tokens: level names keep their color, quoted
/// runs, paths/URLs and numbers get one of their own, everything else is plain.
fn plain_tokens(text: &str) -> Vec<Token> {
    let expanded = expand_tabs(text);
    let mut tokens = Vec::new();
    let mut in_quote = false;
    for word in expanded.split_whitespace() {
        let quotes = word.bytes().filter(|b| *b == b'"').count();
        let sty = if in_quote {
            Sty::fg(Color::Green)
        } else if let Some(level) =
            level_from_word(word.trim_matches(|c: char| !c.is_alphanumeric()))
        {
            let sty = Sty::maybe_fg(level.color());
            if level.bold() { sty.bold() } else { sty }
        } else if word.starts_with('"') {
            Sty::fg(Color::Green)
        } else if word.contains("://") || word.starts_with('/') {
            Sty::fg(Color::Blue)
        } else if is_number(word) {
            Sty::fg(Color::Cyan)
        } else {
            Sty::PLAIN
        };
        if quotes % 2 == 1 {
            in_quote = !in_quote;
        }
        tokens.push(token(word, sty));
    }
    tokens
}

fn is_number(word: &str) -> bool {
    let trimmed = word.trim_end_matches([',', ';', ')', ']']);
    !trimmed.is_empty()
        && trimmed.bytes().any(|b| b.is_ascii_digit())
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b':' | b'-' | b'+' | b'%'))
}

// === Entry point ===

/// Render one log record, pre-wrapped to `width` columns.
///
/// Lines that already carry ANSI are re-used as-is (hard-wrapped, not reflowed)
/// so colored `journalctl`/`jq` output keeps its own styling.
pub fn render(line: &str, width: u16) -> Vec<StyledLine> {
    let width = (width as usize).max(MIN_WIDTH);
    if line.is_empty() {
        return Vec::new();
    }
    if line.contains('\u{1b}') {
        let mut out = Vec::new();
        for parsed in parse_ansi_output(line) {
            wrap_segments(&mut out, &parsed, width);
        }
        return out;
    }

    let trimmed = line.trim();
    if trimmed.starts_with('{')
        && trimmed.ends_with('}')
        && let Some(raw) = parse_json_object(trimmed)
        && !raw.is_empty()
    {
        let fields: Vec<(&str, String)> = raw
            .into_iter()
            .map(|(key, value)| (key, json_value_text(value)))
            .collect();
        return render_fields(&fields, width);
    }
    if let Some(fields) = parse_logfmt(trimmed) {
        return render_fields(&fields, width);
    }
    if let Some(parts) = parse_syslog(trimmed) {
        return render_syslog(&parts, width);
    }

    let mut out = Vec::new();
    for part in trimmed.split('\n') {
        wrap_tokens(&mut out, &plain_tokens(part), width, 2);
    }
    out
}

fn render_syslog(parts: &SyslogParts<'_>, width: usize) -> Vec<StyledLine> {
    let mut out = Vec::new();
    let col = 6;
    push_row(&mut out, "time", parts.time, col, Sty::PLAIN, width);
    push_row(&mut out, "host", parts.host, col, Sty::PLAIN, width);
    push_row(&mut out, "unit", parts.ident, col, Sty::PLAIN, width);
    if let Some(pid) = parts.pid {
        push_row(&mut out, "pid", pid, col, Sty::fg(Color::Cyan), width);
    }
    let level = detect_level(parts.message);
    if level != LogLevel::Unknown {
        let sty = Sty::maybe_fg(level.color());
        let sty = if level.bold() { sty.bold() } else { sty };
        push_row(&mut out, "level", level.label(), col, sty, width);
    }
    out.push(Vec::new());
    wrap_tokens(&mut out, &plain_tokens(parts.message), width, 2);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Flatten a rendered block back to plain text, one string per row.
    fn text_rows(lines: &[StyledLine]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.iter().map(|seg| seg.0.as_str()).collect::<String>())
            .collect()
    }

    fn joined(lines: &[StyledLine]) -> String {
        text_rows(lines).join("\n")
    }

    // --- detect_level ---

    #[test]
    fn detects_levels_from_bare_words() {
        let cases = [
            ("something went ERROR here", LogLevel::Error),
            ("FATAL: out of memory", LogLevel::Error),
            ("WARN disk nearly full", LogLevel::Warn),
            ("warning: deprecated", LogLevel::Warn),
            ("INFO started", LogLevel::Info),
            ("DEBUG payload", LogLevel::Debug),
            ("TRACE enter", LogLevel::Trace),
            ("nothing to see here", LogLevel::Unknown),
        ];
        for (line, expected) in cases {
            assert_eq!(detect_level(line), expected, "line: {line}");
        }
    }

    #[test]
    fn first_level_word_wins() {
        // The level token comes first in every format that has one, so a later
        // mention of "error" in the prose must not override it.
        assert_eq!(
            detect_level("INFO error handling installed"),
            LogLevel::Info
        );
    }

    #[test]
    fn detects_level_from_json_priority_and_level_keys() {
        assert_eq!(
            detect_level(r#"{"PRIORITY":"3","MESSAGE":"nope"}"#),
            LogLevel::Error
        );
        assert_eq!(
            detect_level(r#"{"PRIORITY":"4","MESSAGE":"nope"}"#),
            LogLevel::Warn
        );
        assert_eq!(
            detect_level(r#"{"PRIORITY":"6","MESSAGE":"nope"}"#),
            LogLevel::Info
        );
        assert_eq!(
            detect_level(r#"{"level":"warn","msg":"disk"}"#),
            LogLevel::Warn
        );
        assert_eq!(
            detect_level(r#"{"severity":"CRITICAL","msg":"x"}"#),
            LogLevel::Error
        );
    }

    #[test]
    fn detects_level_from_logfmt() {
        assert_eq!(
            detect_level(r#"ts=1 level=error msg="conn refused""#),
            LogLevel::Error
        );
        assert_eq!(detect_level("lvl=dbug msg=x"), LogLevel::Unknown);
    }

    #[test]
    fn level_colors_leave_info_alone() {
        assert_eq!(LogLevel::Error.color(), Some(Color::Red));
        assert!(LogLevel::Error.bold());
        assert_eq!(LogLevel::Warn.color(), Some(Color::Yellow));
        assert!(!LogLevel::Warn.bold());
        assert_eq!(LogLevel::Info.color(), None);
        assert_eq!(LogLevel::Unknown.color(), None);
        assert_eq!(LogLevel::Debug.color(), Some(Color::DarkGrey));
    }

    // --- JSON ---

    #[test]
    fn parses_flat_json_object() {
        let fields = parse_json_object(r#"{"a":"1","b":2,"c":true,"d":null}"#).unwrap();
        assert_eq!(
            fields,
            vec![("a", "\"1\""), ("b", "2"), ("c", "true"), ("d", "null")]
        );
    }

    #[test]
    fn parses_json_with_escapes_and_nesting() {
        let fields =
            parse_json_object(r#"{"msg":"say \"hi\" \\ bye","nested":{"x":[1,2]},"arr":[1,2]}"#)
                .unwrap();
        assert_eq!(fields[0].0, "msg");
        assert_eq!(fields[0].1, r#""say \"hi\" \\ bye""#);
        assert_eq!(fields[1].1, r#"{"x":[1,2]}"#);
        assert_eq!(fields[2].1, "[1,2]");
    }

    #[test]
    fn rejects_malformed_json() {
        assert!(parse_json_object(r#"{"a":"unterminated"#).is_none());
        assert!(parse_json_object(r#"{"a":1,}"#).is_none());
        assert!(parse_json_object("not json").is_none());
        assert!(parse_json_object(r#"{"a" 1}"#).is_none());
    }

    #[test]
    fn unescapes_json_strings() {
        assert_eq!(json_value_text(r#""a\nb""#), "a\nb");
        assert_eq!(json_value_text(r#""say \"hi\"""#), "say \"hi\"");
        assert_eq!(json_value_text(r#""A""#), "A");
        assert_eq!(json_value_text("[72,105]"), "[72,105]");
        assert_eq!(json_value_text("42"), "42");
    }

    #[test]
    fn renders_journald_json_with_hoisted_header() {
        let line = r#"{"__REALTIME_TIMESTAMP":"1797743001636866","PRIORITY":"3","SYSLOG_IDENTIFIER":"nginx","MESSAGE":"upstream timed out","_PID":"1163"}"#;
        let rendered = joined(&render(line, 60));
        // Rendered in UTC, so this is 22:03 local on a UTC-7 host.
        assert!(
            rendered.contains("time   2026-12-20 05:03:21Z"),
            "{rendered}"
        );
        assert!(rendered.contains("level  3 (err)"), "{rendered}");
        assert!(rendered.contains("source nginx"), "{rendered}");
        assert!(rendered.contains("upstream timed out"), "{rendered}");
        // Trusted journald fields are kept, at the bottom.
        assert!(rendered.contains("_PID"), "{rendered}");
        let rows = text_rows(&render(line, 60));
        let pid_row = rows.iter().position(|r| r.contains("_PID")).unwrap();
        let msg_row = rows
            .iter()
            .position(|r| r.contains("upstream timed out"))
            .unwrap();
        assert!(pid_row > msg_row, "trusted fields belong after the message");
    }

    #[test]
    fn trusted_fields_are_dimmed() {
        let line = r#"{"MESSAGE":"hi","app":"web","_PID":"7"}"#;
        let rendered = render(line, 60);
        let trusted = rendered
            .iter()
            .find(|row| row.iter().any(|seg| seg.0.contains("_PID")))
            .unwrap();
        assert!(trusted.iter().all(|seg| seg.1 == Some(Color::DarkGrey)));
    }

    // --- logfmt ---

    #[test]
    fn parses_logfmt_with_quoted_values() {
        let pairs = parse_logfmt(r#"ts=1 level=error msg="conn refused" code=502"#).unwrap();
        assert_eq!(
            pairs,
            vec![
                ("ts", "1".to_string()),
                ("level", "error".to_string()),
                ("msg", "conn refused".to_string()),
                ("code", "502".to_string()),
            ]
        );
    }

    #[test]
    fn logfmt_keeps_equals_inside_quotes() {
        let pairs = parse_logfmt(r#"a=1 msg="x=y z=w""#).unwrap();
        assert_eq!(pairs[1].1, "x=y z=w");
    }

    #[test]
    fn rejects_prose_as_logfmt() {
        assert!(parse_logfmt("this is not a logfmt line").is_none());
        assert!(parse_logfmt("only=one").is_none(), "one pair is not enough");
        assert!(parse_logfmt("Dec 19 22:00:04 cork systemd[1]: hi").is_none());
    }

    #[test]
    fn renders_logfmt_message_as_a_block() {
        let rendered = joined(&render(r#"ts=1 level=error msg="conn refused""#, 60));
        assert!(rendered.contains("level  error"), "{rendered}");
        assert!(rendered.contains("conn refused"), "{rendered}");
    }

    // --- syslog ---

    #[test]
    fn parses_journalctl_default_format() {
        let parts = parse_syslog("Dec 19 22:00:04 cork systemd[1]: Finished Logrotate.").unwrap();
        assert_eq!(parts.time, "Dec 19 22:00:04");
        assert_eq!(parts.host, "cork");
        assert_eq!(parts.ident, "systemd");
        assert_eq!(parts.pid, Some("1"));
        assert_eq!(parts.message, "Finished Logrotate.");
    }

    #[test]
    fn parses_short_iso_and_missing_pid() {
        let parts =
            parse_syslog("2026-12-19T22:00:04-07:00 cork sshd: Accepted publickey").unwrap();
        assert_eq!(parts.time, "2026-12-19T22:00:04-07:00");
        assert_eq!(parts.ident, "sshd");
        assert_eq!(parts.pid, None);
        assert_eq!(parts.message, "Accepted publickey");
    }

    #[test]
    fn rejects_non_syslog_lines() {
        assert!(parse_syslog("just some text").is_none());
        assert!(parse_syslog("Dec 19 nope cork systemd[1]: x").is_none());
        assert!(parse_syslog("Dec 19 22:00:04 cork systemd[1] no-colon").is_none());
    }

    #[test]
    fn renders_syslog_fields_and_level() {
        let rendered = joined(&render(
            "Dec 19 22:00:04 cork nginx[42]: ERROR upstream timed out",
            60,
        ));
        assert!(rendered.contains("time   Dec 19 22:00:04"), "{rendered}");
        assert!(rendered.contains("host   cork"), "{rendered}");
        assert!(rendered.contains("unit   nginx"), "{rendered}");
        assert!(rendered.contains("pid    42"), "{rendered}");
        assert!(rendered.contains("level  ERROR"), "{rendered}");
        assert!(rendered.contains("upstream timed out"), "{rendered}");
    }

    // --- wrapping ---

    #[test]
    fn no_rendered_row_exceeds_the_width() {
        let long = "Dec 19 22:00:04 cork nginx[42]: ".to_string() + &"alpha beta ".repeat(40);
        for width in [24u16, 31, 40, 80] {
            for row in text_rows(&render(&long, width)) {
                assert!(
                    row.chars().count() <= width as usize,
                    "width {width} exceeded by {:?}",
                    row
                );
            }
        }
    }

    #[test]
    fn long_unbreakable_tokens_are_split_not_overflowed() {
        let line = "x".repeat(300);
        let rows = text_rows(&render(&line, 40));
        assert!(rows.len() > 1);
        assert!(rows.iter().all(|row| row.chars().count() <= 40));
        let rejoined: String = rows.iter().map(|r| r.trim().to_string()).collect();
        assert_eq!(rejoined, line);
    }

    #[test]
    fn wrapped_values_align_under_the_value_column() {
        let rows = text_rows(&render(
            &format!("{{\"msg\":\"{}\"}}", "word ".repeat(30)),
            40,
        ));
        let continuation = rows.iter().filter(|r| r.starts_with("  ")).count();
        assert!(continuation > 0, "expected a hanging indent: {rows:?}");
    }

    #[test]
    fn expands_tabs_so_columns_stay_in_sync() {
        let rendered = joined(&render("alpha\tbeta", 60));
        assert!(!rendered.contains('\t'), "{rendered}");
        assert!(rendered.contains("alpha"));
        assert!(rendered.contains("beta"));
    }

    #[test]
    fn narrow_panes_do_not_collapse() {
        let rows = text_rows(&render("Dec 19 22:00:04 cork systemd[1]: hello world", 4));
        assert!(rows.iter().all(|row| row.chars().count() <= MIN_WIDTH));
        assert!(!rows.is_empty());
    }

    // --- plain text and pre-colored input ---

    #[test]
    fn highlights_plain_tokens() {
        let rendered = render("GET /var/log/syslog 404 https://host/x", 80);
        let styles: Vec<(String, Option<Color>)> = rendered[0]
            .iter()
            .map(|seg| (seg.0.clone(), seg.1))
            .collect();
        let find = |needle: &str| {
            styles
                .iter()
                .find(|(text, _)| text.contains(needle))
                .map(|(_, color)| *color)
                .unwrap()
        };
        assert_eq!(find("/var/log/syslog"), Some(Color::Blue));
        assert_eq!(find("404"), Some(Color::Cyan));
        assert_eq!(find("https://host/x"), Some(Color::Blue));
    }

    #[test]
    fn preserves_existing_ansi_colors() {
        let rendered = render("\x1b[31mred text\x1b[0m plain", 80);
        assert_eq!(rendered[0][0].0, "red text");
        assert_eq!(rendered[0][0].1, Some(Color::Red));
        assert_eq!(rendered[0][1].1, None);
    }

    #[test]
    fn pre_colored_lines_are_hard_wrapped_not_reflowed() {
        let line = format!("\x1b[32m{}\x1b[0m", "a b c d e f g h i j k l m n o p");
        let rows = text_rows(&render(&line, MIN_WIDTH as u16));
        assert!(rows.iter().all(|row| row.chars().count() <= MIN_WIDTH));
        // Hard wrapping keeps every character, spacing included.
        assert_eq!(rows.concat(), "a b c d e f g h i j k l m n o p");
    }

    #[test]
    fn empty_input_renders_nothing() {
        assert!(render("", 80).is_empty());
    }

    #[test]
    fn plain_text_falls_back_to_wrapped_prose() {
        let rendered = joined(&render("just a plain line of output", 80));
        assert_eq!(rendered, "just a plain line of output");
    }
}
