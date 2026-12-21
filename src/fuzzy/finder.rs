use crate::fuzzy::scoring::{self, MatchTier, PositionScratch, QueryContext};
use crate::fuzzy::stream::ItemStream;
use std::collections::HashMap;

/// Match positions for highlighting
#[derive(Debug, Clone)]
pub struct MatchPositions {
    pub positions: Vec<usize>,
    pub score: i32,
}

/// One match in display order: the item's original index plus the sortable
/// parts of its score. `Copy`, so the filter path shuffles these instead of
/// cloning strings.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScoredMatch {
    pub(crate) idx: usize,
    pub(crate) tier: MatchTier,
    pub(crate) score: i32,
}

/// Display order: tier desc, score desc, original index asc.
///
/// The index tiebreak makes this a total order, so unstable and partial sorts
/// produce exactly the order a full stable sort would.
fn rank(a: &ScoredMatch, b: &ScoredMatch) -> std::cmp::Ordering {
    b.tier
        .cmp(&a.tier)
        .then_with(|| b.score.cmp(&a.score))
        .then_with(|| a.idx.cmp(&b.idx))
}

/// Ingest order: original index ascending.
///
/// What a follow session displays. Under an empty query [`rank`] already
/// appends in index order, but under a live query it merges by score, so a
/// newly arrived match can land anywhere in the list -- and "follow the newest
/// line" stops meaning anything. Ordering chronologically makes the last row
/// the newest *by construction*.
///
/// It also keeps a paused cursor still: with [`rank`], a new match merging in
/// above the cursor shifts the record being read down a row while
/// `cursor_position` stays put, so you end up reading a different line than the
/// one you stopped on.
fn by_index(a: &ScoredMatch, b: &ScoredMatch) -> std::cmp::Ordering {
    a.idx.cmp(&b.idx)
}

/// Async fuzzy finder with streaming capabilities.
///
/// Two modes share this type. *Eager* finders (`new`, `with_items_async`)
/// materialize `get_filtered_items` and every match's highlight positions on
/// each refilter — the long-standing public contract. *Lean* finders
/// (`new_lean`, what the TUI uses) defer everything deferrable: queries are
/// filtered on first read ([`ensure_filtered`](Self::ensure_filtered)),
/// results are sorted only as far as the view asks
/// ([`prepare_view`](Self::prepare_view)), highlight positions are computed
/// for drawn rows only, and `get_filtered_items` stays empty — read through
/// [`filtered_len`](Self::filtered_len)/[`filtered_item`](Self::filtered_item)
/// instead.
pub struct FuzzyFinder {
    pub(crate) stream: ItemStream,
    pub(crate) query: String,
    /// Current results in display order; sorted up to `sorted_len`.
    results: Vec<ScoredMatch>,
    /// Length of the prefix of `results` that is in final display order.
    /// Eager refilters always sort fully; lean ones start at 0 and sort on
    /// demand.
    sorted_len: usize,
    /// Highlight positions for the current query, keyed by *original* index
    /// (so sorting never has to move them). Eager mode fills this for every
    /// match; lean mode only for rows passed to `prepare_view`.
    positions: HashMap<usize, MatchPositions>,
    /// The lowered query `results` were computed for. A new query that merely
    /// extends it can rescore `results` instead of the whole corpus, because
    /// subsequence matching is monotone: anything matching `ab` matched `a`.
    results_query_lower: String,
    /// How many items `results` were computed over. The narrowing shortcut
    /// above is only sound while this equals the corpus size: a batch that
    /// arrived since has never been scored, so rescoring `results` alone would
    /// drop it silently.
    results_corpus_len: usize,
    /// Matched items cloned for `get_filtered_items`; maintained in eager
    /// mode only.
    filtered_items: Vec<String>,
    pub(crate) selected_items: std::collections::HashSet<usize>,
    pub(crate) cursor_position: usize,
    pub(crate) multi_select: bool,
    query_cache: QueryCache,
    eager: bool,
    /// Order results by ingest order rather than by match rank. Set once at
    /// construction for a follow session; see [`by_index`].
    chronological: bool,
    /// Lean mode: the query changed and `results` are stale.
    query_dirty: bool,
    scratch: PositionScratch,
}

