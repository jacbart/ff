//! ff-nav — a fuzzy file navigator built on the `ff` library.
//!
//! One process serves the whole session: choosing a directory swaps the item
//! list in place rather than re-exec'ing a shell loop, and the item count is
//! known up front so the box is sized exactly, never over-reserved.
//!
//! ```text
//! ff-nav [dir]                     navigate from dir (default: $PWD)
//! ff-nav --preview <dir> <item>    internal: the preview dispatcher
//! ```
//!
//! `..` goes up, `.` is "cd here", a directory descends, an executable file
//! asks (execute / open in the editor / cancel), a text file opens in
//! `$EDITOR` (falling back to the first of `nvim`, `vim`, `vi`, `nano` that is
//! installed), and anything else is handed to the system opener.
//!
//! Rows are decorated the way a file explorer's are: a Nerd Font icon, a color
//! for the entry's type, and a right-aligned size and modification time. None
//! of that is part of the item text, so the query still matches filenames only
//! -- see [`ItemIndicator::Decorated`].
//!
//! "cd here" has to reach the *caller*, so it is reported three ways:
//! `$FF_NAV_CD_FILE` if set (a shell widget reads it and cds), else `tmux
//! send-keys` when inside tmux, else printed on stdout.

use ff::{
    Color, ItemIndicator, PreviewRule, TuiCommand, TuiConfig, create_command_channel,
    run_tui_with_indicators_resumable,
};
use std::{
    env,
    error::Error,
    ffi::OsStr,
    fs,
    io::{self, Read, Write},
    mem,
    os::{
        fd::AsRawFd,
        unix::{fs::PermissionsExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Rows of chrome `ff` draws around the item list: the prompt and the help line.
const CHROME_ROWS: u16 = 2;
/// How much of a file to inspect when deciding text vs. binary.
const SNIFF_BYTES: usize = 8192;
/// How much of a text file to show in the preview.
const PREVIEW_LINES: usize = 200;
/// Past this age a timestamp shows its year instead of a clock time, as in `ls`.
const RECENT_SECS: u64 = 180 * 24 * 60 * 60;
/// Extensions that get the image treatment: a magenta name, a picture glyph,
/// and a rendered preview if a terminal image renderer is installed.
const IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "bmp", "svg", "webp", "ico", "tiff",
];
/// Editors tried, in order, when no editor variable is set.
///
/// `$FF_NAV_EDITOR`, `$VISUAL` and `$EDITOR` all win over this, so it only has
/// to cover the case where none of them is set. `vi` is on every POSIX system
/// and `nano` on nearly every Linux distro, so one of the last two almost
/// always resolves; `nvim` and `vim` come first because someone who has them
/// installed meant to have them.
const EDITOR_FALLBACKS: &[&str] = &["nvim", "vim", "vi", "nano"];
/// Variables consulted for the editor, highest precedence first.
const EDITOR_VARS: &[&str] = &["FF_NAV_EDITOR", "VISUAL", "EDITOR"];
/// How long to let the system opener run before assuming it took the file.
///
/// A desktop with no handler fails almost immediately, so this only has to
/// outlast that. Anything still running at the deadline is left alone — waiting
/// on a GUI app would pin a tmux popup open.
const OPENER_GRACE: Duration = Duration::from_millis(500);
/// How often to check on the opener while waiting out `OPENER_GRACE`.
const OPENER_POLL: Duration = Duration::from_millis(20);

const USAGE: &str = "\
ff-nav — fuzzy file navigator

Usage:
  ff-nav [OPTIONS] [DIR]

Options:
      --[no-]icons           Nerd Font glyphs per entry type (default: on)
      --[no-]stat            Right-aligned size and modified time (default: on)
      --[no-]fullscreen      Start in fullscreen (default: off, Ctrl+F toggles)
      --[no-]preview-auto    Open the preview pane (default: off, Ctrl+P toggles)
  -h, --help                 Show this message
  -V, --version              Show version information

Environment:
  FF_NAV_ICONS=0             Same as --no-icons
  FF_NAV_STAT=0              Same as --no-stat
  FF_NAV_FULLSCREEN=1        Same as --fullscreen
  FF_NAV_PREVIEW=1           Same as --preview-auto
  FF_NAV_IMAGE_CMD           Image renderer (default: chafa, then viu)
  FF_NAV_EDITOR              Editor for text files ($VISUAL, $EDITOR, then the
                             first of nvim, vim, vi, nano on PATH)
  FF_NAV_OPENER              System opener (xdg-open, then /usr/bin/open)
  FF_NAV_CD_FILE             File to write the \"cd here\" path into
";

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut style = Style::from_env();
    let mut view = View::from_env();
    let mut start: Option<PathBuf> = None;

    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            // Preview mode runs as a child of the TUI, so it must stay cheap:
            // no runtime, no terminal setup, just read and print. Everything
            // after this flag is positional -- a filename may start with a dash.
            "--preview" => {
                let dir = rest.next().map(PathBuf::from).unwrap_or_default();
                let item = rest.next().cloned().unwrap_or_default();
                preview(&dir, &item, style);
                return Ok(());
            }
            "--icons" => style.icons = true,
            "--no-icons" => style.icons = false,
            "--stat" => style.stat = true,
            "--no-stat" => style.stat = false,
            "--fullscreen" => view.fullscreen = true,
            "--no-fullscreen" => view.fullscreen = false,
            "--preview-auto" => view.preview = true,
            "--no-preview-auto" => view.preview = false,
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            "-V" | "--version" => {
                println!("ff-nav {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            flag if flag.starts_with('-') && flag.len() > 1 => {
                eprintln!("ff-nav: unknown flag: {flag}");
                eprintln!("try 'ff-nav --help'");
                std::process::exit(2);
            }
            path => start = Some(PathBuf::from(path)),
        }
    }

    let start = match start {
        Some(path) => path,
        None => env::current_dir()?,
    };
    if !start.is_dir() {
        eprintln!("ff-nav: not a directory: {}", start.display());
        std::process::exit(1);
    }

    // `ff`'s TUI only needs a blocking pool for preview children, so a
    // current-thread runtime is enough.
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    runtime.block_on(navigate(start.canonicalize()?, style, view))
}

