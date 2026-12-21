use std::io::IsTerminal;
use std::path::Path;
use tokio::fs;
use tokio::io::{AsyncReadExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

/// Read input items from the specified source.
pub async fn read_input(source: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    if let Some(stripped) = source.strip_prefix("unix://") {
        read_from_unix_socket(stripped).await
    } else if source.starts_with("http://") || source.starts_with("https://") {
        read_from_http_socket(source).await
    } else if let Some(stripped) = source.strip_prefix("dir:") {
        read_from_directory(stripped).await
    } else if Path::new(source).exists() {
        if Path::new(source).is_dir() {
            read_from_directory(source).await
        } else {
            read_from_file(source).await
        }
    } else {
        // Treat as space-separated list
        Ok(source.split_whitespace().map(|s| s.to_string()).collect())
    }
}

/// Process direct items provided as command line arguments.
pub fn read_direct_items(items: Vec<String>) -> Result<Vec<String>, String> {
    if items.is_empty() {
        return Err("No items provided".to_string());
    }
    Ok(items)
}

/// True when `s` carries no C0 control character other than `ESC`, and no `DEL`.
///
/// Scanned over bytes rather than chars: every byte of a multi-byte UTF-8
/// sequence is >= 0x80, so a byte-wise scan can never false-positive on one.
#[inline]
fn is_frame_safe(s: &str) -> bool {
    !s.bytes().any(|b| (b < 0x20 && b != 0x1b) || b == 0x7f)
}

/// Drop the control characters that would corrupt a drawn row.
///
/// `ScreenBuffer` stores one char per cell and writes it out verbatim, so a tab
/// would advance the terminal to the next tab stop and a carriage return would
/// send it back to column 0 -- shifting every column after it, including the
/// preview divider.
///
/// A tab becomes a single space rather than expanding to tab stops: a row is one
/// line in a fuzzy list, not a table, so column alignment has no meaning there,
/// and expanding would change what `--filter` prints. Other C0 characters and
/// `DEL` are dropped outright. `ESC` (0x1b) is deliberately **kept** -- ANSI
/// colour is supported input (`eza --color=always`, coloured container logs) and
/// is parsed out downstream by `parse_ansi_output`.
pub fn strip_control_chars(s: &str) -> String {
    if is_frame_safe(s) {
        return s.to_string();
    }
    s.chars()
        .filter_map(|ch| match ch {
            '\t' => Some(' '),
            '\u{1b}' => Some(ch),
            c if (c as u32) < 0x20 || c == '\u{7f}' => None,
            c => Some(c),
        })
        .collect()
}

/// Turn one raw input line into a row that cannot corrupt the frame.
///
/// Decoding is **lossy on purpose**. This runs on the producer path for piped
/// input, where a single invalid byte used to end the entire stream silently: a
/// container emitting a binary payload, latin-1, or a multi-byte character split
/// across a read boundary must cost one replacement character, not the rest of
/// the log.
pub fn sanitize_line(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    // Strip the delimiter before sanitising so the frame-safe fast path can
    // still fire -- a newline is itself a C0 character.
    let line = text.strip_suffix('\n').unwrap_or(&text);
    let line = line.strip_suffix('\r').unwrap_or(line);
    sanitize_str(line)
}

/// [`sanitize_line`] for input that is already a `str`, trimming as the stdin
/// and piped paths have always done.
pub fn sanitize_str(line: &str) -> String {
    if is_frame_safe(line) {
        return line.trim().to_string();
    }
    strip_control_chars(line).trim().to_string()
}

/// Process content as if it came from stdin.
pub fn process_stdin_content(content: &str) -> Result<Vec<String>, String> {
    let mut items = Vec::new();
    for line in content.lines() {
        let sanitized = sanitize_str(line);
        if !sanitized.is_empty() {
            items.push(sanitized);
        }
    }
    if items.is_empty() {
        return Err("No items found in stdin".to_string());
    }
    Ok(items)
}

/// Read piped stdin synchronously before async runtime.
pub fn read_piped_stdin() -> Result<Vec<String>, String> {
    use std::io::{Read, stdin};
    let mut input = Vec::new();
    let mut stdin = stdin();
    if stdin.is_terminal() {
        return Ok(Vec::new());
    }
    // Lossy, matching the streaming path: `--filter` used to abandon the whole
    // run with "stream did not contain valid UTF-8" over one stray byte.
    stdin
        .read_to_end(&mut input)
        .map_err(|e| format!("Failed to read stdin: {e}"))?;
    process_stdin_content(&String::from_utf8_lossy(&input))
}

/// Take the piped stdin away so it can be streamed from a thread.
///
/// Duplicates fd 0 and returns it as a `File`; the caller then points fd 0 at
/// `/dev/tty` (`reopen_stdin_from_tty`) so crossterm has a terminal while the
/// pipe is still being read in the background. Returns `None` when stdin is a
/// terminal, i.e. when there is no pipe to stream.
#[cfg(unix)]
pub fn take_piped_stdin() -> Option<std::fs::File> {
    use std::os::fd::FromRawFd;

    if std::io::stdin().is_terminal() {
        return None;
    }
    let fd = unsafe { libc::dup(libc::STDIN_FILENO) };
    if fd == -1 {
        return None;
    }
    Some(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// Stream lines from a stolen stdin pipe into the items channel.
///
/// Runs on a plain thread with `blocking_send`, so `find / | ff` shows the
/// first paths immediately instead of after `find` exits, and a full channel
/// parks the thread rather than the runtime. Dropping the sender on EOF is
/// what flips the TUI's status from Loading to Ready.
///
/// Reads bytes rather than `lines()` so that decoding stays lossy: `lines()`
/// yields `Err(InvalidData)` on the first non-UTF-8 byte, and bailing out there
/// discarded the remainder of the stream without reporting anything.
pub fn stream_piped_stdin(pipe: std::fs::File, sender: mpsc::Sender<String>) {
    use std::io::{BufRead, BufReader, ErrorKind};

    std::thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        let mut raw: Vec<u8> = Vec::with_capacity(256);
        loop {
            raw.clear();
            match reader.read_until(b'\n', &mut raw) {
                Ok(0) => break, // EOF; dropping the sender flips Loading to Ready
                Ok(_) => {}
                // A signal landing on a blocking read of a live `docker logs -f`
                // is not the end of the stream.
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break, // the pipe really is gone
            }
            let line = sanitize_line(&raw);
            if !line.is_empty() && sender.blocking_send(line).is_err() {
                break; // TUI dismissed while the producer was still writing
            }
        }
    });
}

/// Reopen stdin from /dev/tty so crossterm can read keyboard events
/// after piped stdin has been consumed.
///
/// This replaces file descriptor 0 (stdin) with a fresh fd opened from /dev/tty,
/// which is the controlling terminal. After this call, crossterm's enable_raw_mode()
/// and event::poll()/event::read() will work normally.
#[cfg(unix)]
pub fn reopen_stdin_from_tty() -> Result<(), String> {
    use std::os::unix::io::IntoRawFd;

    let tty_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|e| format!("Failed to open /dev/tty: {e}"))?;

    let tty_fd = tty_file.into_raw_fd();

    // Replace stdin (fd 0) with the /dev/tty file descriptor
    let result = unsafe { libc::dup2(tty_fd, libc::STDIN_FILENO) };
    if result == -1 {
        // Close the fd we opened since dup2 failed
        unsafe { libc::close(tty_fd) };
        return Err("Failed to dup2 /dev/tty onto stdin".to_string());
    }

    // Close the original fd (dup2 made a copy onto fd 0)
    unsafe { libc::close(tty_fd) };

    Ok(())
}