/// Cached filter result for one query: the `Copy` match records, how far they
/// were sorted, and whatever highlight positions had been computed.
#[derive(Clone, Default)]
pub(crate) struct CachedQuery {
    results: Vec<ScoredMatch>,
    sorted_len: usize,
    positions: HashMap<usize, MatchPositions>,
}

/// Type alias for the fuzzy finder query cache.
pub(crate) type QueryCache = HashMap<String, CachedQuery>;

/// How many queries to remember. Each entry holds a `Copy` record per match,
/// so the cache is bounded rather than growing with typed text.
const MAX_CACHED_QUERIES: usize = 16;

impl FuzzyFinder {
    /// Create a new async fuzzy finder (empty, eager).
    pub fn new(multi_select: bool) -> Self {
        Self::with_mode(multi_select, true)
    }

    /// Create a lean finder: filtering is deferred to the first read, results
    /// are sorted only as far as [`prepare_view`](Self::prepare_view) asks,
    /// and highlight positions are computed for prepared rows only.
    ///
    /// Read results through [`filtered_len`](Self::filtered_len) and
    /// [`filtered_item`](Self::filtered_item); `get_filtered_items` stays
    /// empty in this mode. This is what `ff`'s own TUI runs on.
    pub fn new_lean(multi_select: bool) -> Self {
        Self::with_mode(multi_select, false)
    }

    /// A lean finder that orders results by ingest order instead of match rank.
    ///
    /// What `--follow` runs on: the last row is then always the newest item,
    /// even under a live query. See the `by_index` comparator for why rank ordering cannot
    /// express that. Chronological ordering is chosen once, here -- flipping it
    /// at runtime would need a full re-sort of every result.
    pub fn new_lean_chronological(multi_select: bool) -> Self {
        let mut finder = Self::with_mode(multi_select, false);
        finder.chronological = true;
        finder
    }

    /// The comparator this finder's results are ordered by.
    ///
    /// A function pointer rather than a generic parameter: monomorphising every
    /// sort twice would cost the binary-size budget for no benefit.
    fn order(&self) -> fn(&ScoredMatch, &ScoredMatch) -> std::cmp::Ordering {
        if self.chronological { by_index } else { rank }
    }

    fn with_mode(multi_select: bool, eager: bool) -> Self {
        Self {
            stream: ItemStream::new(),
            query: String::new(),
            results: Vec::new(),
            sorted_len: 0,
            positions: HashMap::new(),
            results_query_lower: String::new(),
            results_corpus_len: 0,
            filtered_items: Vec::new(),
            selected_items: std::collections::HashSet::new(),
            cursor_position: 0,
            multi_select,
            query_cache: HashMap::new(),
            eager,
            chronological: false,
            query_dirty: false,
            scratch: PositionScratch::default(),
        }
    }

    /// Async constructor: create and add initial items
    pub async fn with_items_async(items: Vec<String>, multi_select: bool) -> Self {
        let mut finder = Self::new(multi_select);
        finder.add_items(items).await;
        finder
    }

