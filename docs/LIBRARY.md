# Using ff as a library

`ff` is a Rust crate as well as a pair of binaries. Add it, hand it items,
and get back what the user picked -- the same engine and TUI the CLI uses.

It is not on crates.io -- the `ff` name there is an unrelated finite-field
crate, so `cargo add ff` fetches the wrong library. Depend on the git repo:

```toml
[dependencies]
ff = { git = "https://github.com/jacbart/ff" }
```

The reference is `cargo doc --no-deps --open`; this page is the tour.
[`ARCHITECTURE.md`](ARCHITECTURE.md) covers what is happening underneath, and
`examples/readme_snippets.rs` compile-checks every snippet below.

## One thing to know first

**The library default differs from the CLI default.** `TuiConfig::default()` is
**fullscreen**, so `run_tui`, `FuzzyFinderSession::new` and
`FuzzyFinderWithIndicators::new` take the whole terminal. The CLI starts inline
unless given `--fullscreen`. Either way `Ctrl+F` switches at runtime; to start
inline, build a config as in [Configuration](#configuration).

## Basic session

```rust
use ff::FuzzyFinderSession;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (session, tui_future) = FuzzyFinderSession::new(true);
    let runner = tokio::spawn(tui_future);

    session.add("apple").await?;
    session.add("banana").await?;
    session.add_batch(vec!["cherry", "date"]).await?;

    let result = runner.await??;
    println!("Selected: {:?}", result);
    Ok(())
}
```

## Per-item indicators

For tasks that need status indicators on each item (e.g., showing progress):

```rust
use ff::{FuzzyFinderWithIndicators, ItemIndicator, GlobalStatus};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (session, tui_future) = FuzzyFinderWithIndicators::new(true);
    let runner = tokio::spawn(tui_future);

    session.add_with_indicator("task1", ItemIndicator::Spinner).await?;
    session.add_with_indicator("task2", ItemIndicator::Spinner).await?;
    session.add("task3").await?;

    session.set_indicator("task1", ItemIndicator::Success).await?;
    session.set_indicator("task2", ItemIndicator::Error).await?;
    session.set_global_status(GlobalStatus::Ready(Some("All done!".into()))).await?;

    let result = runner.await??;
    println!("Selected: {:?}", result);
    Ok(())
}
```

**Available indicators:**
- `ItemIndicator::Spinner` -- animated spinner
- `ItemIndicator::Success` -- green checkmark
- `ItemIndicator::Error` -- red X
- `ItemIndicator::Warning` -- yellow warning
- `ItemIndicator::Text(String)` -- custom text
- `ItemIndicator::ColoredText(String, Color)` -- custom colored text
- `ItemIndicator::Decorated { .. }` -- a colored glyph, a color for the item text
  itself, and a dimmed right-aligned trailing column. The trailing column sits
  outside the matched text, so it can hold metadata the query should not see --
  this is what gives `ff-nav` its icons, type colors and size/time columns. It is
  dropped rather than truncated when the pane is too narrow.
- `ItemIndicator::None` -- no indicator

`Color` is re-exported as `ff::Color`, so building one of these needs no direct
dependency on crossterm.

## Configuration

```rust
use ff::{TuiConfig, FuzzyFinderSession};

let config = TuiConfig {
    fullscreen: false,
    // A ceiling, not a fixed size: the box shrinks to fit the items once they
    // have all arrived. See `TuiConfig::calculate_height_for`.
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
};

let (session, tui_future) = FuzzyFinderSession::with_config(true, config);
```

## Log rendering

The renderer behind `ff --logs` is a pair of pure functions, usable on their own
— `detect_level` to tint a row, `logview::render` to format one record into
`StyledLine`s wrapped to a width you choose:

```rust
use ff::tui::{LogLevel, detect_level, logview};

let line = r#"{"PRIORITY":"3","MESSAGE":"upstream timed out"}"#;
assert_eq!(detect_level(line), LogLevel::Error);

// Pre-wrapped to 60 columns: one StyledLine per display row.
let rows = logview::render(line, 60);
assert!(!rows.is_empty());
```

To get the same preview inside your own finder, add the `logs` rule
(`PreviewRule::parse("logs")`) — `run_event_loop` renders it in-process rather
than spawning anything.

## Feature flags

Default features are `["cli"]`, so a plain dependency behaves as you would expect.
A consumer that only wants the matcher can opt out and pull in nothing at all:

```toml
[dependencies]
ff = { version = "2", default-features = false }           # just `fuzzy`, zero deps
ff = { version = "2", default-features = false, features = ["tui"] }
```

`FuzzyFinder` and `fuzzy::{score_match, score_batch, ...}` are always available.
The TUI surface -- `run_tui`, `TuiConfig`, `TuiCommand`, `PreviewState`, both
session handles -- needs `tui`. See [`ARCHITECTURE.md` §1.1](ARCHITECTURE.md#11-cargo-features).
