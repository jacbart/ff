use ff::fuzzy::FuzzyFinder;

#[tokio::test]
async fn test_fuzzy_finder_new() {
    let items = vec![
        "apple".to_string(),
        "banana".to_string(),
        "cherry".to_string(),
    ];
    let finder = FuzzyFinder::with_items_async(items.clone(), false).await;

    assert_eq!(finder.get_filtered_items(), items.as_slice());
    assert_eq!(finder.get_query(), "");
    assert_eq!(finder.get_cursor_position(), 0);
}

#[tokio::test]
async fn test_fuzzy_finder_new_multi_select() {
    let items = vec![
        "apple".to_string(),
        "banana".to_string(),
        "cherry".to_string(),
    ];
    let finder = FuzzyFinder::with_items_async(items.clone(), true).await;

    assert_eq!(finder.get_filtered_items(), items.as_slice());
    assert_eq!(finder.get_query(), "");
    assert_eq!(finder.get_cursor_position(), 0);
}

#[tokio::test]
async fn test_fuzzy_finder_empty_items() {
    let finder = FuzzyFinder::with_items_async(vec![], false).await;

    assert!(finder.get_filtered_items().is_empty());
    assert_eq!(finder.get_query(), "");
    assert_eq!(finder.get_cursor_position(), 0);
}

#[tokio::test]
async fn test_update_filter_empty_query() {
    let mut finder =
        FuzzyFinder::with_items_async(vec!["apple".to_string(), "banana".to_string()], false).await;
    finder.set_query("".to_string()).await;

    assert_eq!(
        finder.get_filtered_items(),
        vec!["apple".to_string(), "banana".to_string()].as_slice()
    );
    assert_eq!(finder.get_cursor_position(), 0);
}

#[tokio::test]
async fn test_update_filter_with_query() {
    let mut finder = FuzzyFinder::with_items_async(
        vec![
            "apple".to_string(),
            "banana".to_string(),
            "cherry".to_string(),
        ],
        false,
    )
    .await;
    finder.set_query("ap".to_string()).await;

    assert_eq!(
        finder.get_filtered_items(),
        vec!["apple".to_string()].as_slice()
    );
    assert_eq!(finder.get_cursor_position(), 0);
}

#[tokio::test]
async fn test_update_filter_no_matches() {
    let mut finder =
        FuzzyFinder::with_items_async(vec!["apple".to_string(), "banana".to_string()], false).await;
    finder.set_query("xyz".to_string()).await;

    assert!(finder.get_filtered_items().is_empty());
    assert_eq!(finder.get_cursor_position(), 0);
}

#[tokio::test]
async fn test_update_filter_case_insensitive() {
    let mut finder =
        FuzzyFinder::with_items_async(vec!["Apple".to_string(), "Banana".to_string()], false).await;
    finder.set_query("ap".to_string()).await;

    assert_eq!(
        finder.get_filtered_items(),
        vec!["Apple".to_string()].as_slice()
    );
    assert_eq!(finder.get_cursor_position(), 0);
}

#[tokio::test]
async fn test_move_cursor_up() {
    let mut finder = FuzzyFinder::with_items_async(
        vec![
            "apple".to_string(),
            "banana".to_string(),
            "cherry".to_string(),
        ],
        false,
    )
    .await;

    // Move cursor to position 1
    finder.move_cursor(1);
    assert_eq!(finder.get_cursor_position(), 1);

    // Move cursor up
    finder.move_cursor(-1);
    assert_eq!(finder.get_cursor_position(), 0);
}

#[tokio::test]
async fn test_move_cursor_up_at_top() {
    let mut finder =
        FuzzyFinder::with_items_async(vec!["apple".to_string(), "banana".to_string()], false).await;
    finder.move_cursor(-1);

    assert_eq!(finder.get_cursor_position(), 1); // Should wrap to bottom
}

#[tokio::test]
async fn test_move_cursor_down() {
    let mut finder = FuzzyFinder::with_items_async(
        vec![
            "apple".to_string(),
            "banana".to_string(),
            "cherry".to_string(),
        ],
        false,
    )
    .await;
    finder.move_cursor(1);

    assert_eq!(finder.get_cursor_position(), 1);
}

