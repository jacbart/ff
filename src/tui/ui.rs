use crate::fuzzy::FuzzyFinder;
use crate::tui::buffer::ScreenBuffer;
use crate::tui::controls::Action;
use crate::tui::events;
use crate::tui::layout;
use crate::tui::logview;
use crate::tui::preview::{
    LOGS_SENTINEL, PreviewResult, PreviewState, PreviewTask, PreviewUpdate, build_preview_command,
    match_rule, parse_ansi_output, render_preview_to_buffer, spawn_preview_task,
};
use crate::tui::shellsyntax::{ShellDialect, ShellHighlighter, SyntaxSpan};
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{self, Event},
    execute,
    style::Color,
    terminal::{Clear, ClearType, disable_raw_mode, enable_raw_mode, size},
};
use std::{
    collections::HashMap,
    io::{self, Write},
    mem,
    time::Instant,
};
use tokio::sync::mpsc;

/// Columns of gap between an item's name and its right-aligned trailing column.
const TRAILING_GAP: u16 = 2;
/// Name columns that must survive before a trailing column is worth drawing at
/// all. Below this the column is dropped so the names stay readable.
const MIN_NAME_COLS: u16 = 12;

/// Marks the row under the cursor, in column 0 of every row.
///
/// A bar in the gutter rather than a background across the row: a background
/// has to assume what colour the terminal already is, and a dark bar under dark
/// text on a light theme is unreadable. This reads the same either way.
const CURSOR_BAR: char = '▌';
const CURSOR_BAR_COLOR: Color = Color::Cyan;

/// Colour for the characters the query matched, on every row.
const MATCH_COLOR: Color = Color::Cyan;

/// Built-in spinner frames (Braille dots pattern)
const SPINNER_FRAMES: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

/// Global status indicator state
#[derive(Debug, Clone, Default)]
pub enum GlobalStatus {
    /// Show a spinning indicator with optional message
    Loading(Option<String>),
    /// Show a static message (e.g., "Done", "Ready")
    Ready(Option<String>),
    /// Custom static text
    Custom(String),
    /// No indicator shown
    #[default]
    Hidden,
}

/// Per-item indicator that can be displayed alongside items
#[derive(Debug, Clone, PartialEq, Default)]
pub enum ItemIndicator {
    /// Spinning indicator (animated)
    Spinner,
    /// Static text indicator
    Text(String),
    /// Colored text indicator
    ColoredText(String, Color),
    /// Success indicator (checkmark)
    Success,
    /// Error indicator (x mark)
    Error,
    /// Warning indicator
    Warning,
    /// A fully decorated row: a colored glyph in the indicator slot, a color for
    /// the item text itself, and a dimmed right-aligned trailing column.
    ///
    /// Unlike the other variants this styles the *item*, not just the prefix.
    /// The trailing column is drawn outside the matched text, so it is never
    /// scored and never carries match highlighting -- which is the point: it can
    /// hold metadata like sizes and dates without the query matching against it.
    ///
    /// The column is dropped entirely when the pane is too narrow to hold it and
    /// a usable amount of name, so decorations degrade rather than truncate. An
    /// empty `trailing` reserves nothing.
    Decorated {
        /// Glyph for the two-column indicator slot: drawn as-is, then a space.
        glyph: String,
        /// Color for `glyph`.
        glyph_color: Color,
        /// Color for the item text on non-cursor rows. `None` leaves it default.
        text_color: Option<Color>,
        /// Whether the item text is bold on non-cursor rows.
        bold: bool,
        /// Right-aligned, dimmed metadata. Empty means no column at all.
        trailing: String,
    },
    /// No indicator
    #[default]
    None,
}

/// Commands that can be sent to update the TUI state
#[derive(Debug, Clone)]
pub enum TuiCommand {
    /// Add a new item
    AddItem(String),
    /// Add a new item with an indicator
    AddItemWithIndicator(String, ItemIndicator),
    /// Update indicator for an existing item
    UpdateIndicator(String, ItemIndicator),
    /// Set global status
    SetGlobalStatus(GlobalStatus),
}

/// Configuration for TUI display mode and height
#[derive(Debug, Clone)]
pub struct TuiConfig {
    /// Whether to use fullscreen mode.
    ///
    /// Defaults to `true` here, unlike the CLI, which starts inline unless
    /// given `--fullscreen`. Either way `Ctrl+F` switches at runtime, so this
    /// is a starting mode rather than a fixed one.
    pub fullscreen: bool,
    /// Fixed height in lines (non-fullscreen mode)
    pub height: Option<u16>,
    /// Height as percentage of terminal (non-fullscreen mode)
    pub height_percentage: Option<f32>,
    /// Whether to show help/instructions text at the bottom
    pub show_help_text: bool,
    /// Whether to show a loading spinner while items are being received
    pub show_loading_indicator: bool,
    /// Custom loading message (shown next to spinner)
    pub loading_message: Option<String>,
    /// Custom ready message (shown when loading is complete)
    pub ready_message: Option<String>,
    /// Preview rules (scanned in order; empty exts = default)
    pub preview_rules: Vec<crate::tui::preview::PreviewRule>,
    /// Whether the preview pane starts visible.
    ///
    /// `Ctrl+P` toggles it from there. [`run_tui_resumable`] also *reports*
    /// the pane through this field, writing back whether it was open when the
    /// finder exited.
    pub preview_auto: bool,
    /// Text drawn to the left of the query, or `None` for the default `"> "`.
    ///
    /// Counted in `char`s, not display columns, so a double-width glyph here
    /// shifts the query one column into its right half. Prefer single-width
    /// characters -- a Nerd Font glyph rather than an emoji.
    pub prompt: Option<String>,
    /// Query the finder starts with; empty starts unfiltered.
    ///
    /// A *starting* value only: it is typed into the query as if you had typed
    /// it, so backspace shortens it and Esc clears it, and nothing brings it
    /// back. Shell widgets use this to carry the command line into the finder
    /// (see `shell/ff-history.zsh`).
    pub initial_query: String,
    /// Draw the prompt on the *last* row with the list above it, fzf's default
    /// layout, instead of the prompt on top.
    ///
    /// The cursor still starts on the best match, which is then the row
    /// adjacent to the prompt, and `Up`/`Down` follow the visual direction --
    /// so `Up` walks away from the prompt, the way it does at a bare shell
    /// prompt. That is what the `C-r` history widget wants.
    pub bottom: bool,
    /// Shell dialect to syntax-highlight item text as, or `None` for plain
    /// rows.
    ///
    /// Highlighting is applied when a row is *drawn*: the stored item keeps the
    /// text it arrived with, so matching, `--filter` and stdout are untouched
    /// by it. The `C-r` widgets pass their own shell.
    pub highlight: Option<ShellDialect>,
    /// Keep the cursor on the newest item as items stream in.
    ///
    /// For live log sources (`docker logs -f`, `journalctl -f`): without it the
    /// cursor stays on the first item while the list grows unseen below. Any
    /// cursor move pauses following so a record can be read; `End` or `Ctrl+T`
    /// re-attaches to the tail. Pausing never stops *ingest*, only the
    /// auto-scroll, which is what lets `End` jump to the true tail.
    ///
    /// Setting this also orders results chronologically rather than by match
    /// rank, so that the last row is always the newest item -- see
    /// `FuzzyFinder::new_lean_chronological`.
    pub follow: bool,
    /// Previews rendered by earlier runs of this config.
    ///
    /// The resumable entry points seed the pane from it and write it back on
    /// exit, so a session that swaps item lists (`ff-nav` changing directory)
    /// keeps the previews it already paid for. Bounded; see
    /// [`PreviewCache`](crate::tui::preview::PreviewCache). Leave it defaulted
    /// to start cold.
    pub preview_cache: crate::tui::preview::PreviewCache,
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self {
            fullscreen: true,
            height: None,
            height_percentage: None,
            show_help_text: true,
            show_loading_indicator: true,
            loading_message: None,
            ready_message: None,
            preview_rules: Vec::new(),
            preview_auto: false,
            prompt: None,
            initial_query: String::new(),
            bottom: false,
            highlight: None,
            follow: false,
            preview_cache: crate::tui::preview::PreviewCache::default(),
        }
    }
}

impl TuiConfig {
    /// Create a new TUI configuration
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a configuration with fixed height
    pub fn with_height(height: u16) -> Self {
        Self {
            fullscreen: false,
            height: Some(height),
            ..Self::default()
        }
    }

    /// Create a configuration with height as percentage
    pub fn with_height_percentage(percentage: f32) -> Self {
        Self {
            fullscreen: false,
            height_percentage: Some(percentage),
            ..Self::default()
        }
    }

    /// Create a fullscreen configuration
    pub fn fullscreen() -> Self {
        Self::default()
    }

    /// The largest box this configuration may ever occupy.
    ///
    /// `height` and `height_percentage` are a *ceiling*, not a fixed size: the
    /// box shrinks to fit the items once their number is known.
    pub fn max_height(&self, terminal_height: u16) -> u16 {
        if self.fullscreen {
            terminal_height
        } else if let Some(height) = self.height {
            height.min(terminal_height)
        } else if let Some(percentage) = self.height_percentage {
            let calculated = (terminal_height as f32 * percentage / 100.0) as u16;
            calculated.max(1).min(terminal_height)
        } else {
            terminal_height
        }
    }

    /// Rows spent on chrome rather than items: the prompt, plus the help line.
    fn chrome_rows(&self) -> u16 {
        if self.show_help_text { 2 } else { 1 }
    }

    /// Height for a known number of items.
    ///
    /// While items are still streaming in, `item_count` is `None` and the full
    /// [`max_height`](Self::max_height) is reserved, so the box never has to
    /// grow — and therefore never has to re-reserve rows — mid-stream. Once the
    /// stream ends, the box shrinks to whatever the items actually need.
    ///
    /// The count is the *total* number of items, not the number currently
    /// matching the query: the box stays put while you type instead of
    /// reflowing on every keystroke.
    pub fn calculate_height_for(&self, terminal_height: u16, item_count: Option<usize>) -> u16 {
        let max = self.max_height(terminal_height);
        match item_count {
            None => max,
            Some(count) if !self.fullscreen => {
                let items = u16::try_from(count).unwrap_or(u16::MAX);
                items.saturating_add(self.chrome_rows()).min(max).max(1)
            }
            Some(_) => max,
        }
    }

    /// Calculate the actual height based on terminal size.
    ///
    /// Equivalent to [`calculate_height_for`](Self::calculate_height_for) with
    /// an unknown item count, i.e. the maximum.
    pub fn calculate_height(&self, terminal_height: u16) -> u16 {
        self.calculate_height_for(terminal_height, None)
    }
}

/// Run an async interactive TUI for fuzzy finding through an mpsc receiver of items.
pub async fn run_tui(
    items_receiver: mpsc::Receiver<String>,
    multi_select: bool,
) -> Result<Vec<(usize, String)>, Box<dyn std::error::Error + Send + Sync>> {
    run_tui_with_config(items_receiver, multi_select, TuiConfig::default()).await
}

/// Run an async interactive TUI with custom configuration for height and display mode.
pub async fn run_tui_with_config(
    items_receiver: mpsc::Receiver<String>,
    multi_select: bool,
    mut config: TuiConfig,
) -> Result<Vec<(usize, String)>, Box<dyn std::error::Error + Send + Sync>> {
    run_event_loop(ItemFeed::Plain(items_receiver), multi_select, &mut config).await
}

