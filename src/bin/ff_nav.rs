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
/// How long one preview candidate gets before it counts as a miss.
///
/// The library kills a preview child after `ff::PREVIEW_TIMEOUT` — five
/// seconds — so this is a share of that, not a budget of its own: three misses
/// still leave room for the one that works. Everything in the tables below was
/// measured well inside it, so hitting this means the tool is wedged, not slow.
const TOOL_DEADLINE: Duration = Duration::from_millis(1500);
/// How often to check on a preview candidate while waiting out `TOOL_DEADLINE`.
const TOOL_POLL: Duration = Duration::from_millis(10);
/// How much of a binary to hex-dump when nothing better is installed.
const HEX_BYTES: usize = 2048;

const USAGE: &str = "\
ff-nav — fuzzy file navigator

Usage:
  ff-nav [OPTIONS] [DIR]

Options:
      --[no-]icons           Nerd Font glyphs per entry type (default: on)
      --[no-]stat            Right-aligned size and modified time (default: on)
      --[no-]fullscreen      Start in fullscreen (default: off, Ctrl+F toggles)
      --[no-]preview-auto    Open the preview pane (default: off, Ctrl+P toggles)
      --tools                Show which preview tools are installed, and which
                             one each file type would use
  -h, --help                 Show this message
  -V, --version              Show version information

Environment:
  FF_NAV_ICONS=0             Same as --no-icons
  FF_NAV_STAT=0              Same as --no-stat
  FF_NAV_FULLSCREEN=1        Same as --fullscreen
  FF_NAV_PREVIEW=1           Same as --preview-auto
  FF_NAV_CONFIG              Preview command overrides, per extension
                             (default: ~/.config/ff-nav/preview.toml)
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
            "--tools" => {
                print_tools();
                return Ok(());
            }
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
    // The decoration travels beside the name rather than inside it, so the
    // fuzzy query never sees an icon or a date.
    let items = entries
        .iter()
        .map(|entry| TuiCommand::AddItemWithIndicator(entry.name.clone(), decorate(entry, style)))
        .collect();
    feed_entries(items, sender);

    configure_for(config, dir, entries, self_exe, style);

    let selected = run_tui_with_indicators_resumable(receiver, false, config).await?;
    Ok(selected.into_iter().next().map(|(_, item)| item))
}

/// Feed the listing into the command channel from its own thread.
///
/// The channel holds 1000 commands and nothing drains it until the TUI runs,
/// so on this single-threaded runtime a pre-TUI `send().await` parks forever
/// in a directory with more entries than that. `blocking_send` from a plain
/// thread parks the thread instead, and it wakes as the TUI drains. Dropping
/// the sender at the end still closes the channel, which is what tells the
/// TUI to size itself.
fn feed_entries(items: Vec<TuiCommand>, sender: tokio::sync::mpsc::Sender<TuiCommand>) {
    thread::spawn(move || {
        for item in items {
            if sender.blocking_send(item).is_err() {
                break; // the TUI was dismissed before the listing finished
            }
        }
    });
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
            // `file_type` comes straight from the directory entry on most
            // filesystems, so it costs no extra syscall.
            let file_type = entry.file_type().ok();
            let is_symlink = file_type.is_some_and(|t| t.is_symlink());
            // One stat per entry: the non-following `entry.metadata()`
            // describes everything but symlinks, which are the one case that
            // needs the following stat so a linked directory still navigates
            // (and sizes) like what it points at.
            let meta = if is_symlink {
                entry.path().metadata().ok()
            } else {
                entry.metadata().ok()
            };
            let is_dir = file_type
                .map(|t| t.is_dir() || (is_symlink && meta.as_ref().is_some_and(|m| m.is_dir())))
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

    // Natural, case-insensitive order unless the old byte order is asked for.
    if matches!(env::var("FF_NAV_SORT").as_deref(), Ok("bytes")) {
        dirs.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        files.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    } else {
        dirs.sort_unstable_by(|a, b| natural_cmp(&a.name, &b.name));
        files.sort_unstable_by(|a, b| natural_cmp(&a.name, &b.name));
    }

    let mut items = Vec::with_capacity(dirs.len() + files.len() + 2);
    items.push(synthetic("..", Kind::Parent));
    items.push(synthetic(".", Kind::Here));
    items.append(&mut dirs);
    items.append(&mut files);
    items
}

/// Natural, case-insensitive ordering: `file2` before `file10`, `Zebra` after
/// `apple`. Digit runs compare as numbers (leading zeros stripped), everything
/// else as lowercased bytes. Full ties fall back to plain byte order so the
/// result is total and stable across runs. `FF_NAV_SORT=bytes` restores the
/// old byte order wholesale.
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    fn trim_zeros(run: &[u8]) -> &[u8] {
        let first = run.iter().position(|&b| b != b'0').unwrap_or(run.len());
        &run[first..]
    }

    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < ab.len() && j < bb.len() {
        let (x, y) = (ab[i], bb[j]);
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let si = i;
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
            let (ra, rb) = (trim_zeros(&ab[si..i]), trim_zeros(&bb[sj..j]));
            // More digits = bigger number; same digits = lexicographic.
            let ord = ra.len().cmp(&rb.len()).then_with(|| ra.cmp(rb));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let (lx, ly) = (x.to_ascii_lowercase(), y.to_ascii_lowercase());
            if lx != ly {
                return lx.cmp(&ly);
            }
            i += 1;
            j += 1;
        }
    }
    (ab.len() - i).cmp(&(bb.len() - j)).then_with(|| a.cmp(b))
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
            Category::Document => (Some(Color::Yellow), false),
            Category::Other => (None, false),
        },
    }
}

/// The colored groups. Everything else keeps the terminal's default foreground,
/// which is deliberately the common case: most entries should not shout.
enum Category {
    Media,
    Archive,
    Document,
    Other,
}

fn category(name: &str) -> Category {
    if is_image(name) {
        return Category::Media;
    }
    match extension(name).as_deref() {
        Some(
            "mp3" | "flac" | "wav" | "ogg" | "m4a" | "m4b" | "opus" | "mp4" | "mkv" | "webm"
            | "mov" | "avi",
        ) => Category::Media,
        Some("zip" | "tar" | "gz" | "bz2" | "xz" | "zst" | "7z" | "rar" | "tgz") => {
            Category::Archive
        }
        // The formats that are documents rather than text: something else has
        // to render them, which is worth seeing before you press Enter.
        Some(
            "pdf" | "docx" | "doc" | "rtf" | "xlsx" | "xlsm" | "xls" | "pptx" | "ppt" | "odt"
            | "ods" | "odp" | "epub" | "mobi",
        ) => Category::Document,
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
                Some("rs") => '\u{e7a8}',                                            // rust
                Some("md" | "rst" | "adoc" | "txt") => '\u{f0f6}',                   // file-text
                Some("pdf") => '\u{f1c1}',                                           // file-pdf
                Some("docx" | "doc" | "rtf" | "odt") => '\u{f1c2}',                  // file-word
                Some("xlsx" | "xlsm" | "xls" | "ods" | "csv" | "tsv") => '\u{f1c3}', // file-excel
                Some("pptx" | "ppt" | "odp") => '\u{f1c4}', // file-powerpoint
                Some("epub" | "mobi") => '\u{f02d}',        // book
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
        Some(Color::Yellow) => 33,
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
        return;
    }
    if meta.len() == 0 {
        println!("(empty file)");
        return;
    }

    let config = Config::load();
    if let Some(error) = &config.error {
        // Loud, but only once and only at the top: the preview below still
        // happens, from the built-in cascades.
        println!("{}ff-nav: {error}\x1b[0m", sgr(Some(Color::Red), false));
    }
    let ext = extension(name).unwrap_or_default();
    // Extension first, content second. Sniffing is what settles the files that
    // have no extension or a meaningless one, which is most source trees.
    let kind = content_for(&ext).unwrap_or(if is_text(&path) {
        Content::Text
    } else {
        Content::Binary
    });
    render(kind, &ext, &path, meta.len(), &config);
}

