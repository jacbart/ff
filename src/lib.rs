//! # ff - Fuzzy Finder Library
//!
//! A fast, lightweight fuzzy finder library with async streaming.
//!
//! ## Features
//! - Async fuzzy matching with streaming
//! - Single-pass subsequence matcher with tiered ranking
//!   (exact > prefix > substring > fuzzy)
//! - Multi-select support
//! - TUI interface with keyboard navigation
//! - Configurable height for the TUI
//!
//! ## Quick Start
//!
//! ```rust
//! use ff::FuzzyFinder;
//!
//! #[tokio::main]
//! async fn main() {
//!     let items = vec!["apple".to_string(), "banana".to_string(), "cherry".to_string()];
//!     let mut finder = FuzzyFinder::with_items_async(items, false).await;
//!     finder.set_query("app".to_string()).await;
//!     let filtered = finder.get_filtered_items();
//!     assert_eq!(filtered.len(), 1);
//! }
//! ```
//!
//! ## Crate features
//!
//! The crate is split so embedders only pay for what they use. The default
//! feature is `cli`, which is everything the `ff` binary needs.
//!
//! | Feature | Enables | Additional dependencies |
//! |---|---|---|
//! | *(none)* | [`FuzzyFinder`] and the scoring API | none |
//! | `tui` | [`run_tui`], [`TuiConfig`], previews | `crossterm`, `libc`, `tokio` |
//! | `input` | `ff::input`: file, directory, stdin, socket, HTTP sources | `libc`, `tokio` |
//! | `cli` | [`cli_main`], the argument parser | `tui` + `input` |
//!
//! ```toml
//! # Scorer only, no terminal code, no dependencies:
//! ff = { version = "2", default-features = false }
//!
//! # Embed the TUI, but feed it your own items:
//! ff = { version = "2", default-features = false, features = ["tui"] }
//! ```

// === Internal Modules ===

/// Command line planning and execution. Requires the `cli` feature.
#[cfg(feature = "cli")]
pub mod cli;
pub mod fuzzy;
/// Usage text for the command line tool. Requires the `cli` feature.
#[cfg(feature = "cli")]
pub mod help;
/// Item sources: files, directories, stdin, unix sockets and HTTP.
/// Requires the `input` feature.
#[cfg(feature = "input")]
pub mod input;
/// Interactive terminal UI. Requires the `tui` feature.
#[cfg(feature = "tui")]
pub mod tui;

#[cfg(feature = "tui")]
use tokio::sync::mpsc;

// === Public API Exports ===

/// Async fuzzy finder with streaming capabilities and tiered scoring.
///
/// Supports async operations, streaming item ingestion, and efficient sorting.
///
/// # Example
/// ```no_run
/// use ff::FuzzyFinder;
/// use tokio;
///
/// #[tokio::main]
/// async fn main() {
///     let items = vec!["apple".to_string(), "banana".to_string()];
///     let mut finder = FuzzyFinder::with_items_async(items, false).await;
///     finder.set_query("app".to_string()).await;
///     let filtered = finder.get_filtered_items();
/// }
/// ```
pub use fuzzy::FuzzyFinder;

/// Run an interactive TUI for fuzzy finding through an mpsc receiver of items.
///
/// - Real-time fuzzy filtering as you type
/// - Keyboard navigation (arrow keys)
/// - Single-select or multi-select modes
/// - Asynchronous item processing via mpsc channel
///
/// # Arguments
/// - `items_receiver`: The mpsc receiver for items to search through
/// - `multi_select`: If `true`, allows selecting multiple items
///
/// # Returns
/// - `Ok(selected_items)`: The list of selected items (index, content) (empty if none selected)
/// - `Err(e)`: An error occurred during TUI operation
#[cfg(feature = "tui")]
pub use tui::run_tui;

/// Run an interactive TUI with custom configuration for height and display mode.
///
/// # Arguments
/// - `items_receiver`: The mpsc receiver for items to search through
/// - `multi_select`: If `true`, allows selecting multiple items
/// - `config`: TUI configuration specifying height and display mode
///
/// # Returns
/// - `Ok(selected_items)`: The list of selected items (index, content) (empty if none selected)
/// - `Err(e)`: An error occurred during TUI operation
#[cfg(feature = "tui")]
pub use tui::run_tui_with_config;

/// Run an interactive TUI that reports its final view state back.
///
/// Same as [`run_tui_with_config`], except that `config` is borrowed and
/// updated: whichever mode `Ctrl+F` left the finder in, and whether `Ctrl+P`
/// left the preview pane open, are written back before it returns. Passing the
/// same config to the next call resumes there instead of starting over — which
/// is how `ff-nav` keeps both settings while you move between directories.
///
/// # Arguments
/// - `items_receiver`: The mpsc receiver for items to search through
/// - `multi_select`: If `true`, allows selecting multiple items
/// - `config`: TUI configuration; the view state is read from and written to it
///
/// # Returns
/// - `Ok(selected_items)`: The list of selected items (index, content) (empty if none selected)
/// - `Err(e)`: An error occurred during TUI operation
#[cfg(feature = "tui")]
pub use tui::run_tui_resumable;