/// Like [`run_tui_with_config`], but resumable: the final view state is written
/// back into `config`.
///
/// `Ctrl+F` and `Ctrl+P` are per-run state, so a caller that runs the finder
/// repeatedly -- `ff-nav` runs one pass per directory -- otherwise resets both
/// on every pass. Feeding the same `config` into the next call picks up where
/// this one left off: [`fullscreen`](TuiConfig::fullscreen) holds the mode and
/// [`preview_auto`](TuiConfig::preview_auto) whether the pane was open.
pub async fn run_tui_resumable(
    items_receiver: mpsc::Receiver<String>,
    multi_select: bool,
    config: &mut TuiConfig,
) -> Result<Vec<(usize, String)>, Box<dyn std::error::Error + Send + Sync>> {
    run_event_loop(ItemFeed::Plain(items_receiver), multi_select, config).await
}

/// Result of a non-blocking channel read.
enum TryNext {
    /// A message was available.
    Item(TuiCommand),
    /// The channel is currently empty.
    Empty,
    /// Every sender has been dropped.
    Disconnected,
}

/// Per-item decoration, stored without a second copy of the item text.
///
/// Decoration that arrives *with* an item is keyed by the item's original index,
/// because items arrive in order and that index is what every read already has
/// to hand. This used to be one `HashMap<String, ItemIndicator>`, which meant a
/// full copy of every decorated line — unaffordable for `--logs`, where every
/// line of a stream is decorated — and silently collapsed duplicate lines onto a
/// single entry.
///
/// `UpdateIndicator` names its item by text, so that path keeps a map, holding
/// only the items a caller actually named. A text entry wins over an index entry:
/// it is always the later, deliberate override. Clearing stores
/// `ItemIndicator::None` rather than removing, so the clear wins too instead of
/// letting the add-time decoration reappear.
#[derive(Default)]
struct Indicators {
    by_index: Vec<Option<ItemIndicator>>,
    by_text: HashMap<String, ItemIndicator>,
    /// Spinners in `by_index`, so the animation tick is O(1) rather than a scan
    /// of the corpus. An item added as a spinner and later overridden by text
    /// stays counted, which costs an idle repaint the diff renderer turns into
    /// zero bytes — not worth a reverse index to avoid.
    indexed_spinners: usize,
}

impl Indicators {
    /// Record decoration that arrived with the item at `index`.
    fn set_at(&mut self, index: usize, indicator: ItemIndicator) {
        if index >= self.by_index.len() {
            self.by_index.resize(index + 1, None);
        }
        if matches!(self.by_index[index], Some(ItemIndicator::Spinner)) {
            self.indexed_spinners -= 1;
        }
        if indicator == ItemIndicator::Spinner {
            self.indexed_spinners += 1;
        }
        self.by_index[index] = Some(indicator);
    }

    /// Apply an `UpdateIndicator`, which names its item by text.
    fn set_by_text(&mut self, item: String, indicator: ItemIndicator) {
        self.by_text.insert(item, indicator);
    }

    /// The decoration in force for a row, if any.
    fn get(&self, original_index: Option<usize>, item: &str) -> Option<&ItemIndicator> {
        self.by_text
            .get(item)
            .or_else(|| original_index.and_then(|i| self.by_index.get(i)?.as_ref()))
    }

    fn any_spinner(&self) -> bool {
        self.indexed_spinners > 0
            || self
                .by_text
                .values()
                .any(|i| matches!(i, ItemIndicator::Spinner))
    }
}

/// Item source for the event loop.
///
/// The TUI has two public entry points: a plain item channel, and a command
/// channel with per-item indicators and a global status line. Both drive the
/// same loop; this adapter hides the difference.
enum ItemFeed {
    /// Items without indicators.
    Plain(mpsc::Receiver<String>),
    /// Items and indicator/status commands.
    Command(mpsc::Receiver<TuiCommand>),
}

impl ItemFeed {
    /// Read one message without blocking.
    fn try_next(&mut self) -> TryNext {
        match self {
            ItemFeed::Plain(receiver) => match receiver.try_recv() {
                Ok(item) => TryNext::Item(TuiCommand::AddItem(item)),
                Err(mpsc::error::TryRecvError::Empty) => TryNext::Empty,
                Err(mpsc::error::TryRecvError::Disconnected) => TryNext::Disconnected,
            },
            ItemFeed::Command(receiver) => match receiver.try_recv() {
                Ok(command) => TryNext::Item(command),
                Err(mpsc::error::TryRecvError::Empty) => TryNext::Empty,
                Err(mpsc::error::TryRecvError::Disconnected) => TryNext::Disconnected,
            },
        }
    }
}