/// Walk the cascade for a file: first candidate that is installed and produces
/// something wins, and if none does, the built-in fallback has the last word.
fn render(kind: Content, ext: &str, path: &Path, len: u64, config: &Config) {
    for candidate in plan_for(kind, ext, path, config) {
        if !candidate.available {
            continue;
        }
        let Some(bytes) = try_cmd(&candidate.cmd) else {
            continue;
        };
        // A scanned PDF has no text layer, so every extractor "succeeds" and
        // hands back whitespace. Counting that as a miss is what lets the
        // page-one render further down the plan have its turn.
        if kind == Content::Pdf && bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let _ = io::stdout().write_all(&bytes);
        return;
    }
    fallback(kind, ext, path, len);
}

/// What to show when nothing is installed, or nothing installed worked.
///
/// Every arm here needs no tools at all beyond `unzip`, which is the point:
/// the formats people actually exchange should say *something* on a machine
/// with no converters on it.
fn fallback(kind: Content, ext: &str, path: &Path, len: u64) {
    match kind {
        Content::Text | Content::Markdown | Content::Json | Content::Table => print_lines(path),
        Content::Word | Content::Sheet | Content::Slides | Content::OpenDoc => {
            if !print_zipped_doc(path, ext) {
                println!("{}", describe_binary(path, len));
            }
        }
        Content::Binary => match hex_dump(path) {
            Some(dump) => print!("{dump}"),
            None => println!("{}", describe_binary(path, len)),
        },
        // An SVG is an image by extension and a text file by content, so a
        // machine with no renderer should still see the markup rather than
        // just its size.
        Content::Image if is_text(path) => print_lines(path),
        _ => println!("{}", describe_binary(path, len)),
    }
}

/// Pull the text out of a zipped document, reporting whether there was any.
///
/// Spreadsheets get their sheet names first and then the shared string table,
/// which is where a workbook keeps every string its cells use. That is not a
/// grid and is not pretending to be one — reconstructing rows would mean
/// joining two parts by index, which is a converter's job, not a preview's.
fn print_zipped_doc(path: &Path, ext: &str) -> bool {
    let mut printed = false;

    if matches!(ext, "xlsx" | "xlsm")
        && let Some(workbook) = zip_member(path, "xl/workbook.xml")
    {
        let names = sheet_names(&String::from_utf8_lossy(&workbook));
        if !names.is_empty() {
            println!(
                "{}sheets: {}\x1b[0m",
                sgr(Some(Color::Blue), true),
                names.join(", ")
            );
            printed = true;
        }
    }

    for member in doc_members(ext) {
        let Some(part) = zip_member(path, member) else {
            continue; // a three-slide deck with two slides, say
        };
        let text = strip_xml(&String::from_utf8_lossy(&part));
        let mut lines = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .peekable();
        if lines.peek().is_none() {
            continue;
        }
        for line in lines.take(PREVIEW_LINES) {
            println!("{}", line.trim_end());
        }
        printed = true;
    }
    printed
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

/// Numbered plain text: the last rung of every text cascade, and the only one
/// that needs nothing installed.
///
/// Reads at most the pane's worth of lines (bounded at 1 MiB besides), never
/// the whole file — this is also the fallback for multi-gigabyte logs.
fn print_lines(path: &Path) {
    use io::BufRead;

    let Ok(file) = fs::File::open(path) else {
        return;
    };
    let mut reader = io::BufReader::new(file).take(1024 * 1024);
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut line = Vec::new();
    for n in 1..=PREVIEW_LINES {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&line);
                let _ = writeln!(out, "{n:>4} {}", text.trim_end_matches(['\n', '\r']));
            }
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

// === preview tools ===

/// One preview strategy: a shell template and the programs it needs.
///
/// Every candidate runs through `sh -c`, which is how a custom
/// `FF_NAV_IMAGE_CMD` has always run, so a pipeline is just another template.
/// One `sh` per preview costs nothing next to the converter it launches.
#[derive(Clone, Copy)]
struct Tool {
    /// Programs that must *all* be on `PATH`, so a pipeline can require both
    /// halves. The first is the name `--tools` reports.
    bins: &'static [&'static str],
    /// Template. `{}` is the sh-quoted path, `{cols}` and `{rows}` the preview
    /// pane's estimated size, `{lines}` the line cap. A template with no `{}`
    /// gets the path appended, which is what `FF_NAV_IMAGE_CMD` does.
    cmd: &'static str,
}

/// Which cascade a file goes to.
///
/// Separate from [`Category`], which only decides a row's color: a `.csv` is
/// `Category::Other` because a spreadsheet-colored listing would be noise, but
/// it previews as an aligned table.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Content {
    Text,
    Markdown,
    Json,
    Table,
    Pdf,
    Word,
    Sheet,
    Slides,
    OpenDoc,
    Book,
    Archive,
    Media,
    Sqlite,
    Image,
    Binary,
}

/// Syntax highlighting for text, and the first rung of several cascades: a
/// document converter emits plain text, but `bat` is what makes code readable.
const BAT: Tool = Tool {
    bins: &["bat"],
    cmd: "bat --color=always --style=numbers --line-range=:{lines} {}",
};

