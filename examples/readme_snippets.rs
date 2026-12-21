//! Compile-check for the Rust snippets in docs/LIBRARY.md.
//!
//! That file is not pulled in as a doctest (no `#![doc = include_str!(...)]`),
//! which is how a `TuiConfig` literal with a missing field survived a release.
//! Each function below mirrors one LIBRARY.md code block; `cargo build --examples`
//! -- which CI already runs via `clippy --all-targets` -- now fails if one of
//! them drifts from the API. Keep them in sync with docs/LIBRARY.md.

use ff::{
    Color, FuzzyFinderSession, FuzzyFinderWithIndicators, GlobalStatus, ItemIndicator, TuiConfig,
};

type Error = Box<dyn std::error::Error + Send + Sync>;

/// LIBRARY.md -> Basic session
async fn basic_session() -> Result<(), Error> {
    let (session, tui_future) = FuzzyFinderSession::new(true);
    let runner = tokio::spawn(tui_future);

    session.add("apple").await?;
    session.add("banana").await?;
    session.add_batch(vec!["cherry", "date"]).await?;

    let result = runner.await??;
    println!("Selected: {result:?}");
    Ok(())
}

/// LIBRARY.md -> Per-item indicators
async fn with_indicators() -> Result<(), Error> {
    let (session, tui_future) = FuzzyFinderWithIndicators::new(true);
    let runner = tokio::spawn(tui_future);

    session
        .add_with_indicator("task1", ItemIndicator::Spinner)
        .await?;
    session
        .add_with_indicator("task2", ItemIndicator::Spinner)
        .await?;
    session.add("task3").await?;

    session
        .set_indicator("task1", ItemIndicator::Success)
        .await?;
    session.set_indicator("task2", ItemIndicator::Error).await?;
    session
        .set_global_status(GlobalStatus::Ready(Some("All done!".into())))
        .await?;

    let result = runner.await??;
    println!("Selected: {result:?}");
    Ok(())
}

/// LIBRARY.md -> Per-item indicators -> Available indicators
fn indicator_variants() -> Vec<ItemIndicator> {
    vec![
        ItemIndicator::Spinner,
        ItemIndicator::Success,
        ItemIndicator::Error,
        ItemIndicator::Warning,
        ItemIndicator::Text("custom".into()),
        ItemIndicator::ColoredText("custom".into(), Color::Green),
        ItemIndicator::None,
    ]
}

/// LIBRARY.md -> Configuration
fn configuration() -> TuiConfig {
    TuiConfig {
        fullscreen: false,
        // A ceiling, not a fixed size: the box shrinks to fit the items once
        // they have all arrived. See `TuiConfig::calculate_height_for`.
        height: Some(10),
        height_percentage: None,
        show_help_text: true,
        show_loading_indicator: true,
        loading_message: Some("Loading...".into()),
        ready_message: Some("Ready".into()),
        preview_rules: vec![],
        preview_auto: false,
        // `None` for the default `"> "`.
        prompt: None,
        // Starts unfiltered; a non-empty string pre-fills the query.
        initial_query: String::new(),
        // Prompt on top; `true` moves it to the last row, list above.
        bottom: false,
        // Plain rows; `ShellDialect::parse("zsh")` highlights them as shell.
        highlight: None,
        // Stay on the newest item as items stream in, for live log sources.
        // Any cursor move pauses it; End or Ctrl+T re-attaches to the tail.
        follow: false,
        // Previews rendered by earlier resumable runs; default to start cold.
        preview_cache: ff::PreviewCache::default(),
    }
}

/// LIBRARY.md -> Log rendering
fn log_rendering() {
    use ff::tui::{LogLevel, detect_level, logview};

    let line = r#"{"PRIORITY":"3","MESSAGE":"upstream timed out"}"#;
    assert_eq!(detect_level(line), LogLevel::Error);

    // Pre-wrapped to 60 columns: one StyledLine per display row.
    let rows = logview::render(line, 60);
    assert!(!rows.is_empty());
}

/// Nothing here should actually run -- opening a TUI from `cargo build` would
/// be rude -- so this only has to typecheck and link.
fn main() {
    log_rendering();
    if std::env::args().len() > 100_000 {
        let _ = indicator_variants();
        let (_session, _future) = FuzzyFinderSession::with_config(true, configuration());
        drop(basic_session());
        drop(with_indicators());
    }
    println!("README snippets compile");
}