#[tokio::test]
async fn test_move_cursor_down_at_bottom() {
    let mut finder =
        FuzzyFinder::with_items_async(vec!["apple".to_string(), "banana".to_string()], false).await;
    finder.move_cursor(1);
    finder.move_cursor(1);

    assert_eq!(finder.get_cursor_position(), 0); // Should wrap to top
}

#[tokio::test]
async fn test_move_cursor_with_empty_filtered_items() {
    let mut finder =
        FuzzyFinder::with_items_async(vec!["apple".to_string(), "banana".to_string()], false).await;
    finder.set_query("xyz".to_string()).await;
    finder.move_cursor(1);

    assert_eq!(finder.get_cursor_position(), 0); // Should stay at 0 when no items
}

#[tokio::test]
async fn test_toggle_selection_single_mode() {
    let mut finder =
        FuzzyFinder::with_items_async(vec!["apple".to_string(), "banana".to_string()], false).await;
    finder.toggle_selection();

    assert_eq!(finder.get_selected_items(), vec![(0, "apple".to_string())]);
}

#[tokio::test]
async fn test_toggle_selection_multi_mode() {
    let mut finder =
        FuzzyFinder::with_items_async(vec!["apple".to_string(), "banana".to_string()], true).await;
    finder.toggle_selection();
    finder.move_cursor(1);
    finder.toggle_selection();

    let mut selected = finder.get_selected_items();
    selected.sort_by_key(|k| k.0);
    assert_eq!(
        selected,
        vec![(0, "apple".to_string()), (1, "banana".to_string())]
    );
}

#[tokio::test]
async fn test_toggle_selection_remove() {
    let mut finder =
        FuzzyFinder::with_items_async(vec!["apple".to_string(), "banana".to_string()], true).await;
    finder.toggle_selection();
    finder.toggle_selection(); // Toggle again to remove

    assert!(finder.get_selected_items().is_empty());
}

#[tokio::test]
async fn test_get_selected_items_single_mode() {
    let mut finder =
        FuzzyFinder::with_items_async(vec!["apple".to_string(), "banana".to_string()], false).await;
    finder.toggle_selection();

    let selected = finder.get_selected_items();
    assert_eq!(selected, vec![(0, "apple".to_string())]);
}

#[tokio::test]
async fn test_get_selected_items_multi_mode() {
    let mut finder = FuzzyFinder::with_items_async(
        vec![
            "apple".to_string(),
            "banana".to_string(),
            "cherry".to_string(),
        ],
        true,
    )
    .await;
    finder.toggle_selection();
    finder.move_cursor(1);
    finder.toggle_selection();
    finder.move_cursor(1);
    finder.toggle_selection();

    let mut selected = finder.get_selected_items();
    selected.sort_by_key(|k| k.0);
    assert_eq!(
        selected,
        vec![
            (0, "apple".to_string()),
            (1, "banana".to_string()),
            (2, "cherry".to_string())
        ]
    );
}

#[tokio::test]
async fn test_get_selected_items_empty() {
    let finder =
        FuzzyFinder::with_items_async(vec!["apple".to_string(), "banana".to_string()], false).await;
    let selected = finder.get_selected_items();
    assert!(selected.is_empty());
}

#[tokio::test]
async fn test_query_caching() {
    let mut finder =
        FuzzyFinder::with_items_async(vec!["apple".to_string(), "banana".to_string()], false).await;

    // First query
    finder.set_query("ap".to_string()).await;
    let first_result = finder.get_filtered_items().to_vec();

    // Second query (should use cache)
    finder.set_query("ap".to_string()).await;
    let second_result = finder.get_filtered_items().to_vec();

    assert_eq!(first_result, second_result);
    assert_eq!(first_result, vec!["apple".to_string()]);
}

#[tokio::test]
async fn test_cursor_position_reset() {
    let mut finder = FuzzyFinder::with_items_async(
        vec![
            "apple".to_string(),
            "banana".to_string(),
            "cherry".to_string(),
        ],
        false,
    )
    .await;

    finder.move_cursor(2);
    assert_eq!(finder.get_cursor_position(), 2);

    finder.set_query("ap".to_string()).await;
    assert_eq!(finder.get_cursor_position(), 0); // Should reset to 0
}