const TEXT_TOOLS: &[Tool] = &[BAT];
const MARKDOWN_TOOLS: &[Tool] = &[
    Tool {
        bins: &["glow"],
        cmd: "glow -s auto -w {cols} {}",
    },
    Tool {
        bins: &["mdcat"],
        cmd: "mdcat --columns {cols} {}",
    },
    BAT,
];
const JSON_TOOLS: &[Tool] = &[
    BAT,
    Tool {
        bins: &["jq"],
        cmd: "jq -C . {}",
    },
];
/// `column` is in util-linux, so the middle rung is on essentially every Linux
/// box; `head` caps it because `column` buffers the whole input to work out
/// its widths.
const TABLE_TOOLS: &[Tool] = &[
    Tool {
        bins: &["csvlook"],
        cmd: "csvlook --max-rows {lines} {}",
    },
    Tool {
        bins: &["column", "head"],
        cmd: "head -n {lines} {} | column -t -s,",
    },
    BAT,
];
/// Page-limited on purpose: a book-length PDF costs the same as a one-pager
/// this way, and the pane only ever shows the first screenful anyway.
const PDF_TOOLS: &[Tool] = &[
    Tool {
        bins: &["pdftotext"],
        cmd: "pdftotext -l 5 -layout -nopgbrk {} -",
    },
    Tool {
        bins: &["mutool"],
        cmd: "mutool draw -F txt -o - {} 1-5",
    },
];
/// Last resort for a PDF with no text layer — a scan. Rendering page one is the
/// only thing that shows anything at all there.
///
/// `pdftoppm` writes PNG to stdout only when given *no* output prefix: passing
/// `-` quietly creates a file called `-.png` instead. The renderers mirror
/// [`IMAGE_TOOLS`], for the same reason — the pane parses text and SGR, so a
/// graphics protocol would arrive as noise.
const PDF_IMAGE_TOOLS: &[Tool] = &[
    Tool {
        bins: &["pdftoppm", "chafa"],
        cmd: "pdftoppm -png -r 50 -singlefile -f 1 -l 1 {} | chafa --format=symbols --size={cols}x{rows} -",
    },
    Tool {
        bins: &["pdftoppm", "viu"],
        cmd: "pdftoppm -png -r 50 -singlefile -f 1 -l 1 {} | viu -b -s -w {cols} -",
    },
];
const WORD_TOOLS: &[Tool] = &[
    Tool {
        bins: &["pandoc"],
        cmd: "pandoc -t plain {}",
    },
    Tool {
        bins: &["docx2txt"],
        cmd: "docx2txt {} -",
    },
];
/// The pre-XML Office formats are not zip containers, so the built-in
/// extractor cannot reach them: `catdoc` and its siblings are all there is.
const DOC_TOOLS: &[Tool] = &[Tool {
    bins: &["catdoc"],
    cmd: "catdoc {}",
}];
const RTF_TOOLS: &[Tool] = &[
    Tool {
        bins: &["unrtf"],
        cmd: "unrtf --text {}",
    },
    Tool {
        bins: &["pandoc"],
        cmd: "pandoc -t plain {}",
    },
];
const SHEET_TOOLS: &[Tool] = &[
    Tool {
        bins: &["xlsx2csv"],
        cmd: "xlsx2csv {}",
    },
    Tool {
        bins: &["ssconvert"],
        cmd: "ssconvert -T Gnumeric_stf:stf_csv {} fd://1",
    },
    Tool {
        bins: &["in2csv"],
        cmd: "in2csv {}",
    },
];
const XLS_TOOLS: &[Tool] = &[Tool {
    bins: &["xls2csv"],
    cmd: "xls2csv {}",
}];
const PPT_TOOLS: &[Tool] = &[Tool {
    bins: &["catppt"],
    cmd: "catppt {}",
}];
const OPENDOC_TOOLS: &[Tool] = &[
    Tool {
        bins: &["odt2txt"],
        cmd: "odt2txt {}",
    },
    Tool {
        bins: &["pandoc"],
        cmd: "pandoc -t plain {}",
    },
];
/// `mutool` reads epub natively and is the fast one; pandoc is the fallback
/// for the machines that have it instead.
const BOOK_TOOLS: &[Tool] = &[
    Tool {
        bins: &["mutool"],
        cmd: "mutool draw -F txt -o - {} 1-5",
    },
    Tool {
        bins: &["pandoc"],
        cmd: "pandoc -t plain {}",
    },
];
/// `ffprobe` puts its human-readable summary on *stderr*, which a captured
/// preview never sees, so this asks for the machine-readable form instead.
const MEDIA_TOOLS: &[Tool] = &[
    Tool {
        bins: &["mediainfo"],
        cmd: "mediainfo {}",
    },
    Tool {
        bins: &["ffprobe"],
        cmd: "ffprobe -v error -show_format -show_streams -of default=noprint_wrappers=1 {}",
    },
];
const SQLITE_TOOLS: &[Tool] = &[Tool {
    bins: &["sqlite3"],
    cmd: "sqlite3 {} .schema",
}];
/// Only renderers that draw with text and SGR colors are usable: the pane
/// parses what it gets into its own cell buffer, so the kitty and iTerm2
/// graphics protocols would come through as stripped noise rather than a
/// picture. `chafa`'s symbol mode and `viu`'s half-blocks both survive.
///
/// `-b` forces viu's half-blocks: without it viu probes for kitty graphics
/// support. `-s` takes the first frame of an animation rather than looping
/// until the preview times out.
const IMAGE_TOOLS: &[Tool] = &[
    Tool {
        bins: &["chafa"],
        cmd: "chafa --format=symbols --size={cols}x{rows} {}",
    },
    Tool {
        bins: &["viu"],
        cmd: "viu -b -s -w {cols} {}",
    },
];
const BINARY_TOOLS: &[Tool] = &[
    Tool {
        bins: &["hexyl"],
        cmd: "hexyl --length 2048 {}",
    },
    Tool {
        bins: &["xxd"],
        cmd: "xxd -l 2048 {}",
    },
];

/// Which cascade an extension belongs to, or `None` when the name says nothing
/// and the content has to be sniffed instead.
fn content_for(ext: &str) -> Option<Content> {
    Some(match ext {
        "md" | "markdown" | "mdown" | "mkd" => Content::Markdown,
        "json" => Content::Json,
        "csv" | "tsv" => Content::Table,
        "pdf" => Content::Pdf,
        "docx" | "doc" | "rtf" => Content::Word,
        "xlsx" | "xls" | "xlsm" => Content::Sheet,
        "pptx" | "ppt" => Content::Slides,
        "odt" | "ods" | "odp" | "fodt" => Content::OpenDoc,
        "epub" | "mobi" | "xps" | "cbz" => Content::Book,
        "zip" | "jar" | "whl" | "tar" | "tgz" | "gz" | "bz2" | "xz" | "zst" | "7z" | "rar" => {
            Content::Archive
        }
        "mp3" | "flac" | "wav" | "ogg" | "m4a" | "m4b" | "opus" | "mp4" | "mkv" | "webm"
        | "mov" | "avi" => Content::Media,
        "db" | "sqlite" | "sqlite3" => Content::Sqlite,
        _ if IMAGE_EXTS.contains(&ext) => Content::Image,
        _ => return None,
    })
}

/// The built-in cascade for a kind.
///
/// `ext` matters where one kind spans formats with nothing in common: the
/// pre-XML Office files need entirely different tools from their zipped
/// descendants, and every archive format has its own lister.
fn builtin_tools(kind: Content, ext: &str) -> &'static [Tool] {
    match kind {
        Content::Text => TEXT_TOOLS,
        Content::Markdown => MARKDOWN_TOOLS,
        Content::Json => JSON_TOOLS,
        Content::Table => TABLE_TOOLS,
        Content::Pdf => PDF_TOOLS,
        Content::Word => match ext {
            "doc" => DOC_TOOLS,
            "rtf" => RTF_TOOLS,
            _ => WORD_TOOLS,
        },
        Content::Sheet => match ext {
            "xls" => XLS_TOOLS,
            _ => SHEET_TOOLS,
        },
        // Nothing fast reads pptx; the built-in extractor is the whole story.
        Content::Slides => match ext {
            "ppt" => PPT_TOOLS,
            _ => &[],
        },
        Content::OpenDoc => OPENDOC_TOOLS,
        Content::Book => BOOK_TOOLS,
        Content::Archive => archive_tools(ext),
        Content::Media => MEDIA_TOOLS,
        Content::Sqlite => SQLITE_TOOLS,
        Content::Image => IMAGE_TOOLS,
        Content::Binary => BINARY_TOOLS,
    }
}

/// Archive listers, one per container format.
///
/// `tar` is the catch-all because it decompresses by itself on read, so one
/// entry covers `.tar`, `.tgz` and every `.tar.<codec>` spelling.
fn archive_tools(ext: &str) -> &'static [Tool] {
    match ext {
        "zip" | "jar" | "whl" => &[Tool {
            bins: &["unzip"],
            cmd: "unzip -l {}",
        }],
        "7z" => &[Tool {
            bins: &["7z"],
            cmd: "7z l {}",
        }],
        "rar" => &[Tool {
            bins: &["unrar"],
            cmd: "unrar l {}",
        }],
        _ => &[Tool {
            bins: &["tar"],
            cmd: "tar -tvf {}",
        }],
    }
}

