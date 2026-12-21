//! Double-buffered screen rendering to eliminate flickering.
//!
//! This module provides a `ScreenBuffer` that accumulates all drawing operations
//! in memory, then renders the entire frame to the terminal in a single write.

use crossterm::style::Color;
use std::fmt::Write as FmtWrite;

/// Style attributes for a cell or text span
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    /// Foreground color (None = default/reset)
    pub fg: Option<Color>,
    /// Background color (None = default/reset)
    pub bg: Option<Color>,
    /// Whether the text is bold
    pub bold: bool,
    /// Whether the text is underlined
    pub underline: bool,
}

impl Style {
    /// Create a new style with default values
    pub fn new() -> Self {
        Self::default()
    }

    /// Set foreground color
    pub fn fg(mut self, color: Color) -> Self {
        self.fg = Some(color);
        self
    }

    /// Set background color
    pub fn bg(mut self, color: Color) -> Self {
        self.bg = Some(color);
        self
    }

    /// Set bold
    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    /// Set underline
    pub fn underline(mut self) -> Self {
        self.underline = true;
        self
    }
}

/// A single cell in the screen buffer, representing one character position.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    /// The character to display
    pub ch: char,
    /// Foreground color (None = default/reset)
    pub fg: Option<Color>,
    /// Background color (None = default/reset)
    pub bg: Option<Color>,
    /// Whether the cell is bold
    pub bold: bool,
    /// Whether the cell is underlined
    pub underline: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: None,
            bg: None,
            bold: false,
            underline: false,
        }
    }
}

/// Keep control characters out of the frame.
///
/// `render_diff` writes `Cell::ch` to the terminal verbatim, so a tab would
/// advance to the next tab stop and a carriage return would return to column 0,
/// shifting every column after it -- including the preview divider. Producers
/// sanitise their own lines (`input::sanitize_line`), but library embedders
/// pushing into `create_items_channel`, preview-command output and
/// `InputSpec::Items` all bypass that, so the guarantee is enforced here, at the
/// one constructor every write path funnels through.
///
/// Substituted with a space rather than dropped: `put_str` returns a count of
/// written columns that callers advance `col` by, so dropping would desync the
/// layout it is meant to protect. An unstyled space also equals
/// `Cell::default()`, so `render_diff`'s trailing-cell scan collapses runs of
/// substituted junk back to nothing.
#[inline]
fn printable(ch: char) -> char {
    if (ch as u32) < 0x20 || ch == '\u{7f}' {
        ' '
    } else {
        ch
    }
}

impl Cell {
    /// Create a new cell with just a character
    pub fn new(ch: char) -> Self {
        Self {
            ch: printable(ch),
            ..Default::default()
        }
    }

    /// Create a cell with full styling
    pub fn styled(
        ch: char,
        fg: Option<Color>,
        bg: Option<Color>,
        bold: bool,
        underline: bool,
    ) -> Self {
        Self {
            ch: printable(ch),
            fg,
            bg,
            bold,
            underline,
        }
    }
}

/// A screen buffer that holds the entire frame in memory.
///
/// All drawing operations write to this buffer, and then the entire
/// frame is rendered to the terminal in one operation.
pub struct ScreenBuffer {
    cells: Vec<Cell>,
    width: u16,
    height: u16,
}

impl ScreenBuffer {
    /// Create a new screen buffer with the given dimensions.
    pub fn new(width: u16, height: u16) -> Self {
        let size = (width as usize) * (height as usize);
        Self {
            cells: vec![Cell::default(); size],
            width,
            height,
        }
    }

    /// Clear the buffer, resetting all cells to default (spaces).
    pub fn clear(&mut self) {
        for cell in &mut self.cells {
            *cell = Cell::default();
        }
    }

    /// Resize the buffer if dimensions changed.
    pub fn resize(&mut self, width: u16, height: u16) {
        if self.width != width || self.height != height {
            self.width = width;
            self.height = height;
            let size = (width as usize) * (height as usize);
            self.cells = vec![Cell::default(); size];
        }
    }

    /// Get the buffer width.
    pub fn width(&self) -> u16 {
        self.width
    }

    /// Get the buffer height.
    pub fn height(&self) -> u16 {
        self.height
    }

    /// Get the index into the cells vector for a given position.
    #[inline]
    fn index(&self, x: u16, y: u16) -> Option<usize> {
        if x < self.width && y < self.height {
            Some((y as usize) * (self.width as usize) + (x as usize))
        } else {
            None
        }
    }