/// Which halves of the decoration to draw.
///
/// Both default to on and can be switched off per invocation, mirroring fex's
/// `--[no-]icons` and its size/time toggles. Icons need a patched font, so the
/// flag is the escape hatch for terminals without one.
#[derive(Clone, Copy)]
struct Style {
    icons: bool,
    stat: bool,
}

impl Style {
    fn from_env() -> Self {
        Self {
            icons: !env_disables("FF_NAV_ICONS"),
            stat: !env_disables("FF_NAV_STAT"),
        }
    }
}

/// Read a boolean "off" switch: `0`, `false` and `no` disable, anything else --
/// including an unset variable -- leaves the default alone.
fn env_disables(name: &str) -> bool {
    matches!(env::var(name).as_deref(), Ok("0" | "false" | "no"))
}

/// The mirror of [`env_disables`], for switches that default to off.
fn env_enables(name: &str) -> bool {
    matches!(env::var(name).as_deref(), Ok("1" | "true" | "yes"))
}

/// How the finder starts out.
///
/// Only a starting point: `Ctrl+F` and `Ctrl+P` move it from here, and wherever
/// they land carries into the next directory. Worth setting for a launcher that
/// already owns the whole screen — a tmux `display-popup`, say, where inline
/// mode just leaves the box floating in an empty window.
#[derive(Clone, Copy, Default)]
struct View {
    fullscreen: bool,
    preview: bool,
}

impl View {
    fn from_env() -> Self {
        Self {
            fullscreen: env_enables("FF_NAV_FULLSCREEN"),
            preview: env_enables("FF_NAV_PREVIEW"),
        }
    }
}

/// The navigation loop. Each pass renders one directory.
async fn navigate(mut dir: PathBuf, style: Style, view: View) -> Result<()> {
    let self_exe = env::current_exe()?;
    // One config for the whole session. Ctrl+F and Ctrl+P are per-run state in
    // the library, so a fresh config each pass would reset the mode and the
    // preview pane every time you change directory; the resumable entry point
    // writes both back into this one. `configure_for` fills in the real height.
    // `view` only seeds it -- from here on the config is the live state.
    let mut config = TuiConfig::with_height(0);
    config.fullscreen = view.fullscreen;
    config.preview_auto = view.preview;
    loop {
        let entries = list_dir(&dir);
        let Some(selection) = pick(&dir, &entries, &self_exe, &mut config, style).await? else {
            return Ok(()); // dismissed
        };

        match selection.trim_end_matches('/') {
            ".." => dir = dir.parent().map(Path::to_path_buf).unwrap_or(dir),
            "." => return report_cd(&dir),
            name => {
                let path = dir.join(name);
                if path.is_dir() {
                    dir = path;
                } else if path.exists() {
                    return open_entry(&path);
                }
            }
        }
    }
}

/// Run one pass of the fuzzy finder over `entries`.
async fn pick(
    dir: &Path,
    entries: &[Entry],
    self_exe: &Path,
    config: &mut TuiConfig,
    style: Style,
) -> Result<Option<String>> {
    let (sender, receiver) = create_command_channel();
    for entry in entries {
        // The decoration travels beside the name rather than inside it, so the
        // fuzzy query never sees an icon or a date.
        sender
            .send(TuiCommand::AddItemWithIndicator(
                entry.name.clone(),
                decorate(entry, style),
            ))
            .await?;
    }
    drop(sender); // closing the channel is what tells the TUI to size itself

    configure_for(config, dir, entries, self_exe, style);

    let selected = run_tui_with_indicators_resumable(receiver, false, config).await?;
    Ok(selected.into_iter().next().map(|(_, item)| item))
}

/// Point `config` at `dir`: the height ceiling for this listing, and the preview
/// command for this directory.
///
/// Everything else is left exactly as the last pass left it — in particular the
/// mode and the preview pane, which is the whole point of reusing one config.
///
/// The ceiling still matters while fullscreen, even though `max_height` ignores
/// it there: leaving fullscreen re-anchors the inline box from it, so it has to
/// describe the directory you are in, not the one you opened the pane in.
fn configure_for(
    config: &mut TuiConfig,
    dir: &Path,
    entries: &[Entry],
    self_exe: &Path,
    style: Style,
) {
    // The count is known, so the ceiling *is* the fit: nothing is over-reserved.
    config.height = Some(
        u16::try_from(entries.len())
            .unwrap_or(u16::MAX)
            .saturating_add(CHROME_ROWS),
    );
    // Passing `dir` explicitly keeps the child independent of the parent's
    // working directory, and the style flags keep a directory preview looking
    // like the list it previews. `--preview` goes last so the item `ff` appends
    // stays positional.
    config.preview_rules = vec![PreviewRule {
        cmd: format!(
            "{}{} --preview {}",
            sh_quote(&self_exe.to_string_lossy()),
            if style.icons { "" } else { " --no-icons" },
            sh_quote(&dir.to_string_lossy())
        ),
        exts: Vec::new(),
    }];
}

// === listing ===

/// What an entry is, which is all the icon and color depend on.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// The `..` row.
    Parent,
    /// The `.` ("cd here") row.
    Here,
    Dir,
    /// A symlink, to a directory or otherwise.
    Symlink,
    /// A regular file with an execute bit set.
    Exec,
    File,
}

/// One listing row, with the metadata the decorated view needs.
struct Entry {
    /// What the TUI shows and returns. Directories carry a trailing `/`.
    name: String,
    kind: Kind,
    size: u64,
    mtime: Option<SystemTime>,
}

impl Entry {
    /// The two synthetic rows have no file behind them, so no stat column.
    fn is_synthetic(&self) -> bool {
        matches!(self.kind, Kind::Parent | Kind::Here)
    }