/// Create an mpsc channel for sending items to the TUI.
///
/// # Returns
/// - `(sender, receiver)`: A tuple containing the sender and receiver for the channel
#[cfg(feature = "tui")]
pub use tui::create_items_channel;

/// Configuration for TUI display mode and height.
///
/// # Example
/// ```no_run
/// use ff::TuiConfig;
/// let config = TuiConfig::with_height(10);
/// ```
#[cfg(feature = "tui")]
pub use tui::TuiConfig;

/// Shell dialect for [`TuiConfig::highlight`], which syntax-highlights item
/// text as it is drawn.
///
/// # Example
/// ```no_run
/// use ff::{ShellDialect, TuiConfig};
/// let config = TuiConfig {
///     highlight: ShellDialect::parse("zsh"),
///     ..TuiConfig::with_height(10)
/// };
/// ```
#[cfg(feature = "tui")]
pub use tui::ShellDialect;

/// Per-item indicator that can be displayed alongside items.
///
/// # Example
/// ```no_run
/// use ff::ItemIndicator;
/// let indicator = ItemIndicator::Spinner;
/// let success = ItemIndicator::Success;
/// let custom = ItemIndicator::Text("*".to_string());
/// ```
#[cfg(feature = "tui")]
pub use tui::ItemIndicator;

/// Global status indicator for the TUI prompt line.
///
/// # Example
/// ```no_run
/// use ff::GlobalStatus;
/// let loading = GlobalStatus::Loading(Some("Searching...".to_string()));
/// let ready = GlobalStatus::Ready(Some("Done".to_string()));
/// ```
#[cfg(feature = "tui")]
pub use tui::GlobalStatus;

/// Commands that can be sent to update the TUI state dynamically.
///
/// # Example
/// ```no_run
/// use ff::{TuiCommand, ItemIndicator};
/// let cmd = TuiCommand::AddItem("item".to_string());
/// let cmd_with_indicator = TuiCommand::AddItemWithIndicator("item".to_string(), ItemIndicator::Spinner);
/// let update = TuiCommand::UpdateIndicator("item".to_string(), ItemIndicator::Success);
/// ```
#[cfg(feature = "tui")]
pub use tui::TuiCommand;

/// Create an mpsc channel for sending commands (items with indicators) to the TUI.
#[cfg(feature = "tui")]
pub use tui::create_command_channel;

/// Run an interactive TUI with command channel support for per-item indicators.
///
/// This is the extended version that supports dynamic per-item indicators.
///
/// # Arguments
/// - `command_receiver`: The mpsc receiver for TuiCommand messages
/// - `multi_select`: If `true`, allows selecting multiple items
/// - `config`: TUI configuration specifying height and display mode
///
/// # Returns
/// - `Ok(selected_items)`: The list of selected items (index, content) (empty if none selected)
/// - `Err(e)`: An error occurred during TUI operation
#[cfg(feature = "tui")]
pub use tui::run_tui_with_indicators;

/// Run an interactive TUI with per-item indicators that reports its final view
/// state back.
///
/// [`run_tui_with_indicators`] and [`run_tui_resumable`] crossed: items carry
/// decoration, *and* `config` is borrowed so the fullscreen mode and the preview
/// pane survive into the next call. `ff-nav` needs both at once — it decorates
/// every row with an icon, a type color and a size/time column, and it runs one
/// pass per directory.
///
/// # Arguments
/// - `command_receiver`: The mpsc receiver for TuiCommand messages
/// - `multi_select`: If `true`, allows selecting multiple items
/// - `config`: TUI configuration; the view state is read from and written to it
///
/// # Returns
/// - `Ok(selected_items)`: The list of selected items (index, content) (empty if none selected)
/// - `Err(e)`: An error occurred during TUI operation
#[cfg(feature = "tui")]
pub use tui::run_tui_with_indicators_resumable;

/// Terminal color, re-exported from `crossterm` so that building an
/// [`ItemIndicator`] does not force a direct dependency on it.
#[cfg(feature = "tui")]
pub use crossterm::style::Color;

/// Preview state for the fuzzy finder TUI.
#[cfg(feature = "tui")]
pub use tui::PreviewState;

/// Bounded cache of rendered previews, carried across resumable runs through
/// [`TuiConfig::preview_cache`].
#[cfg(feature = "tui")]
pub use tui::PreviewCache;

/// Result of a preview command execution.
#[cfg(feature = "tui")]
pub use tui::PreviewResult;