/// A preview strategy the resolver settled on, carrying enough to both run it
/// and explain it under `--tools`.
struct Candidate {
    /// What `--tools` calls this: the programs it needs, or where it came from.
    label: String,
    cmd: String,
    /// Whether every program it needs is on `PATH`.
    available: bool,
}

/// The candidates for a file, best first, including the unusable ones so
/// `--tools` can show what is missing.
///
/// `on_path` is injected rather than called directly so the ordering is
/// testable without touching `$PATH` — the same reason [`pick_editor`] takes
/// its lookups as arguments.
fn candidates(
    tools: &[Tool],
    override_cmd: Option<&str>,
    configured: Option<&[String]>,
    on_path: impl Fn(&str) -> bool,
) -> Vec<Candidate> {
    // An override is a deliberate instruction, so it is never filtered out for
    // being unrecognised: there is no way to know what programs it needs.
    if let Some(cmd) = override_cmd {
        return vec![Candidate {
            label: "$FF_NAV_IMAGE_CMD".to_string(),
            cmd: cmd.to_string(),
            available: true,
        }];
    }
    // A configured section replaces the built-in cascade rather than extending
    // it: explicit beats inferred. The built-in fallback still runs if every
    // configured command misses, so a wrong command degrades the preview
    // instead of blanking it.
    if let Some(cmds) = configured {
        return cmds
            .iter()
            .map(|cmd| Candidate {
                // Named for the program it starts, with a star marking where
                // it came from: "config ✓ config ✓ config ✓" tells a reader
                // nothing about why their preview looks the way it does.
                label: format!("{}*", cmd.split_whitespace().next().unwrap_or("config")),
                cmd: cmd.clone(),
                available: true,
            })
            .collect();
    }
    tools
        .iter()
        .map(|tool| Candidate {
            label: tool.bins.join("+"),
            cmd: tool.cmd.to_string(),
            available: tool.bins.iter().all(|bin| on_path(bin)),
        })
        .collect()
}

/// Everything that might render this file, in order, with templates expanded.
fn plan_for(kind: Content, ext: &str, path: &Path, config: &Config) -> Vec<Candidate> {
    let (cols, rows) = pane_size();
    let override_cmd = match kind {
        // The one pre-existing override. Superseded by the config file, which
        // can say the same thing for any extension, but still honoured.
        Content::Image => env::var("FF_NAV_IMAGE_CMD").ok(),
        _ => None,
    };
    let mut plan = candidates(
        builtin_tools(kind, ext),
        override_cmd.as_deref(),
        config.commands_for(ext),
        |bin| which(bin).is_some(),
    );
    // A scan has no text layer, so the extractors all "succeed" and return
    // whitespace; `render` treats that as a miss, which is what gives these
    // their turn.
    if kind == Content::Pdf && config.commands_for(ext).is_none() {
        plan.extend(candidates(PDF_IMAGE_TOOLS, None, None, |bin| {
            which(bin).is_some()
        }));
    }
    for candidate in &mut plan {
        candidate.cmd = expand(&candidate.cmd, path, cols, rows);
    }
    plan
}

/// Fill in a command template.
///
/// A template with no `{}` gets the path appended, which is how
/// `FF_NAV_IMAGE_CMD` has always behaved and keeps the simple case —
/// `cmds = ["pandoc -t plain"]` — working without placeholders.
fn expand(template: &str, path: &Path, cols: u16, rows: u16) -> String {
    let quoted = sh_quote(&path.to_string_lossy());
    let filled = template
        .replace("{cols}", &cols.to_string())
        .replace("{rows}", &rows.to_string())
        .replace("{lines}", &PREVIEW_LINES.to_string());
    if filled.contains("{}") {
        filled.replace("{}", &quoted)
    } else {
        format!("{filled} {quoted}")
    }
}

/// The preview pane's rough size: the right half of the terminal.
fn pane_size() -> (u16, u16) {
    let (cols, rows) = term_size().unwrap_or((80, 24));
    (
        (cols / 2).saturating_sub(2).clamp(20, 120),
        rows.saturating_sub(2).clamp(10, 40),
    )
}

/// Run one candidate and hand back its stdout, or `None` if it did not work.
///
/// A missing tool, a non-zero exit, empty output and an overrun deadline are
/// all the same thing to the caller: a miss, and the next candidate gets a go.
/// Output is captured rather than streamed so a converter that fails halfway
/// leaves nothing in the pane — which is the whole point of having a cascade.
fn try_cmd(cmd: &str) -> Option<Vec<u8>> {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        // Its own process group, so a wedged candidate can be killed whole.
        // `sh` forks for anything it cannot exec directly -- a pipeline, a
        // redirection -- and killing only the shell leaves those children
        // behind, still holding the write end of the pipe below. That is not
        // just a leak: `read_to_end` would then block past every deadline,
        // waiting on a process nobody is going to stop.
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    // Drained on a thread, not after the wait: a tool that outruns the pipe
    // buffer would otherwise block on the write while this blocks on the exit,
    // and the deadline would be the only thing that ever broke the tie.
    let mut pipe = child.stdout.take()?;
    let reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + TOOL_DEADLINE;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(TOOL_POLL),
            // Wedged or unwaitable. Killing it matters: a preview runs on every
            // cursor move, so a leaked converter per move adds up fast.
            _ => {
                kill_group(&mut child);
                break None;
            }
        }
    };

    let bytes = reader.join().unwrap_or_default();
    match status {
        Some(status) if status.success() && !bytes.is_empty() => Some(bytes),
        _ => None,
    }
}

/// Kill a preview candidate and everything it started.
///
/// `Child::kill` signals the one process, which for `sh -c 'a | b'` is the
/// shell alone — so the group is what has to be signalled. `process_group(0)`
/// is what makes the child's pid the group id, so there is no risk of this
/// reaching anything that was not spawned for this preview.
fn kill_group(child: &mut std::process::Child) {
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: `kill` reads the pid and signal and writes nothing. A
        // negative pid names a process group; `-pid` is the group created for
        // this child alone, since nothing else can join it.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
    }
    let _ = child.kill(); // in case the group call failed
    let _ = child.wait(); // reap, so the shell does not linger as a zombie
}

/// One member of a zip container, via `unzip -p`.
///
/// `unzip` is the one extractor on effectively every Unix, macOS included,
/// which is what makes this a built-in fallback rather than another cascade
/// entry: without it a machine with no document converters shows nothing at
/// all for the formats people actually exchange.
fn zip_member(path: &Path, member: &str) -> Option<Vec<u8>> {
    try_cmd(&format!(
        "unzip -p {} {}",
        sh_quote(&path.to_string_lossy()),
        sh_quote(member)
    ))
}

/// The members of a zipped document that hold its text.
fn doc_members(ext: &str) -> &'static [&'static str] {
    match ext {
        "docx" => &["word/document.xml"],
        // Each slide is its own part, and three is about what fits the pane.
        "pptx" => &[
            "ppt/slides/slide1.xml",
            "ppt/slides/slide2.xml",
            "ppt/slides/slide3.xml",
        ],
        "xlsx" | "xlsm" => &["xl/sharedStrings.xml"],
        "odt" | "ods" | "odp" | "fodt" => &["content.xml"],
        _ => &[],
    }
}