    fn is_dir(&self) -> bool {
        self.name.ends_with('/')
    }

    /// The name without the directory marker, for extension lookups.
    fn bare(&self) -> &str {
        self.name.trim_end_matches('/')
    }
}

/// List `dir` as `..`, `.`, then directories, then files — each sorted, with
/// directories marked by a trailing slash.
fn list_dir(dir: &Path) -> Vec<Entry> {
    let mut dirs = Vec::new();
    let mut files = Vec::new();

    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // `file_type` does not follow symlinks; a symlinked directory should
            // still behave like one here.
            let file_type = entry.file_type().ok();
            let is_symlink = file_type.is_some_and(|t| t.is_symlink());
            let meta = entry.path().metadata().ok();
            let is_dir = file_type
                .map(|t| {
                    t.is_dir() || (t.is_symlink() && meta.as_ref().is_some_and(|m| m.is_dir()))
                })
                .unwrap_or(false);

            let kind = if is_symlink {
                Kind::Symlink
            } else if is_dir {
                Kind::Dir
            } else if meta
                .as_ref()
                .is_some_and(|m| m.permissions().mode() & 0o111 != 0)
            {
                Kind::Exec
            } else {
                Kind::File
            };

            let row = Entry {
                name: if is_dir { format!("{name}/") } else { name },
                kind,
                size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                mtime: meta.and_then(|m| m.modified().ok()),
            };
            if is_dir {
                dirs.push(row)
            } else {
                files.push(row)
            }
        }
    }

    dirs.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    files.sort_unstable_by(|a, b| a.name.cmp(&b.name));

    let mut items = Vec::with_capacity(dirs.len() + files.len() + 2);
    items.push(synthetic("..", Kind::Parent));
    items.push(synthetic(".", Kind::Here));
    items.append(&mut dirs);
    items.append(&mut files);
    items
}

fn synthetic(name: &str, kind: Kind) -> Entry {
    Entry {
        name: name.to_string(),
        kind,
        size: 0,
        mtime: None,
    }
}

// === decoration ===

/// Build the TUI decoration for one entry: an icon, a color for the name, and
/// the right-aligned size/time column.
fn decorate(entry: &Entry, style: Style) -> ItemIndicator {
    let (text_color, bold) = color_for(entry);
    ItemIndicator::Decorated {
        // The indicator slot is a fixed two columns wide, so with icons off the
        // glyph becomes a space and the rows stay aligned.
        glyph: if style.icons {
            icon_for(entry).to_string()
        } else {
            " ".to_string()
        },
        glyph_color: text_color.unwrap_or(Color::DarkGrey),
        text_color,
        bold,
        trailing: if style.stat {
            stat_for(entry)
        } else {
            String::new()
        },
    }
}

/// Color and weight for an entry's name, in the spirit of `LS_COLORS`.
fn color_for(entry: &Entry) -> (Option<Color>, bool) {
    match entry.kind {
        Kind::Parent | Kind::Here => (Some(Color::DarkGrey), false),
        Kind::Dir => (Some(Color::Blue), true),
        Kind::Symlink => (Some(Color::Cyan), entry.is_dir()),
        Kind::Exec => (Some(Color::Green), true),
        Kind::File => match category(entry.bare()) {
            Category::Media => (Some(Color::Magenta), false),
            Category::Archive => (Some(Color::Red), false),
            Category::Other => (None, false),
        },
    }
}

/// The colored groups. Everything else keeps the terminal's default foreground,
/// which is deliberately the common case: most entries should not shout.
enum Category {
    Media,
    Archive,
    Other,
}

fn category(name: &str) -> Category {
    if is_image(name) {
        return Category::Media;
    }
    match extension(name).as_deref() {
        Some(
            "mp3" | "flac" | "wav" | "ogg" | "m4a" | "opus" | "mp4" | "mkv" | "webm" | "mov"
            | "avi",
        ) => Category::Media,
        Some("zip" | "tar" | "gz" | "bz2" | "xz" | "zst" | "7z" | "rar" | "tgz") => {
            Category::Archive
        }
        _ => Category::Other,
    }
}

/// Whether the name looks like a still image, by extension.
fn is_image(name: &str) -> bool {
    extension(name).is_some_and(|ext| IMAGE_EXTS.contains(&ext.as_str()))
}

/// Lowercased extension, if there is one.
fn extension(name: &str) -> Option<String> {
    Path::new(name)
        .extension()
        .and_then(OsStr::to_str)
        .map(str::to_lowercase)
}

/// Nerd Font glyph for an entry.
///
/// These all come from the Font Awesome block that every Nerd Font has carried
/// for years, rather than the newer Material or language-specific blocks, so a
/// patched font shows a glyph rather than a replacement box.
fn icon_for(entry: &Entry) -> char {
    match entry.kind {
        Kind::Parent => '\u{f062}',  // arrow-up
        Kind::Here => '\u{f07c}',    // folder-open
        Kind::Dir => '\u{f07b}',     // folder
        Kind::Symlink => '\u{f0c1}', // link
        Kind::Exec => '\u{f120}',    // terminal
        Kind::File => {
            // Exact filenames first: these have no useful extension, or one too
            // generic to classify by.
            match entry.bare() {
                ".gitignore" | ".gitattributes" | ".gitmodules" => return '\u{f1d3}', // git
                "Makefile" | "Justfile" | "justfile" | "Dockerfile" => return '\u{f013}', // gear
                _ => {}
            }
            match extension(entry.bare()).as_deref() {
                Some("rs") => '\u{e7a8}',                          // rust
                Some("md" | "rst" | "adoc" | "txt") => '\u{f0f6}', // file-text
                Some("pdf") => '\u{f1c1}',
                Some(_) if is_image(entry.bare()) => '\u{f03e}', // image
                Some("mp3" | "flac" | "wav" | "ogg" | "m4a" | "opus") => '\u{f001}', // music
                Some("mp4" | "mkv" | "webm" | "mov" | "avi") => '\u{f03d}', // video
                Some("zip" | "tar" | "gz" | "bz2" | "xz" | "zst" | "7z" | "rar" | "tgz") => {
                    '\u{f1c6}' // file-archive
                }
                Some("lock") => '\u{f023}',                  // lock
                Some("db" | "sqlite" | "sql") => '\u{f1c0}', // database
                Some("toml" | "yaml" | "yml" | "json" | "ini" | "conf" | "nix" | "cfg") => {
                    '\u{f013}' // gear
                }
                Some(
                    "c" | "h" | "cc" | "cpp" | "hpp" | "go" | "py" | "js" | "mjs" | "cjs" | "ts"
                    | "tsx" | "jsx" | "sh" | "bash" | "zsh" | "fish" | "lua" | "vim" | "rb"
                    | "java" | "kt" | "swift" | "zig" | "hs" | "ml" | "ex" | "exs" | "php" | "html"
                    | "css" | "scss",
                ) => '\u{f121}', // code
                _ => '\u{f15b}', // file
            }
        }
    }
}

