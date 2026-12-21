pub mod buffer;
pub mod controls;
pub mod events;
pub mod layout;
pub mod logview;
pub mod preview;
pub mod shellsyntax;
pub mod ui;

pub use buffer::ScreenBuffer;
// `logview::render` keeps its module prefix: a bare `render` at this level would
// say nothing about what it renders.
pub use logview::{LogLevel, detect_level};
pub use preview::{
    PREVIEW_TIMEOUT, PreviewCache, PreviewResult, PreviewRule, PreviewState, PreviewTask,
    PreviewUpdate, StyledLine, parse_ansi_output,
};
pub use shellsyntax::{ShellDialect, ShellHighlighter, SyntaxSpan, TokenKind};
pub use ui::{
    GlobalStatus, ItemIndicator, TuiCommand, TuiConfig, create_command_channel,
    create_items_channel, run_tui, run_tui_resumable, run_tui_with_config, run_tui_with_indicators,
    run_tui_with_indicators_resumable,
};