/// Element text out of an OOXML or ODF part.
///
/// Not a parser, and not trying to be: these documents are generated rather
/// than hand-written, and all that is wanted is the words in reading order.
/// Paragraph ends become newlines so the preview breaks where the document
/// does — `w:` is Word, `a:` PowerPoint's drawing text, `text:` OpenDocument,
/// and `si` one entry of a spreadsheet's shared string table.
fn strip_xml(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        out.push_str(&decode_entities(&rest[..start]));
        let Some(end) = rest[start..].find('>') else {
            return out; // truncated part; what was decoded still stands
        };
        let tag = &rest[start + 1..start + end];
        let closing = tag.starts_with('/');
        let name = tag
            .trim_start_matches('/')
            .trim_end_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or("");
        if closing
            && matches!(
                name,
                "w:p" | "a:p" | "text:p" | "text:h" | "w:tr" | "table:table-row" | "si"
            )
        {
            out.push('\n');
        } else if matches!(name, "w:tab" | "text:tab" | "w:br" | "text:line-break") {
            out.push(if name.ends_with("tab") { '\t' } else { '\n' });
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(&decode_entities(rest));
    out
}

/// Decode the XML entities that appear in document text.
fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string(); // the overwhelmingly common case
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp..];
        // An entity is short, so a distant `;` belongs to something else and
        // this is a stray ampersand. The bound is on the byte offset of an
        // ASCII `;`, never a slice, so a multi-byte character just after the
        // ampersand cannot be cut in half.
        let Some(semi) = tail.find(';').filter(|&at| at <= 12) else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        match &tail[1..semi] {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            number if number.starts_with('#') => {
                let (digits, radix) = match number.strip_prefix("#x").or(number.strip_prefix("#X"))
                {
                    Some(hex) => (hex, 16),
                    None => (&number[1..], 10),
                };
                match u32::from_str_radix(digits, radix)
                    .ok()
                    .and_then(char::from_u32)
                {
                    Some(ch) => out.push(ch),
                    None => out.push_str(&tail[..=semi]),
                }
            }
            _ => out.push_str(&tail[..=semi]), // not ours; leave it alone
        }
        rest = &tail[semi + 1..];
    }
    out.push_str(rest);
    out
}

/// Sheet names out of `xl/workbook.xml`.
///
/// They live in attributes, where [`strip_xml`] cannot see them — it keeps
/// element text only — so a workbook needs this one extra scan to be previewed
/// as anything more informative than a pile of strings.
fn sheet_names(xml: &str) -> Vec<String> {
    let mut names = Vec::new();
    for element in xml.split("<sheet ").skip(1) {
        if let Some((_, after)) = element.split_once("name=\"")
            && let Some((name, _)) = after.split_once('"')
        {
            names.push(decode_entities(name));
        }
    }
    names
}

// === the preview config ===

/// Per-extension command overrides, read from `$FF_NAV_CONFIG` or
/// `~/.config/ff-nav/preview.toml`.
#[derive(Default)]
struct Config {
    /// Extension (lowercased, no dot) to the commands to try, in order. A list
    /// rather than a map: there are a handful of entries and the order they
    /// were written in is worth keeping for `--tools`.
    entries: Vec<(String, Vec<String>)>,
    /// A parse failure, reported in the pane rather than swallowed. A config
    /// that does not parse is a thing the author wants to hear about.
    error: Option<String>,
}

impl Config {
    fn load() -> Self {
        let Some(path) = config_path() else {
            return Self::default();
        };
        // No file is the normal case, and says nothing. Unreadable is treated
        // the same way: a preview is the wrong place to complain about modes.
        let Ok(text) = fs::read_to_string(&path) else {
            return Self::default();
        };
        match parse_config(&text) {
            Ok(entries) => Self {
                entries,
                error: None,
            },
            Err(error) => Self {
                entries: Vec::new(),
                error: Some(format!("{}: {error}", path.display())),
            },
        }
    }

    fn commands_for(&self, ext: &str) -> Option<&[String]> {
        self.entries
            .iter()
            .find(|(key, _)| key == ext)
            .map(|(_, cmds)| cmds.as_slice())
    }
}

/// Where the config lives: `$FF_NAV_CONFIG`, else the XDG location.
fn config_path() -> Option<PathBuf> {
    if let Some(path) = env::var_os("FF_NAV_CONFIG").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let base = match env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(env::var_os("HOME")?).join(".config"),
    };
    Some(base.join("ff-nav/preview.toml"))
}

/// Parse the preview config: `#` comments, `[ext]` sections and
/// `cmds = ["...", "..."]`, which may run across lines.
///
/// A deliberate TOML subset rather than a TOML dependency. Cargo features are
/// per-package, so a parser crate pulled in for `ff-nav` would also be linked
/// into `bin/ff`, which has under one percent of its 1 MiB budget left — and
/// this binary already hand-rolls its argument parsing and its help text.
fn parse_config(text: &str) -> std::result::Result<Vec<(String, Vec<String>)>, String> {
    let mut entries: Vec<(String, Vec<String>)> = Vec::new();
    let mut section: Option<String> = None;
    let mut pending: Option<(usize, String)> = None; // a `cmds` list still open

    for (number, raw) in text.lines().enumerate() {
        let number = number + 1;
        let line = strip_comment(raw);
        let line = line.trim();

        // Continuation of a multi-line `cmds = [ ... ]`.
        if let Some((start, mut body)) = pending.take() {
            body.push(' ');
            body.push_str(line);
            if brackets_closed(&body) {
                let ext = section
                    .clone()
                    .ok_or_else(|| format!("line {start}: cmds before any [extension]"))?;
                entries.push((ext, parse_strings(&body, start)?));
            } else {
                pending = Some((start, body));
            }
            continue;
        }

        if line.is_empty() {
            continue;
        }

        if let Some(header) = line.strip_prefix('[') {
            let ext = header
                .strip_suffix(']')
                .ok_or_else(|| format!("line {number}: unclosed [ in a section header"))?
                .trim()
                .trim_start_matches('.')
                .to_lowercase();
            if ext.is_empty() {
                return Err(format!("line {number}: empty section header"));
            }
            section = Some(ext);
            continue;
        }

        let Some((key, value)) = line.split_once('=') else {
            return Err(format!(
                "line {number}: expected [extension] or cmds = [...], got {line:?}"
            ));
        };
        if key.trim() != "cmds" {
            return Err(format!(
                "line {number}: unknown key {:?} (only cmds is understood)",
                key.trim()
            ));
        }
        let body = value.trim().to_string();
        if brackets_closed(&body) {
            let ext = section
                .clone()
                .ok_or_else(|| format!("line {number}: cmds before any [extension]"))?;
            entries.push((ext, parse_strings(&body, number)?));
        } else {
            pending = Some((number, body));
        }
    }

    if let Some((start, _)) = pending {
        return Err(format!("line {start}: cmds list is never closed"));
    }
    Ok(entries)
}

/// Drop a trailing `#` comment, leaving one inside a quoted string alone.
fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        match ch {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '#' if !quoted => return &line[..index],
            _ => {}
        }
    }
    line
}

