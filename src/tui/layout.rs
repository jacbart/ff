use std::io::{self, IsTerminal};

/// Whether stdout is the terminal.
///
/// crossterm's `cursor::position()` writes its `ESC[6n` query to `io::stdout()`
/// unconditionally (crossterm 0.29, `cursor/sys/unix.rs`), even with
/// `use-dev-tty`. When stdout is a pipe — which it is for every
/// `selection=$(list | ff)` — the query lands in the caller's capture instead of
/// the terminal, no reply can ever arrive, and the call blocks for its full
/// 2 second timeout before failing. The inline renderer therefore only asks for
/// the cursor position when stdout is the terminal, and reserves its rows at the
/// bottom of the screen otherwise.
pub fn stdout_is_terminal() -> bool {
    io::stdout().is_terminal()
}

/// Get terminal size by querying stderr (fallback)
pub fn get_terminal_size_from_stderr() -> io::Result<(u16, u16)> {
    use std::process::Command;
    let output = Command::new("stty")
        .arg("size")
        .arg("-F")
        .arg("/dev/stderr")
        .output();

    if let Ok(output) = output {
        let output_str = String::from_utf8_lossy(&output.stdout);
        let parts: Vec<&str> = output_str.split_whitespace().collect();
        if parts.len() == 2 {
            let rows = parts[0].parse::<u16>().unwrap_or(24);
            let cols = parts[1].parse::<u16>().unwrap_or(80);
            return Ok((cols, rows));
        }
    }

    Err(io::Error::other("Failed to get terminal size from stderr"))
}
