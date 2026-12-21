use crate::fuzzy::FuzzyFinder;
use crate::tui::controls::Action;
use crate::tui::preview::PreviewState;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Handle key events in async mode.
///
/// `invert_arrows` flips what `Up` and `Down` mean for the *list*, for the
/// `--bottom` layout where the best match is drawn next to the prompt and the
/// list climbs away from it: there, moving up the screen means moving forward
/// through the results. The preview pane scrolls by screen direction either
/// way, and `Tab` keeps walking the list in rank order, as fzf's does.
pub async fn handle_async_key_event(
    key_event: &KeyEvent,
    fuzzy_finder: &mut FuzzyFinder,
    preview_state: &mut PreviewState,
    invert_arrows: bool,
) -> Action {
    // Preview-focused navigation
    if preview_state.focused {
        match key_event.code {
            KeyCode::Up => {
                preview_state.scroll_up(1);
                return Action::Continue;
            }
            KeyCode::Down => {
                let max = preview_state.lines.len();
                preview_state.scroll_down(1, max);
                return Action::Continue;
            }
            KeyCode::Left => {
                preview_state.focused = false;
                return Action::Continue;
            }
            KeyCode::Esc => {
                preview_state.focused = false;
                return Action::Continue;
            }
            KeyCode::Enter => {
                fuzzy_finder.ensure_filtered().await;
                let selected = fuzzy_finder.get_selected_items();
                if !selected.is_empty() {
                    return Action::Select(selected);
                } else if let Some((idx, item)) = current_selection(fuzzy_finder) {
                    return Action::Select(vec![(idx, item)]);
                }
                return Action::Continue;
            }
            _ => {
                // Fall through to list handling
            }
        }
    }

    match key_event.code {
        KeyCode::Char(c) => {
            if (c == 'q' || c == 'c') && key_event.modifiers.contains(KeyModifiers::CONTROL) {
                Action::Exit
            } else if c == ' ' && fuzzy_finder.is_multi_select() {
                fuzzy_finder.ensure_filtered().await;
                fuzzy_finder.toggle_selection();
                Action::Continue
            } else if c == 'p' && key_event.modifiers.contains(KeyModifiers::CONTROL) {
                preview_state.toggle_visible();
                Action::Continue
            } else if c == 'f' && key_event.modifiers.contains(KeyModifiers::CONTROL) {
                // The mode lives in the render loop, which owns the terminal.
                Action::ToggleFullscreen
            } else if c == 'u' && key_event.modifiers.contains(KeyModifiers::CONTROL) {
                if preview_state.visible {
                    preview_state.scroll_up(available_height_for_preview(preview_state) / 2);
                }
                Action::Continue
            } else if c == 'd' && key_event.modifiers.contains(KeyModifiers::CONTROL) {
                if preview_state.visible {
                    let h = available_height_for_preview(preview_state);
                    preview_state.scroll_down(h / 2, preview_state.lines.len());
                }
                Action::Continue
            } else {
                let mut query = fuzzy_finder.get_query().to_string();
                query.push(c);
                fuzzy_finder.set_query(query).await;
                Action::Continue
            }
        }
        KeyCode::Backspace => {
            let mut query = fuzzy_finder.get_query().to_string();
            query.pop();
            fuzzy_finder.set_query(query).await;
            Action::Continue
        }
        KeyCode::Up => {
            fuzzy_finder.ensure_filtered().await;
            fuzzy_finder.move_cursor(if invert_arrows { 1 } else { -1 });
            Action::Continue
        }
        KeyCode::Down => {
            fuzzy_finder.ensure_filtered().await;
            fuzzy_finder.move_cursor(if invert_arrows { -1 } else { 1 });
            Action::Continue
        }
        KeyCode::Left => {
            if preview_state.visible {
                preview_state.focused = false;
            }
            Action::Continue
        }
        KeyCode::Right => {
            if preview_state.visible {
                preview_state.focused = true;
            }
            Action::Continue
        }
        KeyCode::Tab => {
            if fuzzy_finder.is_multi_select() {
                fuzzy_finder.ensure_filtered().await;
                fuzzy_finder.toggle_selection();
                // Move to next item without wrapping (stop at bottom)
                fuzzy_finder.move_cursor_clamped(1);
            }
            Action::Continue
        }
        KeyCode::Enter => {
            fuzzy_finder.ensure_filtered().await;
            let selected = fuzzy_finder.get_selected_items();
            if !selected.is_empty() {
                Action::Select(selected)
            } else if let Some((idx, item)) = current_selection(fuzzy_finder) {
                // No explicit selection in either mode: take the item under
                // the cursor.
                Action::Select(vec![(idx, item)])
            } else {
                Action::Continue
            }
        }
        KeyCode::Esc => {
            // Two-stage escape: first clears query, second exits
            if fuzzy_finder.get_query().is_empty() {
                Action::Exit
            } else {
                fuzzy_finder.set_query(String::new()).await;
                Action::Continue
            }
        }
        _ => Action::Continue,
    }
}