/// Whether a `cmds` body has as many `]` as `[`, ignoring brackets in strings.
fn brackets_closed(body: &str) -> bool {
    let mut depth = 0i32;
    let mut quoted = false;
    let mut escaped = false;
    for ch in body.chars() {
        match ch {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '[' if !quoted => depth += 1,
            ']' if !quoted => depth -= 1,
            _ => {}
        }
    }
    depth == 0 && body.contains(']')
}

/// The double-quoted strings inside a `cmds = [ ... ]` body.
fn parse_strings(body: &str, line: usize) -> std::result::Result<Vec<String>, String> {
    let inner = body
        .trim()
        .strip_prefix('[')
        .and_then(|rest| rest.trim_end().strip_suffix(']'))
        .ok_or_else(|| format!("line {line}: cmds must be a [list]"))?;

    let mut commands = Vec::new();
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            ' ' | '\t' | ',' => continue,
            '"' => {
                let mut value = String::new();
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some('n') => value.push('\n'),
                            Some('t') => value.push('\t'),
                            Some(escaped) => value.push(escaped),
                            None => return Err(format!("line {line}: unterminated string")),
                        },
                        Some(other) => value.push(other),
                        None => return Err(format!("line {line}: unterminated string")),
                    }
                }
                if value.trim().is_empty() {
                    return Err(format!("line {line}: empty command in cmds"));
                }
                commands.push(value);
            }
            other => {
                return Err(format!(
                    "line {line}: cmds takes quoted strings, found {other:?}"
                ));
            }
        }
    }
    if commands.is_empty() {
        return Err(format!("line {line}: cmds is empty"));
    }
    Ok(commands)
}

/// Offset, hex, ASCII — the `hexyl`-less case.
fn hex_dump(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut buf = vec![0u8; HEX_BYTES];
    let read = file.read(&mut buf).ok()?;
    if read == 0 {
        return None;
    }
    let mut out = String::new();
    for (row, chunk) in buf[..read].chunks(16).enumerate() {
        let hex: Vec<String> = chunk.iter().map(|byte| format!("{byte:02x}")).collect();
        let ascii: String = chunk
            .iter()
            .map(|&byte| {
                if byte.is_ascii_graphic() || byte == b' ' {
                    byte as char
                } else {
                    '.'
                }
            })
            .collect();
        // Two eight-byte groups are 23 columns each, plus the two that
        // separate them: 48. Padding a short final row to the same width is
        // what keeps its ASCII gutter under everything else's.
        out.push_str(&format!(
            "{:08x}  {:<48}  {ascii}\n",
            row * 16,
            hex.chunks(8)
                .map(|group| group.join(" "))
                .collect::<Vec<_>>()
                .join("  ")
        ));
    }
    Some(out)
}

// === --tools ===

/// The rows `--tools` prints: a label, the cascade, and an extension that
/// selects it.
///
/// The extension is load-bearing, not decorative: several kinds split on it,
/// so `doc` and `docx` are genuinely different rows with different tools.
const TOOL_ROWS: &[(&str, Content, &str)] = &[
    ("text, code", Content::Text, "rs"),
    ("markdown", Content::Markdown, "md"),
    ("json", Content::Json, "json"),
    ("csv, tsv", Content::Table, "csv"),
    ("pdf", Content::Pdf, "pdf"),
    ("docx", Content::Word, "docx"),
    ("doc", Content::Word, "doc"),
    ("rtf", Content::Word, "rtf"),
    ("xlsx", Content::Sheet, "xlsx"),
    ("xls", Content::Sheet, "xls"),
    ("pptx", Content::Slides, "pptx"),
    ("ppt", Content::Slides, "ppt"),
    ("odt, ods, odp", Content::OpenDoc, "odt"),
    ("epub", Content::Book, "epub"),
    ("zip", Content::Archive, "zip"),
    ("tar", Content::Archive, "tar"),
    ("7z", Content::Archive, "7z"),
    ("rar", Content::Archive, "rar"),
    ("audio, video", Content::Media, "mp4"),
    ("sqlite", Content::Sqlite, "db"),
    ("image", Content::Image, "png"),
    ("binary", Content::Binary, "bin"),
];

/// Report which preview tools are installed and which one would run.
///
/// With cascades this deep, "why is my docx not previewing" is otherwise
/// unanswerable: the pane can only ever show the one that won.
fn print_tools() {
    let config = Config::load();
    if let Some(error) = &config.error {
        println!("config error -- built-ins only");
        println!("  {error}\n");
    } else if let Some(path) = config_path() {
        let state = if path.exists() { "" } else { " (absent)" };
        println!("config: {}{state}\n", path.display());
    }

    // A path is needed to expand the templates, and never touched: nothing is
    // run here, only reported.
    let sample = Path::new("file");
    for (label, kind, ext) in TOOL_ROWS {
        let plan = plan_for(*kind, ext, sample, &config);
        let shown: Vec<String> = plan
            .iter()
            .map(|candidate| {
                let mark = if candidate.available {
                    '\u{2713}'
                } else {
                    '\u{2717}'
                };
                format!("{} {mark}", candidate.label)
            })
            .collect();
        let winner = plan
            .iter()
            .find(|candidate| candidate.available)
            .map_or_else(
                || format!("built-in ({})", fallback_label(*kind, ext)),
                |candidate| candidate.label.clone(),
            );
        println!("{label:<14} {:<50} -> {winner}", shown.join("  "));
    }

    println!(
        "\n\u{2713} installed, \u{2717} missing, * from the config file.\n\
         Override any row from {}; see docs/ff-nav.md.",
        config_path().map_or_else(
            || "$FF_NAV_CONFIG".to_string(),
            |path| path.display().to_string()
        )
    );
}

