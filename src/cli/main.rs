use std::env;
use std::io::Write;
use std::path::Path;

use crate::cli::planner::{CliAction, InputSpec, RunOptions, plan_cli_action};
use crate::cli::tty::check_tty_requirements;
use crate::fuzzy::FuzzyFinder;
use crate::get_build_info;
use crate::help;
use crate::input::{
    read_input, read_piped_stdin, reopen_stdin_from_tty, send_input_to_channel, stream_piped_stdin,
    take_piped_stdin,
};
use crate::tui::ui::{
    ItemIndicator, TuiCommand, create_command_channel, create_items_channel, run_tui_with_config,
    run_tui_with_indicators,
};
use crate::tui::{TuiConfig, detect_level};

/// Validate that TTY requirements are met for interactive mode.
pub fn validate_tty_requirements() -> Result<(), String> {
    if !check_tty_requirements() {
        return Err("Interactive selection requires a TTY.".to_string());
    }
    Ok(())
}

/// Handle TUI results.
pub fn handle_tui_results(selected: Vec<(usize, String)>) -> Vec<String> {
    selected.into_iter().map(|(_, item)| item).collect()
}

/// Ceiling applied when neither `--height` nor `--height-percentage` is given.
///
/// The box still fits its items; this only bounds how large it may get. Taking
/// the whole terminal as the ceiling would reserve — and so scroll away — the
/// caller's screen even for a three-item list.
const DEFAULT_HEIGHT_PERCENTAGE: f32 = 50.0;

/// Build the TUI configuration from parsed options.
fn build_tui_config(options: &RunOptions) -> TuiConfig {
    TuiConfig {
        // Inline unless asked otherwise: the box shrinks to fit the items once
        // they have all arrived, within whichever ceiling applies. Ctrl+F
        // switches either way at runtime.
        fullscreen: options.fullscreen,
        height: options.height,
        height_percentage: match (options.height, options.height_percentage) {
            (None, None) => Some(DEFAULT_HEIGHT_PERCENTAGE),
            (_, explicit) => explicit,
        },
        show_help_text: options.show_help_text,
        show_loading_indicator: true,
        loading_message: None,
        ready_message: None,
        preview_rules: options.preview_rules.clone(),
        preview_auto: options.preview_auto,
        prompt: options.prompt.clone(),
        initial_query: options.query.clone().unwrap_or_default(),
        bottom: options.bottom,
        highlight: options.highlight,
        // On by default in log mode: a log reader that starts pinned to the
        // oldest line is wrong whether or not the stream is still growing.
        // `--no-follow` opts out; `--follow` opts in outside log mode.
        follow: options.follow.unwrap_or(options.logs),
        preview_cache: Default::default(),
    }
}

/// The file a selection came from, when the input was a single local file.
///
/// Used to print `file:line` instead of a bare line number.
fn single_file_source(input: &InputSpec) -> Option<String> {
    match input {
        InputSpec::Source(path)
            if !path.starts_with("unix://")
                && !path.starts_with("http://")
                && !path.starts_with("https://") =>
        {
            let path = Path::new(path);
            path.is_file().then(|| path.to_string_lossy().into_owned())
        }
        _ => None,
    }
}

fn boxed_error(message: impl Into<String>) -> Box<dyn std::error::Error> {
    Box::new(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        message.into(),
    ))
}

/// Write results through a buffered stdout, treating a closed pipe as success.
///
/// `ff --filter … | head` closes the read end early; `println!` would panic with
/// "failed printing to stdout" instead of exiting quietly.
fn with_stdout<F>(write: F) -> Result<(), Box<dyn std::error::Error>>
where
    F: FnOnce(&mut dyn std::io::Write) -> std::io::Result<()>,
{
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    match write(&mut out).and_then(|()| out.flush()) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(Box::new(err)),
    }
}

/// Print one result, honouring `--line-number`.
fn print_item(
    out: &mut dyn std::io::Write,
    item: Option<&str>,
    original_index: usize,
    line_number: bool,
    source_file: Option<&str>,
) -> std::io::Result<()> {
    if !line_number {
        if let Some(item) = item {
            writeln!(out, "{item}")?;
        }
        return Ok(());
    }
    match source_file {
        Some(file) => writeln!(out, "{}:{}", file, original_index + 1),
        None => writeln!(out, "{}", original_index + 1),
    }
}