    /// Read a cell back. Tests only — the renderer never needs it, so it costs
    /// the release build nothing.
    #[cfg(test)]
    pub fn cell(&self, x: u16, y: u16) -> Option<&Cell> {
        self.index(x, y).map(|idx| &self.cells[idx])
    }

    /// Set a single cell at the given position.
    pub fn set_cell(&mut self, x: u16, y: u16, cell: Cell) {
        if let Some(idx) = self.index(x, y) {
            self.cells[idx] = cell;
        }
    }

    /// Put a string at the given position with styling.
    /// Returns the number of characters actually written.
    #[allow(clippy::too_many_arguments)]
    pub fn put_str(
        &mut self,
        x: u16,
        y: u16,
        text: &str,
        fg: Option<Color>,
        bg: Option<Color>,
        bold: bool,
        underline: bool,
    ) -> u16 {
        let mut written = 0;
        for (i, ch) in text.chars().enumerate() {
            let cell_x = x.saturating_add(i as u16);
            if cell_x >= self.width {
                break;
            }
            self.set_cell(cell_x, y, Cell::styled(ch, fg, bg, bold, underline));
            written += 1;
        }
        written
    }

    /// Put a string with default styling (no colors, no attributes).
    pub fn put_str_plain(&mut self, x: u16, y: u16, text: &str) -> u16 {
        self.put_str(x, y, text, None, None, false, false)
    }

    /// Put a single character at the given position with styling.
    #[allow(clippy::too_many_arguments)]
    pub fn put_char(
        &mut self,
        x: u16,
        y: u16,
        ch: char,
        fg: Option<Color>,
        bg: Option<Color>,
        bold: bool,
        underline: bool,
    ) {
        self.set_cell(x, y, Cell::styled(ch, fg, bg, bold, underline));
    }

    /// Render the full buffer to ANSI escape sequences (no previous frame).
    pub fn render(&self, start_row: u16) -> String {
        self.render_diff(None, start_row, false)
    }

    /// Render the full buffer for fullscreen mode (starting at row 0).
    pub fn render_fullscreen(&self) -> String {
        self.render_diff(None, 0, true)
    }

    /// Render only the rows that changed since `prev`.
    ///
    /// `prev` must hold the frame currently on screen, with the same
    /// dimensions and anchor; pass `None` to repaint everything (first frame,
    /// resize, mode switch — a dimension mismatch falls back to a full repaint
    /// by itself). Unchanged rows emit nothing. Emitted rows write their cells
    /// up to the last non-default one and then clear to end of line, so
    /// trailing blanks cost nothing. Only a forced fullscreen repaint clears
    /// the whole screen — doing that every frame was the flicker.
    pub fn render_diff(
        &self,
        prev: Option<&ScreenBuffer>,
        start_row: u16,
        fullscreen: bool,
    ) -> String {
        let mut output = String::with_capacity(1024);
        let prev = prev.filter(|p| p.width == self.width && p.height == self.height);
        if fullscreen && prev.is_none() {
            let _ = write!(output, "\x1b[H\x1b[2J");
        }

        // Track current style state to minimize escape sequences. Skipped rows
        // emit nothing, so the terminal's SGR state carries across them and
        // the tracking stays valid.
        let mut current_fg: Option<Color> = None;
        let mut current_bg: Option<Color> = None;
        let mut current_bold = false;
        let mut current_underline = false;
        let default_cell = Cell::default();
        let width = self.width as usize;
        let mut changed = false;

        for y in 0..self.height {
            let range = (y as usize) * width..(y as usize + 1) * width;
            let row = &self.cells[range.clone()];
            if let Some(p) = prev
                && p.cells[range] == *row
            {
                continue;
            }
            changed = true;

            // Move cursor to start of line
            let _ = write!(output, "\x1b[{};1H", start_row + y + 1);

            let last_used = row.iter().rposition(|c| *c != default_cell);
            if let Some(last) = last_used {
                for cell in &row[..=last] {
                    // Check if we need to reset (going from styled to unstyled)
                    let needs_reset = (current_bold && !cell.bold)
                        || (current_underline && !cell.underline)
                        || (current_fg.is_some() && cell.fg.is_none())
                        || (current_bg.is_some() && cell.bg.is_none());

                    if needs_reset {
                        let _ = write!(output, "\x1b[0m");
                        current_fg = None;
                        current_bg = None;
                        current_bold = false;
                        current_underline = false;
                    }

                    if cell.bold && !current_bold {
                        let _ = write!(output, "\x1b[1m");
                        current_bold = true;
                    }

                    if cell.underline && !current_underline {
                        let _ = write!(output, "\x1b[4m");
                        current_underline = true;
                    }

                    if cell.fg != current_fg
                        && let Some(color) = cell.fg
                    {
                        write_fg_color(&mut output, color);
                        current_fg = cell.fg;
                    }

                    if cell.bg != current_bg
                        && let Some(color) = cell.bg
                    {
                        write_bg_color(&mut output, color);
                        current_bg = cell.bg;
                    }

                    output.push(cell.ch);
                }
            }

            // Erase whatever the previous frame left beyond this row's content.
            // On BCE terminals `\x1b[K` paints with the current background, so
            // drop the style first.
            if current_fg.is_some() || current_bg.is_some() || current_bold || current_underline {
                let _ = write!(output, "\x1b[0m");
                current_fg = None;
                current_bg = None;
                current_bold = false;
                current_underline = false;
            }
            let _ = write!(output, "\x1b[K");
        }

        if changed {
            // Reset attributes and park the cursor on the prompt row, where a
            // visible cursor belongs.
            let _ = write!(output, "\x1b[0m\x1b[{};1H", start_row + 1);
        }

        output
    }
}

