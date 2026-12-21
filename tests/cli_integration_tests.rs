#![cfg(feature = "cli")]

use ff::input::{process_file_content, process_stdin_content, read_direct_items, read_input};
use std::fs;
use tempfile::TempDir;

/// Helper function to create a temporary file with content
fn create_temp_file(content: &str) -> (TempDir, String) {
    let temp_dir = TempDir::new().unwrap();
    let file_path = temp_dir.path().join("test_items.txt");
    fs::write(&file_path, content).unwrap();
    (temp_dir, file_path.to_string_lossy().to_string())
}

#[tokio::test]
async fn test_file_input() {
    let (temp_dir, file_path) = create_temp_file("file_item1\nfile_item2\nfile_item3");

    let read_result = read_input(&file_path).await;
    assert!(read_result.is_ok());
    assert_eq!(
        read_result.unwrap(),
        vec!["file_item1", "file_item2", "file_item3"]
    );

    temp_dir.close().unwrap();
}

#[tokio::test]
async fn test_nonexistent_file() {
    let read_result = read_input("nonexistent_file.txt").await;
    assert!(read_result.is_ok());
    assert_eq!(read_result.unwrap(), vec!["nonexistent_file.txt"]);
}

#[tokio::test]
async fn test_empty_file() {
    let (temp_dir, file_path) = create_temp_file("");

    let read_result = read_input(&file_path).await;
    assert!(read_result.is_ok());
    assert_eq!(read_result.unwrap(), Vec::<String>::new());

    temp_dir.close().unwrap();
}

#[tokio::test]
async fn test_file_with_whitespace_only() {
    let (temp_dir, file_path) = create_temp_file("   \n  \n  \n");

    let read_result = read_input(&file_path).await;
    assert!(read_result.is_ok());
    assert_eq!(read_result.unwrap(), vec!["   ", "  ", "  "]);

    temp_dir.close().unwrap();
}

#[test]
fn test_read_direct_items_integration() {
    let items = vec![
        "item1".to_string(),
        "item2".to_string(),
        "item3".to_string(),
    ];
    let result = read_direct_items(items.clone());

    assert!(result.is_ok());
    assert_eq!(result.unwrap(), items);
}

#[test]
fn test_process_stdin_content_integration() {
    let content = "line1\nline2\nline3";
    let result = process_stdin_content(content);

    assert!(result.is_ok());
    assert_eq!(result.unwrap(), vec!["line1", "line2", "line3"]);
}

#[test]
fn test_process_file_content_integration() {
    let content = "line1\nline2\nline3";
    let result = process_file_content(content);

    assert!(result.is_ok());
    assert_eq!(result.unwrap(), vec!["line1", "line2", "line3"]);
}

// === End-to-end tests of the compiled binary ===
//
// These run without a TTY: `--filter` must never require one.

use std::io::Write;
use std::process::{Command, Stdio};

fn ff(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ff"))
        .args(args)
        .output()
        .expect("failed to run ff binary")
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

#[test]
fn filter_mode_prints_matches_without_a_tty() {
    let output = ff(&["--filter", "app", "apple", "banana"]);

    assert!(output.status.success(), "exit status: {:?}", output.status);
    assert_eq!(stdout(&output), "apple\n");
}

#[test]
fn filter_mode_exits_one_when_nothing_matches() {
    let output = ff(&["--filter", "zzz", "apple", "banana"]);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "");
}

#[test]
fn filter_mode_reads_piped_stdin() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ff"))
        .args(["--filter", "ban"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to spawn ff");

    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"apple\nbanana\ncherry\n")
        .expect("write stdin");

    let output = child.wait_with_output().expect("wait for ff");
    assert!(output.status.success());
    assert_eq!(stdout(&output), "banana\n");
}

/// `--filter` used to abandon the entire run with "stream did not contain valid
/// UTF-8" when a single byte was bad. Decoding is lossy now, so the surrounding
/// lines still come through.
#[test]
fn filter_mode_survives_invalid_utf8_on_stdin() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ff"))
        .args(["--logs", "--filter", "line"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to spawn ff");

    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"line one\nline \xff\xfe two\nline three\n")
        .expect("write stdin");

    let output = child.wait_with_output().expect("wait for ff");
    assert!(output.status.success());
    let out = stdout(&output);
    assert!(out.contains("line one"), "got {out:?}");
    assert!(out.contains("line three"), "got {out:?}");
    assert_eq!(out.lines().count(), 3, "got {out:?}");
}

/// Tabs and carriage returns would otherwise reach the terminal verbatim and
/// shift every column after them, including the preview divider.
#[test]
fn filter_mode_strips_control_characters_from_stdin() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ff"))
        .args(["--filter", "col"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to spawn ff");

    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"col\tone\ttabbed\nignored\n")
        .expect("write stdin");

    let output = child.wait_with_output().expect("wait for ff");
    assert!(output.status.success());
    assert_eq!(stdout(&output), "col one tabbed\n");
}

#[test]
fn filter_mode_prints_file_line_numbers() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("items.txt");
    fs::write(&path, "alpha\nbeta\ngamma\n").unwrap();

    let output = ff(&["--line-number", "--filter", "beta", &path.to_string_lossy()]);

    assert!(output.status.success());
    assert_eq!(stdout(&output), format!("{}:2\n", path.to_string_lossy()));
}