/// What the built-in fallback does for a kind, for `--tools` to name.
fn fallback_label(kind: Content, ext: &str) -> &'static str {
    match kind {
        Content::Text | Content::Markdown | Content::Json | Content::Table => "numbered text",
        Content::Word | Content::Sheet | Content::Slides | Content::OpenDoc => {
            if doc_members(ext).is_empty() {
                "size only" // the pre-XML formats are not zip containers
            } else {
                "unzip"
            }
        }
        Content::Binary => "hex dump",
        _ => "size only",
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

    #[tokio::test]
    async fn feed_entries_outruns_the_channel_capacity() {
        // 5000 entries exceed the command channel's 1000 slots. The feeder has
        // to park on its own thread rather than the runtime: the bug this pins
        // down was a pre-TUI `send().await` wedging forever on the 1001st
        // entry of a big directory, since nothing drained until the TUI ran.
        let (sender, mut receiver) = create_command_channel();
        let items = (0..5000)
            .map(|i| TuiCommand::AddItem(format!("entry_{i}")))
            .collect();
        feed_entries(items, sender);

        let mut received = 0;
        while receiver.recv().await.is_some() {
            received += 1;
        }
        assert_eq!(received, 5000);
    }

    #[test]
    fn natural_cmp_orders_numbers_and_ignores_case() {
        use std::cmp::Ordering;

        // Digit runs compare as numbers.
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("file10", "file2"), Ordering::Greater);
        assert_eq!(natural_cmp("v1.9", "v1.10"), Ordering::Less);
        // Case does not split the alphabet in two.
        assert_eq!(natural_cmp("Zebra", "apple"), Ordering::Greater);
        assert_eq!(natural_cmp("apple", "Banana"), Ordering::Less);
        // Prefixes sort first; exact ties fall back to byte order.
        assert_eq!(natural_cmp("abc", "abcd"), Ordering::Less);
        assert_eq!(natural_cmp("a", "a"), Ordering::Equal);
        assert_eq!(natural_cmp("A", "a"), Ordering::Less);
        // Leading zeros: numerically equal, byte order breaks the tie.
        assert_eq!(natural_cmp("file007", "file7"), Ordering::Less);
        // Sorting a realistic list end-to-end.
        let mut names = vec!["file10", "File2", "apple", "Zebra", "file1"];
        names.sort_unstable_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, vec!["apple", "file1", "File2", "file10", "Zebra"]);
    }

    #[test]
    fn list_dir_classifies_and_orders_a_real_directory() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("b10.txt"), "x").unwrap();
        fs::write(dir.path().join("b2.txt"), "x").unwrap();
        let exec = dir.path().join("run.sh");
        fs::write(&exec, "#!/bin/sh\n").unwrap();
        let mut perms = fs::metadata(&exec).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&exec, perms).unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        symlink(dir.path().join("sub"), dir.path().join("link_dir")).unwrap();

        let entries = list_dir(dir.path());
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "..",
                ".",
                "link_dir/",
                "sub/",
                "b2.txt",
                "b10.txt",
                "run.sh"
            ],
            "dirs (incl. symlinked ones) first, then files in natural order"
        );
        let kind_of = |n: &str| entries.iter().find(|e| e.name == n).unwrap().kind;
        assert_eq!(kind_of("link_dir/"), Kind::Symlink);
        assert_eq!(kind_of("run.sh"), Kind::Exec);
        assert_eq!(kind_of("b2.txt"), Kind::File);
        assert_eq!(kind_of("sub/"), Kind::Dir);
        // The single non-following stat still fills in sizes for plain files.
        let b2 = entries.iter().find(|e| e.name == "b2.txt").unwrap();
        assert_eq!(b2.size, 1);
    }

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

    // === preview cascades ===

    /// A `Content` that does not implement `Debug`, compared by what it picks.
    fn kind_name(kind: Option<Content>) -> &'static str {
        match kind {
            Some(Content::Text) => "text",
            Some(Content::Markdown) => "markdown",
            Some(Content::Json) => "json",
            Some(Content::Table) => "table",
            Some(Content::Pdf) => "pdf",
            Some(Content::Word) => "word",
            Some(Content::Sheet) => "sheet",
            Some(Content::Slides) => "slides",
            Some(Content::OpenDoc) => "opendoc",
            Some(Content::Book) => "book",
            Some(Content::Archive) => "archive",
            Some(Content::Media) => "media",
            Some(Content::Sqlite) => "sqlite",
            Some(Content::Image) => "image",
            Some(Content::Binary) => "binary",
            None => "sniff",
        }
    }

    #[test]
    fn extensions_route_to_the_right_cascade() {
        for (ext, expected) in [
            ("pdf", "pdf"),
            ("docx", "word"),
            ("doc", "word"),
            ("xlsx", "sheet"),
            ("pptx", "slides"),
            ("odt", "opendoc"),
            ("epub", "book"),
            ("md", "markdown"),
            ("csv", "table"),
            ("zip", "archive"),
            ("mp4", "media"),
            ("sqlite", "sqlite"),
            ("png", "image"),
        ] {
            assert_eq!(kind_name(content_for(ext)), expected, "for .{ext}");
        }
        // An unknown or absent extension is not guessed at: the content gets
        // sniffed instead, which is what covers most of a source tree.
        assert_eq!(kind_name(content_for("rs")), "sniff");
        assert_eq!(kind_name(content_for("")), "sniff");
    }

    #[test]
    fn formats_that_share_a_kind_still_get_their_own_tools() {
        // The pre-XML Office files have nothing in common with their zipped
        // descendants, so one `Content` has to span two sets of tools.
        assert_eq!(builtin_tools(Content::Word, "docx")[0].bins, &["pandoc"]);
        assert_eq!(builtin_tools(Content::Word, "doc")[0].bins, &["catdoc"]);
        assert_eq!(builtin_tools(Content::Sheet, "xls")[0].bins, &["xls2csv"]);
        assert_eq!(builtin_tools(Content::Archive, "zip")[0].bins, &["unzip"]);
        assert_eq!(builtin_tools(Content::Archive, "tgz")[0].bins, &["tar"]);
        // Nothing fast reads pptx, so its cascade is deliberately empty and
        // the built-in extractor is the whole story.
        assert!(builtin_tools(Content::Slides, "pptx").is_empty());
        assert_eq!(fallback_label(Content::Slides, "pptx"), "unzip");
        assert_eq!(fallback_label(Content::Slides, "ppt"), "size only");
    }

    #[test]
    fn templates_take_the_path_with_or_without_a_placeholder() {
        let path = Path::new("/tmp/a b.pdf");
        assert_eq!(
            expand("pdftotext -l 5 {} -", path, 40, 20),
            "pdftotext -l 5 '/tmp/a b.pdf' -"
        );
        // No placeholder means the path is appended, which is how
        // FF_NAV_IMAGE_CMD has always behaved.
        assert_eq!(
            expand("pandoc -t plain", path, 40, 20),
            "pandoc -t plain '/tmp/a b.pdf'"
        );
        assert_eq!(
            expand("chafa --size={cols}x{rows} {}", path, 40, 20),
            "chafa --size=40x20 '/tmp/a b.pdf'"
        );
        assert!(expand("bat --line-range=:{lines} {}", path, 40, 20).contains("=:200"));
        // A quote in the name cannot break out of the template.
        assert_eq!(
            expand("cat {}", Path::new("/tmp/it's"), 40, 20),
            r"cat '/tmp/it'\''s'"
        );
    }

    #[test]
    fn candidates_prefer_an_override_then_config_then_the_tables() {
        let installed = |bin: &str| bin == "viu";

        // The built-in table, marked by what is actually installed.
        let plan = candidates(IMAGE_TOOLS, None, None, installed);
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].label, "chafa");
        assert!(!plan[0].available);
        assert_eq!(plan[1].label, "viu");
        assert!(plan[1].available);

        // A config section replaces the table rather than extending it:
        // explicit beats inferred.
        let configured = vec!["my-renderer {}".to_string()];
        let plan = candidates(IMAGE_TOOLS, None, Some(&configured), installed);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].cmd, "my-renderer {}");
        // An override's tools are unknowable, so it is never filtered out for
        // looking unavailable.
        assert!(plan[0].available);

        // And the environment beats both.
        let plan = candidates(
            IMAGE_TOOLS,
            Some("env-renderer"),
            Some(&configured),
            installed,
        );
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].cmd, "env-renderer");
    }

    #[test]
    fn a_pipeline_needs_every_half_installed() {
        let plan = candidates(PDF_IMAGE_TOOLS, None, None, |bin| bin == "pdftoppm");
        assert_eq!(plan[0].label, "pdftoppm+chafa");
        assert!(
            !plan[0].available,
            "half a pipeline is not a usable candidate"
        );
        let plan = candidates(PDF_IMAGE_TOOLS, None, None, |bin| {
            matches!(bin, "pdftoppm" | "viu")
        });
        assert!(plan[1].available);
    }

    // === document text extraction ===

    #[test]
    fn stripping_xml_keeps_the_words_and_the_line_breaks() {
        let docx = "<w:p><w:r><w:t>First line</w:t></w:r></w:p>\
                    <w:p><w:r><w:t>Second</w:t><w:tab/><w:t>tabbed</w:t></w:r></w:p>";
        assert_eq!(strip_xml(docx), "First line\nSecond\ttabbed\n");

        // OpenDocument and PowerPoint name their paragraphs differently.
        assert_eq!(strip_xml("<text:p>Odf</text:p>"), "Odf\n");
        assert_eq!(strip_xml("<a:p><a:t>Slide</a:t></a:p>"), "Slide\n");

        // A spreadsheet's shared strings are one entry per line.
        assert_eq!(strip_xml("<si><t>A</t></si><si><t>B</t></si>"), "A\nB\n");

        // A truncated part keeps whatever decoded, rather than losing it all.
        assert_eq!(strip_xml("<w:p><w:t>Cut off here<w:t"), "Cut off here");
    }

    #[test]
    fn xml_entities_are_decoded_without_splitting_characters() {
        assert_eq!(decode_entities("A &amp; B"), "A & B");
        assert_eq!(
            decode_entities("&lt;tag&gt; &quot;q&quot; &apos;a&apos;"),
            "<tag> \"q\" 'a'"
        );
        assert_eq!(decode_entities("em &#8212; dash"), "em — dash");
        assert_eq!(decode_entities("hex &#x2014; dash"), "hex — dash");
        // A bare ampersand in prose is left alone, not swallowed.
        assert_eq!(decode_entities("Tom & Jerry"), "Tom & Jerry");
        assert_eq!(decode_entities("&notanentity; here"), "&notanentity; here");
        // The bug this guards: scanning for the `;` used to slice a fixed
        // number of bytes, which cut a multi-byte character in half and
        // panicked on any document with symbols in it.
        assert_eq!(decode_entities("a & b ≤ c"), "a & b ≤ c");
        assert_eq!(decode_entities("&≤;"), "&≤;");
    }

    #[test]
    fn sheet_names_come_out_of_the_workbook_attributes() {
        let workbook = r#"<workbook><sheets>
            <sheet name="Q4 &amp; Q1" sheetId="1" r:id="rId1"/>
            <sheet name="Notes" sheetId="2" r:id="rId2"/>
        </sheets></workbook>"#;
        assert_eq!(sheet_names(workbook), ["Q4 & Q1", "Notes"]);
        // Attributes are invisible to strip_xml, which is why this exists.
        assert!(!strip_xml(workbook).contains("Notes"));
    }

    #[test]
    fn zipped_documents_know_which_part_holds_their_text() {
        assert_eq!(doc_members("docx"), &["word/document.xml"]);
        assert_eq!(doc_members("odp"), &["content.xml"]);
        assert_eq!(doc_members("xlsx"), &["xl/sharedStrings.xml"]);
        assert_eq!(doc_members("pptx").len(), 3, "one entry per slide");
        // Not a zip container, so there is nothing to reach into.
        assert!(doc_members("doc").is_empty());
        assert!(doc_members("pdf").is_empty());
    }

    #[test]
    fn an_svg_with_no_renderer_falls_back_to_its_markup() {
        // The regression this guards: routing by extension put SVG in the
        // image cascade, which used to mean a machine with no chafa or viu saw
        // "svg file, 1.2K" where it had previously seen the markup.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logo.svg");
        fs::write(&path, "<svg viewBox=\"0 0 1 1\"></svg>").unwrap();
        assert!(
            is_text(&path),
            "an svg is text, whatever its extension says"
        );
    }

    #[test]
    fn hex_dump_lines_up_its_ascii_gutter() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("binary");
        fs::write(&path, b"\x00\x01ff-nav\xff").unwrap();

        // Spelled out rather than written as one literal, because counting
        // spaces in a literal is how the padding got off by one to begin with:
        // 21 to pad the short group out to a full row's 48, then the 2 that
        // separate the hex from the gutter.
        let dump = hex_dump(&path).unwrap();
        assert_eq!(
            dump,
            format!(
                "00000000  00 01 66 66 2d 6e 61 76  ff{}..ff-nav.\n",
                " ".repeat(21 + 2)
            )
        );

        // A short row has to pad to the same width a full one occupies, or the
        // ASCII gutter walks left on the last line of every dump.
        let full = dir.path().join("full");
        fs::write(&full, "0123456789abcdefgh").unwrap();
        let dumped = hex_dump(&full).unwrap();
        let rows: Vec<&str> = dumped.lines().collect();
        let gutter = |row: &str| row.rfind("  ").unwrap();
        assert_eq!(gutter(rows[0]), gutter(rows[1]));

        // An empty file has nothing to dump, and says so by declining.
        let empty = dir.path().join("empty");
        fs::write(&empty, b"").unwrap();
        assert!(hex_dump(&empty).is_none());
    }

    // === the preview config ===

    #[test]
    fn config_reads_sections_comments_and_multi_line_lists() {
        let text = r#"
# a comment with a ] bracket and a "quote" in it
[pdf]
cmds = [
  "pdftotext -l 5 {} -",   # the fast one
  "mutool draw -F txt {}",
]

[.DOCX]
cmds = ["pandoc -t plain {}"]
"#;
        let entries = parse_config(text).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].0, "pdf");
        assert_eq!(entries[0].1.len(), 2);
        assert_eq!(entries[0].1[0], "pdftotext -l 5 {} -");
        // A header is normalised, so `[.DOCX]` matches a file called `a.docx`.
        assert_eq!(entries[1].0, "docx");
    }

    #[test]
    fn a_hash_inside_a_command_is_not_a_comment() {
        let entries = parse_config("[md]\ncmds = [\"awk '/^#/' {}\"]\n").unwrap();
        assert_eq!(entries[0].1[0], "awk '/^#/' {}");
    }

    #[test]
    fn config_errors_name_the_line_that_is_wrong() {
        for (text, expected) in [
            (
                "[pdf]\ncmds = [\"x\"\n",
                "line 2: cmds list is never closed",
            ),
            ("cmds = [\"x\"]\n", "line 1: cmds before any [extension]"),
            ("[pdf]\nkmds = [\"x\"]\n", "line 2: unknown key"),
            (
                "[pdf]\ncmds = [bare]\n",
                "line 2: cmds takes quoted strings",
            ),
            ("[pdf]\ncmds = []\n", "line 2: cmds is empty"),
            ("[pdf\ncmds = [\"x\"]\n", "line 1: unclosed ["),
            ("[]\n", "line 2: empty section header"),
            ("nonsense\n", "line 1: expected [extension]"),
        ] {
            let error = parse_config(text).expect_err(&format!("{text:?} should not parse"));
            assert!(
                error.contains(expected.split(':').next_back().unwrap().trim()),
                "{error:?} should mention {expected:?}"
            );
        }
    }

    #[test]
    fn a_config_lookup_is_by_extension() {
        let config = Config {
            entries: vec![("pdf".to_string(), vec!["cmd {}".to_string()])],
            error: None,
        };
        assert_eq!(config.commands_for("pdf").unwrap(), ["cmd {}"]);
        assert!(config.commands_for("docx").is_none());
    }

    #[test]
    fn documents_are_colored_and_iconed_as_documents() {
        assert!(matches!(category("report.docx"), Category::Document));
        assert!(matches!(category("budget.xlsx"), Category::Document));
        assert!(matches!(category("notes.txt"), Category::Other));
        // The color has to survive the SGR mapping, which only knew six.
        assert_eq!(sgr(Some(Color::Yellow), false), "\x1b[33m");
        assert_eq!(icon_for(&file("report.docx")), '\u{f1c2}');
    }
}