/// Write foreground color escape sequence
fn write_fg_color(output: &mut String, color: Color) {
    match color {
        Color::Black => {
            let _ = write!(output, "\x1b[30m");
        }
        Color::DarkGrey => {
            let _ = write!(output, "\x1b[90m");
        }
        Color::Red => {
            let _ = write!(output, "\x1b[31m");
        }
        Color::DarkRed => {
            let _ = write!(output, "\x1b[31m");
        }
        Color::Green => {
            let _ = write!(output, "\x1b[32m");
        }
        Color::DarkGreen => {
            let _ = write!(output, "\x1b[32m");
        }
        Color::Yellow => {
            let _ = write!(output, "\x1b[33m");
        }
        Color::DarkYellow => {
            let _ = write!(output, "\x1b[33m");
        }
        Color::Blue => {
            let _ = write!(output, "\x1b[34m");
        }
        Color::DarkBlue => {
            let _ = write!(output, "\x1b[34m");
        }
        Color::Magenta => {
            let _ = write!(output, "\x1b[35m");
        }
        Color::DarkMagenta => {
            let _ = write!(output, "\x1b[35m");
        }
        Color::Cyan => {
            let _ = write!(output, "\x1b[36m");
        }
        Color::DarkCyan => {
            let _ = write!(output, "\x1b[36m");
        }
        Color::White => {
            let _ = write!(output, "\x1b[37m");
        }
        Color::Grey => {
            let _ = write!(output, "\x1b[37m");
        }
        Color::Rgb { r, g, b } => {
            let _ = write!(output, "\x1b[38;2;{};{};{}m", r, g, b);
        }
        Color::AnsiValue(v) => {
            let _ = write!(output, "\x1b[38;5;{}m", v);
        }
        Color::Reset => {
            let _ = write!(output, "\x1b[39m");
        }
    }
}