/// The right-aligned metadata column: size, two spaces, modified time.
///
/// Always exactly 21 columns so the right edges line up down the pane, and
/// empty for the synthetic rows, which have no file behind them. The size field
/// is seven wide rather than six because `human_size` can reach `1023.4K`
/// before it rolls over to the next unit.
fn stat_for(entry: &Entry) -> String {
    if entry.is_synthetic() {
        return String::new();
    }
    // A directory's byte count is its dirent block, which tells a reader
    // nothing; `-` is both honest and what `exa`/`eza` show.
    let size = if entry.is_dir() {
        "-".to_string()
    } else {
        human_size(entry.size)
    };
    let when = entry.mtime.map(format_mtime).unwrap_or_default();
    format!("{size:>7}  {when:>12}")
}

/// Format a timestamp the way `ls -l` does: a clock time for the recent past,
/// the year for anything older. Always 12 columns.
fn format_mtime(time: SystemTime) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];

    let Ok(since_epoch) = time.duration_since(UNIX_EPOCH) else {
        return String::new(); // pre-1970, which no listing needs to render
    };
    let stamp = since_epoch.as_secs() as libc::time_t;

    // SAFETY: `localtime_r` reads `stamp` and writes `tm`, both of which are
    // live for the duration of the call. The reentrant form touches no global
    // state, so this is sound from any thread. The zeroed `tm` is overwritten
    // on success and unused on failure.
    let mut tm: libc::tm = unsafe { mem::zeroed() };
    if unsafe { libc::localtime_r(&stamp, &mut tm) }.is_null() {
        return String::new();
    }

    let month = MONTHS.get(tm.tm_mon as usize).copied().unwrap_or("???");
    // A timestamp in the future reads as recent, which is also what `ls` does.
    let recent = SystemTime::now()
        .duration_since(time)
        .is_ok_and(|age| age.as_secs() < RECENT_SECS)
        || time > SystemTime::now();
    if recent {
        format!(
            "{month} {:2} {:02}:{:02}",
            tm.tm_mday, tm.tm_hour, tm.tm_min
        )
    } else {
        format!("{month} {:2}  {}", tm.tm_mday, tm.tm_year + 1900)
    }
}

/// SGR escape for a color, for the preview pane.
///
/// The pane renders raw ANSI and runs no fuzzy matching, so a directory preview
/// can be colored directly instead of going through an indicator.
fn sgr(color: Option<Color>, bold: bool) -> String {
    let code = match color {
        Some(Color::Blue) => 34,
        Some(Color::Cyan) => 36,
        Some(Color::Green) => 32,
        Some(Color::Magenta) => 35,
        Some(Color::Red) => 31,
        Some(Color::DarkGrey) => 90,
        _ => 39,
    };
    if bold {
        format!("\x1b[1;{code}m")
    } else {
        format!("\x1b[{code}m")
    }
}

// === preview ===

fn preview(dir: &Path, item: &str, style: Style) {
    let name = item.trim_end_matches('/');
    match name {
        "." => {
            println!("cd into {}", dir.display());
            return;
        }
        ".." => {
            print_listing(&dir.join(".."), style);
            return;
        }
        _ => {}
    }

    let path = dir.join(name);
    let Ok(meta) = path.metadata() else {
        println!("(unreadable)");
        return;
    };

    if meta.is_dir() {
        print_listing(&path, style);
    } else if meta.len() == 0 {
        println!("(empty file)");
    } else if is_image(name) && print_image(&path) {
        // rendered
    } else if is_text(&path) {
        print_text(&path);
    } else {
        println!("{}", describe_binary(&path, meta.len()));
    }
}

/// Render an image into the preview pane, reporting whether it managed to.
///
/// Only renderers that emit text and SGR colors are usable here. The pane parses
/// ANSI into its own cell buffer, so the kitty and iTerm2 graphics protocols
/// would come through as stripped noise rather than a picture; chafa's symbol
/// mode and viu's half-blocks both come through intact.
///
/// The output is captured rather than streamed so that a renderer which chokes
/// on the file leaves no half-drawn mess behind — the caller just falls through
/// to the one-line description instead.
fn print_image(path: &Path) -> bool {
    let (cols, rows) = term_size().unwrap_or((80, 24));
    // A preview only ever renders while the pane is open, and the pane is the
    // right half of the split, so half the terminal is a fair estimate.
    let width = (cols / 2).saturating_sub(2).clamp(20, 120);
    let height = rows.saturating_sub(2).clamp(10, 40);

    let rendered = match env::var("FF_NAV_IMAGE_CMD") {
        // A custom command gets the path appended and sizes itself.
        Ok(template) => Command::new("sh")
            .arg("-c")
            .arg(format!("{template} {}", sh_quote(&path.to_string_lossy())))
            .stdin(Stdio::null())
            .output(),
        Err(_) if which("chafa").is_some() => Command::new("chafa")
            .args(["--format=symbols", &format!("--size={width}x{height}")])
            .arg(path)
            .stdin(Stdio::null())
            .output(),
        // `-b` forces half-blocks: without it viu probes for kitty graphics
        // support, which the pane cannot render. `-s` takes the first frame of
        // an animation rather than looping until the preview times out.
        Err(_) if which("viu").is_some() => Command::new("viu")
            .args(["-b", "-s", "-w", &width.to_string()])
            .arg(path)
            .stdin(Stdio::null())
            .output(),
        Err(_) => return false,
    };

    match rendered {
        Ok(output) if output.status.success() && !output.stdout.is_empty() => {
            io::stdout().write_all(&output.stdout).is_ok()
        }
        _ => false,
    }
}