    /// Update the filtered items based on the current query
    pub async fn update_filter(&mut self) {
        self.query_dirty = false;
        if self.query.is_empty() {
            self.results.clear();
            self.positions.clear();
            self.results_query_lower.clear();
            for (idx, item) in self.stream.items().iter().enumerate() {
                if !item.is_empty() {
                    self.results.push(ScoredMatch {
                        idx,
                        tier: MatchTier::Fuzzy,
                        score: 0,
                    });
                }
            }
            // Already in display order: equal tiers and scores fall back to
            // the index tiebreak.
            self.sorted_len = self.results.len();
            if self.eager {
                self.rebuild_filtered_items();
                for m in &self.results {
                    self.positions.insert(
                        m.idx,
                        MatchPositions {
                            positions: Vec::new(),
                            score: 0,
                        },
                    );
                }
            }
        } else if let Some(cached) = self.query_cache.get(&self.query) {
            self.results = cached.results.clone();
            self.sorted_len = cached.sorted_len;
            self.positions = cached.positions.clone();
            self.results_query_lower = self.query.to_lowercase();
            if self.eager {
                self.rebuild_filtered_items();
            }
        } else if self.eager {
            // The original pipeline: full scan, fully sorted, positions for
            // every match, matched items cloned.
            let scored = scoring::score_prepared(self.stream.prepared(), &self.query);
            self.positions.clear();
            self.results = scored
                .iter()
                .map(|(idx, r)| ScoredMatch {
                    idx: *idx,
                    tier: r.tier,
                    score: r.score,
                })
                .collect();
            for (idx, r) in scored {
                self.positions.insert(
                    idx,
                    MatchPositions {
                        positions: r.positions,
                        score: r.score,
                    },
                );
            }
            self.sorted_len = self.results.len();
            self.results_query_lower = self.query.to_lowercase();
            self.rebuild_filtered_items();
            self.cache_current();
        } else {
            // Lean rescan: scores only, unsorted; positions and order are
            // produced on demand by prepare_view.
            let ctx = QueryContext::new(&self.query);
            // Rescoring `results` instead of the corpus is only valid when they
            // describe the same corpus. They do not when a batch arrived while
            // a query change was still pending -- including the very first
            // batch under a seeded `TuiConfig::initial_query`, where `results`
            // is empty because there was nothing to score yet.
            let narrow = self.results_corpus_len == self.stream.items().len()
                && ctx.lower.starts_with(self.results_query_lower.as_str());
            let scratch = &mut self.scratch;
            let prepared = self.stream.prepared();
            let mut new_results = Vec::new();
            if narrow {
                // Query extension: only current matches can still match.
                for m in &self.results {
                    if let Some(s) = scoring::score_one(&prepared[m.idx], &ctx, scratch) {
                        new_results.push(ScoredMatch {
                            idx: m.idx,
                            tier: s.tier,
                            score: s.score,
                        });
                    }
                }
            } else {
                for (idx, prep) in prepared.iter().enumerate() {
                    if let Some(s) = scoring::score_one(prep, &ctx, scratch) {
                        new_results.push(ScoredMatch {
                            idx,
                            tier: s.tier,
                            score: s.score,
                        });
                    }
                }
            }
            self.results = new_results;
            self.sorted_len = 0;
            self.positions.clear();
            self.results_query_lower = ctx.lower;
            self.cache_current();
        }

        // Every branch above scored the whole corpus (or restored a cache entry
        // that did -- `add_items` clears the cache).
        self.results_corpus_len = self.stream.items().len();

        // Adjust cursor position
        if self.cursor_position >= self.results.len() {
            self.cursor_position = self.results.len().saturating_sub(1);
        }
    }

    /// Run the deferred refilter, if a query change is pending.
    ///
    /// Lean finders defer filtering from `set_query` to this call, so a burst
    /// of query edits (a paste, a held key) costs one refilter. Reads of the
    /// results must be preceded by it; eager finders never defer, so it is a
    /// no-op for them.
    pub async fn ensure_filtered(&mut self) {
        if self.query_dirty {
            self.update_filter().await;
        }
    }

    /// Sort and compute highlight positions for the rows about to be shown.
    ///
    /// Sorting is incremental: the top `range.end` results are put in final
    /// display order (a partial selection sort over `Copy` records), and
    /// positions are derived only for rows in `range` that don't have them
    /// yet. Call [`ensure_filtered`](Self::ensure_filtered) first.
    pub fn prepare_view(&mut self, range: std::ops::Range<usize>) {
        self.ensure_sorted_to(range.end);
        if self.query.is_empty() {
            return;
        }
        let ctx = QueryContext::new(&self.query);
        let scratch = &mut self.scratch;
        let prepared = self.stream.prepared();
        for i in range {
            let Some(&m) = self.results.get(i) else { break };
            if self.positions.contains_key(&m.idx) {
                continue;
            }
            if let Some(r) = scoring::positions_one(&prepared[m.idx], &ctx, scratch) {
                self.positions.insert(
                    m.idx,
                    MatchPositions {
                        positions: r.positions,
                        score: r.score,
                    },
                );
            }
        }
    }

    /// Put the first `k` results into final display order.
    fn ensure_sorted_to(&mut self, k: usize) {
        let len = self.results.len();
        let k = k.min(len);
        if k == 0 || self.sorted_len >= k {
            return;
        }
        let cmp = self.order();
        if k + k >= len {
            // Not worth a partial sort; finish the job.
            self.results.sort_unstable_by(cmp);
            self.sorted_len = len;
        } else {
            self.results.select_nth_unstable_by(k - 1, cmp);
            self.results[..k].sort_unstable_by(cmp);
            self.sorted_len = k;
        }
    }