/// Write background color escape sequence
fn write_bg_color(output: &mut String, color: Color) {
    match color {
        Color::Black => {
            let _ = write!(output, "\x1b[40m");
        }
        Color::DarkGrey => {
            let _ = write!(output, "\x1b[100m");
        }
        Color::Red => {
            let _ = write!(output, "\x1b[41m");
        }
        Color::DarkRed => {
            let _ = write!(output, "\x1b[41m");
        }
        Color::Green => {
            let _ = write!(output, "\x1b[42m");
        }
        Color::DarkGreen => {
            let _ = write!(output, "\x1b[42m");
        }
        Color::Yellow => {
            let _ = write!(output, "\x1b[43m");
        }
        Color::DarkYellow => {
            let _ = write!(output, "\x1b[43m");
        }
        Color::Blue => {
            let _ = write!(output, "\x1b[44m");
        }
        Color::DarkBlue => {
            let _ = write!(output, "\x1b[44m");
        }
        Color::Magenta => {
            let _ = write!(output, "\x1b[45m");
        }
        Color::DarkMagenta => {
            let _ = write!(output, "\x1b[45m");
        }
        Color::Cyan => {
            let _ = write!(output, "\x1b[46m");
        }
        Color::DarkCyan => {
            let _ = write!(output, "\x1b[46m");
        }
        Color::White => {
            let _ = write!(output, "\x1b[47m");
        }
        Color::Grey => {
            let _ = write!(output, "\x1b[47m");
        }
        Color::Rgb { r, g, b } => {
            let _ = write!(output, "\x1b[48;2;{};{};{}m", r, g, b);
        }
        Color::AnsiValue(v) => {
            let _ = write!(output, "\x1b[48;5;{}m", v);
        }
        Color::Reset => {
            let _ = write!(output, "\x1b[49m");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cell_default() {
        let cell = Cell::default();
        assert_eq!(cell.ch, ' ');
        assert_eq!(cell.fg, None);
        assert_eq!(cell.bg, None);
        assert!(!cell.bold);
        assert!(!cell.underline);
    }

    #[test]
    fn test_cell_new() {
        let cell = Cell::new('x');
        assert_eq!(cell.ch, 'x');
        assert_eq!(cell.fg, None);
    }

    #[test]
    fn cells_never_hold_a_control_character() {
        for ch in ['\t', '\r', '\n', '\x00', '\x01', '\x07', '\u{7f}'] {
            assert_eq!(Cell::new(ch).ch, ' ', "Cell::new({ch:?})");
            assert_eq!(
                Cell::styled(ch, Some(Color::Red), None, true, false).ch,
                ' ',
                "Cell::styled({ch:?})"
            );
        }
        // ESC is a control character too: it must never reach a cell either.
        // ANSI colour is resolved into cell styling before this point.
        assert_eq!(Cell::new('\x1b').ch, ' ');
    }

    /// A tab used to reach the terminal verbatim and advance it to the next tab
    /// stop, shifting every column drawn after it -- the preview divider
    /// included. Control characters are substituted rather than dropped so that
    /// the column count callers advance by stays the char count.
    #[test]
    fn put_str_keeps_control_characters_out_of_the_frame_without_shifting_columns() {
        let mut buffer = ScreenBuffer::new(40, 2);
        let text = "a\tb\rc\x00d";
        let written = buffer.put_str_plain(0, 0, text);

        assert_eq!(written as usize, text.chars().count());
        let row: String = (0..written).map(|x| buffer.cells[x as usize].ch).collect();
        assert_eq!(row, "a b c d");
        assert!(
            (0..written).all(|x| (buffer.cells[x as usize].ch as u32) >= 0x20),
            "a control character survived into the buffer"
        );

        // The next write still lands exactly where the caller expects.
        buffer.put_str_plain(written, 0, "|");
        assert_eq!(buffer.cells[written as usize].ch, '|');
    }

    #[test]
    fn test_cell_styled() {
        let cell = Cell::styled('A', Some(Color::Red), Some(Color::Blue), true, true);
        assert_eq!(cell.ch, 'A');
        assert_eq!(cell.fg, Some(Color::Red));
        assert_eq!(cell.bg, Some(Color::Blue));
        assert!(cell.bold);
        assert!(cell.underline);
    }

    #[test]
    fn test_buffer_new() {
        let buffer = ScreenBuffer::new(80, 24);
        assert_eq!(buffer.width(), 80);
        assert_eq!(buffer.height(), 24);
        assert_eq!(buffer.cells.len(), 80 * 24);
    }

    #[test]
    fn test_buffer_clear() {
        let mut buffer = ScreenBuffer::new(10, 10);
        buffer.put_str(0, 0, "test", Some(Color::Red), None, true, false);
        buffer.clear();

        // All cells should be default after clear
        for cell in &buffer.cells {
            assert_eq!(*cell, Cell::default());
        }
    }

    #[test]
    fn test_buffer_resize() {
        let mut buffer = ScreenBuffer::new(10, 10);
        buffer.put_str(0, 0, "test", None, None, false, false);

        buffer.resize(20, 20);
        assert_eq!(buffer.width(), 20);
        assert_eq!(buffer.height(), 20);
        assert_eq!(buffer.cells.len(), 400);
    }

    #[test]
    fn test_buffer_put_str() {
        let mut buffer = ScreenBuffer::new(20, 10);
        let written = buffer.put_str(0, 0, "hello", Some(Color::Green), None, false, false);

        assert_eq!(written, 5);
        assert_eq!(buffer.cells[0].ch, 'h');
        assert_eq!(buffer.cells[1].ch, 'e');
        assert_eq!(buffer.cells[4].ch, 'o');
        assert_eq!(buffer.cells[0].fg, Some(Color::Green));
    }

    #[test]
    fn test_buffer_put_str_truncate() {
        let mut buffer = ScreenBuffer::new(5, 1);
        let written = buffer.put_str(0, 0, "hello world", None, None, false, false);

        assert_eq!(written, 5);
        assert_eq!(buffer.cells[4].ch, 'o');
    }

    #[test]
    fn test_buffer_put_char() {
        let mut buffer = ScreenBuffer::new(10, 10);
        buffer.put_char(
            5,
            5,
            'X',
            Some(Color::Yellow),
            Some(Color::Blue),
            true,
            true,
        );

        let idx = 5 * 10 + 5;
        assert_eq!(buffer.cells[idx].ch, 'X');
        assert_eq!(buffer.cells[idx].fg, Some(Color::Yellow));
        assert_eq!(buffer.cells[idx].bg, Some(Color::Blue));
        assert!(buffer.cells[idx].bold);
        assert!(buffer.cells[idx].underline);
    }

    #[test]
    fn test_buffer_out_of_bounds() {
        let mut buffer = ScreenBuffer::new(10, 10);
        // These should not panic
        buffer.set_cell(100, 100, Cell::new('x'));
        buffer.put_str(100, 0, "test", None, None, false, false);
    }

    #[test]
    fn test_render_contains_escape_sequences() {
        let mut buffer = ScreenBuffer::new(10, 2);
        buffer.put_str(0, 0, "hello", Some(Color::Red), None, true, false);

        let output = buffer.render(0);

        // Should contain cursor positioning
        assert!(output.contains("\x1b["));
        // Should contain the text
        assert!(output.contains("hello"));
        // Should reset attributes before parking the cursor at the end
        assert!(output.contains("\x1b[0m"));
    }

    #[test]
    fn test_render_fullscreen() {
        let mut buffer = ScreenBuffer::new(10, 2);
        buffer.put_str(0, 0, "test", None, None, false, false);

        let output = buffer.render_fullscreen();

        // Should start with home and clear
        assert!(output.starts_with("\x1b[H\x1b[2J"));
        assert!(output.contains("test"));
    }

    #[test]
    fn render_diff_emits_nothing_for_identical_frames() {
        let mut a = ScreenBuffer::new(20, 4);
        a.put_str_plain(0, 1, "hello");
        let mut b = ScreenBuffer::new(20, 4);
        b.put_str_plain(0, 1, "hello");
        assert!(a.render_diff(Some(&b), 5, false).is_empty());
        assert!(a.render_diff(Some(&b), 0, true).is_empty());
    }

    #[test]
    fn render_diff_reemits_only_the_changed_row() {
        let mut prev = ScreenBuffer::new(20, 4);
        prev.put_str_plain(0, 0, "> q");
        prev.put_str_plain(0, 2, "beta");
        let mut next = ScreenBuffer::new(20, 4);
        next.put_str_plain(0, 0, "> q");
        next.put_str_plain(0, 2, "gamma");

        let out = next.render_diff(Some(&prev), 0, false);
        // The third screen row is rewritten; the untouched prompt row is not.
        assert!(
            out.contains("\x1b[3;1H"),
            "changed row must be moved to: {out:?}"
        );
        assert!(out.contains("gamma"));
        assert!(
            !out.contains("> q"),
            "unchanged prompt row re-emitted: {out:?}"
        );
    }

    #[test]
    fn render_diff_clears_to_eol_instead_of_writing_trailing_blanks() {
        let mut buf = ScreenBuffer::new(20, 1);
        buf.put_str_plain(0, 0, "hi");
        let out = buf.render_diff(None, 0, false);
        assert!(
            out.contains("hi\x1b[K"),
            "expected clear-to-eol after content: {out:?}"
        );
        assert!(
            !out.contains("hi "),
            "trailing blanks must not be written: {out:?}"
        );
    }

    #[test]
    fn render_diff_dimension_mismatch_forces_a_full_repaint() {
        let mut prev = ScreenBuffer::new(10, 2);
        prev.put_str_plain(0, 0, "x");
        let mut next = ScreenBuffer::new(20, 4);
        next.put_str_plain(0, 0, "x");
        let out = next.render_diff(Some(&prev), 0, false);
        assert_eq!(
            out.matches("\x1b[K").count(),
            4,
            "all four rows repaint: {out:?}"
        );
    }

    #[test]
    fn render_diff_fullscreen_clears_the_screen_only_on_full_repaints() {
        let mut a = ScreenBuffer::new(20, 4);
        a.put_str_plain(0, 0, "x");
        let mut b = ScreenBuffer::new(20, 4);
        b.put_str_plain(0, 0, "y");
        assert!(a.render_diff(None, 0, true).starts_with("\x1b[H\x1b[2J"));
        let steady = b.render_diff(Some(&a), 0, true);
        assert!(
            !steady.contains("\x1b[2J"),
            "steady-state frame cleared the screen: {steady:?}"
        );
        assert!(steady.contains("y"));
    }
}