/// The controlling terminal's size.
///
/// A preview runs as a child with its stdio redirected, so the size cannot come
/// from an inherited descriptor — it has to be asked of `/dev/tty` directly.
fn term_size() -> Option<(u16, u16)> {
    let tty = fs::File::open("/dev/tty").ok()?;
    let mut size: libc::winsize = unsafe { mem::zeroed() };
    // SAFETY: `TIOCGWINSZ` writes one `winsize` through the pointer. `size` is
    // live across the call and `tty` is an open descriptor for its duration.
    if unsafe { libc::ioctl(tty.as_raw_fd(), libc::TIOCGWINSZ, &raw mut size) } != 0 {
        return None;
    }
    (size.ws_col > 0 && size.ws_row > 0).then_some((size.ws_col, size.ws_row))
}

/// Show a directory the way the list itself looks: same icons, same colors.
fn print_listing(dir: &Path, style: Style) {
    for entry in list_dir(dir).into_iter().skip(2) {
        let (color, bold) = color_for(&entry);
        let glyph = if style.icons {
            format!("{} ", icon_for(&entry))
        } else {
            String::new()
        };
        println!("{}{glyph}{}\x1b[0m", sgr(color, bold), entry.name);
    }
}

/// Show a text file, preferring `bat` for syntax highlighting when it is on
/// `PATH` and falling back to a plain read.
fn print_text(path: &Path) {
    let bat = Command::new("bat")
        .args([
            "--color=always",
            "--style=numbers",
            &format!("--line-range=:{PREVIEW_LINES}"),
        ])
        .arg(path)
        .stdin(Stdio::null())
        .status();
    if matches!(bat, Ok(status) if status.success()) {
        return;
    }

    if let Ok(contents) = fs::read(path) {
        let text = String::from_utf8_lossy(&contents);
        let stdout = io::stdout();
        let mut out = stdout.lock();
        for (n, line) in text.lines().take(PREVIEW_LINES).enumerate() {
            let _ = writeln!(out, "{:>4} {line}", n + 1);
        }
    }
}

/// Classify by content, the way `file(1)` does for the text/binary split.
///
/// A NUL byte settles it, but that alone is too weak — a few hundred random
/// bytes contain no NUL about a fifth of the time. So the block also has to
/// decode as UTF-8 and be mostly free of control characters.
fn is_text(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; SNIFF_BYTES];
    let Ok(read) = file.read(&mut buf) else {
        return false;
    };
    let block = &buf[..read];

    if block.contains(&0) {
        return false;
    }

    // A multi-byte character may straddle the end of the block, so only the
    // prefix before the last few bytes has to decode cleanly.
    if let Err(err) = std::str::from_utf8(block)
        && err.valid_up_to() + 4 < block.len()
    {
        return false;
    }

    // Tab, newline and carriage return are the only control codes text uses.
    let control = block
        .iter()
        .filter(|&&b| b < 0x09 || (0x0d < b && b < 0x20) || b == 0x7f)
        .count();
    control * 20 <= block.len()
}

fn describe_binary(path: &Path, len: u64) -> String {
    let kind = match path.extension().and_then(OsStr::to_str) {
        Some(ext) => format!("{} file", ext.to_lowercase()),
        None => "binary".to_string(),
    };
    format!("{kind}, {}", human_size(len))
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes}{}", UNITS[0])
    } else {
        format!("{size:.1}{}", UNITS[unit])
    }
}

// === acting on a selection ===

/// Report "cd here" back to whoever launched us.
fn report_cd(dir: &Path) -> Result<()> {
    if let Ok(path) = env::var("FF_NAV_CD_FILE") {
        fs::write(path, format!("{}\n", dir.display()))?;
    } else if env::var_os("TMUX").is_some() {
        // In a display-popup there is no popup "pane", so an untargeted
        // send-keys lands on the pane we were launched from.
        let _ = Command::new("tmux")
            .arg("send-keys")
            .arg("-l")
            .arg(format!("cd {}", sh_quote(&dir.to_string_lossy())))
            .status();
        let _ = Command::new("tmux").args(["send-keys", "Enter"]).status();
    } else {
        println!("{}", dir.display());
    }
    Ok(())
}

fn open_entry(path: &Path) -> Result<()> {
    let meta = path.metadata()?;
    if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        print!("{name} is executable — [e]xecute / [o]pen in editor / [c]ancel? ");
        io::stdout().flush()?;
        let key = read_key().unwrap_or('c');
        println!("{key}"); // raw mode does not echo, so show the choice
        match key {
            'e' | 'E' => {
                let status = Command::new(path)
                    .current_dir(path.parent().unwrap_or(Path::new(".")))
                    .status();
                if let Err(err) = status {
                    eprintln!("ff-nav: {err}");
                }
                print!("\n[ff-nav] exited — press any key…");
                io::stdout().flush()?;
                let _ = read_key();
                println!();
                return Ok(());
            }
            'o' | 'O' => return edit(path),
            _ => return Ok(()),
        }
    }

    if is_text(path) || meta.len() == 0 {
        return edit(path);
    }
    sys_open(path)
}