/// Process content as if it came from a file.
pub fn process_file_content(content: &str) -> Result<Vec<String>, String> {
    let items: Vec<String> = content.lines().map(sanitize_str).collect();
    if items.is_empty() {
        return Err("No items found in file".to_string());
    }
    Ok(items)
}

/// Send input items from the specified source to an mpsc channel.
pub async fn send_input_to_channel(
    source: &str,
    sender: mpsc::Sender<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(stripped) = source.strip_prefix("unix://") {
        send_from_unix_socket(stripped, sender).await
    } else if source.starts_with("http://") || source.starts_with("https://") {
        send_from_http_socket(source, sender).await
    } else if let Some(stripped) = source.strip_prefix("dir:") {
        send_from_directory(stripped, sender).await
    } else if Path::new(source).exists() {
        if Path::new(source).is_dir() {
            send_from_directory(source, sender).await
        } else {
            send_from_file(source, sender).await
        }
    } else {
        // Treat as space-separated list
        for item in source.split_whitespace() {
            if !item.trim().is_empty() && sender.send(item.trim().to_string()).await.is_err() {
                break; // Channel closed
            }
        }
        Ok(())
    }
}

async fn read_from_file(file_path: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    // Lossy, like every other reader: a log file with one binary payload in it
    // should cost a replacement character, not the whole file. Leading and
    // trailing whitespace is preserved here, unlike the piped path.
    let content = String::from_utf8_lossy(&fs::read(file_path).await?).into_owned();
    Ok(content.lines().map(strip_control_chars).collect())
}