#[tokio::test]
async fn test_cursor_position_empty_results() {
    let mut finder =
        FuzzyFinder::with_items_async(vec!["apple".to_string(), "banana".to_string()], false).await;
    finder.move_cursor(1);
    finder.set_query("xyz".to_string()).await;

    assert_eq!(finder.get_cursor_position(), 0); // Should reset to 0 when no results
}

#[tokio::test]
async fn test_large_dataset_parallel_filtering() {
    let items: Vec<String> = (0..1000).map(|i| format!("item_{}", i)).collect();
    let mut finder = FuzzyFinder::with_items_async(items, false).await;

    finder.set_query("item_5".to_string()).await;
    let filtered = finder.get_filtered_items();

    assert!(!filtered.is_empty());
    // Check that all filtered items match the fuzzy pattern "item_5"
    // This means they should contain the characters 'i', 't', 'e', 'm', '_', '5' in sequence
    assert!(filtered.iter().all(|item| {
        let item_lower = item.to_lowercase();
        let query = "item_5";
        let mut query_chars = query.chars().peekable();
        let mut item_chars = item_lower.chars();

        while let Some(query_char) = query_chars.peek() {
            if let Some(item_char) = item_chars.next() {
                if item_char == *query_char {
                    query_chars.next();
                }
            } else {
                return false;
            }
        }
        query_chars.peek().is_none()
    }));
}

#[tokio::test]
async fn test_special_characters_in_query() {
    let mut finder = FuzzyFinder::with_items_async(
        vec!["test-item".to_string(), "normal_item".to_string()],
        false,
    )
    .await;

    finder.set_query("test-item".to_string()).await;
    assert_eq!(
        finder.get_filtered_items(),
        vec!["test-item".to_string()].as_slice()
    );
}

#[tokio::test]
async fn test_single_item_list() {
    let mut finder = FuzzyFinder::with_items_async(vec!["single".to_string()], false).await;
    finder.set_query("sin".to_string()).await;

    assert_eq!(
        finder.get_filtered_items(),
        vec!["single".to_string()].as_slice()
    );
    assert_eq!(finder.get_cursor_position(), 0);
}

#[tokio::test]
async fn test_edge_case_empty_query_after_non_empty() {
    let mut finder = FuzzyFinder::with_items_async(
        vec![
            "apple".to_string(),
            "banana".to_string(),
            "cherry".to_string(),
        ],
        false,
    )
    .await;

    finder.set_query("ap".to_string()).await;
    assert_eq!(finder.get_filtered_items().len(), 1);

    finder.set_query("".to_string()).await;
    assert_eq!(finder.get_filtered_items().len(), 3);
}

#[tokio::test]
async fn test_cursor_boundary_conditions() {
    let mut finder = FuzzyFinder::with_items_async(
        vec![
            "apple".to_string(),
            "banana".to_string(),
            "cherry".to_string(),
        ],
        false,
    )
    .await;

    // Test moving cursor beyond boundaries
    // With 3 items, moving by 10 positions: 10 % 3 = 1, so position 1
    finder.move_cursor(10);
    assert_eq!(finder.get_cursor_position(), 1); // Should wrap around correctly

    // Moving by -10 from position 1: 1 + (-10) = -9, abs(-9) % 3 = 0, so position 0
    finder.move_cursor(-10);
    assert_eq!(finder.get_cursor_position(), 0); // Should wrap around correctly
}

#[tokio::test]
async fn test_multi_select_complex_toggles() {
    let mut finder = FuzzyFinder::with_items_async(
        vec![
            "apple".to_string(),
            "banana".to_string(),
            "cherry".to_string(),
        ],
        true,
    )
    .await;

    // Select first item
    finder.toggle_selection();
    assert_eq!(finder.get_selected_items().len(), 1);

    // Move to second item and select
    finder.move_cursor(1);
    finder.toggle_selection();
    assert_eq!(finder.get_selected_items().len(), 2);

    // Move back to first item and deselect
    finder.move_cursor(-1);
    finder.toggle_selection();
    assert_eq!(finder.get_selected_items().len(), 1);
}