    /// Put every result into final display order.
    fn ensure_sorted_full(&mut self) {
        self.ensure_sorted_to(self.results.len());
    }

    /// Store the current results under the current query.
    fn cache_current(&mut self) {
        if self.query_cache.len() >= MAX_CACHED_QUERIES {
            self.query_cache.clear();
        }
        self.query_cache.insert(
            self.query.clone(),
            CachedQuery {
                results: self.results.clone(),
                sorted_len: self.sorted_len,
                positions: self.positions.clone(),
            },
        );
    }

    /// Clone the matched items for `get_filtered_items` (eager mode).
    fn rebuild_filtered_items(&mut self) {
        self.filtered_items = self
            .results
            .iter()
            .map(|m| self.stream.item(m.idx).to_string())
            .collect();
    }

    /// Get match positions for a specific item index
    pub fn get_match_positions(&self, index: usize) -> Option<&MatchPositions> {
        let m = self.results.get(index)?;
        self.positions.get(&m.idx)
    }

    /// Add new items asynchronously
    pub async fn add_items(&mut self, new_items: Vec<String>) {
        let old_len = self.stream.items().len();
        self.stream.add_items(new_items);
        // Cached queries describe a corpus that no longer exists.
        self.query_cache.clear();

        if self.eager || self.query_dirty {
            // Eager keeps its full-refilter contract; a pending query change
            // has to rescan everything anyway.
            self.update_filter().await;
            return;
        }

        // Incremental ingest: the old results are still correct for the old
        // items, so score only the batch and merge. Streaming N items in B
        // batches costs O(N·B) merge moves of Copy records instead of B full
        // rescans with per-match clones.
        let total = self.stream.items().len();
        // Every path from here scores the batch, so `results` describe the
        // whole corpus by the time this returns -- even the one where nothing
        // in the batch matched.
        self.results_corpus_len = total;
        if self.query.is_empty() {
            for idx in old_len..total {
                if !self.stream.item(idx).is_empty() {
                    self.results.push(ScoredMatch {
                        idx,
                        tier: MatchTier::Fuzzy,
                        score: 0,
                    });
                }
            }
            // Appended in index order onto an index-ordered list.
            self.sorted_len = self.results.len();
            return;
        }

        let ctx = QueryContext::new(&self.query);
        let scratch = &mut self.scratch;
        let prepared = self.stream.prepared();
        let mut batch: Vec<ScoredMatch> = Vec::new();
        for (offset, prep) in prepared[old_len..].iter().enumerate() {
            if let Some(s) = scoring::score_one(prep, &ctx, scratch) {
                batch.push(ScoredMatch {
                    idx: old_len + offset,
                    tier: s.tier,
                    score: s.score,
                });
            }
        }
        if batch.is_empty() {
            return;
        }
        let cmp = self.order();
        batch.sort_unstable_by(cmp);
        self.ensure_sorted_full();
        let mut merged = Vec::with_capacity(self.results.len() + batch.len());
        let mut a = self.results.iter().copied().peekable();
        let mut b = batch.into_iter().peekable();
        while let (Some(&x), Some(&y)) = (a.peek(), b.peek()) {
            if cmp(&x, &y).is_le() {
                merged.push(x);
                a.next();
            } else {
                merged.push(y);
                b.next();
            }
        }
        merged.extend(a);
        merged.extend(b);
        self.sorted_len = merged.len();
        self.results = merged;
    }

    /// Move cursor up or down (wraps around)
    pub fn move_cursor(&mut self, direction: i32) {
        let len = self.results.len();
        if len == 0 {
            return;
        }

        // Handle large movements by using modulo arithmetic
        let current_pos = self.cursor_position as i32;
        let new_position = current_pos + direction;

        // Use modulo to handle wrapping correctly for both positive and negative movements
        let wrapped_position = if new_position < 0 {
            // For negative numbers, we need to handle the wrapping differently
            let abs_new = new_position.abs();
            let remainder = abs_new % len as i32;
            if remainder == 0 {
                0
            } else {
                len as i32 - remainder
            }
        } else {
            new_position % len as i32
        };

        self.cursor_position = wrapped_position as usize;
    }

