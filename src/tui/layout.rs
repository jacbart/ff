use std::io::{self, IsTerminal, Write};

/// Ask the terminal where the cursor is, sending the query to the terminal
/// rather than to whatever the caller hooked up to stdout.
///
/// crossterm's `cursor::position()` writes its `ESC[6n` to `io::stdout()`
/// unconditionally (crossterm 0.29, `cursor/sys/unix.rs`), even with
/// `use-dev-tty`. For every `selection=$(list | ff)` stdout is a pipe, so the
/// query would land in the caller's capture — corrupting the selection — and no
/// reply could ever arrive, blocking for the full 2 second timeout first. The
/// TUI draws on stderr, so point fd 1 at `/dev/tty` for the length of the call
/// instead. The reply still comes back through crossterm's own `/dev/tty`
/// reader, which is why this borrows the descriptor rather than hand-rolling a
/// second DSR exchange: the timeout and the parsing stay crossterm's.
///
/// `Err` means there is no controlling terminal or it never answered; callers
/// fall back to reserving rows at the bottom of the screen.
#[cfg(unix)]
pub fn cursor_position() -> io::Result<(u16, u16)> {
    use std::os::fd::AsRawFd;

    if io::stdout().is_terminal() {
        return crossterm::cursor::position();
    }

    let tty = std::fs::OpenOptions::new().write(true).open("/dev/tty")?;
    // Anything buffered here is the caller's output and belongs on the pipe,
    // not on the terminal we are about to swap in.
    io::stdout().flush()?;

    // SAFETY: fd 1 is duplicated before it is replaced and restored on every
    // path out. `position()` writes and flushes, keeping no copy of the fd, and
    // `tty` outlives the call.
    let saved = unsafe { libc::dup(libc::STDOUT_FILENO) };
    if saved < 0 {
        return Err(io::Error::last_os_error());
    }
    let position = if unsafe { libc::dup2(tty.as_raw_fd(), libc::STDOUT_FILENO) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        crossterm::cursor::position()
    };
    unsafe {
        libc::dup2(saved, libc::STDOUT_FILENO);
        libc::close(saved);
    }
    position
}

/// Windows resolves the cursor position through the console API, so there is no
/// stdout to work around.
#[cfg(not(unix))]
pub fn cursor_position() -> io::Result<(u16, u16)> {
    crossterm::cursor::position()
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