/// Tint one row by the severity its text reports.
///
/// A blank glyph rather than a level letter: the ask was to make a stream
/// scannable, not to spend columns on it. `Decorated` is the only indicator that
/// colors the item text itself, and the glyph slot is what claims the two columns
/// an undecorated row also reserves — so a log row starts in the same place a
/// plain one does.
fn decorate_log_line(line: &str) -> ItemIndicator {
    let level = detect_level(line);
    ItemIndicator::Decorated {
        glyph: " ".to_string(),
        glyph_color: crate::Color::Reset,
        text_color: level.color(),
        bold: level.bold(),
        trailing: String::new(),
    }
}

/// Forward plain items into the command channel, classifying each one.
///
/// Returns when the producer hangs up, dropping the command sender, which is how
/// the TUI learns the stream has finished.
async fn forward_decorated(
    mut items: tokio::sync::mpsc::Receiver<String>,
    commands: tokio::sync::mpsc::Sender<TuiCommand>,
) {
    while let Some(item) = items.recv().await {
        let indicator = decorate_log_line(&item);
        if commands
            .send(TuiCommand::AddItemWithIndicator(item, indicator))
            .await
            .is_err()
        {
            break; // the TUI was dismissed while the producer was still writing
        }
    }
}

/// Run the interactive TUI.
fn run_tui(input: InputSpec, options: RunOptions) -> Result<(), Box<dyn std::error::Error>> {
    validate_tty_requirements()?;

    // Piped input streams in while the TUI runs: the pipe fd is duplicated
    // aside and stdin reopened from /dev/tty up front, so key events work from
    // the first moment and `find / | ff` shows paths as they arrive.
    let stdin_pipe = if matches!(input, InputSpec::Stdin) {
        let Some(pipe) = take_piped_stdin() else {
            return Err(boxed_error("No items provided via stdin"));
        };
        reopen_stdin_from_tty().map_err(boxed_error)?;
        Some(pipe)
    } else {
        None
    };

    let source_file = single_file_source(&input);
    let config = build_tui_config(&options);
    let multi_select = options.multi_select;
    let line_number = options.line_number;
    let logs = options.logs;

    let rt = tokio::runtime::Runtime::new()?;
    let selected = rt.block_on(async {
        let (sender, receiver) = create_items_channel();

        match input {
            InputSpec::Stdin => {
                if let Some(pipe) = stdin_pipe {
                    stream_piped_stdin(pipe, sender);
                }
            }
            InputSpec::Source(source) => {
                tokio::spawn(async move {
                    let _ = send_input_to_channel(&source, sender).await;
                });
            }
            InputSpec::Items(items) => {
                tokio::spawn(async move {
                    for item in items {
                        let _ = sender.send(item).await;
                    }
                });
            }
        }

        // Log mode tints each row by severity, which rides along with the item
        // as an indicator -- a different TUI entry point. Rather than teach every
        // input source to emit commands, the plain stream is forwarded through
        // one classifying task. That task needs a worker thread of its own, which
        // is what the multi-threaded runtime is for: the event loop blocks in
        // `event::poll` without yielding.
        if logs {
            let (commands, command_receiver) = create_command_channel();
            tokio::spawn(forward_decorated(receiver, commands));
            run_tui_with_indicators(command_receiver, multi_select, config)
                .await
                .map_err(|e| e as Box<dyn std::error::Error>)
        } else {
            run_tui_with_config(receiver, multi_select, config)
                .await
                .map_err(|e| e as Box<dyn std::error::Error>)
        }
    })?;

    // fzf-compatible: a cancelled finder exits 130 so that `cmd "$(... | ff)"`
    // can tell "nothing picked" from "picked an empty line". Esc on an empty
    // query, Ctrl+C and Ctrl+Q all land here; Enter on a non-empty list always
    // yields at least the item under the cursor, and Enter on an empty list does
    // not exit at all, so an empty selection only ever means cancellation.
    if selected.is_empty() {
        std::process::exit(130);
    }

    with_stdout(|out| {
        for (index, item) in selected {
            print_item(out, Some(&item), index, line_number, source_file.as_deref())?;
        }
        Ok(())
    })
}

/// Non-interactive filter mode: print every match, exit 1 when nothing matches.
fn run_filter(
    input: InputSpec,
    query: &str,
    line_number: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let source_file = single_file_source(&input);
    let rt = tokio::runtime::Runtime::new()?;

    let items = match input {
        InputSpec::Stdin => read_piped_stdin().map_err(boxed_error)?,
        InputSpec::Source(source) => rt
            .block_on(read_input(&source))
            .map_err(|e| boxed_error(e.to_string()))?,
        InputSpec::Items(items) => items,
    };

    let mut finder = rt.block_on(FuzzyFinder::with_items_async(items, false));
    rt.block_on(finder.set_query(query.to_string()));

    let matches = finder.get_filtered_items();
    if matches.is_empty() {
        // fzf-compatible: no matches is a non-zero exit for scripts.
        std::process::exit(1);
    }

    with_stdout(|out| {
        for (position, item) in matches.iter().enumerate() {
            let original_index = finder.get_original_index(position).unwrap_or(position);
            print_item(
                out,
                Some(item),
                original_index,
                line_number,
                source_file.as_deref(),
            )?;
        }
        Ok(())
    })
}