/// Run the async interactive TUI.
///
/// Single implementation behind [`run_tui_with_config`] and
/// [`run_tui_with_indicators`]: `feed` decides which channel is drained, and
/// everything else — layout, preview, key handling, terminal restoration — is
/// shared.
async fn run_event_loop(
    mut feed: ItemFeed,
    multi_select: bool,
    config: &mut TuiConfig,
) -> Result<Vec<(usize, String)>, Box<dyn std::error::Error + Send + Sync>> {
    // Lean mode: refiltering, sorting and highlight positions are deferred to
    // the reads below, so they are paid once per frame and only for the rows
    // actually drawn.
    // A follow session orders by ingest order so the last row is always the
    // newest item; see `FuzzyFinder::new_lean_chronological`.
    let mut fuzzy_finder = if config.follow {
        FuzzyFinder::new_lean_chronological(multi_select)
    } else {
        FuzzyFinder::new_lean(multi_select)
    };
    // Seeding the query before any item has arrived is the cheap end of
    // `set_query`: there is nothing to match against yet, and the items that
    // stream in afterwards are filtered as they land, exactly as they would be
    // had the query been typed mid-stream.
    if !config.initial_query.is_empty() {
        fuzzy_finder.set_query(config.initial_query.clone()).await;
    }
    let mut stdout = io::stderr();

    let mut item_indicators = Indicators::default();
    // Items arrive in order, so the nth one received is original index n-1 --
    // which is how `Indicators` keys decoration without copying item text.
    let mut items_received = 0usize;
    let mut global_status = GlobalStatus::Loading(None);

    // Enable raw mode and hide cursor
    enable_raw_mode()?;
    execute!(stdout, Hide)?;

    // Inline mode has to know which row it starts on, so that the box opens
    // under the caller's prompt and the cursor lands back on it afterwards. Only
    // if the terminal never answers (see `layout::cursor_position`) is the box
    // reserved at the bottom of the screen instead.
    //
    // `config.fullscreen` is live state from here on: Ctrl+F flips it, so every
    // branch below has to read the field rather than a copy taken at startup.
    let mut original_cursor = (0, 0);
    let mut reserve_rows = false;
    if !config.fullscreen {
        match layout::cursor_position() {
            Ok(pos) => original_cursor = pos,
            Err(_) => reserve_rows = true,
        }
    }

    let (term_width, term_height) = match size() {
        Ok(s) => s,
        Err(_) => layout::get_terminal_size_from_stderr().unwrap_or((80, 24)),
    };
    // The box is anchored at its maximum size, so that shrinking to fit the
    // items later never has to move or re-reserve rows. Leaving fullscreen is
    // the only other thing that re-anchors it.
    let mut anchor_height = config.max_height(term_height);
    // Whether rows on the main screen belong to us. Stays true across a switch
    // to the alternate screen, because those rows still have to be cleaned up.
    let mut inline_anchored = !config.fullscreen;

    if config.fullscreen {
        execute!(
            &mut stdout,
            crossterm::terminal::EnterAlternateScreen,
            Clear(ClearType::All)
        )?;
    } else {
        original_cursor = anchor_inline(
            &mut stdout,
            anchor_height,
            term_height,
            reserve_rows,
            original_cursor,
        )?;
    }

    let mut selected_items = Vec::new();
    let mut needs_redraw = true;
    let mut items_buffer = Vec::new();
    let mut receiver_exhausted = false;
    let mut scroll_offset = 0;

    // Auto-scroll: re-pin the cursor to the newest row each tick. Disarmed by
    // any cursor move so a record can be read, re-armed by `End`/`Ctrl+T`.
    // It never gates *ingest* -- items keep landing in the finder while paused,
    // which is what lets `End` jump to the true tail.
    let mut follow_armed = config.follow;
    // `items_received` as of the moment follow was last disarmed, for the
    // "N new" counter in the status line.
    let mut follow_paused_at = 0usize;

    // Preview state, seeded with whatever earlier runs already rendered.
    let mut preview_state = PreviewState::with_cache(mem::take(&mut config.preview_cache));
    if config.preview_auto && !config.preview_rules.is_empty() {
        preview_state.visible = true;
    }
    let (preview_tx, preview_rx) = std::sync::mpsc::channel::<PreviewUpdate>();
    let mut preview_task: Option<PreviewTask> = None;

    // Syntax highlighting state: one lexer and one span buffer for the whole
    // run, refilled per drawn row.
    let mut highlighter = config.highlight.map(ShellHighlighter::new);
    let mut syntax_spans: Vec<SyntaxSpan> = Vec::new();

    // Spinner animation state
    let mut spinner_frame: usize = 0;
    let mut last_spinner_update = Instant::now();
    let spinner_interval = std::time::Duration::from_millis(80);

    // Create screen buffer for double-buffered rendering
    let mut screen_buffer = ScreenBuffer::new(term_width, anchor_height);
    // The frame currently on screen; render_diff emits only rows that differ
    // from it. `prev_valid` goes false whenever the screen is disturbed behind
    // the renderer's back (resize, mode switch).
    let mut prev_buffer = ScreenBuffer::new(term_width, anchor_height);
    let mut prev_valid = false;
    let mut last_tui_height = anchor_height;

    'main: loop {
        // Whether the ingest drain below stopped at the batch cap with more
        // items still queued; if so, skip the event-poll wait so a fast
        // producer is drained at full speed instead of 1000 items per 50 ms.
        let mut more_items_pending = false;

        // Drain incoming items and commands
        if !receiver_exhausted {
            let mut batch_count = 0;
            const MAX_BATCH_SIZE: usize = 1000;

            loop {
                match feed.try_next() {
                    TryNext::Item(command) => {
                        match command {
                            TuiCommand::AddItem(item) => {
                                items_buffer.push(item);
                                items_received += 1;
                            }
                            TuiCommand::AddItemWithIndicator(item, indicator) => {
                                if indicator != ItemIndicator::None {
                                    item_indicators.set_at(items_received, indicator);
                                }
                                items_buffer.push(item);
                                items_received += 1;
                            }
                            TuiCommand::UpdateIndicator(item, indicator) => {
                                item_indicators.set_by_text(item, indicator);
                                needs_redraw = true;
                            }
                            TuiCommand::SetGlobalStatus(status) => {
                                global_status = status;
                                needs_redraw = true;
                            }
                        }
                        batch_count += 1;
                        if batch_count >= MAX_BATCH_SIZE {
                            more_items_pending = true;
                            break;
                        }
                    }
                    TryNext::Empty => break,
                    TryNext::Disconnected => {
                        receiver_exhausted = true;
                        // Only replace a loading status; anything the producer
                        // set explicitly (Ready/Custom/Hidden) is left alone.
                        if matches!(global_status, GlobalStatus::Loading(_)) {
                            global_status = GlobalStatus::Ready(config.ready_message.clone());
                        }
                        needs_redraw = true;
                        break;
                    }
                }
            }

            if !items_buffer.is_empty() {
                fuzzy_finder.add_items(mem::take(&mut items_buffer)).await;
                needs_redraw = true;
            }
        }

        // Drain preview results
        if let Ok(update) = preview_rx.try_recv() {
            preview_state.apply_result(update);
            needs_redraw = true;
        }

        // A burst of query edits is refiltered once, here, before anything
        // reads the results.
        fuzzy_finder.ensure_filtered().await;

        // Follow the tail. Ordering is chronological in a follow session, so
        // the last row is the newest item. The scroll clamp below pulls the
        // viewport along, and `maybe_update_preview` picks the new record up,
        // so this is the whole of auto-scroll.
        if follow_armed && fuzzy_finder.move_cursor_to_last() {
            needs_redraw = true;
        }

        // Fresh dimensions every tick, so a resize never leaves the layout
        // math working against a stale width.
        let (term_width, term_height) = size()?;
        // Fit the box to the items, but only once they have all arrived; until
        // then the reserved maximum stands.
        let item_count = receiver_exhausted.then(|| fuzzy_finder.get_total_items());
        let tui_height = config.calculate_height_for(term_height, item_count);

        let layout = compute_layout(
            term_width,
            tui_height,
            preview_state.visible && !config.preview_rules.is_empty(),
            config.show_help_text,
            config.bottom,
        );
        let Layout {
            preview_active,
            right_width,
            left_width,
            separator_col,
            available_height,
            prompt_row,
            help_row,
            preview_top,
            preview_rows,
            ..
        } = layout;

        // Update scroll offset to keep cursor in view
        let cursor_pos = fuzzy_finder.get_cursor_position();
        if cursor_pos < scroll_offset {
            scroll_offset = cursor_pos;
        } else if cursor_pos >= scroll_offset + available_height as usize {
            scroll_offset = cursor_pos - available_height as usize + 1;
        }

        // Ensure scroll offset is valid (e.g. if list shrank)
        let total_items = fuzzy_finder.filtered_len();
        if scroll_offset > total_items {
            scroll_offset = total_items.saturating_sub(available_height as usize);
        }

        // The box shrinks when the stream ends with fewer items than the
        // reserved maximum. It is anchored at the top, so the rows it used to
        // occupy below the new bottom edge have to be wiped by hand.
        if !config.fullscreen && tui_height < last_tui_height {
            for row in tui_height..last_tui_height {
                crossterm::queue!(
                    &mut stdout,
                    MoveTo(0, original_cursor.1 + row),
                    Clear(ClearType::CurrentLine)
                )?;
            }
            stdout.flush()?;
            needs_redraw = true;
        }
        last_tui_height = tui_height;

        if needs_redraw {
            // Resize buffer if terminal size changed
            screen_buffer.resize(term_width, tui_height);
            screen_buffer.clear();

            // Draw search prompt with global status indicator (row 0 in buffer)
            let mut col: u16 = 0;
            let prompt = config.prompt.as_deref().unwrap_or("> ");
            col += screen_buffer.put_str(
                col,
                prompt_row,
                prompt,
                Some(Color::Cyan),
                None,
                false,
                false,
            );
            col += screen_buffer.put_str(
                col,
                prompt_row,
                fuzzy_finder.get_query(),
                None,
                None,
                false,
                false,
            );

            // Draw global status indicator
            if config.show_loading_indicator {
                col += screen_buffer.put_str(col, prompt_row, " ", None, None, false, false);
                match &global_status {
                    GlobalStatus::Loading(msg) => {
                        let frame = SPINNER_FRAMES[spinner_frame % SPINNER_FRAMES.len()];
                        col += screen_buffer.put_str(
                            col,
                            prompt_row,
                            &frame.to_string(),
                            Some(Color::Yellow),
                            None,
                            false,
                            false,
                        );
                        if let Some(m) = msg.as_deref() {
                            col += screen_buffer
                                .put_str(col, prompt_row, " ", None, None, false, false);
                            col += screen_buffer.put_str(
                                col,
                                prompt_row,
                                m,
                                Some(Color::DarkGrey),
                                None,
                                false,
                                false,
                            );
                        } else if let Some(m) = config.loading_message.as_deref() {
                            col += screen_buffer
                                .put_str(col, prompt_row, " ", None, None, false, false);
                            col += screen_buffer.put_str(
                                col,
                                prompt_row,
                                m,
                                Some(Color::DarkGrey),
                                None,
                                false,
                                false,
                            );
                        }
                    }
                    GlobalStatus::Ready(msg) => {
                        if let Some(m) = msg.as_deref() {
                            col += screen_buffer.put_str(
                                col,
                                prompt_row,
                                m,
                                Some(Color::Green),
                                None,
                                false,
                                false,
                            );
                        }
                    }
                    GlobalStatus::Custom(text) => {
                        col +=
                            screen_buffer.put_str(col, prompt_row, text, None, None, false, false);
                    }
                    GlobalStatus::Hidden => {}
                }
            }

            // Follow-mode badge. A dedicated segment rather than
            // `GlobalStatus::Custom`, which belongs to the producer -- log mode
            // would otherwise have to choose between a spinner and this. The
            // "N new" count is the point of it: it says how far behind the tail
            // you are, which is the whole reason to press End.
            if config.follow || follow_armed || follow_paused_at > 0 {
                let behind = items_received.saturating_sub(follow_paused_at);
                let (badge, color) = if follow_armed {
                    (" \u{25cf} follow".to_string(), Color::Green)
                } else if behind > 0 {
                    (
                        format!(" \u{23f8} {behind} new \u{00b7} End"),
                        Color::Yellow,
                    )
                } else {
                    (" \u{23f8} paused \u{00b7} End".to_string(), Color::DarkGrey)
                };
                // Never at the cost of the query itself.
                if col as usize + badge.chars().count() < left_width as usize {
                    screen_buffer.put_str(col, prompt_row, &badge, Some(color), None, false, false);
                }
            }

            // Draw items with per-item indicators (confined to left pane)
            if tui_height >= 2 && available_height > 0 {
                let visible = scroll_offset..scroll_offset + available_height as usize;
                // Sort this window into final order and derive its highlight
                // positions; everything off-screen stays unsorted and
                // positionless.
                fuzzy_finder.prepare_view(visible.clone());

                for (i, absolute_index) in visible.enumerate() {
                    let Some(item) = fuzzy_finder.filtered_item(absolute_index) else {
                        break;
                    };
                    let row = layout.item_row(u16::try_from(i).unwrap_or(u16::MAX));

                    let is_cursor = absolute_index == fuzzy_finder.get_cursor_position();
                    let original_index = fuzzy_finder.get_original_index(absolute_index);
                    let is_selected = if let Some(idx) = original_index {
                        fuzzy_finder.is_selected(idx)
                    } else {
                        false
                    };
                    let indicator = item_indicators.get(original_index, item);

                    // Lexed per drawn row into one reused buffer, so a screen
                    // of rows costs no allocation. An item that carries its own
                    // ANSI is left alone -- `draw_ansi_item_text` ignores spans
                    // on that path anyway.
                    match highlighter.as_mut() {
                        Some(h) if !item.contains('\x1b') => {
                            h.highlight_into(item, &mut syntax_spans)
                        }
                        _ => syntax_spans.clear(),
                    }

                    draw_item_with_indicator_to_buffer_left(
                        &mut screen_buffer,
                        row,
                        item,
                        is_cursor,
                        is_selected,
                        fuzzy_finder.get_match_positions(absolute_index),
                        indicator,
                        spinner_frame,
                        left_width,
                        &syntax_spans,
                    );
                }
            }

            if tui_height < 2 {
                screen_buffer.put_str(
                    0,
                    1,
                    "Terminal too small. Please resize to continue...",
                    Some(Color::Yellow),
                    None,
                    false,
                    false,
                );
            }

            // Draw separator and preview pane
            if preview_active {
                // Vertical separator (heavy when preview is focused)
                let sep_char = if preview_state.focused { '┃' } else { '│' };
                // The separator spans exactly the rows the pane occupies, so it
                // stops short of the prompt and the help line at either end.
                for row in preview_top..preview_top + preview_rows {
                    screen_buffer.put_char(
                        separator_col,
                        row,
                        sep_char,
                        Some(Color::DarkGrey),
                        None,
                        preview_state.focused,
                        false,
                    );
                }
                // Preview content. `preview_top`/`preview_rows` keep the pane
                // clear of whichever end the prompt is drawn on.
                render_preview_to_buffer(
                    &mut screen_buffer,
                    &preview_state.lines,
                    preview_state.scroll,
                    separator_col + 1,
                    preview_top,
                    right_width,
                    preview_rows,
                    preview_state.loading,
                    preview_state.error.as_deref(),
                );
            }

            // Draw instructions, on the row opposite the prompt
            if config.show_help_text {
                let instructions_row = help_row;
                let instructions = if preview_active {
                    if multi_select {
                        "Tab/Space: Toggle | Enter: Confirm | Ctrl+P: Preview | →/←: Focus | Ctrl+F: Full | Esc: Exit"
                    } else {
                        "↑/↓: Navigate | Enter: Select | Ctrl+P: Preview | →/←: Focus | Ctrl+F: Full | Esc: Exit"
                    }
                } else if multi_select {
                    "Tab/Space: Toggle | Enter: Confirm | Ctrl+F: Full | Esc/Ctrl+C/Ctrl+Q: Exit"
                } else {
                    "↑/↓: Navigate | Enter: Select | Ctrl+F: Full | Esc/Ctrl+C/Ctrl+Q: Exit"
                };
                screen_buffer.put_str(
                    0,
                    instructions_row,
                    instructions,
                    Some(Color::DarkGrey),
                    None,
                    false,
                    false,
                );
            }

            // Render only the rows that changed since the last frame, in a
            // single write.
            let start = if config.fullscreen {
                0
            } else {
                original_cursor.1
            };
            let rendered = screen_buffer.render_diff(
                prev_valid.then_some(&prev_buffer),
                start,
                config.fullscreen,
            );
            if !rendered.is_empty() {
                write!(stdout, "{}", rendered)?;
                stdout.flush()?;
            }
            mem::swap(&mut screen_buffer, &mut prev_buffer);
            prev_valid = true;
            needs_redraw = false;

            // Trigger preview on initial load / redraw. A preview that resolved
            // without a child process -- the log renderer, or a cache hit --
            // changed the pane after this frame was drawn, so ask for another.
            if maybe_update_preview(
                &fuzzy_finder,
                &mut preview_state,
                config,
                &preview_tx,
                &mut preview_task,
                right_width,
            ) {
                needs_redraw = true;
            }
        }

        // Handle input with timeout to allow stream processing; while the
        // producer is outrunning the batch cap, only peek at the queue.
        let poll_timeout = if more_items_pending {
            std::time::Duration::ZERO
        } else {
            std::time::Duration::from_millis(50)
        };
        if event::poll(poll_timeout)? {
            let prev_cursor = fuzzy_finder.get_cursor_position();
            let prev_visible = preview_state.visible;
            let mut key_handled = false;
            // Drain everything already queued before repainting: a paste or a
            // held-down key costs one frame instead of one frame per event.
            loop {
                match event::read()? {
                    Event::Resize(_, new_height) => {
                        if !config.fullscreen && inline_anchored {
                            // The reflow may have moved our rows or pushed the
                            // anchor off the bottom edge. Wipe what is left and
                            // re-anchor at the new size, the same way leaving
                            // fullscreen does.
                            original_cursor.1 = original_cursor.1.min(new_height.saturating_sub(1));
                            clear_inline_rows(&mut stdout, original_cursor.1, anchor_height)?;
                            anchor_height = config.max_height(new_height);
                            original_cursor = anchor_inline(
                                &mut stdout,
                                anchor_height,
                                new_height,
                                reserve_rows,
                                original_cursor,
                            )?;
                        }
                        // Repaint from scratch; nothing of ours sits below the
                        // fresh anchor, so the shrink-clear path stays quiet.
                        last_tui_height = 0;
                        prev_valid = false;
                        needs_redraw = true;
                    }
                    Event::Key(key_event) => {
                        let was_following = follow_armed;
                        let action = events::handle_async_key_event(
                            &key_event,
                            &mut fuzzy_finder,
                            &mut preview_state,
                            config.bottom,
                            &mut follow_armed,
                        )
                        .await;
                        // Snapshot how far along the stream was when following
                        // stopped, so the status line can say how many lines
                        // have landed since.
                        if was_following && !follow_armed {
                            follow_paused_at = items_received;
                        }
                        match action {
                            Action::Continue => key_handled = true,
                            Action::ToggleFullscreen => {
                                config.fullscreen = !config.fullscreen;
                                if config.fullscreen {
                                    // The alternate screen saves the main screen, inline box
                                    // and all, and restores it when we leave.
                                    execute!(
                                        &mut stdout,
                                        crossterm::terminal::EnterAlternateScreen,
                                        Clear(ClearType::All),
                                        Hide
                                    )?;
                                } else {
                                    execute!(
                                        &mut stdout,
                                        crossterm::terminal::LeaveAlternateScreen
                                    )?;
                                    if inline_anchored {
                                        // What comes back is the box as it was before the
                                        // switch. Wipe it before re-anchoring, or a shorter
                                        // box leaves the old one's tail on screen.
                                        clear_inline_rows(
                                            &mut stdout,
                                            original_cursor.1,
                                            anchor_height,
                                        )?;
                                    } else {
                                        // A session that started fullscreen never asked
                                        // where the cursor was. Ask now — the restored main
                                        // screen has it back where the shell left it —
                                        // rather than anchoring at row 0 and painting over
                                        // the scrollback.
                                        match layout::cursor_position() {
                                            Ok(pos) => original_cursor = pos,
                                            Err(_) => reserve_rows = true,
                                        }
                                    }
                                    // The terminal may have been resized while we were away;
                                    // nothing else refreshes the anchor.
                                    let term_height = size()?.1;
                                    anchor_height = config.max_height(term_height);
                                    original_cursor = anchor_inline(
                                        &mut stdout,
                                        anchor_height,
                                        term_height,
                                        reserve_rows,
                                        original_cursor,
                                    )?;
                                    inline_anchored = true;
                                }
                                // Nothing of ours sits below the new anchor, so the
                                // shrink-clear path has nothing to do on the next frame.
                                last_tui_height = 0;
                                prev_valid = false;
                                needs_redraw = true;
                                // Any still-queued events stay queued for the
                                // next poll; the screens just changed under them.
                                continue 'main;
                            }
                            Action::Exit => break 'main,
                            Action::Select(items) => {
                                selected_items = items;
                                break 'main;
                            }
                        }
                    }
                    _ => {}
                }
                if !event::poll(std::time::Duration::ZERO)? {
                    break;
                }
            }
            if key_handled {
                needs_redraw = true;
                // Trigger preview update on cursor move or visibility change
                if fuzzy_finder.get_cursor_position() != prev_cursor
                    || preview_state.visible != prev_visible
                {
                    maybe_update_preview(
                        &fuzzy_finder,
                        &mut preview_state,
                        config,
                        &preview_tx,
                        &mut preview_task,
                        right_width,
                    );
                }
                continue;
            }
        }

        // Update spinner animation while anything is still spinning
        if last_spinner_update.elapsed() >= spinner_interval {
            spinner_frame = (spinner_frame + 1) % SPINNER_FRAMES.len();
            last_spinner_update = Instant::now();
            let has_spinners = !receiver_exhausted
                || matches!(global_status, GlobalStatus::Loading(_))
                || item_indicators.any_spinner();
            if has_spinners {
                needs_redraw = true;
            }
        }
    }

    // Restore terminal state. These are two independent questions once Ctrl+F
    // exists: whether the alternate screen is up, and whether we left rows
    // behind on the main screen. A session that starts inline, toggles to
    // fullscreen and exits there has to answer yes to both.
    if config.fullscreen {
        execute!(&mut stdout, crossterm::terminal::LeaveAlternateScreen)?;
    }
    if inline_anchored {
        // calculate_height here is the maximum, so this over-clears rather than
        // leaving a tail behind.
        clear_inline_rows(
            &mut stdout,
            original_cursor.1,
            config.calculate_height(size()?.1).max(anchor_height),
        )?;
        execute!(&mut stdout, MoveTo(original_cursor.0, original_cursor.1))?;
    }
    execute!(&mut stdout, Show)?;
    stdout.flush()?;

    disable_raw_mode()?;

    // Move back to the anchor so the caller's output is not printed over the
    // rows the box occupied.
    if !selected_items.is_empty() && inline_anchored {
        execute!(&mut stdout, MoveTo(0, original_cursor.1))?;
    }

    // What a resumable caller needs to pick up from (see `run_tui_resumable`).
    // `fullscreen` is already current -- Ctrl+F writes it in place -- so the pane
    // and its cache are what is left to record.
    config.preview_auto = preview_state.visible;
    config.preview_cache = mem::take(&mut preview_state.cache);

    Ok(selected_items)
}