    /// Move cursor up or down without wrapping (clamps to bounds)
    /// Returns true if the cursor actually moved, false if it was already at the boundary
    pub fn move_cursor_clamped(&mut self, direction: i32) -> bool {
        let len = self.results.len();
        if len == 0 {
            return false;
        }

        let current_pos = self.cursor_position as i32;
        let new_position = current_pos + direction;

        // Clamp to valid range [0, len-1]
        let clamped_position = new_position.max(0).min(len as i32 - 1) as usize;

        if clamped_position != self.cursor_position {
            self.cursor_position = clamped_position;
            true
        } else {
            false
        }
    }

    /// Put the cursor on the last row. Returns whether it moved.
    ///
    /// A display position, like [`move_cursor_clamped`](Self::move_cursor_clamped):
    /// callers re-derive the original index through `get_original_index`. Under
    /// a chronological finder the last row is the newest item, which is what
    /// follow mode pins to. A no-op on an empty result set.
    pub fn move_cursor_to_last(&mut self) -> bool {
        let len = self.results.len();
        if len == 0 {
            return false;
        }
        let last = len - 1;
        if self.cursor_position == last {
            return false;
        }
        self.cursor_position = last;
        true
    }

    /// Put the cursor on the first row. Returns whether it moved.
    pub fn move_cursor_to_first(&mut self) -> bool {
        if self.results.is_empty() || self.cursor_position == 0 {
            return false;
        }
        self.cursor_position = 0;
        true
    }

    /// Toggle selection in multi-select mode
    pub fn toggle_selection(&mut self) {
        if self.results.is_empty() {
            return;
        }

        let selected_index = self.results[self.cursor_position].idx;
        if self.selected_items.contains(&selected_index) {
            self.selected_items.remove(&selected_index);
        } else {
            self.selected_items.insert(selected_index);
        }
    }

    /// Get selected items
    pub fn get_selected_items(&self) -> Vec<(usize, String)> {
        // Clone only the handful of selected items, never the whole corpus --
        // this runs on every Enter press.
        let mut selected: Vec<(usize, String)> = self
            .selected_items
            .iter()
            .map(|&idx| (idx, self.stream.item(idx).to_string()))
            .collect();
        // Sort by index to preserve original order
        selected.sort_by_key(|k| k.0);
        selected
    }

    /// Check if an item is selected by its original index
    pub fn is_selected(&self, original_index: usize) -> bool {
        self.selected_items.contains(&original_index)
    }

    /// Set the query. Eager finders refilter immediately; lean finders defer
    /// to [`ensure_filtered`](Self::ensure_filtered), so a burst of edits is
    /// filtered once.
    pub async fn set_query(&mut self, query: String) {
        self.query = query;
        if self.eager {
            self.update_filter().await;
        } else {
            self.query_dirty = true;
        }
    }

    /// Get filtered items.
    ///
    /// Maintained by eager finders only; a [`new_lean`](Self::new_lean) finder
    /// keeps this empty and is read through
    /// [`filtered_len`](Self::filtered_len)/[`filtered_item`](Self::filtered_item),
    /// which never clone.
    pub fn get_filtered_items(&self) -> &[String] {
        &self.filtered_items
    }

    /// Number of items matching the current query.
    pub fn filtered_len(&self) -> usize {
        self.results.len()
    }

    /// The matched item at this display position, without cloning.
    ///
    /// In lean mode the position must be inside a range already passed to
    /// [`prepare_view`](Self::prepare_view) for the display *order* to be
    /// final; the set of items is correct either way.
    pub fn filtered_item(&self, position: usize) -> Option<&str> {
        self.results.get(position).map(|m| self.stream.item(m.idx))
    }

    /// Get the total number of items ingested, regardless of the current query.
    pub fn get_total_items(&self) -> usize {
        self.stream.items().len()
    }

    /// Get the original index for a filtered item at the given position
    pub fn get_original_index(&self, position: usize) -> Option<usize> {
        self.results.get(position).map(|m| m.idx)
    }

    /// Get cursor position
    pub fn get_cursor_position(&self) -> usize {
        self.cursor_position
    }

    /// Get current query
    pub fn get_query(&self) -> &str {
        &self.query
    }