#[tokio::test]
async fn test_multi_select_repeated_toggles() {
    let mut finder =
        FuzzyFinder::with_items_async(vec!["apple".to_string(), "banana".to_string()], true).await;

    // Toggle same item multiple times
    finder.toggle_selection();
    finder.toggle_selection();
    finder.toggle_selection();

    let selected = finder.get_selected_items();
    assert_eq!(selected.len(), 1); // Should be selected after odd number of toggles
}

#[tokio::test]
async fn test_match_positions() {
    let mut finder =
        FuzzyFinder::with_items_async(vec!["apple".to_string(), "banana".to_string()], false).await;
    finder.set_query("ap".to_string()).await;

    // Check that match positions are calculated
    let positions = finder.get_match_positions(0);
    assert!(positions.is_some());
    if let Some(match_pos) = positions {
        assert!(!match_pos.positions.is_empty());
        assert!(match_pos.score > 0);
    }
}

/// Regression test for the >1000-item freeze: a file larger than the old
/// internal channel capacity used to hang the TUI on the second ingest batch.
#[tokio::test]
async fn test_ingest_more_than_1000_items_in_batches() {
    let mut finder = FuzzyFinder::new(false);
    let timeout = std::time::Duration::from_secs(5);

    for batch in 0..5 {
        let items: Vec<String> = (0..1000)
            .map(|i| format!("src/file{batch}_{i}.rs"))
            .collect();
        tokio::time::timeout(timeout, finder.add_items(items))
            .await
            .expect("item ingestion blocked on a batch beyond the old 1000-item limit");
    }

    assert_eq!(finder.get_filtered_items().len(), 5_000);

    finder.set_query("file3_".to_string()).await;
    assert_eq!(finder.get_filtered_items().len(), 1_000);
}

// === Lean-mode equivalence ===
//
// The TUI runs on a lean finder (deferred refilter, partial sort, lazy
// positions). These tests pin that every observable it exposes matches the
// eager pipeline exactly, across extensions (narrowed rescan), backspaces
// (cache hits), unrelated edits (full rescan) and an empty query.

fn mixed_corpus(count: usize) -> Vec<String> {
    (0..count)
        .map(|i| match i % 5 {
            0 => format!("src/module_{}/file_{i}.rs", i % 23),
            1 => format!("docs/Guide{}~{i}.md", i % 7),
            2 => format!("Test File {i}"),
            3 => String::new(), // empty items are filtered out
            _ => format!("x{i}y aba abab {}", i % 13),
        })
        .collect()
}

/// Positions normalized so that "no positions" and "empty positions" compare
/// equal: an eager empty query stores empty vectors, a lean one stores nothing.
fn positions_of(finder: &FuzzyFinder, i: usize) -> (Vec<usize>, i32) {
    finder
        .get_match_positions(i)
        .map(|m| (m.positions.clone(), m.score))
        .unwrap_or_default()
}

async fn assert_lean_matches_eager(lean: &mut FuzzyFinder, eager: &FuzzyFinder, context: &str) {
    lean.ensure_filtered().await;
    lean.prepare_view(0..lean.filtered_len());
    let expected = eager.get_filtered_items();
    assert_eq!(
        lean.filtered_len(),
        expected.len(),
        "{context}: match count"
    );
    for (i, expected_item) in expected.iter().enumerate() {
        assert_eq!(
            lean.filtered_item(i),
            Some(expected_item.as_str()),
            "{context}: item at row {i}"
        );
        assert_eq!(
            lean.get_original_index(i),
            eager.get_original_index(i),
            "{context}: original index at row {i}"
        );
        assert_eq!(
            positions_of(lean, i),
            positions_of(eager, i),
            "{context}: positions at row {i}"
        );
    }
}

#[tokio::test]
async fn lean_matches_eager_across_a_typing_session() {
    let items = mixed_corpus(3000);
    let mut eager = FuzzyFinder::with_items_async(items.clone(), false).await;
    let mut lean = FuzzyFinder::new_lean(false);
    lean.add_items(items).await;

    let session = [
        "a",
        "ab",
        "aba",  // extensions: narrowed rescans
        "ab",   // backspace: cache hit
        "file", // unrelated edit: full rescan
        "file_1",
        "module_3/file",
        "",       // clear
        "tESt f", // case-insensitive, substring tier
        "zzz_no_match",
        "ab",
    ];
    for q in session {
        eager.set_query(q.to_string()).await;
        lean.set_query(q.to_string()).await;
        assert_lean_matches_eager(&mut lean, &eager, &format!("query {q:?}")).await;
    }
}