/// How one frame splits the terminal: list pane, preview pane, and the rows
/// left for items once the chrome has taken its share.
#[derive(Clone, Copy)]
struct Layout {
    preview_active: bool,
    left_width: u16,
    right_width: u16,
    separator_col: u16,
    available_height: u16,
    /// Row the query line is drawn on.
    prompt_row: u16,
    /// Row the best-ranked visible item is drawn on. Later items walk *away*
    /// from the prompt from there.
    first_item_row: u16,
    /// Row the help line is drawn on, opposite the prompt.
    help_row: u16,
    /// Topmost row the preview pane may use, and how many it may have. In
    /// `--bottom` the prompt owns the last row, so the pane is one shorter.
    preview_top: u16,
    preview_rows: u16,
    /// Whether items run upward from `first_item_row`.
    bottom: bool,
}

impl Layout {
    /// Buffer row for the `i`-th visible item, counting from the best match.
    fn item_row(&self, i: u16) -> u16 {
        if self.bottom {
            self.first_item_row.saturating_sub(i)
        } else {
            self.first_item_row.saturating_add(i)
        }
    }
}

/// Pure layout math for one frame, extracted so it can be tested without a
/// terminal. `preview_requested` is the caller's wish; the pane only actually
/// opens when the terminal is wide enough to split.
fn compute_layout(
    term_width: u16,
    tui_height: u16,
    preview_requested: bool,
    show_help_text: bool,
    bottom: bool,
) -> Layout {
    let preview_active = preview_requested && term_width >= 40;
    let left_width = if preview_active {
        term_width / 2 - 1
    } else {
        term_width
    };
    let right_width = if preview_active {
        term_width - left_width - 1
    } else {
        0
    };
    // Always reserve 1 line for prompt, 1 for result if possible, 1 for instructions
    let available_height = if tui_height > 2 {
        if show_help_text {
            tui_height - 2 // 1 for prompt, 1 for instructions
        } else {
            tui_height - 1
        }
    } else if tui_height == 2 {
        1 // Only room for prompt and one result
    } else {
        0 // Only room for prompt
    };
    let last_row = tui_height.saturating_sub(1);
    let help_rows = u16::from(show_help_text);
    // In `--bottom` the query sits on the last row and the items climb away
    // from it; the help line, being the opposite end, moves to the top.
    let (prompt_row, first_item_row, help_row) = if bottom {
        (last_row, last_row.saturating_sub(1), 0)
    } else {
        (0, 1, last_row)
    };
    Layout {
        preview_active,
        left_width,
        right_width,
        separator_col: left_width,
        available_height,
        prompt_row,
        first_item_row,
        help_row,
        preview_top: if bottom { help_rows } else { 0 },
        preview_rows: if bottom {
            tui_height.saturating_sub(1).saturating_sub(help_rows)
        } else {
            tui_height.saturating_sub(help_rows)
        },
        bottom,
    }
}

/// Open `height` rows for the inline box and return the row it is anchored at.
///
/// Scrolls when the cursor row is known and there is not enough space below it,
/// or when it is unknown (`reserve_rows`) and the whole box has to be reserved
/// at the bottom of the screen.
///
/// The scroll is emitted from the *last* row on purpose: a newline anywhere
/// above it moves the cursor instead of scrolling, which would leave the anchor
/// pointing above rows that are still on screen and never reached the
/// scrollback.
fn anchor_inline<W: Write>(
    out: &mut W,
    height: u16,
    term_height: u16,
    reserve_rows: bool,
    cursor: (u16, u16),
) -> io::Result<(u16, u16)> {
    let needed = if reserve_rows {
        height
    } else {
        (cursor.1 + height).saturating_sub(term_height)
    };
    let mut anchored = cursor;
    if needed > 0 {
        // A newline only *scrolls* from the last row; from anywhere above it
        // the cursor just walks down. Emitting them from wherever the prompt
        // happened to be therefore scrolled fewer rows than `needed` while the
        // anchor below assumed all of them had, so the box was painted over
        // rows that never reached the scrollback -- losing them for good. Move
        // to the last row first and every newline is a real scroll.
        execute!(out, MoveTo(0, term_height.saturating_sub(1)))?;
        for _ in 0..needed {
            writeln!(out)?;
        }
        out.flush()?;
        // After scrolling, the box sits at the bottom of the terminal.
        anchored = (0, term_height.saturating_sub(height));
    }
    // Always move to column 0 of the anchor row.
    execute!(out, MoveTo(0, anchored.1))?;
    Ok(anchored)
}

/// Wipe `height` rows starting at `row`, in one write.
fn clear_inline_rows<W: Write>(out: &mut W, row: u16, height: u16) -> io::Result<()> {
    for i in 0..height {
        crossterm::queue!(out, MoveTo(0, row + i), Clear(ClearType::CurrentLine))?;
    }
    out.flush()
}