/// Decide which editor to launch: the first variable in [`EDITOR_VARS`] that is
/// set to something non-empty, else the first of [`EDITOR_FALLBACKS`] that is
/// actually installed.
///
/// `var` and `on_path` are injected rather than read directly so this is unit
/// testable: overriding `PATH` for a test would mean `env::set_var`, which is
/// `unsafe` in edition 2024.
///
/// An empty variable counts as unset. `EDITOR=` is a common shell accident, and
/// trying to exec "" only produces a confusing error.
fn pick_editor(
    var: impl Fn(&str) -> Option<String>,
    on_path: impl Fn(&str) -> bool,
) -> Option<String> {
    EDITOR_VARS
        .iter()
        .find_map(|name| var(name).filter(|value| !value.trim().is_empty()))
        .or_else(|| {
            EDITOR_FALLBACKS
                .iter()
                .find(|editor| on_path(editor))
                .map(|editor| (*editor).to_string())
        })
}

/// Replace this process with the editor, so it owns the terminal outright.
fn edit(path: &Path) -> Result<()> {
    let Some(editor) = pick_editor(|name| env::var(name).ok(), |cmd| which(cmd).is_some()) else {
        return Err(format!(
            "no editor found: set ${}, or install one of {}",
            EDITOR_VARS.join(", $"),
            EDITOR_FALLBACKS.join(", ")
        )
        .into());
    };
    Err(Command::new(editor).arg(path).exec().into())
}

/// Hand the file to the desktop.
///
/// The opener is not waited on, so a tmux popup can close without hanging
/// around for a GUI app to quit. But a desktop with no handler for the file
/// fails *immediately*, and throwing that away was indistinguishable from
/// nothing happening at all — so give it a moment, and if it has already given
/// up, say why and offer the editor.
fn sys_open(path: &Path) -> Result<()> {
    let opener = match env::var("FF_NAV_OPENER") {
        Ok(opener) => Some(opener),
        Err(_) => {
            if which("xdg-open").is_some() {
                Some("xdg-open".to_string())
            } else if Path::new("/usr/bin/open").exists() {
                Some("/usr/bin/open".to_string())
            } else {
                None
            }
        }
    };

    let Some(opener) = opener else {
        return edit(path);
    };

    let mut child = Command::new(&opener)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;

    let deadline = Instant::now() + OPENER_GRACE;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            // Still going at the deadline: it took the file. Leave it running.
            Ok(None) if Instant::now() >= deadline => return Ok(()),
            Ok(None) => thread::sleep(OPENER_POLL),
            Err(err) => {
                eprintln!("ff-nav: {opener}: {err}");
                return Ok(());
            }
        }
    };
    if status.success() {
        return Ok(());
    }

    // Openers are chatty on failure and most of it is noise; the last line is
    // usually the one that says what went wrong.
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    offer_editor(
        path,
        &opener,
        stderr.lines().next_back().unwrap_or("").trim(),
    )
}

/// Nothing on the system knows what to do with this file. Say so, then offer
/// the editor — the same choice the executable prompt gives, and a better last
/// resort than exiting silently.
fn offer_editor(path: &Path, opener: &str, reason: &str) -> Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if reason.is_empty() {
        println!("{opener} could not open {name}");
    } else {
        println!("{opener} could not open {name}: {reason}");
    }
    print!("[o]pen in editor / [c]ancel? ");
    io::stdout().flush()?;
    let key = read_key().unwrap_or('c');
    println!("{key}"); // raw mode does not echo, so show the choice
    match key {
        'o' | 'O' => edit(path),
        _ => Ok(()),
    }
}

fn which(program: &str) -> Option<PathBuf> {
    env::var_os("PATH").and_then(|paths| {
        env::split_paths(&paths)
            .map(|dir| dir.join(program))
            .find(|candidate| is_executable(candidate))
    })
}

/// Whether `path` is a file this process could actually run.
///
/// The execute bit matters, not just existence: a non-executable `vi` earlier
/// on `PATH` would otherwise shadow a working `nano`, and the editor cascade
/// would settle on something it cannot launch.
fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Read a single keypress from the controlling terminal.
///
/// Raw mode is required: a plain read of `/dev/tty` is line-buffered, so it
/// would sit there waiting for Enter instead of taking one key.
fn read_key() -> Option<char> {
    use crossterm::{
        event::{Event, KeyCode, read},
        terminal::{disable_raw_mode, enable_raw_mode},
    };

    enable_raw_mode().ok()?;
    let key = loop {
        match read() {
            Ok(Event::Key(event)) => match event.code {
                KeyCode::Char(c) => break Some(c),
                KeyCode::Esc | KeyCode::Enter => break None,
                _ => continue,
            },
            Ok(_) => continue,
            Err(_) => break None,
        }
    };
    let _ = disable_raw_mode();
    key
}