#[test]
fn filter_mode_handles_more_than_1000_items() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("many.txt");
    let contents: String = (0..2000).map(|i| format!("item{i}\n")).collect();
    fs::write(&path, contents).unwrap();

    let output = ff(&["--filter", "item1999", &path.to_string_lossy()]);

    assert!(
        output.status.success(),
        "filter must not hang above 1000 items"
    );
    assert_eq!(stdout(&output), "item1999\n");
}

#[test]
fn flags_may_precede_the_input() {
    // Regression: `ff --height 10 file` used to fail with "Invalid input source".
    let output = ff(&["-m", "--filter", "app", "apple"]);

    assert!(output.status.success());
    assert_eq!(stdout(&output), "apple\n");
}

#[test]
fn double_dash_allows_dash_prefixed_items() {
    let output = ff(&["--filter", "app", "--", "--apple"]);

    assert!(output.status.success());
    assert_eq!(stdout(&output), "--apple\n");
}

#[test]
fn unknown_flags_are_rejected() {
    let output = ff(&["--bogus", "apple"]);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Unknown flag: --bogus"), "stderr: {stderr}");
}

#[test]
fn logs_mode_still_filters_without_a_tty() {
    // `--logs` only configures the TUI, so it has nothing to say in filter mode
    // and must not get in the way of it.
    let output = ff(&["--logs", "--filter", "warn", "INFO ok", "WARN disk"]);

    assert!(output.status.success(), "exit status: {:?}", output.status);
    assert_eq!(stdout(&output), "WARN disk\n");
}

#[test]
fn follow_is_accepted_and_ignored_in_filter_mode() {
    // `--follow` only configures the TUI, so it has nothing to say in filter
    // mode and must not change what is printed.
    for args in [
        vec!["--follow", "--filter", "warn", "INFO ok", "WARN disk"],
        vec![
            "--logs",
            "--no-follow",
            "--filter",
            "warn",
            "INFO ok",
            "WARN disk",
        ],
    ] {
        let output = ff(&args);
        assert!(output.status.success(), "{args:?}: {:?}", output.status);
        assert_eq!(stdout(&output), "WARN disk\n", "{args:?}");
    }
}

#[test]
fn follow_rejects_a_value() {
    let output = ff(&["--follow=yes", "apple"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("does not take a value"), "stderr: {stderr}");
}

#[test]
fn logs_mode_rejects_a_competing_default_preview() {
    let output = ff(&["--logs", "-p", "cat", "apple"]);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--logs sets the default preview rule"),
        "stderr: {stderr}"
    );
}

#[test]
fn query_flag_requires_a_value() {
    let output = ff(&["apple", "--query"]);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Missing text after --query"),
        "stderr: {stderr}"
    );
}

#[test]
fn query_is_ignored_in_filter_mode() {
    // --query seeds the TUI's query; --filter carries its own and never starts
    // a TUI, so the seed must not narrow -- or widen -- what filter mode prints.
    let output = ff(&["--query", "zzz", "--filter", "app", "apple", "banana"]);

    assert!(output.status.success(), "exit status: {:?}", output.status);
    assert_eq!(stdout(&output), "apple\n");
}

#[test]
fn bottom_is_accepted_and_ignored_in_filter_mode() {
    // A TUI-only layout flag: it must parse rather than error, and it must not
    // change what filter mode prints.
    let output = ff(&["-b", "--filter", "app", "apple", "banana"]);

    assert!(output.status.success(), "exit status: {:?}", output.status);
    assert_eq!(stdout(&output), "apple\n");
}

#[test]
fn bottom_rejects_a_value() {
    let output = ff(&["--bottom=yes", "--filter", "app", "apple"]);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("does not take a value"), "stderr: {stderr}");
}

#[test]
fn highlight_does_not_touch_what_is_printed() {
    // The whole point of highlighting at draw time: the item keeps the text it
    // arrived with, so a picked row never carries an escape onto the command
    // line.
    let output = ff(&[
        "--highlight",
        "zsh",
        "--filter",
        "commit",
        "git commit -m x",
    ]);

    assert!(output.status.success(), "exit status: {:?}", output.status);
    assert_eq!(stdout(&output), "git commit -m x\n");
    assert!(!stdout(&output).contains('\x1b'));
}

#[test]
fn highlight_rejects_an_unknown_shell() {
    let output = ff(&["--highlight", "powershell", "--filter", "a", "apple"]);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("powershell"), "stderr: {stderr}");
}

#[test]
fn filter_mode_exits_cleanly_when_stdout_closes_early() {
    // `ff --filter … | head` closes the pipe early. Writing to it must not
    // panic with "failed printing to stdout".
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("many.txt");
    let contents: String = (0..200_000).map(|i| format!("match{i}\n")).collect();
    fs::write(&path, contents).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_ff"))
        .args(["--filter", "match", &path.to_string_lossy()])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn ff");

    {
        use std::io::Read;
        let stdout = child.stdout.as_mut().expect("stdout");
        let mut buf = [0u8; 64];
        let _ = stdout.read(&mut buf);
    }
    // Drop the read end so the next write hits EPIPE.
    drop(child.stdout.take());

    let output = child.wait_with_output().expect("wait for ff");
    assert!(
        output.status.success(),
        "exit status: {:?}, stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