/// Trigger preview update if needed.
///
/// Returns `true` when the pane's contents changed during the call, which only
/// the in-process log renderer can do: a spawned command answers later through
/// `preview_rx`, and that drain already asks for a repaint.
fn maybe_update_preview(
    fuzzy_finder: &FuzzyFinder,
    preview_state: &mut PreviewState,
    config: &TuiConfig,
    preview_sender: &std::sync::mpsc::Sender<PreviewUpdate>,
    preview_task: &mut Option<PreviewTask>,
    preview_width: u16,
) -> bool {
    if !preview_state.visible || config.preview_rules.is_empty() {
        return false;
    }
    let cursor_pos = fuzzy_finder.get_cursor_position();
    let Some(item) = fuzzy_finder.filtered_item(cursor_pos).map(str::to_string) else {
        return false;
    };

    // The log renderer runs in-process: the item *is* the content, so there is
    // nothing to spawn, and the result lands in the same frame. Its key carries
    // the pane width because the lines are pre-wrapped to it -- a resize has to
    // re-render where a command preview would not.
    if matches!(
        match_rule(&item, &config.preview_rules),
        Some(rule) if rule.cmd == LOGS_SENTINEL
    ) {
        let key = format!("{LOGS_SENTINEL}:{preview_width}:{item}");
        if item == preview_state.current_item && key == preview_state.current_key {
            return false;
        }
        if let Some(task) = preview_task.take() {
            task.cancel();
        }
        preview_state.start_loading(&item, &key);
        if preview_state.loading {
            let lines = logview::render(&item, preview_width);
            preview_state.apply_result(PreviewUpdate {
                item,
                result: PreviewResult::Success(lines),
            });
        }
        return true;
    }

    if !preview_state.needs_respawn(&item) {
        return false;
    }
    if let Some(task) = preview_task.take() {
        // Kills the child process; `abort()` alone cannot stop a blocking task.
        task.cancel();
    }
    // The expanded command doubles as the cache key: it embeds the full path,
    // so same-named items under different preview rules never collide.
    let cmd = build_preview_command(&item, &config.preview_rules);
    preview_state.start_loading(&item, &cmd);
    if cmd.is_empty() {
        preview_state.loading = false;
        preview_state.error = Some("No preview rule matched".to_string());
        return true;
    }
    if !preview_state.loading {
        // Was cached, so the pane already holds its new contents.
        return true;
    }
    let sender = preview_sender.clone();
    let task = spawn_preview_task(item.clone(), cmd, sender);
    *preview_task = Some(task);
    false
}

/// Create an mpsc channel for sending items to the TUI
pub fn create_items_channel() -> (mpsc::Sender<String>, mpsc::Receiver<String>) {
    mpsc::channel(1000) // Buffer size of 1000 items
}

/// Create an mpsc channel for sending commands (items with indicators) to the TUI
pub fn create_command_channel() -> (mpsc::Sender<TuiCommand>, mpsc::Receiver<TuiCommand>) {
    mpsc::channel(1000) // Buffer size of 1000 commands
}

/// Like [`run_tui_with_indicators`], but resumable: the final view state is
/// written back into `config`, exactly as [`run_tui_resumable`] does.
///
/// This is the combination `ff-nav` needs -- per-item decoration *and* a mode
/// and preview pane that survive from one directory to the next.
pub async fn run_tui_with_indicators_resumable(
    command_receiver: mpsc::Receiver<TuiCommand>,
    multi_select: bool,
    config: &mut TuiConfig,
) -> Result<Vec<(usize, String)>, Box<dyn std::error::Error + Send + Sync>> {
    run_event_loop(ItemFeed::Command(command_receiver), multi_select, config).await
}

/// Run an async interactive TUI with command channel support for per-item indicators
pub async fn run_tui_with_indicators(
    command_receiver: mpsc::Receiver<TuiCommand>,
    multi_select: bool,
    mut config: TuiConfig,
) -> Result<Vec<(usize, String)>, Box<dyn std::error::Error + Send + Sync>> {
    run_event_loop(
        ItemFeed::Command(command_receiver),
        multi_select,
        &mut config,
    )
    .await
}

/// Chars of context kept to the left of the first match when a row has to
/// scroll sideways to reach it. fzf's `--hscroll-off` default.
const HSCROLL_OFF: usize = 10;

/// First clean-text char index a row draws from, so a match past the right
/// edge comes into view.
///
/// `0` whenever nothing matched or the whole row already fits, which is why a
/// short row -- or any row under an empty query -- renders exactly as it did
/// before there was any horizontal scrolling. Biased to the *start* of the
/// match rather than centring it: the useful context is what led up to the
/// match. The clamp stops a match near the end of a long line from scrolling
/// past it and leaving a blank tail.
fn hscroll_offset(first_match: Option<usize>, clean_len: usize, width: u16) -> usize {
    let width = width as usize;
    match first_match {
        Some(first) if clean_len > width => {
            first.saturating_sub(HSCROLL_OFF).min(clean_len - width)
        }
        _ => 0,
    }
}

/// Draws one row's characters left to right, skipping the first `offset` of
/// them and recolouring the ones the query matched.
///
/// Both ANSI-carrying and plain items feed through this, so the hscroll
/// bookkeeping -- which has to count *clean* characters, because that is what
/// match positions are indexed by -- lives in one place.
struct RowWriter<'a> {
    buffer: &'a mut ScreenBuffer,
    row: u16,
    col: u16,
    max_col: u16,
    /// Clean-text index of the first character to draw.
    offset: usize,
    /// How far through the clean text we are, including skipped characters.
    clean_idx: usize,
    /// Ascending, so one advancing cursor replaces a scan per character.
    positions: &'a [usize],
    pos_i: usize,
    /// Syntax spans over the same clean text, also ascending and
    /// non-overlapping, walked with a second cursor. Empty when highlighting is
    /// off or the item carries its own ANSI.
    spans: &'a [SyntaxSpan],
    span_i: usize,
    /// Set once a character had to be dropped at the right edge.
    truncated: bool,
}

impl<'a> RowWriter<'a> {
    fn new(
        buffer: &'a mut ScreenBuffer,
        row: u16,
        start_col: u16,
        max_col: u16,
        offset: usize,
        positions: &'a [usize],
        spans: &'a [SyntaxSpan],
    ) -> Self {
        Self {
            buffer,
            row,
            col: start_col,
            max_col,
            offset,
            clean_idx: 0,
            positions,
            pos_i: 0,
            spans,
            span_i: 0,
            truncated: false,
        }
    }

    fn is_match(&mut self) -> bool {
        while self.pos_i < self.positions.len() && self.positions[self.pos_i] < self.clean_idx {
            self.pos_i += 1;
        }
        self.positions.get(self.pos_i) == Some(&self.clean_idx)
    }

    /// Colour the syntax gives this character, if any.
    fn syntax_color(&mut self) -> Option<Color> {
        while let Some(span) = self.spans.get(self.span_i) {
            if span.start + span.len <= self.clean_idx {
                self.span_i += 1;
            } else {
                return (span.start <= self.clean_idx).then(|| span.kind.color());
            }
        }
        None
    }

    /// Draw one character. Returns `false` once the row is full, so the caller
    /// stops walking a log line it cannot show any more of.
    fn push(
        &mut self,
        ch: char,
        fg: Option<Color>,
        bg: Option<Color>,
        bold: bool,
        underline: bool,
    ) -> bool {
        if self.clean_idx < self.offset {
            self.clean_idx += 1;
            return true;
        }
        if self.col >= self.max_col {
            self.truncated = true;
            return false;
        }
        // A matched character is recoloured rather than underlined: an
        // underline is invisible on a row that is already bold and already
        // red, which is exactly what an ERROR row in `--logs` is.
        let (fg, bold, underline) = if self.is_match() {
            (Some(MATCH_COLOR), true, underline)
        } else {
            // Syntax overrides the row's base colour but never a match: seeing
            // what matched outranks seeing what is a string.
            (self.syntax_color().or(fg), bold, underline)
        };
        self.buffer
            .put_char(self.col, self.row, ch, fg, bg, bold, underline);
        self.col += 1;
        self.clean_idx += 1;
        true
    }

    /// Mark both cuts with a dimmed ellipsis and return the column reached.
    ///
    /// The markers overwrite a drawn column: the alternative is reserving space
    /// for them up front, which would narrow every row to pay for a marker most
    /// rows never need.
    fn finish(self, start_col: u16) -> u16 {
        if self.offset > 0 {
            self.buffer.put_char(
                start_col,
                self.row,
                '…',
                Some(Color::DarkGrey),
                None,
                false,
                false,
            );
        }
        if self.truncated && self.col > start_col {
            self.buffer.put_char(
                self.col - 1,
                self.row,
                '…',
                Some(Color::DarkGrey),
                None,
                false,
                false,
            );
        }
        self.col
    }
}

/// Draw item text with ANSI color support and match highlighting.
/// `start_col` is where to begin drawing; `max_col` is the right boundary.
/// Returns the final column after drawing.
#[allow(clippy::too_many_arguments)]
fn draw_ansi_item_text(
    buffer: &mut ScreenBuffer,
    row: u16,
    item: &str,
    start_col: u16,
    max_col: u16,
    base_fg: Option<Color>,
    base_bold: bool,
    match_positions: Option<&crate::fuzzy::finder::MatchPositions>,
    syntax: &[SyntaxSpan],
) -> u16 {
    let positions: &[usize] = match_positions
        .map(|m| m.positions.as_slice())
        .unwrap_or(&[]);
    let width = max_col.saturating_sub(start_col);

    // Most items carry no ANSI at all; skip the parse and its allocations.
    if !item.contains('\x1b') {
        // The char count is only paid for when there is a match to chase, and
        // only for the rows actually on screen.
        let offset = match positions.first() {
            Some(first) => hscroll_offset(Some(*first), item.chars().count(), width),
            None => 0,
        };
        let mut writer = RowWriter::new(buffer, row, start_col, max_col, offset, positions, syntax);
        for ch in item.chars() {
            if !writer.push(ch, base_fg, None, base_bold, false) {
                break;
            }
        }
        return writer.finish(start_col);
    }

    let parsed = parse_ansi_output(item);
    let segments = parsed.first().map(|l| l.as_slice()).unwrap_or(&[]);
    let offset = match positions.first() {
        Some(first) => {
            let clean_len = segments.iter().map(|s| s.0.chars().count()).sum();
            hscroll_offset(Some(*first), clean_len, width)
        }
        None => 0,
    };

    // No syntax spans on this path: the item brought its own colours, which are
    // the author's intent, and the spans were lexed from the text *with* the
    // escapes still in it, so their indices would not line up with the clean
    // characters the segments yield.
    let mut writer = RowWriter::new(buffer, row, start_col, max_col, offset, positions, &[]);
    'segments: for (text, seg_fg, seg_bg, seg_bold, seg_underline) in segments {
        for ch in text.chars() {
            if !writer.push(
                ch,
                seg_fg.or(base_fg),
                *seg_bg,
                base_bold || *seg_bold,
                *seg_underline,
            ) {
                break 'segments;
            }
        }
    }
    writer.finish(start_col)
}