/// Single-quote a string for `sh`, since preview commands and `tmux send-keys`
/// both go through a shell.
fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Style = Style {
        icons: true,
        stat: true,
    };

    fn file(name: &str) -> Entry {
        Entry {
            name: name.to_string(),
            kind: Kind::File,
            size: 1024,
            mtime: None,
        }
    }

    fn of(name: &str, kind: Kind) -> Entry {
        Entry {
            name: name.to_string(),
            kind,
            size: 0,
            mtime: None,
        }
    }

    #[test]
    fn configuring_a_directory_leaves_the_view_state_alone() {
        // The bug: every directory used to build a fresh config, so Ctrl+F and
        // Ctrl+P were forgotten the moment you moved.
        let mut config = TuiConfig::with_height(0);
        config.fullscreen = true;
        config.preview_auto = true;

        let entries = vec![of("..", Kind::Parent), of(".", Kind::Here), file("a.txt")];
        configure_for(
            &mut config,
            Path::new("/tmp/one"),
            &entries,
            Path::new("/bin/ff-nav"),
            ALL,
        );

        assert!(config.fullscreen);
        assert!(config.preview_auto);
        assert_eq!(config.height, Some(3 + CHROME_ROWS));
        assert!(
            config.preview_rules[0]
                .cmd
                .ends_with("--preview '/tmp/one'")
        );

        // ...and again for the next directory, with a different listing.
        let entries = vec![of("..", Kind::Parent), of(".", Kind::Here)];
        configure_for(
            &mut config,
            Path::new("/tmp/two"),
            &entries,
            Path::new("/bin/ff-nav"),
            ALL,
        );

        assert!(config.fullscreen);
        assert!(config.preview_auto);
        assert_eq!(config.height, Some(2 + CHROME_ROWS));
        assert_eq!(config.preview_rules.len(), 1);
        assert!(
            config.preview_rules[0]
                .cmd
                .ends_with("--preview '/tmp/two'")
        );
    }

    #[test]
    fn carries_the_icon_flag_into_the_preview_child() {
        let mut config = TuiConfig::with_height(0);
        let entries = vec![of("..", Kind::Parent)];
        let plain = Style {
            icons: false,
            stat: true,
        };
        configure_for(
            &mut config,
            Path::new("/tmp"),
            &entries,
            Path::new("/bin/ff-nav"),
            plain,
        );
        // The child draws its own listing, so it has to agree about icons.
        assert!(config.preview_rules[0].cmd.contains("--no-icons"));
        // ...and `--preview` stays last, so the item `ff` appends is positional.
        assert!(config.preview_rules[0].cmd.ends_with("--preview '/tmp'"));
    }

    #[test]
    fn colors_entries_by_type() {
        assert_eq!(color_for(&of("src/", Kind::Dir)), (Some(Color::Blue), true));
        assert_eq!(
            color_for(&of("link", Kind::Symlink)),
            (Some(Color::Cyan), false)
        );
        // A symlink to a directory keeps the marker, so it reads as bold.
        assert_eq!(
            color_for(&of("link/", Kind::Symlink)),
            (Some(Color::Cyan), true)
        );
        assert_eq!(
            color_for(&of("run.sh", Kind::Exec)),
            (Some(Color::Green), true)
        );
        assert_eq!(color_for(&of("..", Kind::Parent)).0, Some(Color::DarkGrey));
        assert_eq!(color_for(&file("logo.PNG")).0, Some(Color::Magenta));
        assert_eq!(color_for(&file("src.tar.gz")).0, Some(Color::Red));
        // The common case stays the terminal's own foreground.
        assert_eq!(color_for(&file("notes.md")), (None, false));
    }

    #[test]
    fn picks_icons_by_kind_then_name_then_extension() {
        assert_eq!(icon_for(&of("src/", Kind::Dir)), '\u{f07b}');
        assert_eq!(icon_for(&of("..", Kind::Parent)), '\u{f062}');
        assert_eq!(icon_for(&file("main.rs")), '\u{e7a8}');
        assert_eq!(icon_for(&file(".gitignore")), '\u{f1d3}');
        assert_eq!(icon_for(&file("Cargo.toml")), '\u{f013}');
        assert_eq!(icon_for(&file("flake.nix")), '\u{f013}');
        assert_eq!(icon_for(&file("Cargo.lock")), '\u{f023}');
        assert_eq!(icon_for(&file("logo.png")), '\u{f03e}');
        // Unknown extensions still get a glyph rather than a blank.
        assert_eq!(icon_for(&file("thing.qqq")), '\u{f15b}');
    }

    #[test]
    fn the_starting_view_only_seeds_the_config() {
        // `view` sets where the session begins; everything after that is the
        // config's own live state, which `configure_for` must not disturb.
        let view = View {
            fullscreen: true,
            preview: true,
        };
        let mut config = TuiConfig::with_height(0);
        config.fullscreen = view.fullscreen;
        config.preview_auto = view.preview;

        configure_for(
            &mut config,
            Path::new("/tmp"),
            &[of("..", Kind::Parent)],
            Path::new("/bin/ff-nav"),
            ALL,
        );
        assert!(config.fullscreen);
        assert!(config.preview_auto);

        // The default is still inline with the pane hidden.
        let plain = View::default();
        assert!(!plain.fullscreen);
        assert!(!plain.preview);
    }

    #[test]
    fn recognises_images_by_extension() {
        assert!(is_image("logo.png"));
        assert!(is_image("PHOTO.JPG"));
        assert!(is_image("sprite.sheet.webp"));
        assert!(!is_image("notes.md"));
        // Video and audio are media for coloring, but nothing renders them.
        assert!(!is_image("clip.mp4"));
        assert!(!is_image("noextension"));
    }

    #[test]
    fn stat_column_is_a_fixed_width() {
        // Every row has to be the same width or the right edges will not align.
        let mut entry = file("a.txt");
        entry.mtime = Some(UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));
        let stat = stat_for(&entry);
        assert_eq!(stat.chars().count(), 21, "{stat:?}");
        assert!(stat.starts_with("   1.0K  "), "{stat:?}");

        // Even the widest size `human_size` produces still fits its field.
        let mut big = file("big.bin");
        big.size = 1_047_962; // 1023.4K -- one unit short of rolling over to M
        assert_eq!(stat_for(&big).chars().count(), 21);
        assert!(
            stat_for(&big).starts_with("1023.4K  "),
            "{:?}",
            stat_for(&big)
        );

        // Directories report `-`, since their byte count means nothing.
        let dir = of("src/", Kind::Dir);
        assert_eq!(stat_for(&dir).chars().count(), 21);
        assert!(stat_for(&dir).starts_with("      -"));

        // The synthetic rows get no column at all.
        assert_eq!(stat_for(&of("..", Kind::Parent)), "");
        assert_eq!(stat_for(&of(".", Kind::Here)), "");
    }

    #[test]
    fn formats_timestamps_in_twelve_columns() {
        // Local time, so assert the shape rather than an exact string.
        let recent = SystemTime::now();
        assert_eq!(format_mtime(recent).chars().count(), 12);
        let old = UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        let formatted = format_mtime(old);
        assert_eq!(formatted.chars().count(), 12);
        assert!(formatted.ends_with("2001"), "{formatted:?}");
    }

    #[test]
    fn decoration_keeps_the_slot_two_columns_wide() {
        let entry = file("notes.md");
        let ItemIndicator::Decorated {
            glyph, trailing, ..
        } = decorate(&entry, ALL)
        else {
            panic!("expected a decorated row");
        };
        assert_eq!(glyph.chars().count(), 1);
        assert_eq!(trailing.chars().count(), 21);

        // With both toggles off the row is bare again, but still aligned: the
        // glyph becomes a space and the trailing column disappears.
        let bare = Style {
            icons: false,
            stat: false,
        };
        let ItemIndicator::Decorated {
            glyph, trailing, ..
        } = decorate(&entry, bare)
        else {
            panic!("expected a decorated row");
        };
        assert_eq!(glyph, " ");
        assert_eq!(trailing, "");
    }

    #[test]
    fn quotes_awkward_paths_for_sh() {
        assert_eq!(sh_quote("/tmp/a b"), "'/tmp/a b'");
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
    }

    #[test]
    fn lists_parent_and_self_first() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("a.txt"), "hi").unwrap();

        let items: Vec<String> = list_dir(dir.path()).into_iter().map(|e| e.name).collect();
        assert_eq!(items[0], "..");
        assert_eq!(items[1], ".");
        // Directories sort ahead of files and carry a trailing slash.
        assert_eq!(items[2], "sub/");
        assert_eq!(items[3], "a.txt");
    }

    #[test]
    fn listing_carries_kind_and_size() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("a.txt"), "hello").unwrap();
        let script = dir.path().join("run.sh");
        fs::write(&script, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let items = list_dir(dir.path());
        let by_name = |n: &str| items.iter().find(|e| e.name == n).unwrap();

        assert_eq!(by_name("..").kind, Kind::Parent);
        assert_eq!(by_name(".").kind, Kind::Here);
        assert_eq!(by_name("sub/").kind, Kind::Dir);
        assert_eq!(by_name("a.txt").kind, Kind::File);
        assert_eq!(by_name("a.txt").size, 5);
        assert!(by_name("a.txt").mtime.is_some());
        assert_eq!(by_name("run.sh").kind, Kind::Exec);
    }

    #[test]
    fn detects_text_and_binary() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("t.txt");
        let binary = dir.path().join("b.bin");
        fs::write(&text, "plain text\n\twith a tab\r\n").unwrap();
        fs::write(&binary, [0x7f, 0x45, 0x4c, 0x46, 0x00, 0x01]).unwrap();

        assert!(is_text(&text));
        assert!(!is_text(&binary));
    }

    #[test]
    fn treats_nul_free_high_entropy_data_as_binary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blob.bin");
        // No NUL anywhere, so the old NUL-only check called this text.
        let blob: Vec<u8> = (0..400u32).map(|i| 1 + (i % 7) as u8).collect();
        assert!(!blob.contains(&0));
        fs::write(&path, &blob).unwrap();

        assert!(!is_text(&path));
    }

    #[test]
    fn accepts_utf8_split_across_the_sniff_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.txt");
        // Fill past the sniff window so the final character is truncated.
        let text = "é".repeat(SNIFF_BYTES);
        fs::write(&path, &text).unwrap();

        assert!(is_text(&path));
    }

    #[test]
    fn formats_human_sizes() {
        assert_eq!(human_size(512), "512B");
        assert_eq!(human_size(2048), "2.0K");
        assert_eq!(human_size(5 * 1024 * 1024), "5.0M");
    }

    /// Nothing set, nothing installed.
    fn no_env(_: &str) -> Option<String> {
        None
    }
    fn nothing_installed(_: &str) -> bool {
        false
    }

    #[test]
    fn editor_vars_win_in_precedence_order() {
        let all_set = |name: &str| Some(format!("{}-editor", name.to_lowercase()));
        assert_eq!(
            pick_editor(all_set, nothing_installed).as_deref(),
            Some("ff_nav_editor-editor")
        );

        let visual_and_editor = |name: &str| match name {
            "VISUAL" | "EDITOR" => Some(name.to_lowercase()),
            _ => None,
        };
        assert_eq!(
            pick_editor(visual_and_editor, nothing_installed).as_deref(),
            Some("visual")
        );

        let editor_only = |name: &str| (name == "EDITOR").then(|| "editor".to_string());
        assert_eq!(
            pick_editor(editor_only, nothing_installed).as_deref(),
            Some("editor")
        );
    }

    #[test]
    fn empty_editor_vars_count_as_unset() {
        // `EDITOR=` is a common shell accident; exec'ing "" only confuses.
        let blank = |name: &str| match name {
            "FF_NAV_EDITOR" => Some(String::new()),
            "VISUAL" => Some("   ".to_string()),
            _ => None,
        };
        assert_eq!(
            pick_editor(blank, |cmd| cmd == "vim").as_deref(),
            Some("vim")
        );
    }

    #[test]
    fn falls_back_to_the_first_installed_editor() {
        // nvim beats vim beats vi beats nano, whichever subset is present.
        assert_eq!(
            pick_editor(no_env, |cmd| matches!(cmd, "vim" | "vi" | "nano")).as_deref(),
            Some("vim")
        );
        assert_eq!(
            pick_editor(no_env, |cmd| cmd == "nano").as_deref(),
            Some("nano")
        );
        assert_eq!(
            pick_editor(no_env, |_| true).as_deref(),
            Some(EDITOR_FALLBACKS[0])
        );
    }

    #[test]
    fn no_editor_at_all_is_reported_rather_than_guessed() {
        assert_eq!(pick_editor(no_env, nothing_installed), None);
    }

    #[test]
    fn which_only_accepts_files_with_the_execute_bit() {
        // `which` itself reads $PATH, which a test must not mutate (edition
        // 2024 makes `set_var` unsafe), so exercise the predicate it filters on.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("not-really-an-editor");
        fs::write(&path, "#!/bin/sh\n").unwrap();

        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!is_executable(&path));

        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(is_executable(&path));

        // A directory named like the program is not a candidate either.
        assert!(!is_executable(dir.path()));
    }
}
