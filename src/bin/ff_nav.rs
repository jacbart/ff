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
//! `$EDITOR` (default `hx`), and anything else is handed to the system opener.
//!
//! "cd here" has to reach the *caller*, so it is reported three ways:
//! `$FF_NAV_CD_FILE` if set (a shell widget reads it and cds), else `tmux
//! send-keys` when inside tmux, else printed on stdout.

use ff::{PreviewRule, TuiConfig, create_items_channel, run_tui_resumable};
use std::{
    env,
    error::Error,
    ffi::OsStr,
    fs,
    io::{self, Read, Write},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// Rows of chrome `ff` draws around the item list: the prompt and the help line.
const CHROME_ROWS: u16 = 2;
/// How much of a file to inspect when deciding text vs. binary.
const SNIFF_BYTES: usize = 8192;
/// How much of a text file to show in the preview.
const PREVIEW_LINES: usize = 200;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();

    // Preview mode runs as a child of the TUI, so it must stay cheap: no
    // runtime, no terminal setup, just read and print.
    if args.first().map(String::as_str) == Some("--preview") {
        let dir = args.get(1).map(PathBuf::from).unwrap_or_default();
        let item = args.get(2).cloned().unwrap_or_default();
        preview(&dir, &item);
        return Ok(());
    }

    let start = match args.first() {
        Some(path) => PathBuf::from(path),
        None => env::current_dir()?,
    };
    if !start.is_dir() {
        eprintln!("ff-nav: not a directory: {}", start.display());
        std::process::exit(1);
    }

    // `ff`'s TUI only needs a blocking pool for preview children, so a
    // current-thread runtime is enough.
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    runtime.block_on(navigate(start.canonicalize()?))
}

/// The navigation loop. Each pass renders one directory.
async fn navigate(mut dir: PathBuf) -> Result<()> {
    let self_exe = env::current_exe()?;
    // One config for the whole session. Ctrl+F and Ctrl+P are per-run state in
    // the library, so a fresh config each pass would reset the mode and the
    // preview pane every time you change directory; `run_tui_resumable` writes
    // both back into this one. `configure_for` fills in the real height.
    let mut config = TuiConfig::with_height(0);
    loop {
        let entries = list_dir(&dir);
        let Some(selection) = pick(&dir, &entries, &self_exe, &mut config).await? else {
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
    entries: &[String],
    self_exe: &Path,
    config: &mut TuiConfig,
) -> Result<Option<String>> {
    let (sender, receiver) = create_items_channel();
    for entry in entries {
        sender.send(entry.clone()).await?;
    }
    drop(sender); // closing the channel is what tells the TUI to size itself

    configure_for(config, dir, entries, self_exe);

    let selected = run_tui_resumable(receiver, false, config).await?;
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
fn configure_for(config: &mut TuiConfig, dir: &Path, entries: &[String], self_exe: &Path) {
    // The count is known, so the ceiling *is* the fit: nothing is over-reserved.
    config.height = Some(
        u16::try_from(entries.len())
            .unwrap_or(u16::MAX)
            .saturating_add(CHROME_ROWS),
    );
    // Passing `dir` explicitly keeps the child independent of the parent's
    // working directory.
    config.preview_rules = vec![PreviewRule {
        cmd: format!(
            "{} --preview {}",
            sh_quote(&self_exe.to_string_lossy()),
            sh_quote(&dir.to_string_lossy())
        ),
        exts: Vec::new(),
    }];
}

/// List `dir` as `..`, `.`, then directories, then files — each sorted, with
/// directories marked by a trailing slash.
fn list_dir(dir: &Path) -> Vec<String> {
    let mut dirs = Vec::new();
    let mut files = Vec::new();

    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // `file_type` does not follow symlinks; a symlinked directory should
            // still behave like one here.
            let is_dir = entry
                .file_type()
                .map(|t| {
                    t.is_dir()
                        || (t.is_symlink() && entry.path().metadata().is_ok_and(|m| m.is_dir()))
                })
                .unwrap_or(false);
            if is_dir {
                dirs.push(format!("{name}/"));
            } else {
                files.push(name);
            }
        }
    }

    dirs.sort_unstable();
    files.sort_unstable();

    let mut items = Vec::with_capacity(dirs.len() + files.len() + 2);
    items.push("..".to_string());
    items.push(".".to_string());
    items.append(&mut dirs);
    items.append(&mut files);
    items
}

// === preview ===

fn preview(dir: &Path, item: &str) {
    let name = item.trim_end_matches('/');
    match name {
        "." => {
            println!("cd into {}", dir.display());
            return;
        }
        ".." => {
            print_listing(&dir.join(".."));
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
        print_listing(&path);
    } else if meta.len() == 0 {
        println!("(empty file)");
    } else if is_text(&path) {
        print_text(&path);
    } else {
        println!("{}", describe_binary(&path, meta.len()));
    }
}

fn print_listing(dir: &Path) {
    for entry in list_dir(dir).into_iter().skip(2) {
        println!("{entry}");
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

/// Replace this process with the editor, so it owns the terminal outright.
fn edit(path: &Path) -> Result<()> {
    let editor = env::var("FF_NAV_EDITOR")
        .or_else(|_| env::var("VISUAL"))
        .or_else(|_| env::var("EDITOR"))
        .unwrap_or_else(|_| "hx".to_string());
    Err(Command::new(editor).arg(path).exec().into())
}

/// Hand the file to the desktop, detached so a popup can close immediately.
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

    Command::new(opener)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

fn which(program: &str) -> Option<PathBuf> {
    env::var_os("PATH").and_then(|paths| {
        env::split_paths(&paths)
            .map(|dir| dir.join(program))
            .find(|candidate| candidate.is_file())
    })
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

    #[test]
    fn configuring_a_directory_leaves_the_view_state_alone() {
        // The bug: every directory used to build a fresh config, so Ctrl+F and
        // Ctrl+P were forgotten the moment you moved.
        let mut config = TuiConfig::with_height(0);
        config.fullscreen = true;
        config.preview_auto = true;

        let entries = vec!["..".to_string(), ".".to_string(), "a.txt".to_string()];
        configure_for(
            &mut config,
            Path::new("/tmp/one"),
            &entries,
            Path::new("/bin/ff-nav"),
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
        let entries = vec!["..".to_string(), ".".to_string()];
        configure_for(
            &mut config,
            Path::new("/tmp/two"),
            &entries,
            Path::new("/bin/ff-nav"),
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
    fn quotes_awkward_paths_for_sh() {
        assert_eq!(sh_quote("/tmp/a b"), "'/tmp/a b'");
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
    }

    #[test]
    fn lists_parent_and_self_first() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("a.txt"), "hi").unwrap();

        let items = list_dir(dir.path());
        assert_eq!(items[0], "..");
        assert_eq!(items[1], ".");
        // Directories sort ahead of files and carry a trailing slash.
        assert_eq!(items[2], "sub/");
        assert_eq!(items[3], "a.txt");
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
}