/// The item under the cursor, as `(original_index, item)`.
fn current_selection(fuzzy_finder: &FuzzyFinder) -> Option<(usize, String)> {
    let cursor_pos = fuzzy_finder.get_cursor_position();
    let item = fuzzy_finder.filtered_item(cursor_pos)?;
    let idx = fuzzy_finder.get_original_index(cursor_pos)?;
    Some((idx, item.to_string()))
}

/// Helper for Ctrl+U/D scroll amount in preview pane
fn available_height_for_preview(preview_state: &PreviewState) -> usize {
    // Approximate: we don't have config here, use a reasonable default
    preview_state.lines.len().min(20)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn plain(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    #[tokio::test]
    async fn ctrl_f_asks_the_render_loop_to_switch_modes() {
        let mut finder = FuzzyFinder::new(false);
        let mut preview = PreviewState::new();
        let action = handle_async_key_event(&ctrl('f'), &mut finder, &mut preview, false).await;
        assert_eq!(action, Action::ToggleFullscreen);
        // The key is a view concern only: it must not touch the query.
        assert_eq!(finder.get_query(), "");
    }

    #[tokio::test]
    async fn a_bare_f_still_types() {
        let mut finder = FuzzyFinder::new(false);
        let mut preview = PreviewState::new();
        let action = handle_async_key_event(&plain('f'), &mut finder, &mut preview, false).await;
        assert_eq!(action, Action::Continue);
        assert_eq!(finder.get_query(), "f");
    }

    #[tokio::test]
    async fn ctrl_f_is_not_swallowed_by_a_focused_preview() {
        let mut finder = FuzzyFinder::new(false);
        let mut preview = PreviewState::new();
        preview.visible = true;
        preview.focused = true;
        let action = handle_async_key_event(&ctrl('f'), &mut finder, &mut preview, false).await;
        assert_eq!(action, Action::ToggleFullscreen);
    }

    #[tokio::test]
    async fn arrows_follow_the_visual_direction_in_the_bottom_layout() {
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        let down = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);

        // Prompt on top: Up moves toward the best match, which is row 1.
        let mut finder = FuzzyFinder::new(false);
        finder
            .add_items(vec!["a".into(), "b".into(), "c".into()])
            .await;
        let mut preview = PreviewState::new();
        handle_async_key_event(&down, &mut finder, &mut preview, false).await;
        assert_eq!(finder.get_cursor_position(), 1);
        handle_async_key_event(&up, &mut finder, &mut preview, false).await;
        assert_eq!(finder.get_cursor_position(), 0);

        // Prompt at the bottom: the list climbs, so Up walks forward through it.
        handle_async_key_event(&up, &mut finder, &mut preview, true).await;
        assert_eq!(finder.get_cursor_position(), 1);
        handle_async_key_event(&down, &mut finder, &mut preview, true).await;
        assert_eq!(finder.get_cursor_position(), 0);
    }

    #[tokio::test]
    async fn a_focused_preview_scrolls_by_screen_direction_either_way() {
        let mut finder = FuzzyFinder::new(false);
        let mut preview = PreviewState::new();
        preview.visible = true;
        preview.focused = true;
        preview.lines = std::sync::Arc::new(vec![Vec::new(); 10]);

        let down = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        handle_async_key_event(&down, &mut finder, &mut preview, true).await;
        assert_eq!(preview.scroll, 1);
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        handle_async_key_event(&up, &mut finder, &mut preview, true).await;
        assert_eq!(preview.scroll, 0);
    }
}