#[tokio::test]
async fn partial_sort_prefix_equals_full_sort_prefix() {
    let items = mixed_corpus(5000);

    // Window-sized view, as the TUI asks for it.
    let mut windowed = FuzzyFinder::new_lean(false);
    windowed.add_items(items.clone()).await;
    windowed.set_query("a".to_string()).await;
    windowed.ensure_filtered().await;
    windowed.prepare_view(0..40);

    // Same query, fully sorted.
    let mut full = FuzzyFinder::new_lean(false);
    full.add_items(items).await;
    full.set_query("a".to_string()).await;
    full.ensure_filtered().await;
    full.prepare_view(0..full.filtered_len());

    assert!(
        windowed.filtered_len() > 40,
        "query must overflow the window"
    );
    for i in 0..40 {
        assert_eq!(
            windowed.filtered_item(i),
            full.filtered_item(i),
            "row {i} of the partial sort differs from the full sort"
        );
    }
}

#[tokio::test]
async fn incremental_ingest_equals_from_scratch_refilter() {
    let items = mixed_corpus(4000);

    // Items arrive in batches while a query is live, as in the TUI.
    let mut streamed = FuzzyFinder::new_lean(false);
    streamed.set_query("ab".to_string()).await;
    streamed.ensure_filtered().await;
    for chunk in items.chunks(333) {
        streamed.add_items(chunk.to_vec()).await;
    }

    // Reference: everything ingested first, then filtered once.
    let mut eager = FuzzyFinder::with_items_async(items, false).await;
    eager.set_query("ab".to_string()).await;

    assert_lean_matches_eager(&mut streamed, &eager, "streamed ingest").await;
}

/// A query set before the first item arrives, as `TuiConfig::initial_query`
/// does. The refilter it defers runs with `results` still empty, so the
/// narrowing shortcut -- "a longer query can only match what already matched"
/// -- would conclude that nothing matches anything.
#[tokio::test]
async fn a_query_seeded_before_ingest_still_matches() {
    let items = mixed_corpus(4000);

    let mut seeded = FuzzyFinder::new_lean(false);
    seeded.set_query("ab".to_string()).await;
    for chunk in items.chunks(333) {
        seeded.add_items(chunk.to_vec()).await;
    }

    let mut eager = FuzzyFinder::with_items_async(items, false).await;
    eager.set_query("ab".to_string()).await;

    assert_lean_matches_eager(&mut seeded, &eager, "query seeded before ingest").await;
}

/// The same hazard mid-stream: typing while a batch is in flight leaves the
/// query change pending, and the batch that lands before the refilter has never
/// been scored.
#[tokio::test]
async fn a_batch_arriving_during_a_pending_query_change_is_scored() {
    let items = mixed_corpus(4000);
    let (first, rest) = items.split_at(1000);

    let mut streamed = FuzzyFinder::new_lean(false);
    streamed.add_items(first.to_vec()).await;
    // No `ensure_filtered` here: the refilter is still pending when the next
    // batch lands, which is the window the TUI actually hits.
    streamed.set_query("ab".to_string()).await;
    streamed.add_items(rest.to_vec()).await;

    let mut eager = FuzzyFinder::with_items_async(items.clone(), false).await;
    eager.set_query("ab".to_string()).await;

    assert_lean_matches_eager(&mut streamed, &eager, "ingest mid-query-change").await;
}

#[tokio::test]
async fn incremental_ingest_with_empty_query_appends() {
    let mut lean = FuzzyFinder::new_lean(false);
    for chunk in mixed_corpus(2000).chunks(100) {
        lean.add_items(chunk.to_vec()).await;
    }
    lean.ensure_filtered().await;
    lean.prepare_view(0..lean.filtered_len());

    let eager = FuzzyFinder::with_items_async(mixed_corpus(2000), false).await;
    assert_eq!(lean.filtered_len(), eager.get_filtered_items().len());
    for i in 0..lean.filtered_len() {
        assert_eq!(
            lean.filtered_item(i),
            Some(eager.get_filtered_items()[i].as_str())
        );
    }
}

