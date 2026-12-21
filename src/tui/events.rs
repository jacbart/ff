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
///
/// `follow_armed` is owned by the render loop (like `preview_state`) and
/// updated in place: moving the list cursor disarms auto-scroll so a record can
/// be read, while `End` and `Ctrl+T` re-arm it. Typing deliberately does *not*
/// disarm -- a follow session orders chronologically, so following the newest
/// *match* is exactly right.
pub async fn handle_async_key_event(
    key_event: &KeyEvent,
    fuzzy_finder: &mut FuzzyFinder,
    preview_state: &mut PreviewState,
    invert_arrows: bool,
    follow_armed: &mut bool,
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
            } else if c == 't' && key_event.modifiers.contains(KeyModifiers::CONTROL) {
                // Deliberate follow toggle ("tail"), usable while already
                // sitting at the tail -- where `End` would be a no-op.
                *follow_armed = !*follow_armed;
                if *follow_armed {
                    fuzzy_finder.ensure_filtered().await;
                    fuzzy_finder.move_cursor_to_last();
                }
                Action::Continue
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
            // Walking the list means you want to read something: stop chasing
            // the tail until asked to resume.
            *follow_armed = false;
            Action::Continue
        }
        KeyCode::Down => {
            fuzzy_finder.ensure_filtered().await;
            fuzzy_finder.move_cursor(if invert_arrows { -1 } else { 1 });
            *follow_armed = false;
            Action::Continue
        }
        // `End` and `Home` address the *result list*, not the screen, so unlike
        // `Up`/`Down` they ignore `invert_arrows`: `End` is always the newest
        // row even when `--bottom` draws it at the top edge.
        KeyCode::End => {
            fuzzy_finder.ensure_filtered().await;
            fuzzy_finder.move_cursor_to_last();
            *follow_armed = true;
            Action::Continue
        }
        KeyCode::Home => {
            fuzzy_finder.ensure_filtered().await;
            fuzzy_finder.move_cursor_to_first();
            *follow_armed = false;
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
                *follow_armed = false;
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
        let action =
            handle_async_key_event(&ctrl('f'), &mut finder, &mut preview, false, &mut false).await;
        assert_eq!(action, Action::ToggleFullscreen);
        // The key is a view concern only: it must not touch the query.
        assert_eq!(finder.get_query(), "");
    }

    #[tokio::test]
    async fn a_bare_f_still_types() {
        let mut finder = FuzzyFinder::new(false);
        let mut preview = PreviewState::new();
        let action =
            handle_async_key_event(&plain('f'), &mut finder, &mut preview, false, &mut false).await;
        assert_eq!(action, Action::Continue);
        assert_eq!(finder.get_query(), "f");
    }

    #[tokio::test]
    async fn ctrl_f_is_not_swallowed_by_a_focused_preview() {
        let mut finder = FuzzyFinder::new(false);
        let mut preview = PreviewState::new();
        preview.visible = true;
        preview.focused = true;
        let action =
            handle_async_key_event(&ctrl('f'), &mut finder, &mut preview, false, &mut false).await;
        assert_eq!(action, Action::ToggleFullscreen);
    }

    #[tokio::test]
    async fn end_jumps_to_the_newest_row_and_re_arms_follow() {
        let mut finder = FuzzyFinder::new(false);
        finder
            .add_items(vec!["a".into(), "b".into(), "c".into()])
            .await;
        let mut preview = PreviewState::new();
        let mut follow = false;

        let end = KeyEvent::new(KeyCode::End, KeyModifiers::NONE);
        let action =
            handle_async_key_event(&end, &mut finder, &mut preview, false, &mut follow).await;

        assert_eq!(action, Action::Continue);
        assert!(follow, "End must re-attach to the tail");
        assert_eq!(finder.get_cursor_position(), 2);
        // A navigation key, not a query key.
        assert_eq!(finder.get_query(), "");
    }

    #[tokio::test]
    async fn home_jumps_to_the_oldest_row_and_pauses_follow() {
        let mut finder = FuzzyFinder::new(false);
        finder
            .add_items(vec!["a".into(), "b".into(), "c".into()])
            .await;
        let mut preview = PreviewState::new();
        let mut follow = true;
        finder.move_cursor_to_last();

        let home = KeyEvent::new(KeyCode::Home, KeyModifiers::NONE);
        handle_async_key_event(&home, &mut finder, &mut preview, false, &mut follow).await;

        assert!(!follow);
        assert_eq!(finder.get_cursor_position(), 0);
    }

    #[tokio::test]
    async fn moving_the_cursor_pauses_follow() {
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        let mut finder = FuzzyFinder::new(false);
        finder
            .add_items(vec!["a".into(), "b".into(), "c".into()])
            .await;
        let mut preview = PreviewState::new();
        let mut follow = true;

        handle_async_key_event(&up, &mut finder, &mut preview, false, &mut follow).await;
        assert!(!follow, "walking the list means you want to read something");
    }

    /// Scrolling the *preview* is reading, not navigating: it must not detach
    /// the list from the tail.
    #[tokio::test]
    async fn scrolling_a_focused_preview_leaves_follow_armed() {
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        let mut finder = FuzzyFinder::new(false);
        finder.add_items(vec!["a".into(), "b".into()]).await;
        let mut preview = PreviewState::new();
        preview.visible = true;
        preview.focused = true;
        let mut follow = true;

        handle_async_key_event(&up, &mut finder, &mut preview, false, &mut follow).await;
        assert!(follow);
    }

    #[tokio::test]
    async fn ctrl_t_toggles_follow_without_typing() {
        let mut finder = FuzzyFinder::new(false);
        finder.add_items(vec!["a".into(), "b".into()]).await;
        let mut preview = PreviewState::new();
        let mut follow = false;

        handle_async_key_event(&ctrl('t'), &mut finder, &mut preview, false, &mut follow).await;
        assert!(follow);
        assert_eq!(finder.get_cursor_position(), 1, "arming jumps to the tail");
        assert_eq!(finder.get_query(), "");

        handle_async_key_event(&ctrl('t'), &mut finder, &mut preview, false, &mut follow).await;
        assert!(!follow, "and toggles back off while sitting at the tail");
    }

    #[tokio::test]
    async fn a_bare_t_still_types() {
        let mut finder = FuzzyFinder::new(false);
        let mut preview = PreviewState::new();
        let mut follow = false;
        handle_async_key_event(&plain('t'), &mut finder, &mut preview, false, &mut follow).await;
        assert_eq!(finder.get_query(), "t");
        assert!(!follow);
    }

    /// Typing narrows which lines you are following, it does not mean you want
    /// to stop -- a follow session orders chronologically, so the newest match
    /// is still the last row.
    #[tokio::test]
    async fn typing_does_not_pause_follow() {
        let mut finder = FuzzyFinder::new(false);
        finder.add_items(vec!["alpha".into(), "beta".into()]).await;
        let mut preview = PreviewState::new();
        let mut follow = true;

        handle_async_key_event(&plain('a'), &mut finder, &mut preview, false, &mut follow).await;
        assert!(follow);
        assert_eq!(finder.get_query(), "a");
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
        handle_async_key_event(&down, &mut finder, &mut preview, false, &mut false).await;
        assert_eq!(finder.get_cursor_position(), 1);
        handle_async_key_event(&up, &mut finder, &mut preview, false, &mut false).await;
        assert_eq!(finder.get_cursor_position(), 0);

        // Prompt at the bottom: the list climbs, so Up walks forward through it.
        handle_async_key_event(&up, &mut finder, &mut preview, true, &mut false).await;
        assert_eq!(finder.get_cursor_position(), 1);
        handle_async_key_event(&down, &mut finder, &mut preview, true, &mut false).await;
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
        handle_async_key_event(&down, &mut finder, &mut preview, true, &mut false).await;
        assert_eq!(preview.scroll, 1);
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        handle_async_key_event(&up, &mut finder, &mut preview, true, &mut false).await;
        assert_eq!(preview.scroll, 0);
    }
}