/// A finished preview run, tagged with the item it describes.
#[cfg(feature = "tui")]
pub use tui::PreviewUpdate;

/// Preview rule: command template + optional extension filter.
#[cfg(feature = "tui")]
pub use tui::PreviewRule;

/// A session handle for the fuzzy finder, allowing asynchronous item ingestion.
///
/// This struct provides a high-level interface to the fuzzy finder TUI,
/// allowing you to push items asynchronously while the TUI is running.
///
/// # Example
/// ```no_run
/// use ff::FuzzyFinderSession;
/// use tokio;
///
/// #[tokio::main]
/// async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
///     // Start the session
///     let (session, tui_future) = FuzzyFinderSession::new(true);
///
///     // Spawn the TUI runner
///     let runner = tokio::spawn(tui_future);
///
///     // Push items asynchronously
///     session.add("apple").await?;
///     session.add("banana").await?;
///
///     // Wait for result
///     let result = runner.await??;
///     Ok(())
/// }
/// ```
/// Common return type for fuzzy finder sessions.
#[cfg(feature = "tui")]
pub type SessionResult = Result<Vec<(usize, String)>, Box<dyn std::error::Error + Send + Sync>>;

#[cfg(feature = "tui")]
pub struct FuzzyFinderSession {
    sender: mpsc::Sender<String>,
}

#[cfg(feature = "tui")]
impl FuzzyFinderSession {
    /// Start a new fuzzy finder session with default configuration.
    ///
    /// Returns a tuple containing:
    /// 1. The session handle (for adding items)
    /// 2. A future that runs the TUI (must be awaited or spawned)
    pub fn new(multi_select: bool) -> (Self, impl std::future::Future<Output = SessionResult>) {
        Self::with_config(multi_select, TuiConfig::default())
    }

    /// Start a new session with custom configuration.
    pub fn with_config(
        multi_select: bool,
        config: TuiConfig,
    ) -> (Self, impl std::future::Future<Output = SessionResult>) {
        let (sender, receiver) = tui::create_items_channel();
        (
            Self { sender },
            tui::run_tui_with_config(receiver, multi_select, config),
        )
    }

    /// Add a single item to the finder.
    pub async fn add(&self, item: impl Into<String>) -> Result<(), mpsc::error::SendError<String>> {
        self.sender.send(item.into()).await
    }

    /// Add multiple items to the finder.
    pub async fn add_batch<I>(&self, items: I) -> Result<(), mpsc::error::SendError<String>>
    where
        I: IntoIterator,
        I::Item: Into<String>,
    {
        for item in items {
            self.sender.send(item.into()).await?;
        }
        Ok(())
    }
}

/// A session handle for the fuzzy finder with per-item indicator support.
///
/// This struct provides a high-level interface to the fuzzy finder TUI,
/// allowing you to push items with dynamic indicators.
///
/// # Example
/// ```no_run
/// use ff::{FuzzyFinderWithIndicators, ItemIndicator};
/// use tokio;
///
/// #[tokio::main]
/// async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
///     // Start the session
///     let (session, tui_future) = FuzzyFinderWithIndicators::new(true);
///
///     // Spawn the TUI runner
///     let runner = tokio::spawn(tui_future);
///
///     // Add items with indicators
///     session.add_with_indicator("task1", ItemIndicator::Spinner).await?;
///     session.add("task2").await?;
///     
///     // Update indicator later
///     session.set_indicator("task1", ItemIndicator::Success).await?;
///
///     // Wait for result
///     let result = runner.await??;
///     Ok(())
/// }
/// ```
#[cfg(feature = "tui")]
pub struct FuzzyFinderWithIndicators {
    sender: mpsc::Sender<TuiCommand>,
}

#[cfg(feature = "tui")]
impl FuzzyFinderWithIndicators {
    /// Start a new fuzzy finder session with indicator support.
    ///
    /// Returns a tuple containing:
    /// 1. The session handle (for adding items and updating indicators)
    /// 2. A future that runs the TUI (must be awaited or spawned)
    pub fn new(multi_select: bool) -> (Self, impl std::future::Future<Output = SessionResult>) {
        Self::with_config(multi_select, TuiConfig::default())
    }

    /// Start a new session with custom configuration.
    pub fn with_config(
        multi_select: bool,
        config: TuiConfig,
    ) -> (Self, impl std::future::Future<Output = SessionResult>) {
        let (sender, receiver) = tui::create_command_channel();
        (
            Self { sender },
            tui::run_tui_with_indicators(receiver, multi_select, config),
        )
    }

    /// Add a single item to the finder (no indicator).
    pub async fn add(
        &self,
        item: impl Into<String>,
    ) -> Result<(), mpsc::error::SendError<TuiCommand>> {
        self.sender.send(TuiCommand::AddItem(item.into())).await
    }