// ---------------------------------------------------------------------------
// Chronological ordering (what `--follow` runs on)
// ---------------------------------------------------------------------------

/// The property follow mode depends on: the last row is the newest item, even
/// under a live query. With rank ordering a newly arrived match merges in by
/// score and can land anywhere, so "follow the newest line" has nothing to pin
/// to.
#[tokio::test]
async fn chronological_ingest_keeps_results_in_arrival_order() {
    let mut finder = FuzzyFinder::new_lean_chronological(false);

    // A query that is live while items stream in, deliberately seeded first.
    finder.set_query("log".to_string()).await;

    // Interleave strong and weak matches so rank ordering would reshuffle them.
    for batch in [
        vec!["log one".to_string(), "unrelated".to_string()],
        vec!["a distant l-o-g".to_string(), "log two".to_string()],
        vec!["log three".to_string()],
    ] {
        finder.add_items(batch).await;
    }
    finder.ensure_filtered().await;

    let len = finder.filtered_len();
    finder.prepare_view(0..len);

    let rows: Vec<&str> = (0..len).filter_map(|i| finder.filtered_item(i)).collect();
    assert_eq!(
        rows,
        vec!["log one", "a distant l-o-g", "log two", "log three"],
        "chronological results must stay in arrival order"
    );

    // Original indices ascend, which is what makes the last row the newest.
    let indices: Vec<Option<usize>> = (0..len).map(|i| finder.get_original_index(i)).collect();
    let mut sorted = indices.clone();
    sorted.sort();
    assert_eq!(indices, sorted);
}

#[tokio::test]
async fn move_cursor_to_last_lands_on_the_newest_match() {
    let mut finder = FuzzyFinder::new_lean_chronological(false);
    finder.set_query("log".to_string()).await;
    finder
        .add_items(vec![
            "log one".to_string(),
            "noise".to_string(),
            "log two".to_string(),
        ])
        .await;
    finder.ensure_filtered().await;

    assert!(finder.move_cursor_to_last());
    let last = finder.filtered_len() - 1;
    finder.prepare_view(0..finder.filtered_len());
    assert_eq!(finder.get_cursor_position(), last);
    assert_eq!(finder.filtered_item(last), Some("log two"));

    // Idempotent: already at the tail is not a move, so the loop does not
    // request a redraw every tick.
    assert!(!finder.move_cursor_to_last());

    assert!(finder.move_cursor_to_first());
    assert_eq!(finder.get_cursor_position(), 0);
    assert!(!finder.move_cursor_to_first());
}

/// A cursor parked mid-list must keep pointing at the same record when a batch
/// lands. Under rank ordering a better match merging in above it would shift
/// that record down a row while `cursor_position` stayed put.
#[tokio::test]
async fn a_paused_cursor_does_not_drift_when_items_arrive() {
    let mut finder = FuzzyFinder::new_lean_chronological(false);
    finder.set_query("log".to_string()).await;
    finder
        .add_items(vec!["log b".to_string(), "log c".to_string()])
        .await;
    finder.ensure_filtered().await;

    finder.prepare_view(0..finder.filtered_len());
    let before = finder.filtered_item(0).map(str::to_string);
    assert_eq!(before.as_deref(), Some("log b"));

    // "log" scores better as an exact prefix than "log b" does, so rank
    // ordering would put it first and push "log b" down.
    finder.add_items(vec!["log".to_string()]).await;
    finder.ensure_filtered().await;
    finder.prepare_view(0..finder.filtered_len());

    assert_eq!(
        finder.filtered_item(0).map(str::to_string),
        before,
        "row 0 must still be the record it was"
    );
}

/// Chronological ordering is opt-in: the default finder still ranks by score.
#[tokio::test]
async fn the_default_finder_still_ranks_by_score() {
    let mut finder = FuzzyFinder::new_lean(false);
    finder
        .add_items(vec!["a distant l-o-g".to_string(), "log".to_string()])
        .await;
    finder.set_query("log".to_string()).await;
    finder.ensure_filtered().await;
    finder.prepare_view(0..finder.filtered_len());

    assert_eq!(
        finder.filtered_item(0),
        Some("log"),
        "the better match must rank first without --follow"
    );
}