/// Run the CLI application.
pub fn cli_main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    match plan_cli_action(&args) {
        CliAction::ShowVersion => with_stdout(|out| writeln!(out, "{}", get_build_info())),
        CliAction::ShowHelp => {
            help::print_usage();
            Ok(())
        }
        CliAction::Run { input, options } => run_tui(input, options),
        CliAction::Filter {
            input,
            query,
            line_number,
        } => run_filter(input, &query, line_number),
        CliAction::Error(message) => {
            eprintln!("Error: {message}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> RunOptions {
        RunOptions {
            height: None,
            height_percentage: None,
            ..Default::default()
        }
    }

    #[test]
    fn log_rows_are_tinted_by_severity() {
        let cases = [
            (
                "nginx[1]: ERROR upstream timed out",
                Some(crate::Color::Red),
                true,
            ),
            ("WARN disk nearly full", Some(crate::Color::Yellow), false),
            ("INFO started", None, false),
            ("nothing in particular", None, false),
            (
                r#"{"PRIORITY":"7","MESSAGE":"x"}"#,
                Some(crate::Color::DarkGrey),
                false,
            ),
        ];
        for (line, expected_color, expected_bold) in cases {
            match decorate_log_line(line) {
                ItemIndicator::Decorated {
                    glyph,
                    text_color,
                    bold,
                    trailing,
                    ..
                } => {
                    assert_eq!(text_color, expected_color, "line: {line}");
                    assert_eq!(bold, expected_bold, "line: {line}");
                    // Rows keep their text verbatim: the glyph slot is blank and
                    // there is no trailing metadata column.
                    assert_eq!(glyph, " ", "line: {line}");
                    assert!(trailing.is_empty(), "line: {line}");
                }
                other => panic!("expected Decorated, got {other:?}"),
            }
        }
    }

    #[test]
    fn no_height_flag_defaults_to_a_half_terminal_ceiling() {
        let config = build_tui_config(&options());
        assert!(!config.fullscreen);
        assert_eq!(config.height, None);
        assert_eq!(config.height_percentage, Some(DEFAULT_HEIGHT_PERCENTAGE));
        // 24-row terminal, 3 items: fits the items, well under the ceiling.
        // The CLI leaves the help line off unless --help-text, so chrome is 1 row.
        assert_eq!(config.calculate_height_for(24, Some(3)), 4);
        // 900 items: clamped to half the terminal.
        assert_eq!(config.calculate_height_for(24, Some(900)), 12);
    }

    #[test]
    fn the_fullscreen_flag_reaches_the_tui_config() {
        let config = build_tui_config(&options());
        assert!(!config.fullscreen);

        let full = RunOptions {
            fullscreen: true,
            ..options()
        };
        let config = build_tui_config(&full);
        assert!(config.fullscreen);
        // The default ceiling is still filled in, and is simply ignored while
        // fullscreen -- so Ctrl+F back to inline has a ceiling to land on.
        assert_eq!(config.height_percentage, Some(DEFAULT_HEIGHT_PERCENTAGE));
        assert_eq!(config.calculate_height_for(24, Some(3)), 24);
    }

    #[test]
    fn explicit_height_flags_win_over_the_default_ceiling() {
        let explicit = RunOptions {
            height: Some(8),
            ..options()
        };
        let config = build_tui_config(&explicit);
        assert_eq!(config.height, Some(8));
        assert_eq!(config.height_percentage, None);

        let pct = RunOptions {
            height_percentage: Some(25.0),
            ..options()
        };
        assert_eq!(build_tui_config(&pct).height_percentage, Some(25.0));
    }

    #[test]
    fn test_handle_tui_results() {
        let selected = vec![(0, "result1".to_string()), (1, "result2".to_string())];
        let result = handle_tui_results(selected);
        assert_eq!(result, vec!["result1", "result2"]);
    }

    #[test]
    fn test_handle_tui_results_empty() {
        let selected = vec![];
        let result = handle_tui_results(selected);
        assert_eq!(result, Vec::<String>::new());
    }

    #[test]
    fn test_validate_tty_requirements() {
        // This test depends on the actual TTY check implementation
        // We can't easily mock this in a unit test, so we just test that it doesn't panic
        let _result = validate_tty_requirements();
        // If we get here, it didn't panic
    }
}