async fn read_from_unix_socket(
    socket_path: &str,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let stream = UnixStream::connect(socket_path)
        .await
        .map_err(|e| format!("Failed to connect to Unix socket: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut buffer = Vec::new();
    let bytes_read = reader
        .read_to_end(&mut buffer)
        .await
        .map_err(|e| format!("Failed to read from Unix socket: {e}"))?;

    if bytes_read == 0 {
        return Ok(Vec::new());
    }

    let content = String::from_utf8_lossy(&buffer).into_owned();
    Ok(content.lines().map(strip_control_chars).collect())
}

/// Fetch the body of an `http://` URL with a minimal HTTP/1.0 GET.
///
/// HTTP/1.0 with `Connection: close` keeps the client dependency-free: the
/// server closes the socket at the end of the body, so neither chunked
/// transfer nor `Content-Length` handling is needed. `https://` is refused up
/// front -- TLS would need a dependency this binary cannot afford.
async fn fetch_http_body(url: &str) -> Result<String, Box<dyn std::error::Error>> {
    use tokio::io::AsyncWriteExt;

    if url.starts_with("https://") {
        return Err(
            "https:// is not supported (no TLS built in); pipe it instead: curl -s <url> | ff"
                .into(),
        );
    }
    let rest = url.strip_prefix("http://").ok_or("not an http:// URL")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, addr) = match authority.rsplit_once(':') {
        Some((h, port)) if port.chars().all(|c| c.is_ascii_digit()) => (h, authority.to_string()),
        _ => (authority, format!("{authority}:80")),
    };

    let mut stream = tokio::net::TcpStream::connect(&addr)
        .await
        .map_err(|e| format!("Failed to connect to {addr}: {e}"))?;
    let request = format!("GET {path} HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| format!("Failed to send HTTP request: {e}"))?;

    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .await
        .map_err(|e| format!("Failed to read HTTP response: {e}"))?;

    let response = String::from_utf8_lossy(&response).into_owned();
    let (head, body) = response
        .split_once("\r\n\r\n")
        .ok_or("malformed HTTP response: no header/body separator")?;
    let status_line = head.lines().next().unwrap_or("");
    let code = status_line.split_whitespace().nth(1).unwrap_or("");
    if !code.starts_with('2') {
        return Err(format!("HTTP request failed: {status_line}").into());
    }
    Ok(body.to_string())
}

async fn read_from_http_socket(url: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let body = fetch_http_body(url).await?;
    Ok(body.lines().map(strip_control_chars).collect())
}

async fn read_from_directory(dir_path: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut entries = fs::read_dir(dir_path)
        .await
        .map_err(|e| format!("Failed to read directory '{dir_path}': {e}"))?;

    let mut items = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if let Some(name) = path.file_name()
            && let Some(name_str) = name.to_str()
        {
            items.push(name_str.to_string());
        }
    }

    Ok(items)
}

async fn send_from_file(
    file_path: &str,
    sender: mpsc::Sender<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let content = String::from_utf8_lossy(&fs::read(file_path).await?).into_owned();
    for line in content.lines() {
        if sender.send(sanitize_str(line)).await.is_err() {
            break; // Channel closed
        }
    }
    Ok(())
}

async fn send_from_unix_socket(
    socket_path: &str,
    sender: mpsc::Sender<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let stream = UnixStream::connect(socket_path)
        .await
        .map_err(|e| format!("Failed to connect to Unix socket: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut buffer = Vec::new();
    let bytes_read = reader
        .read_to_end(&mut buffer)
        .await
        .map_err(|e| format!("Failed to read from Unix socket: {e}"))?;

    if bytes_read == 0 {
        return Ok(());
    }

    let content = String::from_utf8_lossy(&buffer).into_owned();
    for line in content.lines() {
        if sender.send(sanitize_str(line)).await.is_err() {
            break; // Channel closed
        }
    }
    Ok(())
}

async fn send_from_http_socket(
    url: &str,
    sender: mpsc::Sender<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let body = fetch_http_body(url).await?;
    for line in body.lines() {
        if sender.send(sanitize_str(line)).await.is_err() {
            break; // Channel closed
        }
    }
    Ok(())
}

async fn send_from_directory(
    dir_path: &str,
    sender: mpsc::Sender<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut entries = fs::read_dir(dir_path)
        .await
        .map_err(|e| format!("Failed to read directory '{dir_path}': {e}"))?;

    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if let Some(name) = path.file_name()
            && let Some(name_str) = name.to_str()
            && sender.send(name_str.trim().to_string()).await.is_err()
        {
            break; // Channel closed
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_read_input_space_separated() {
        let result = read_input("item1 item2 item3").await;
        assert!(result.is_ok());
        let items = result.unwrap();
        assert_eq!(items, vec!["item1", "item2", "item3"]);
    }

    #[tokio::test]
    async fn test_read_input_nonexistent_file() {
        let result = read_input("nonexistent_file.txt").await;
        assert!(result.is_ok());
        let items = result.unwrap();
        assert_eq!(items, vec!["nonexistent_file.txt"]);
    }

    #[tokio::test]
    async fn stream_piped_stdin_streams_trimmed_lines_and_closes() {
        use std::io::{Seek, SeekFrom, Write};

        let mut pipe = tempfile::tempfile().unwrap();
        writeln!(pipe, "alpha\n  beta  \n\ngamma").unwrap();
        pipe.seek(SeekFrom::Start(0)).unwrap();

        // Capacity 1 forces the feeder thread to park on blocking_send, the
        // same back-pressure a full items channel applies.
        let (tx, mut rx) = mpsc::channel(1);
        stream_piped_stdin(pipe, tx);

        let mut items = Vec::new();
        while let Some(item) = rx.recv().await {
            items.push(item);
        }
        assert_eq!(items, vec!["alpha", "beta", "gamma"]);
    }

    /// The regression this whole change exists for: `lines()` used to yield
    /// `Err(InvalidData)` on the bad byte and `break` out of the loop, so every
    /// line *after* it was discarded with no error and no indication -- the
    /// spinner even flipped to Ready, so `ff` claimed it had read everything.
    #[tokio::test]
    async fn stream_piped_stdin_keeps_reading_past_invalid_utf8() {
        use std::io::{Seek, SeekFrom, Write};

        let mut pipe = tempfile::tempfile().unwrap();
        pipe.write_all(b"alpha\n\xff\xfe bad\ngamma\ndelta\n")
            .unwrap();
        pipe.seek(SeekFrom::Start(0)).unwrap();

        let (tx, mut rx) = mpsc::channel(1);
        stream_piped_stdin(pipe, tx);

        let mut items = Vec::new();
        while let Some(item) = rx.recv().await {
            items.push(item);
        }

        assert_eq!(items.len(), 4, "a bad byte must not truncate the stream");
        assert_eq!(items[0], "alpha");
        assert!(items[1].ends_with("bad"), "got {:?}", items[1]);
        assert_eq!(items[2], "gamma");
        assert_eq!(items[3], "delta");
    }

    #[tokio::test]
    async fn stream_piped_stdin_strips_frame_breaking_control_characters() {
        use std::io::{Seek, SeekFrom, Write};

        let mut pipe = tempfile::tempfile().unwrap();
        pipe.write_all(
            b"go\tstyle\ttabs\npro\rgress\n\x01\x00\x00\x00hdr\n\x1b[32mINFO\x1b[0m green\n",
        )
        .unwrap();
        pipe.seek(SeekFrom::Start(0)).unwrap();

        let (tx, mut rx) = mpsc::channel(1);
        stream_piped_stdin(pipe, tx);

        let mut items = Vec::new();
        while let Some(item) = rx.recv().await {
            items.push(item);
        }

        assert_eq!(
            items,
            vec![
                "go style tabs",
                "progress",
                "hdr",
                "\u{1b}[32mINFO\u{1b}[0m green",
            ]
        );
        // ESC survives: ANSI colour is supported input.
        assert!(items[3].contains('\u{1b}'));
    }

    #[test]
    fn sanitize_line_is_lossy_and_strips_its_delimiter() {
        assert_eq!(sanitize_line(b"plain\n"), "plain");
        assert_eq!(sanitize_line(b"crlf\r\n"), "crlf");
        assert_eq!(sanitize_line(b"  padded  \n"), "padded");
        assert_eq!(sanitize_line(b""), "");
        // One replacement character, not a dropped line.
        assert_eq!(sanitize_line(b"a\xffb\n"), "a\u{fffd}b");
    }

    #[test]
    fn strip_control_chars_preserves_surrounding_whitespace() {
        // The file path keeps padding that the piped path trims.
        assert_eq!(strip_control_chars("  item  "), "  item  ");
        assert_eq!(strip_control_chars("a\tb"), "a b");
        assert_eq!(strip_control_chars("a\x7fb"), "ab");
        // Frame-safe input is returned unchanged by the fast path.
        assert_eq!(
            strip_control_chars("unicode: 日本語 🎉"),
            "unicode: 日本語 🎉"
        );
    }

    #[tokio::test]
    async fn http_source_sends_a_request_and_returns_the_body() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req = vec![0u8; 1024];
            let n = sock.read(&mut req).await.unwrap();
            let req = String::from_utf8_lossy(&req[..n]).into_owned();
            sock.write_all(b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\nalpha\nbeta\n")
                .await
                .unwrap();
            req
        });

        let items = read_input(&format!("http://{addr}/the/list"))
            .await
            .unwrap();
        assert_eq!(items, vec!["alpha", "beta"]);

        let request = server.await.unwrap();
        assert!(
            request.starts_with("GET /the/list HTTP/1.0\r\n"),
            "request line was: {request:?}"
        );
        assert!(request.contains("Host: 127.0.0.1\r\n"));
    }

    #[tokio::test]
    async fn http_source_reports_non_2xx_statuses() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            // Drain the request before answering, or the client's write races
            // the close and sees a reset instead of the status line.
            let mut req = vec![0u8; 1024];
            let _ = sock.read(&mut req).await.unwrap();
            sock.write_all(b"HTTP/1.0 404 Not Found\r\n\r\ngone\n")
                .await
                .unwrap();
        });

        let err = read_input(&format!("http://{addr}/missing"))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("404"), "error was: {err}");
    }

    #[tokio::test]
    async fn https_is_refused_with_a_pointer_to_curl() {
        let err = read_input("https://example.com/list").await.unwrap_err();
        assert!(err.to_string().contains("curl"), "error was: {err}");
    }

    #[tokio::test]
    async fn test_read_input_unknown_source() {
        let result = read_input("unknown_source").await;
        assert!(result.is_ok());
        let items = result.unwrap();
        assert_eq!(items, vec!["unknown_source"]);
    }
}