    /// Add a single item with an indicator.
    pub async fn add_with_indicator(
        &self,
        item: impl Into<String>,
        indicator: ItemIndicator,
    ) -> Result<(), mpsc::error::SendError<TuiCommand>> {
        self.sender
            .send(TuiCommand::AddItemWithIndicator(item.into(), indicator))
            .await
    }

    /// Update the indicator for an existing item.
    pub async fn set_indicator(
        &self,
        item: impl Into<String>,
        indicator: ItemIndicator,
    ) -> Result<(), mpsc::error::SendError<TuiCommand>> {
        self.sender
            .send(TuiCommand::UpdateIndicator(item.into(), indicator))
            .await
    }

    /// Clear the indicator for an item.
    pub async fn clear_indicator(
        &self,
        item: impl Into<String>,
    ) -> Result<(), mpsc::error::SendError<TuiCommand>> {
        self.sender
            .send(TuiCommand::UpdateIndicator(
                item.into(),
                ItemIndicator::None,
            ))
            .await
    }

    /// Set the global status indicator.
    pub async fn set_global_status(
        &self,
        status: GlobalStatus,
    ) -> Result<(), mpsc::error::SendError<TuiCommand>> {
        self.sender.send(TuiCommand::SetGlobalStatus(status)).await
    }

    /// Add multiple items to the finder.
    pub async fn add_batch<I>(&self, items: I) -> Result<(), mpsc::error::SendError<TuiCommand>>
    where
        I: IntoIterator,
        I::Item: Into<String>,
    {
        for item in items {
            self.sender.send(TuiCommand::AddItem(item.into())).await?;
        }
        Ok(())
    }
}

// === Public Functions ===

/// Get build information including version and build timestamp.
/// Returns a string like: ff v0.1.0 (built: 2024-07-11)
pub fn get_build_info() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let build_timestamp = option_env!("FF_BUILD_TIMESTAMP").unwrap_or("");
    let date = if build_timestamp.chars().all(|c| c.is_ascii_digit()) && !build_timestamp.is_empty()
    {
        // Parse as unix timestamp
        if let Ok(ts) = build_timestamp.parse::<i64>() {
            timestamp_to_date(ts)
        } else {
            build_timestamp.to_string()
        }
    } else if build_timestamp.contains('T') {
        build_timestamp.split('T').next().unwrap_or("").to_string()
    } else {
        build_timestamp.to_string()
    };
    if date.is_empty() {
        format!("ff v{version}")
    } else {
        format!("ff v{version} (built: {date})")
    }
}

/// Convert Unix timestamp to YYYY-MM-DD format
fn timestamp_to_date(timestamp: i64) -> String {
    let (year, month, day, _, _, _) = civil_from_epoch(timestamp);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Convert a Unix timestamp to `YYYY-MM-DD HH:MM:SSZ`.
///
/// UTC, not local time: converting to local needs `libc::localtime_r`, and
/// `unsafe` is confined to three files (see hard rule 7 in `AGENTS.md`).
#[cfg(feature = "tui")]
pub(crate) fn format_epoch_utc(timestamp: i64) -> String {
    let (year, month, day, hour, minute, second) = civil_from_epoch(timestamp);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}Z")
}

/// Break a Unix timestamp into its civil parts, in UTC.
///
/// Walks years and months rather than using the usual closed-form algorithm:
/// this is called once per build-info string and once per rendered log record,
/// so clarity beats cleverness. Pre-epoch timestamps clamp to the epoch.
pub(crate) fn civil_from_epoch(timestamp: i64) -> (i64, u32, u32, u32, u32, u32) {
    let timestamp = timestamp.max(0);
    let seconds_of_day = timestamp % 86400;
    let (hour, minute, second) = (
        (seconds_of_day / 3600) as u32,
        ((seconds_of_day % 3600) / 60) as u32,
        (seconds_of_day % 60) as u32,
    );
    let days_since_epoch = timestamp / 86400;
    let mut year = 1970;
    let mut days_in_year = 365;
    let mut remaining_days = days_since_epoch;
    while remaining_days >= days_in_year {
        remaining_days -= days_in_year;
        year += 1;
        days_in_year = if is_leap_year(year) { 366 } else { 365 };
    }
    let mut month = 1;
    let mut day = 1;
    let days_in_month = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    for (i, &days) in days_in_month.iter().enumerate() {
        let days_this_month = if i == 1 && is_leap_year(year) {
            29
        } else {
            days
        };
        if remaining_days >= days_this_month {
            remaining_days -= days_this_month;
            month += 1;
        } else {
            day += remaining_days as u32;
            break;
        }
    }
    (year, month, day, hour, minute, second)
}

fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

#[cfg(feature = "cli")]
pub use cli::cli_main;

// === Tests ===
#[cfg(test)]
mod tests;