    /// Check if multi-select mode is enabled
    pub fn is_multi_select(&self) -> bool {
        self.multi_select
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_async_fuzzy_finder_new() {
        let items = vec!["apple".to_string(), "banana".to_string()];
        let finder = FuzzyFinder::with_items_async(items, false).await;
        assert_eq!(finder.get_query(), "");
        assert_eq!(finder.get_cursor_position(), 0);
        assert!(!finder.multi_select);
    }

    #[tokio::test]
    async fn test_async_fuzzy_finder_update_filter() {
        let items = vec!["apple".to_string(), "banana".to_string()];
        let mut finder = FuzzyFinder::with_items_async(items, false).await;
        finder.set_query("app".to_string()).await;
        let filtered = finder.get_filtered_items();
        assert!(!filtered.is_empty());
    }

    #[tokio::test]
    async fn test_async_fuzzy_finder_move_cursor() {
        let items = vec![
            "apple".to_string(),
            "banana".to_string(),
            "cherry".to_string(),
        ];
        let mut finder = FuzzyFinder::with_items_async(items, false).await;
        finder.move_cursor(1);
        assert_eq!(finder.get_cursor_position(), 1);
        finder.move_cursor(1);
        assert_eq!(finder.get_cursor_position(), 2);
        finder.move_cursor(1);
        assert_eq!(finder.get_cursor_position(), 0); // Should wrap
    }

    #[tokio::test]
    async fn test_async_fuzzy_finder_add_items() {
        let items = vec!["apple".to_string()];
        let mut finder = FuzzyFinder::with_items_async(items, false).await;
        let new_items = vec!["banana".to_string(), "cherry".to_string()];
        finder.add_items(new_items).await;
        let all_items = finder.get_filtered_items();
        assert!(all_items.len() >= 3);
    }

    /// Regression test: the TUI feeds items in batches of up to 1000, and item
    /// ingestion used to block forever once 1000 items had accumulated.
    #[tokio::test]
    async fn test_add_items_in_batches_does_not_block() {
        let mut finder = FuzzyFinder::new(false);
        let timeout = std::time::Duration::from_secs(5);

        for batch in 0..10 {
            let items: Vec<String> = (0..1000).map(|i| format!("item{batch}-{i}")).collect();
            tokio::time::timeout(timeout, finder.add_items(items))
                .await
                .expect("add_items hung: item ingestion must never block");
        }

        assert_eq!(finder.get_filtered_items().len(), 10_000);
    }

    /// Regression test: a single large batch must not block either.
    #[tokio::test]
    async fn test_add_items_large_batch_does_not_block() {
        let mut finder = FuzzyFinder::new(false);
        let items: Vec<String> = (0..10_000).map(|i| format!("item{i}")).collect();

        tokio::time::timeout(std::time::Duration::from_secs(5), finder.add_items(items))
            .await
            .expect("add_items hung: item ingestion must never block");

        assert_eq!(finder.get_filtered_items().len(), 10_000);
    }

    #[tokio::test]
    async fn test_move_cursor_clamped_does_not_wrap() {
        let items = vec![
            "apple".to_string(),
            "banana".to_string(),
            "cherry".to_string(),
        ];
        let mut finder = FuzzyFinder::with_items_async(items, false).await;

        // Start at position 0
        assert_eq!(finder.get_cursor_position(), 0);

        // Move down should work
        assert!(finder.move_cursor_clamped(1));
        assert_eq!(finder.get_cursor_position(), 1);

        // Move to end
        assert!(finder.move_cursor_clamped(1));
        assert_eq!(finder.get_cursor_position(), 2);

        // Try to move past end - should not wrap, should return false
        assert!(!finder.move_cursor_clamped(1));
        assert_eq!(finder.get_cursor_position(), 2); // Still at 2

        // Move back up
        assert!(finder.move_cursor_clamped(-1));
        assert_eq!(finder.get_cursor_position(), 1);

        // Move to beginning
        assert!(finder.move_cursor_clamped(-1));
        assert_eq!(finder.get_cursor_position(), 0);

        // Try to move past beginning - should not wrap, should return false
        assert!(!finder.move_cursor_clamped(-1));
        assert_eq!(finder.get_cursor_position(), 0); // Still at 0
    }
}