/// Draw an item with indicator to the screen buffer, limited to left pane width
#[allow(clippy::too_many_arguments)]
fn draw_item_with_indicator_to_buffer_left(
    buffer: &mut ScreenBuffer,
    row: u16,
    item: &str,
    is_cursor: bool,
    is_selected: bool,
    match_positions: Option<&crate::fuzzy::finder::MatchPositions>,
    indicator: Option<&ItemIndicator>,
    spinner_frame: usize,
    max_col: u16,
    syntax: &[SyntaxSpan],
) {
    // Column 0 is the cursor gutter on every row, so everything to its right
    // lines up whether the cursor is here or not. A bar rather than a filled
    // row: it assumes nothing about the terminal's background colour, so it
    // reads the same on a light theme as on a dark one.
    buffer.put_char(
        0,
        row,
        if is_cursor { CURSOR_BAR } else { ' ' },
        Some(CURSOR_BAR_COLOR),
        None,
        false,
        false,
    );
    let mut col: u16 = 1;

    // The cursor row is bold; its colours are left alone.
    let mut base_fg = None;
    let mut base_bold = is_cursor;

    // `Decorated` is the only variant that styles the item text and claims room
    // at the right edge, so resolve both before anything is drawn.
    let mut trailing = "";
    if let Some(ItemIndicator::Decorated {
        text_color,
        bold,
        trailing: metadata,
        ..
    }) = indicator
    {
        trailing = metadata;
        // Applied on the cursor row too, which is what keeps an ERROR row in
        // `--logs` red under the cursor instead of recolouring it.
        base_fg = *text_color;
        base_bold = *bold || is_cursor;
    }

    // Reserve the right edge for the trailing column, but only while a usable
    // amount of name still fits: halving the pane for the preview should cost
    // the metadata, not the filenames.
    let trailing_cols = u16::try_from(trailing.chars().count()).unwrap_or(u16::MAX);
    let reserved = if trailing_cols == 0 || max_col <= trailing_cols + TRAILING_GAP + MIN_NAME_COLS
    {
        0
    } else {
        trailing_cols + TRAILING_GAP
    };
    let name_max_col = max_col - reserved;

    // Draw indicator prefix
    match indicator {
        Some(ItemIndicator::Spinner) => {
            let frame = SPINNER_FRAMES[spinner_frame % SPINNER_FRAMES.len()];
            col += buffer.put_str(
                col,
                row,
                &format!("{} ", frame),
                Some(Color::Yellow),
                None,
                false,
                false,
            );
        }
        Some(ItemIndicator::Decorated {
            glyph, glyph_color, ..
        }) => {
            col += buffer.put_str(col, row, glyph, Some(*glyph_color), None, false, false);
            col += buffer.put_str(col, row, " ", base_fg, None, base_bold, false);
        }
        Some(ItemIndicator::Text(text)) => {
            col += buffer.put_str(col, row, text, base_fg, None, base_bold, false);
            col += buffer.put_str(col, row, " ", base_fg, None, base_bold, false);
        }
        Some(ItemIndicator::ColoredText(text, color)) => {
            col += buffer.put_str(col, row, text, Some(*color), None, false, false);
            col += buffer.put_str(col, row, " ", base_fg, None, base_bold, false);
        }
        Some(ItemIndicator::Success) => {
            col += buffer.put_str(col, row, "✓ ", Some(Color::Green), None, false, false);
        }
        Some(ItemIndicator::Error) => {
            col += buffer.put_str(col, row, "✗ ", Some(Color::Red), None, false, false);
        }
        Some(ItemIndicator::Warning) => {
            col += buffer.put_str(col, row, "⚠ ", Some(Color::Yellow), None, false, false);
        }
        Some(ItemIndicator::None) | None => {
            if is_selected {
                col += buffer.put_str(col, row, "✓ ", Some(Color::Green), None, false, false);
            } else {
                col += buffer.put_str(col, row, "  ", base_fg, None, base_bold, false);
            }
        }
    }

    // Draw item text with ANSI and match highlighting
    draw_ansi_item_text(
        buffer,
        row,
        item,
        col,
        name_max_col,
        base_fg,
        base_bold,
        match_positions,
        syntax,
    );

    // The trailing column is right-aligned and dimmed. Nothing was painted
    // across the row, so there is no fill for it to land on top of.
    if reserved > 0 {
        buffer.put_str(
            max_col - trailing_cols,
            row,
            trailing,
            Some(Color::DarkGrey),
            None,
            false,
            false,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::shellsyntax::TokenKind;

    #[test]
    fn indicators_are_keyed_by_index_and_overridden_by_text() {
        let mut indicators = Indicators::default();
        indicators.set_at(0, ItemIndicator::Spinner);
        indicators.set_at(2, ItemIndicator::Warning);

        assert_eq!(
            indicators.get(Some(0), "first"),
            Some(&ItemIndicator::Spinner)
        );
        assert_eq!(indicators.get(Some(1), "second"), None);
        assert_eq!(
            indicators.get(Some(2), "third"),
            Some(&ItemIndicator::Warning)
        );
        // Duplicate text no longer collapses: index 2 keeps its own decoration
        // even though index 1 shares nothing with it.
        assert_eq!(indicators.get(None, "first"), None);

        // An UpdateIndicator names its item by text and wins over the add-time
        // decoration -- that is the documented spinner-then-result pattern.
        indicators.set_by_text("first".to_string(), ItemIndicator::Success);
        assert_eq!(
            indicators.get(Some(0), "first"),
            Some(&ItemIndicator::Success)
        );

        // Clearing wins too, rather than letting the spinner reappear.
        indicators.set_by_text("first".to_string(), ItemIndicator::None);
        assert_eq!(indicators.get(Some(0), "first"), Some(&ItemIndicator::None));
    }

    #[test]
    fn indicators_track_spinners_for_the_animation_tick() {
        let mut indicators = Indicators::default();
        assert!(!indicators.any_spinner());

        indicators.set_at(5, ItemIndicator::Spinner);
        assert!(indicators.any_spinner());
        // Replacing the same index clears the count again.
        indicators.set_at(5, ItemIndicator::Success);
        assert!(!indicators.any_spinner());

        indicators.set_by_text("task".to_string(), ItemIndicator::Spinner);
        assert!(indicators.any_spinner());
        indicators.set_by_text("task".to_string(), ItemIndicator::None);
        assert!(!indicators.any_spinner());
    }

    #[test]
    fn compute_layout_splits_for_the_preview_pane() {
        let l = compute_layout(100, 20, true, true, false);
        assert!(l.preview_active);
        assert_eq!(l.left_width, 49);
        assert_eq!(l.separator_col, 49);
        assert_eq!(l.right_width, 50);
        assert_eq!(l.available_height, 18);
    }

    #[test]
    fn compute_layout_needs_forty_columns_for_the_preview() {
        let l = compute_layout(39, 20, true, true, false);
        assert!(!l.preview_active);
        assert_eq!(l.left_width, 39);
        assert_eq!(l.right_width, 0);
    }

    #[test]
    fn compute_layout_reserves_chrome_rows() {
        assert_eq!(
            compute_layout(80, 20, false, false, false).available_height,
            19
        );
        assert_eq!(
            compute_layout(80, 20, false, true, false).available_height,
            18
        );
        assert_eq!(
            compute_layout(80, 2, false, true, false).available_height,
            1
        );
        assert_eq!(
            compute_layout(80, 1, false, true, false).available_height,
            0
        );
    }

    #[test]
    fn compute_layout_puts_the_prompt_on_top_by_default() {
        let l = compute_layout(80, 20, false, true, false);
        assert_eq!(l.prompt_row, 0);
        assert_eq!(l.help_row, 19);
        // Items run downward from just under the prompt.
        assert_eq!(l.item_row(0), 1);
        assert_eq!(l.item_row(17), 18);
        assert_eq!(l.preview_top, 0);
        assert_eq!(l.preview_rows, 19);
    }

    #[test]
    fn compute_layout_climbs_away_from_a_bottom_prompt() {
        let l = compute_layout(80, 20, false, true, true);
        assert_eq!(l.prompt_row, 19);
        assert_eq!(l.help_row, 0);
        // The best match is adjacent to the prompt and later ones climb.
        assert_eq!(l.item_row(0), 18);
        assert_eq!(l.item_row(17), 1);
        // The pane clears both the help line and the prompt row.
        assert_eq!(l.preview_top, 1);
        assert_eq!(l.preview_rows, 18);
        // Same number of item rows either way.
        assert_eq!(l.available_height, 18);
    }

    #[test]
    fn compute_layout_survives_a_two_row_box() {
        let top = compute_layout(80, 2, false, false, false);
        assert_eq!((top.prompt_row, top.item_row(0)), (0, 1));
        let bottom = compute_layout(80, 2, false, false, true);
        assert_eq!((bottom.prompt_row, bottom.item_row(0)), (1, 0));
        // One row: a prompt and nothing else, from either end.
        let one = compute_layout(80, 1, false, false, true);
        assert_eq!(one.prompt_row, 0);
        assert_eq!(one.available_height, 0);
    }

    /// `anchor_inline` writes to any `Write`, so the scroll it emits can be
    /// inspected without a terminal. Returns the anchor and the raw bytes.
    fn anchored(
        height: u16,
        term_height: u16,
        reserve_rows: bool,
        cursor: (u16, u16),
    ) -> ((u16, u16), String) {
        let mut out = Vec::new();
        let at = anchor_inline(&mut out, height, term_height, reserve_rows, cursor).unwrap();
        (at, String::from_utf8(out).unwrap())
    }

    #[test]
    fn anchor_inline_scrolls_from_the_last_row() {
        // A prompt mid-screen with the box overrunning the bottom by 6 rows.
        let (at, out) = anchored(12, 24, false, (0, 18));
        assert_eq!(at, (0, 12));
        assert_eq!(out.matches('\n').count(), 6);
        // The whole bug was emitting those newlines from row 18, where the
        // first five only walked the cursor down instead of scrolling. The
        // move to the last row has to come first.
        let to_last_row = out.find("\x1b[24;1H").expect("moved to the last row");
        let first_newline = out.find('\n').expect("scrolled");
        assert!(to_last_row < first_newline);
    }

    #[test]
    fn anchor_inline_handles_a_prompt_already_on_the_last_row() {
        // The case that worked by accident before, and must keep working.
        let (at, out) = anchored(12, 24, false, (0, 23));
        assert_eq!(at, (0, 12));
        assert_eq!(out.matches('\n').count(), 11);
    }

    #[test]
    fn anchor_inline_does_not_scroll_when_the_box_fits() {
        let (at, out) = anchored(12, 24, false, (0, 5));
        assert_eq!(at, (0, 5));
        assert_eq!(out.matches('\n').count(), 0);
    }

    #[test]
    fn anchor_inline_reserves_the_whole_box_when_the_cursor_is_unknown() {
        // No reply to ESC[6n: reserve `height` rows at the bottom. This path
        // under-scrolled the same way, and `MoveTo` needs no cursor knowledge.
        let (at, out) = anchored(12, 24, true, (0, 0));
        assert_eq!(at, (0, 12));
        assert_eq!(out.matches('\n').count(), 12);
        assert!(out.find("\x1b[24;1H").unwrap() < out.find('\n').unwrap());
    }

    #[test]
    fn test_tui_config_default() {
        let config = TuiConfig::default();
        assert!(config.fullscreen);
        assert!(config.height.is_none());
        assert!(config.height_percentage.is_none());
        assert!(config.show_help_text);
        assert!(config.show_loading_indicator);
        assert!(config.loading_message.is_none());
        assert!(config.ready_message.is_none());
    }

    #[test]
    fn test_tui_config_with_height() {
        let config = TuiConfig::with_height(10);
        assert!(!config.fullscreen);
        assert_eq!(config.height, Some(10));
        assert!(config.height_percentage.is_none());
        assert!(config.show_loading_indicator);
    }

    #[test]
    fn test_tui_config_with_height_percentage() {
        let config = TuiConfig::with_height_percentage(50.0);
        assert!(!config.fullscreen);
        assert!(config.height.is_none());
        assert_eq!(config.height_percentage, Some(50.0));
        assert!(config.show_loading_indicator);
    }

    #[test]
    fn test_tui_config_fullscreen() {
        let config = TuiConfig::fullscreen();
        assert!(config.fullscreen);
        assert!(config.show_loading_indicator);
        assert!(config.height.is_none());
        assert!(config.height_percentage.is_none());
    }

    #[test]
    fn test_calculate_height_fullscreen() {
        let config = TuiConfig::fullscreen();
        let height = config.calculate_height(25);
        assert_eq!(height, 25); // 25 - 2 for borders
    }

    #[test]
    fn test_calculate_height_fixed() {
        let config = TuiConfig::with_height(10);
        let height = config.calculate_height(25);
        assert_eq!(height, 10);
    }

    #[test]
    fn test_calculate_height_percentage() {
        let config = TuiConfig::with_height_percentage(50.0);
        let height = config.calculate_height(20);
        assert_eq!(height, 10); // 50% of 20 = 10
    }

    #[test]
    fn test_calculate_height_overflow() {
        let config = TuiConfig::with_height(30);
        let height = config.calculate_height(25);
        assert_eq!(height, 25); // Should be capped at terminal height - 2
    }

    #[test]
    fn height_fits_items_once_the_stream_ends() {
        // `with_height` shows the help line, so chrome is prompt + help = 2 rows.
        let config = TuiConfig::with_height(20);
        assert_eq!(config.calculate_height_for(40, Some(3)), 5);
        assert_eq!(config.calculate_height_for(40, Some(0)), 2);
    }

    #[test]
    fn height_reserves_the_maximum_while_streaming() {
        let config = TuiConfig::with_height(20);
        // Unknown count: the whole ceiling is held so the box never grows.
        assert_eq!(config.calculate_height_for(40, None), 20);
        assert_eq!(config.calculate_height(40), 20);
    }

    #[test]
    fn height_flag_is_a_ceiling_not_a_fixed_size() {
        let config = TuiConfig::with_height(10);
        // More items than the ceiling allows: clamped to the ceiling.
        assert_eq!(config.calculate_height_for(40, Some(500)), 10);
        // Ceiling itself is still clamped to the terminal.
        assert_eq!(config.calculate_height_for(6, Some(500)), 6);
    }

    #[test]
    fn height_without_help_text_spends_one_row_on_chrome() {
        let mut config = TuiConfig::with_height(20);
        config.show_help_text = false;
        assert_eq!(config.calculate_height_for(40, Some(3)), 4);
    }

    #[test]
    fn height_saturates_on_absurd_item_counts() {
        let config = TuiConfig::with_height(30);
        assert_eq!(config.calculate_height_for(40, Some(usize::MAX)), 30);
    }

    #[test]
    fn fullscreen_ignores_the_item_count() {
        let config = TuiConfig::fullscreen();
        assert_eq!(config.calculate_height_for(25, Some(1)), 25);
    }

    #[test]
    fn flipping_fullscreen_switches_between_fitting_and_filling() {
        // What Ctrl+F does to the layout: the render loop flips this one field
        // and every height decision follows from it.
        let mut config = TuiConfig::with_height(10);
        config.show_help_text = false;
        // Inline: three items and one row of chrome, well under the ceiling.
        assert_eq!(config.calculate_height_for(25, Some(3)), 4);

        config.fullscreen = true;
        assert_eq!(config.calculate_height_for(25, Some(3)), 25);
        // The ceiling that bounded the inline box does not bound this one.
        assert_eq!(config.max_height(25), 25);

        config.fullscreen = false;
        assert_eq!(config.calculate_height_for(25, Some(3)), 4);
    }

    #[test]
    fn test_cursor_position_logic() {
        // Test cursor wrapping logic
        let config = TuiConfig::default();
        let display_height = config.calculate_height(25);
        assert!(display_height > 0);
    }

    #[tokio::test]
    async fn test_create_items_channel() {
        let (sender, mut receiver) = create_items_channel();

        // Send some items
        sender.send("item1".to_string()).await.unwrap();
        sender.send("item2".to_string()).await.unwrap();
        drop(sender); // Close the sender

        // Collect items from receiver
        let mut collected = Vec::new();
        while let Some(item) = receiver.recv().await {
            collected.push(item);
        }

        assert_eq!(collected, vec!["item1".to_string(), "item2".to_string()]);
    }

    #[tokio::test]
    async fn test_handle_async_key_event_ctrl_c() {
        use crate::fuzzy::FuzzyFinder;
        use crossterm::event::{KeyCode, KeyModifiers};

        let items = vec!["apple".to_string(), "banana".to_string()];
        let mut finder = FuzzyFinder::with_items_async(items, false).await;

        let key_event = crossterm::event::KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let action = events::handle_async_key_event(
            &key_event,
            &mut finder,
            &mut PreviewState::new(),
            false,
            &mut false,
        )
        .await;

        assert_eq!(action, crate::tui::controls::Action::Exit);
    }

    #[tokio::test]
    async fn test_handle_async_key_event_escape_with_empty_query() {
        use crate::fuzzy::FuzzyFinder;
        use crossterm::event::{KeyCode, KeyModifiers};

        let items = vec!["apple".to_string(), "banana".to_string()];
        let mut finder = FuzzyFinder::with_items_async(items, false).await;

        // Query is empty, so Escape should exit
        assert!(finder.get_query().is_empty());

        let key_event = crossterm::event::KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        let action = events::handle_async_key_event(
            &key_event,
            &mut finder,
            &mut PreviewState::new(),
            false,
            &mut false,
        )
        .await;

        assert_eq!(action, crate::tui::controls::Action::Exit);
    }

    #[tokio::test]
    async fn test_handle_async_key_event_escape_with_query_clears_query() {
        use crate::fuzzy::FuzzyFinder;
        use crossterm::event::{KeyCode, KeyModifiers};

        let items = vec!["apple".to_string(), "banana".to_string()];
        let mut finder = FuzzyFinder::with_items_async(items, false).await;

        // Set a query first
        finder.set_query("app".to_string()).await;
        assert_eq!(finder.get_query(), "app");

        // First Escape should clear the query, not exit
        let key_event = crossterm::event::KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        let action = events::handle_async_key_event(
            &key_event,
            &mut finder,
            &mut PreviewState::new(),
            false,
            &mut false,
        )
        .await;

        assert_eq!(action, crate::tui::controls::Action::Continue);
        assert!(finder.get_query().is_empty());
    }

    #[tokio::test]
    async fn test_handle_async_key_event_escape_twice_exits() {
        use crate::fuzzy::FuzzyFinder;
        use crossterm::event::{KeyCode, KeyModifiers};

        let items = vec!["apple".to_string(), "banana".to_string()];
        let mut finder = FuzzyFinder::with_items_async(items, false).await;

        // Set a query first
        finder.set_query("app".to_string()).await;
        assert_eq!(finder.get_query(), "app");

        let key_event = crossterm::event::KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

        // First Escape: clears query
        let action1 = events::handle_async_key_event(
            &key_event,
            &mut finder,
            &mut PreviewState::new(),
            false,
            &mut false,
        )
        .await;
        assert_eq!(action1, crate::tui::controls::Action::Continue);
        assert!(finder.get_query().is_empty());

        // Second Escape: exits
        let action2 = events::handle_async_key_event(
            &key_event,
            &mut finder,
            &mut PreviewState::new(),
            false,
            &mut false,
        )
        .await;
        assert_eq!(action2, crate::tui::controls::Action::Exit);
    }

    #[tokio::test]
    async fn test_handle_async_key_event_escape_preserves_selections() {
        use crate::fuzzy::FuzzyFinder;
        use crossterm::event::{KeyCode, KeyModifiers};

        let items = vec!["apple".to_string(), "banana".to_string()];
        let mut finder = FuzzyFinder::with_items_async(items, true).await; // multi-select

        // Set a query and make a selection
        finder.set_query("a".to_string()).await;
        finder.toggle_selection(); // Select first item

        let selected_before = finder.get_selected_items();
        assert!(!selected_before.is_empty());

        // Escape to clear query
        let key_event = crossterm::event::KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        let action = events::handle_async_key_event(
            &key_event,
            &mut finder,
            &mut PreviewState::new(),
            false,
            &mut false,
        )
        .await;

        assert_eq!(action, crate::tui::controls::Action::Continue);
        assert!(finder.get_query().is_empty());

        // Selections should still be there
        let selected_after = finder.get_selected_items();
        assert_eq!(selected_before, selected_after);
    }

    #[test]
    fn test_item_indicator_default() {
        let indicator = ItemIndicator::default();
        assert_eq!(indicator, ItemIndicator::None);
    }

    #[test]
    fn test_item_indicator_variants() {
        let spinner = ItemIndicator::Spinner;
        let text = ItemIndicator::Text("*".to_string());
        let colored = ItemIndicator::ColoredText("!".to_string(), Color::Red);
        let success = ItemIndicator::Success;
        let error = ItemIndicator::Error;
        let warning = ItemIndicator::Warning;
        let none = ItemIndicator::None;

        // Test that different variants are not equal
        assert_ne!(spinner, text);
        assert_ne!(text, colored);
        assert_ne!(success, error);
        assert_ne!(warning, none);
    }

    #[test]
    fn test_global_status_default() {
        let status = GlobalStatus::default();
        assert!(matches!(status, GlobalStatus::Hidden));
    }

    #[tokio::test]
    async fn test_create_command_channel() {
        let (sender, mut receiver) = create_command_channel();

        // Send some commands
        sender
            .send(TuiCommand::AddItem("item1".to_string()))
            .await
            .unwrap();
        sender
            .send(TuiCommand::AddItemWithIndicator(
                "item2".to_string(),
                ItemIndicator::Spinner,
            ))
            .await
            .unwrap();
        sender
            .send(TuiCommand::UpdateIndicator(
                "item1".to_string(),
                ItemIndicator::Success,
            ))
            .await
            .unwrap();
        drop(sender);

        // Collect commands
        let mut commands = Vec::new();
        while let Some(cmd) = receiver.recv().await {
            commands.push(cmd);
        }

        assert_eq!(commands.len(), 3);
        assert!(matches!(commands[0], TuiCommand::AddItem(_)));
        assert!(matches!(
            commands[1],
            TuiCommand::AddItemWithIndicator(_, _)
        ));
        assert!(matches!(commands[2], TuiCommand::UpdateIndicator(_, _)));
    }

    /// Read a row back as plain text, for the decoration tests below.
    fn row_text(buffer: &ScreenBuffer, row: u16) -> String {
        (0..buffer.width())
            .map(|col| buffer.cell(col, row).map(|c| c.ch).unwrap_or(' '))
            .collect()
    }

    fn decorated(trailing: &str) -> ItemIndicator {
        ItemIndicator::Decorated {
            glyph: "I".to_string(),
            glyph_color: Color::Blue,
            text_color: Some(Color::Blue),
            bold: true,
            trailing: trailing.to_string(),
        }
    }

    #[test]
    fn decorated_draws_a_glyph_a_colored_name_and_a_right_aligned_column() {
        let mut buffer = ScreenBuffer::new(40, 1);
        draw_item_with_indicator_to_buffer_left(
            &mut buffer,
            0,
            "notes.md",
            false,
            false,
            None,
            Some(&decorated("1.2K")),
            0,
            40,
            &[],
        );

        // Cursor gutter, glyph, space, name -- then the column flush against
        // the right edge.
        assert_eq!(
            row_text(&buffer, 0),
            format!(" I notes.md{}1.2K", " ".repeat(25))
        );

        // The name takes its color and weight from the indicator; the trailing
        // column is dimmed regardless.
        let name = buffer.cell(3, 0).unwrap();
        assert_eq!(name.fg, Some(Color::Blue));
        assert!(name.bold);
        assert_eq!(buffer.cell(1, 0).unwrap().fg, Some(Color::Blue));
        assert_eq!(buffer.cell(36, 0).unwrap().fg, Some(Color::DarkGrey));
    }

    #[test]
    fn decorated_drops_the_column_when_the_pane_is_narrow() {
        // What happens when Ctrl+P halves the list pane: the metadata goes, the
        // filename stays.
        let mut buffer = ScreenBuffer::new(40, 1);
        draw_item_with_indicator_to_buffer_left(
            &mut buffer,
            0,
            "a-rather-long-filename.md",
            false,
            false,
            None,
            Some(&decorated("  1.2K  Dec 14 11:03")),
            0,
            24,
            &[],
        );

        let row: String = row_text(&buffer, 0).chars().take(24).collect();
        // 24 columns of pane, 20 of which the column would have claimed -- so it
        // is dropped and the name gets the whole width, ellipsised where it ran
        // out of room.
        assert_eq!(row, " I a-rather-long-filena…");
        assert!(!row_text(&buffer, 0).contains("1.2K"));
    }

    #[test]
    fn decorated_keeps_match_highlighting_aligned() {
        // The glyph must not shift the match offsets, which index the item text.
        let mut buffer = ScreenBuffer::new(40, 1);
        let matches = crate::fuzzy::finder::MatchPositions {
            positions: vec![0, 1],
            score: 0,
        };
        draw_item_with_indicator_to_buffer_left(
            &mut buffer,
            0,
            "notes.md",
            false,
            false,
            Some(&matches),
            Some(&decorated("1.2K")),
            0,
            40,
            &[],
        );

        // "no" is recolored, the "t" after it keeps the decoration's color.
        assert_eq!(buffer.cell(3, 0).unwrap().fg, Some(MATCH_COLOR));
        assert_eq!(buffer.cell(4, 0).unwrap().fg, Some(MATCH_COLOR));
        assert_eq!(buffer.cell(5, 0).unwrap().fg, Some(Color::Blue));
        // ...and the glyph itself is never treated as part of the name.
        assert_eq!(buffer.cell(1, 0).unwrap().fg, Some(Color::Blue));
    }

    #[test]
    fn the_cursor_row_is_a_gutter_bar_rather_than_a_filled_background() {
        let mut buffer = ScreenBuffer::new(40, 1);
        draw_item_with_indicator_to_buffer_left(
            &mut buffer,
            0,
            "notes.md",
            true,
            false,
            None,
            Some(&decorated("1.2K")),
            0,
            40,
            &[],
        );

        assert_eq!(buffer.cell(0, 0).unwrap().ch, CURSOR_BAR);
        assert_eq!(buffer.cell(0, 0).unwrap().fg, Some(CURSOR_BAR_COLOR));
        // Nothing paints a background, so the row reads the same whatever
        // colour the terminal already is.
        for col in 0..40 {
            assert_eq!(buffer.cell(col, 0).unwrap().bg, None, "column {col}");
        }
        // The decoration survives the cursor: a red ERROR row in --logs stays
        // red instead of being recoloured.
        let name = buffer.cell(3, 0).unwrap();
        assert_eq!(name.fg, Some(Color::Blue));
        assert!(name.bold);
        assert_eq!(buffer.cell(36, 0).unwrap().fg, Some(Color::DarkGrey));
    }

    #[test]
    fn a_plain_cursor_row_goes_bold_without_changing_colour() {
        let mut buffer = ScreenBuffer::new(20, 2);
        for (row, is_cursor) in [(0u16, true), (1, false)] {
            draw_item_with_indicator_to_buffer_left(
                &mut buffer,
                row,
                "alpha",
                is_cursor,
                false,
                None,
                None,
                0,
                20,
                &[],
            );
        }
        assert_eq!(buffer.cell(0, 0).unwrap().ch, CURSOR_BAR);
        assert_eq!(buffer.cell(0, 1).unwrap().ch, ' ');
        assert!(buffer.cell(3, 0).unwrap().bold);
        assert_eq!(buffer.cell(3, 0).unwrap().fg, None);
        assert!(!buffer.cell(3, 1).unwrap().bold);
    }

    #[test]
    fn syntax_colours_a_row_and_a_match_still_wins() {
        let mut spans = Vec::new();
        ShellHighlighter::new(ShellDialect::Posix).highlight_into("cargo test", &mut spans);
        // Query "carg": the match covers part of the command word, so the two
        // colour sources overlap on purpose.
        let matches = crate::fuzzy::finder::MatchPositions {
            positions: vec![0, 1, 2, 3],
            score: 0,
        };
        let mut buffer = ScreenBuffer::new(20, 1);
        draw_item_with_indicator_to_buffer_left(
            &mut buffer,
            0,
            "cargo test",
            false,
            false,
            Some(&matches),
            None,
            0,
            20,
            &spans,
        );

        // Gutter, two indicator columns, then "cargo test" from column 3.
        // `carg` matched; the `o` after it falls back to the command colour.
        for col in 3..7 {
            assert_eq!(
                buffer.cell(col, 0).unwrap().fg,
                Some(MATCH_COLOR),
                "col {col}"
            );
        }
        assert_eq!(
            buffer.cell(7, 0).unwrap().fg,
            Some(TokenKind::Command.color())
        );
        // `test` is an argument: no span, so no colour.
        assert_eq!(buffer.cell(9, 0).unwrap().fg, None);
    }

    #[test]
    fn an_item_with_its_own_ansi_keeps_it_over_the_syntax() {
        // Spans are lexed from text that still has the escapes in it, so their
        // indices would not line up; the ANSI path ignores them outright.
        let mut spans = Vec::new();
        ShellHighlighter::new(ShellDialect::Posix)
            .highlight_into("\x1b[31mls\x1b[0m -l", &mut spans);
        let mut buffer = ScreenBuffer::new(20, 1);
        draw_item_with_indicator_to_buffer_left(
            &mut buffer,
            0,
            "\x1b[31mls\x1b[0m -l",
            false,
            false,
            None,
            None,
            0,
            20,
            &spans,
        );
        assert_eq!(buffer.cell(3, 0).unwrap().fg, Some(Color::Red));
    }

    #[test]
    fn hscroll_offset_leaves_rows_that_already_fit_alone() {
        // No query, so no positions: every row renders from the start.
        assert_eq!(hscroll_offset(None, 500, 40), 0);
        // The whole item fits, match or not.
        assert_eq!(hscroll_offset(Some(30), 40, 40), 0);
        // Long row, but the match is near the front.
        assert_eq!(hscroll_offset(Some(5), 400, 40), 0);
    }

    #[test]
    fn hscroll_offset_brings_an_off_screen_match_into_view() {
        // A log line with its match at column 150 in a 40-column pane: scroll
        // to 10 columns of lead-in.
        assert_eq!(hscroll_offset(Some(150), 400, 40), 140);
        // ...and clamp so a match near the end does not leave a blank tail.
        assert_eq!(hscroll_offset(Some(395), 400, 40), 360);
    }

    #[test]
    fn a_match_past_the_right_edge_scrolls_into_view_with_markers() {
        // The `--logs` case: the matched text sits far past the pane width, so
        // without this the row showed an identical timestamp prefix and no
        // highlight at all.
        let item = format!("{}orders{}", "x".repeat(150), "y".repeat(40));
        let matches = crate::fuzzy::finder::MatchPositions {
            positions: (150..156).collect(),
            score: 0,
        };
        let mut buffer = ScreenBuffer::new(40, 1);
        draw_item_with_indicator_to_buffer_left(
            &mut buffer,
            0,
            &item,
            false,
            false,
            Some(&matches),
            None,
            0,
            40,
            &[],
        );

        let row = row_text(&buffer, 0);
        assert!(row.contains("orders"), "{row:?}");
        // Both cuts are marked: scrolled-past on the left, out-of-room on the
        // right.
        assert!(row.starts_with("   …"), "{row:?}");
        assert!(row.ends_with('…'), "{row:?}");
        // And the match itself is coloured, which is the whole point.
        let at = row.find("orders").unwrap();
        let col = u16::try_from(row[..at].chars().count()).unwrap();
        assert_eq!(buffer.cell(col, 0).unwrap().fg, Some(MATCH_COLOR));
    }
    #[tokio::test]
    async fn test_plain_feed_maps_items_to_add_item() {
        let (tx, rx) = mpsc::channel(4);
        tx.send("alpha".to_string()).await.unwrap();

        let mut feed = ItemFeed::Plain(rx);
        match feed.try_next() {
            TryNext::Item(TuiCommand::AddItem(item)) => assert_eq!(item, "alpha"),
            _ => panic!("expected AddItem"),
        }
        assert!(matches!(feed.try_next(), TryNext::Empty));

        drop(tx);
        assert!(matches!(feed.try_next(), TryNext::Disconnected));
    }

    #[tokio::test]
    async fn test_command_feed_passes_commands_through() {
        let (tx, rx) = mpsc::channel(4);
        tx.send(TuiCommand::AddItemWithIndicator(
            "beta".to_string(),
            ItemIndicator::Success,
        ))
        .await
        .unwrap();
        tx.send(TuiCommand::SetGlobalStatus(GlobalStatus::Ready(Some(
            "done".to_string(),
        ))))
        .await
        .unwrap();

        let mut feed = ItemFeed::Command(rx);
        match feed.try_next() {
            TryNext::Item(TuiCommand::AddItemWithIndicator(item, indicator)) => {
                assert_eq!(item, "beta");
                assert!(matches!(indicator, ItemIndicator::Success));
            }
            _ => panic!("expected AddItemWithIndicator"),
        }
        assert!(matches!(
            feed.try_next(),
            TryNext::Item(TuiCommand::SetGlobalStatus(_))
        ));
        assert!(matches!(feed.try_next(), TryNext::Empty));

        drop(tx);
        assert!(matches!(feed.try_next(), TryNext::Disconnected));
    }

    #[tokio::test]
    async fn test_command_feed_reports_disconnect_without_messages() {
        let (tx, rx) = mpsc::channel::<TuiCommand>(4);
        drop(tx);

        let mut feed = ItemFeed::Command(rx);
        assert!(matches!(feed.try_next(), TryNext::Disconnected));
    }
}
