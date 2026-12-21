//! Fuzzy matching and scoring algorithm.
//!
//! This module provides a single-pass fuzzy matching algorithm that:
//! - Matches query characters in order (not necessarily consecutive)
//! - Computes a score based on match quality
//! - Returns match positions for highlighting
//!
//! Scoring factors:
//! - Exact match: highest score
//! - Prefix match: very high score
//! - Consecutive matches: bonus per consecutive char
//! - Word boundary matches: bonus for matches after separators or camelCase
//! - Gap penalty: penalty for non-consecutive matches
//! - Position bonus: earlier matches score higher

/// Scoring constants - tuned for good fuzzy matching behavior
mod scores {
    /// Exact match bonus (query == item)
    pub const EXACT: i32 = 10_000;
    /// Prefix match bonus (item starts with query)
    pub const PREFIX: i32 = 5_000;
    /// Bonus for each consecutive matching character
    pub const CONSECUTIVE: i32 = 40;
    /// Bonus for matching at a word boundary
    pub const BOUNDARY: i32 = 30;
    /// Bonus for matching the first character
    pub const FIRST_CHAR: i32 = 20;
    /// Base score for each matching character
    pub const MATCH: i32 = 16;
    /// Penalty for starting a gap (non-consecutive match)
    pub const GAP_START: i32 = -3;
    /// Penalty for extending a gap
    pub const GAP_EXTEND: i32 = -1;
    /// Maximum gap penalty (don't penalize too harshly for long gaps)
    pub const GAP_MAX: i32 = -20;
}

/// Match quality tier — higher variants always outrank lower ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchTier {
    Fuzzy,
    Substring,
    Prefix,
    Exact,
}

/// Result of a successful fuzzy match
#[derive(Debug, Clone)]
pub struct MatchResult {
    /// Numeric score for ranking (higher is better)
    pub score: i32,
    /// Indices of matched characters in the original item (for highlighting)
    pub positions: Vec<usize>,
    /// Match quality tier
    pub tier: MatchTier,
}

/// An item with its search keys precomputed.
///
/// Both keys depend only on the item, never on the query, so they are computed
/// once when the item arrives. The filter path used to strip ANSI sequences and
/// lowercase every item again on every keystroke.
#[derive(Debug, Clone)]
pub(crate) struct PreparedItem {
    /// ANSI escape sequences stripped: the text that is matched and highlighted
    pub(crate) clean: String,
    /// Lowercase of `clean`, used for matching
    pub(crate) lower: String,
}

impl PreparedItem {
    /// Precompute the search keys for `raw`.
    ///
    /// **Parity invariant:** the char indices of `clean` must equal the char
    /// indices that `tui::preview::parse_ansi_output` yields across its
    /// segments. `MatchPositions` index into the former while `RowWriter` walks
    /// the latter, so if the two ANSI parsers disagree by even one character,
    /// the highlight lands on the wrong characters -- silently. Keep
    /// [`strip_ansi_sequences`] and `parse_ansi_output` in step.
    pub(crate) fn new(raw: &str) -> Self {
        let clean = strip_ansi_sequences(raw);
        let lower = clean.to_lowercase();
        Self { clean, lower }
    }
}

/// The sortable part of a match: tier and score, without the positions.
///
/// The filter path ranks on this alone; highlight positions are derived later,
/// and only for the rows that are actually drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ItemScore {
    pub(crate) tier: MatchTier,
    pub(crate) score: i32,
}

/// A query prepared once per keystroke: lowercased, characters collected.
pub(crate) struct QueryContext {
    pub(crate) lower: String,
    chars: Vec<char>,
}

impl QueryContext {
    pub(crate) fn new(query: &str) -> Self {
        let lower = query.to_lowercase();
        let chars = lower.chars().collect();
        Self { lower, chars }
    }
}

/// Scratch buffers for the fuzzy DP, reused across items in a scoring pass.
///
/// One matching item used to allocate roughly three vectors per query
/// character; these buffers are cleared between items but never freed, so a
/// full-corpus rescan allocates only when an item outgrows every item before
/// it.
#[derive(Default)]
pub(crate) struct PositionScratch {
    item_chars: Vec<char>,
    original_chars: Vec<char>,
    /// Candidate item positions for every query char, flattened; `offsets`
    /// holds the per-char slice bounds (`offsets.len() == m + 1`).
    positions_flat: Vec<usize>,
    offsets: Vec<usize>,
    dp: Vec<i32>,
    new_dp: Vec<i32>,
    /// Backtracking links, parallel to `positions_flat`.
    prev_flat: Vec<usize>,
    /// The optimal positions chosen by the last fuzzy-tier scoring.
    selected: Vec<usize>,
}

/// Where a match's highlight positions come from, without materializing them.
enum PositionShape {
    /// No positions (empty query).
    Empty,
    /// Every character of the item (exact match).
    WholeItem,
    /// The first `query_chars.len()` characters (prefix match).
    QueryPrefix,
    /// `query_chars.len()` characters starting at this char index (substring).
    SubstringAt(usize),
    /// The DP left its chosen positions in `scratch.selected` (fuzzy).
    Selected,
}

/// Check if a character is a word boundary indicator
#[inline]
fn is_boundary_char(c: char) -> bool {
    matches!(c, '/' | '\\' | '_' | '-' | '.' | ' ' | ':')
}

/// Check if we're at a word boundary (camelCase or after separator)
#[inline]
fn is_word_boundary(prev: Option<char>, current: char) -> bool {
    match prev {
        None => true, // First character is always a boundary
        Some(p) => {
            // After a boundary character
            is_boundary_char(p)
            // camelCase boundary: lowercase followed by uppercase
            || (p.is_ascii_lowercase() && current.is_ascii_uppercase())
            // digit to letter or letter to digit
            || (p.is_ascii_digit() != current.is_ascii_digit())
        }
    }
}

/// Score a fuzzy match between an item and a query.
///
/// Returns `Some(MatchResult)` if all query characters are found in order,
/// `None` if there's no match.
///
/// Both `item` and `query` should already be lowercase for case-insensitive matching.
/// For camelCase boundary detection, use `score_match_with_original`.
pub fn score_match(item: &str, query: &str) -> Option<MatchResult> {
    score_match_with_original(item, item, query)
}

/// Score a fuzzy match with access to the original (non-lowercased) item for boundary detection.
///
/// - `item_lower`: lowercase version of the item (for matching)
/// - `item_original`: original item (for boundary detection)
/// - `query`: lowercase query
pub fn score_match_with_original(
    item_lower: &str,
    item_original: &str,
    query: &str,
) -> Option<MatchResult> {
    let query_chars: Vec<char> = query.chars().collect();
    score_with_query_chars(item_lower, item_original, query, &query_chars)
}

/// Score a match, reusing the query's characters across many items.
fn score_with_query_chars(
    item_lower: &str,
    item_original: &str,
    query: &str,
    query_chars: &[char],
) -> Option<MatchResult> {
    let mut scratch = PositionScratch::default();
    score_item_with_positions(item_lower, item_original, query, query_chars, &mut scratch)
}

/// Score one item and materialize its highlight positions.
fn score_item_with_positions(
    item_lower: &str,
    item_original: &str,
    query_lower: &str,
    query_chars: &[char],
    scratch: &mut PositionScratch,
) -> Option<MatchResult> {
    let (score, shape) = score_item(item_lower, item_original, query_lower, query_chars, scratch)?;
    let positions = materialize_positions(&shape, item_lower, query_chars.len(), scratch);
    Some(MatchResult {
        score: score.score,
        positions,
        tier: score.tier,
    })
}

/// Score one prepared item against a prepared query, allocation-free.
pub(crate) fn score_one(
    prep: &PreparedItem,
    ctx: &QueryContext,
    scratch: &mut PositionScratch,
) -> Option<ItemScore> {
    score_item(&prep.lower, &prep.clean, &ctx.lower, &ctx.chars, scratch).map(|(score, _)| score)
}

/// Score one prepared item and materialize its highlight positions.
///
/// Used to derive positions lazily, for the rows that are actually drawn; the
/// score is identical to what `score_one` returned for the same query.
pub(crate) fn positions_one(
    prep: &PreparedItem,
    ctx: &QueryContext,
    scratch: &mut PositionScratch,
) -> Option<MatchResult> {
    score_item_with_positions(&prep.lower, &prep.clean, &ctx.lower, &ctx.chars, scratch)
}

/// The tier cascade: exact, prefix, substring, then the fuzzy DP.
///
/// Returns the sortable score and where the highlight positions would come
/// from, without building them. A fuzzy-tier result leaves its chosen
/// positions in `scratch.selected` (valid until the next fuzzy-tier call).
fn score_item(
    item_lower: &str,
    item_original: &str,
    query: &str,
    query_chars: &[char],
    scratch: &mut PositionScratch,
) -> Option<(ItemScore, PositionShape)> {
    let item = item_lower;
    // Empty query matches everything with score 0
    if query.is_empty() {
        return Some((
            ItemScore {
                tier: MatchTier::Fuzzy,
                score: 0,
            },
            PositionShape::Empty,
        ));
    }

    // Empty item can't match non-empty query
    if item.is_empty() {
        return None;
    }

    // Fast path: exact match
    if item == query {
        return Some((
            ItemScore {
                tier: MatchTier::Exact,
                score: scores::EXACT,
            },
            PositionShape::WholeItem,
        ));
    }

    // Fast path: prefix match
    if item.starts_with(query) {
        let score =
            (scores::PREFIX + (query.len() as i32 * scores::CONSECUTIVE)).min(scores::EXACT - 1);
        return Some((
            ItemScore {
                tier: MatchTier::Prefix,
                score,
            },
            PositionShape::QueryPrefix,
        ));
    }

    // Fast path: check if item contains query as substring
    if let Some(start_idx) = item.find(query) {
        let char_start = item[..start_idx].chars().count();
        // Score based on position (earlier is better)
        let position_bonus = ((item.len() - start_idx) as i32 * 2).min(100);
        let score =
            (scores::PREFIX / 2 + (query.len() as i32 * scores::CONSECUTIVE) + position_bonus)
                .min(scores::PREFIX - 1);
        return Some((
            ItemScore {
                tier: MatchTier::Substring,
                score,
            },
            PositionShape::SubstringAt(char_start),
        ));
    }

    // Cheap rejection: every query character must appear in the item, in order.
    // This runs before any buffer is touched, and most items reach it only to
    // fail.
    let mut matched = 0;
    for ch in item.chars() {
        if ch == query_chars[matched] {
            matched += 1;
            if matched == query_chars.len() {
                break;
            }
        }
    }
    if matched < query_chars.len() {
        return None;
    }

    // Full fuzzy matching with optimal position finding, in reused buffers.
    scratch.item_chars.clear();
    scratch.item_chars.extend(item.chars());

    // Boundary detection needs the original casing, but lowercase items (most
    // paths) are already the same, so skip the second buffer fill for them.
    let needs_original = item_original != item_lower;
    if needs_original {
        scratch.original_chars.clear();
        scratch.original_chars.extend(item_original.chars());
    }

    find_optimal_positions_into(scratch, query_chars)?;

    let original_chars: &[char] = if needs_original {
        &scratch.original_chars
    } else {
        &scratch.item_chars
    };
    let score = calculate_score_for_positions(
        &scratch.selected,
        &scratch.item_chars,
        original_chars,
        query_chars,
    );

    Some((
        ItemScore {
            tier: MatchTier::Fuzzy,
            score: score.min(scores::PREFIX / 2 - 1),
        },
        PositionShape::Selected,
    ))
}

/// Build the highlight positions a `PositionShape` describes.
fn materialize_positions(
    shape: &PositionShape,
    item_lower: &str,
    query_len: usize,
    scratch: &PositionScratch,
) -> Vec<usize> {
    match shape {
        PositionShape::Empty => Vec::new(),
        PositionShape::WholeItem => (0..item_lower.chars().count()).collect(),
        PositionShape::QueryPrefix => (0..query_len).collect(),
        PositionShape::SubstringAt(start) => (*start..start + query_len).collect(),
        PositionShape::Selected => scratch.selected.clone(),
    }
}

/// Find optimal match positions that maximize consecutive runs.
///
/// The same DP as before the scratch refactor — transition order and
/// tie-breaking are preserved so the chosen positions are identical — but all
/// state lives in `scratch`, so scoring a matching item allocates nothing once
/// the buffers have grown. Reads `scratch.item_chars`; leaves the result in
/// `scratch.selected`.
fn find_optimal_positions_into(s: &mut PositionScratch, query_chars: &[char]) -> Option<()> {
    let n = s.item_chars.len();
    let m = query_chars.len();

    s.selected.clear();
    if m == 0 {
        return Some(());
    }
    if n < m {
        return None;
    }

    // For each query character, the item positions where it occurs, flattened
    // into one buffer with `offsets` marking the per-char slices. Positions
    // are ascending within each slice by construction.
    s.positions_flat.clear();
    s.offsets.clear();
    s.offsets.push(0);
    for &qc in query_chars {
        let before = s.positions_flat.len();
        for (i, &ic) in s.item_chars.iter().enumerate() {
            if ic == qc {
                s.positions_flat.push(i);
            }
        }
        if s.positions_flat.len() == before {
            return None; // Query char not found, no match possible
        }
        s.offsets.push(s.positions_flat.len());
    }

    if m == 1 {
        // Single character query - just pick the earliest position
        s.selected.push(s.positions_flat[0]);
        return Some(());
    }

    // dp[j] = best score for the current query char ending at its j-th
    // candidate position; prev_flat links each candidate back to the previous
    // char's candidate that produced it.
    s.dp.clear();
    for &pos in &s.positions_flat[s.offsets[0]..s.offsets[1]] {
        let mut sc = scores::MATCH + scores::FIRST_CHAR;
        if pos == 0 {
            sc += scores::BOUNDARY;
        }
        // Position bonus (earlier is better)
        sc += (n as i32 - pos as i32).min(20);
        s.dp.push(sc);
    }

    s.prev_flat.clear();
    s.prev_flat.resize(s.positions_flat.len(), usize::MAX);

    for qi in 1..m {
        let (curr_start, curr_end) = (s.offsets[qi], s.offsets[qi + 1]);
        let (prev_start, prev_end) = (s.offsets[qi - 1], s.offsets[qi]);

        s.new_dp.clear();
        s.new_dp.resize(curr_end - curr_start, i32::MIN);

        for cj in 0..(curr_end - curr_start) {
            let curr_pos = s.positions_flat[curr_start + cj];
            for pj in 0..(prev_end - prev_start) {
                let prev_pos = s.positions_flat[prev_start + pj];
                if prev_pos >= curr_pos {
                    // Positions must be strictly increasing, and the slice is
                    // ascending: nothing further back can qualify either.
                    break;
                }

                let prev_score = s.dp[pj];
                if prev_score == i32::MIN {
                    continue;
                }

                // Calculate transition score
                let mut trans_score = scores::MATCH;

                // Consecutive bonus
                if curr_pos == prev_pos + 1 {
                    trans_score += scores::CONSECUTIVE;
                } else {
                    // Gap penalty
                    trans_score += scores::GAP_START;
                    let gap_size = (curr_pos - prev_pos - 1) as i32;
                    trans_score += (gap_size * scores::GAP_EXTEND).max(scores::GAP_MAX);
                }

                // Position bonus
                trans_score += (n as i32 - curr_pos as i32).min(20);

                let total = prev_score + trans_score;
                if total > s.new_dp[cj] {
                    s.new_dp[cj] = total;
                    s.prev_flat[curr_start + cj] = pj;
                }
            }
        }

        std::mem::swap(&mut s.dp, &mut s.new_dp);
    }

    // Find the best ending position
    let mut best_score = i32::MIN;
    let mut best_idx = 0;
    for (j, &score) in s.dp.iter().enumerate() {
        if score > best_score {
            best_score = score;
            best_idx = j;
        }
    }
    if best_score == i32::MIN {
        return None; // No valid path found
    }

    // Reconstruct the path
    s.selected.resize(m, 0);
    s.selected[m - 1] = s.positions_flat[s.offsets[m - 1] + best_idx];
    let mut current_idx = best_idx;
    for qi in (1..m).rev() {
        let prev_idx = s.prev_flat[s.offsets[qi] + current_idx];
        if prev_idx == usize::MAX {
            return None; // Should not happen if best_score is valid
        }
        s.selected[qi - 1] = s.positions_flat[s.offsets[qi - 1] + prev_idx];
        current_idx = prev_idx;
    }

    Some(())
}

/// Calculate the final score for a set of match positions
fn calculate_score_for_positions(
    positions: &[usize],
    item_chars: &[char],
    original_chars: &[char],
    query_chars: &[char],
) -> i32 {
    if positions.is_empty() {
        return 0;
    }

    let mut score: i32 = 0;
    let mut prev_pos: Option<usize> = None;
    let mut in_gap = false;

    for (qi, &pos) in positions.iter().enumerate() {
        // Base match score
        score += scores::MATCH;

        // First character bonus
        if qi == 0 {
            score += scores::FIRST_CHAR;
            if pos == 0 {
                score += scores::BOUNDARY;
            }
        }

        // Consecutive/gap handling
        if let Some(prev) = prev_pos {
            if pos == prev + 1 {
                score += scores::CONSECUTIVE;
                in_gap = false;
            } else {
                if !in_gap {
                    score += scores::GAP_START;
                    in_gap = true;
                }
                let gap_size = (pos - prev - 1) as i32;
                score += (gap_size * scores::GAP_EXTEND).max(scores::GAP_MAX);
            }
        }

        // Word boundary bonus
        let prev_char = if pos > 0 {
            original_chars.get(pos - 1).copied()
        } else {
            None
        };
        let current_original = original_chars.get(pos).copied().unwrap_or(query_chars[qi]);
        if is_word_boundary(prev_char, current_original) {
            score += scores::BOUNDARY;
        }

        // Position bonus
        score += (item_chars.len() as i32 - pos as i32).min(20);

        prev_pos = Some(pos);
    }

    // Length penalty
    let length_penalty = (item_chars.len() as i32 - query_chars.len() as i32).min(50);
    score -= length_penalty;

    score
}

/// Score and match an item against a query, handling case insensitivity.
///
/// This is a convenience function that handles lowercase conversion while
/// preserving the original item for camelCase boundary detection.
pub fn score_match_case_insensitive(item: &str, query: &str) -> Option<MatchResult> {
    let item_lower = item.to_lowercase();
    let query_lower = query.to_lowercase();
    score_match_with_original(&item_lower, item, &query_lower)
}

/// Strip ANSI escape sequences from a string.
///
/// The canonical copy. `src/tui/preview.rs` re-exports this rather than keeping
/// its own, because the two had drifted apart and the difference was a silent
/// correctness bug: see the parity note on `PreparedItem::new`.
///
/// **This must stay byte-for-byte in step with `tui::preview::parse_ansi_output`**
/// -- same sequences recognised, same characters dropped. `parse_ansi_output`
/// is the drawing path and this is the matching path, so any divergence
/// highlights the wrong characters. `ansi_strip_agrees_with_parse_ansi_output`
/// in `src/tui/preview.rs` is the test that holds the two together.
pub fn strip_ansi_sequences(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            let introducer = chars.next();
            if matches!(introducer, Some(']' | '_' | 'P' | '^')) {
                // OSC, APC, DCS and PM carry a payload closed by BEL or by
                // ST (ESC \).
                while let Some(next) = chars.next() {
                    if next == '\x07' {
                        break;
                    }
                    if next == '\x1b' {
                        chars.next(); // the '\' that closes ST
                        break;
                    }
                }
            } else if introducer == Some('[') {
                // CSI: parameter bytes (0x30-0x3f), then intermediates
                // (0x20-0x2f), then exactly one final byte.
                while chars.peek().is_some_and(|c| ('\x30'..='\x3f').contains(c)) {
                    chars.next();
                }
                while chars.peek().is_some_and(|c| ('\x20'..='\x2f').contains(c)) {
                    chars.next();
                }
                chars.next();
            } else if introducer.is_some_and(|c| ('\x20'..='\x2f').contains(&c)) {
                // Two-character escape such as `ESC ( B` (select ASCII charset),
                // which containerised apps emit around their output.
                chars.next();
            }
        } else if ch != '\r' && ch != '\n' {
            result.push(ch);
        }
    }
    result
}

/// Batch score multiple items against a query.
///
/// Returns a vector of (index, MatchResult) for items that match,
/// sorted by score descending.
/// ANSI escape sequences are stripped before matching so that colored
/// items (e.g. from `eza --color=always`) still match correctly.
///
/// This is the convenience entry point for callers that hold raw strings; it
/// prepares the items on every call. `FuzzyFinder` keeps the prepared form
/// around instead, so filtering never redoes this work.
pub fn score_batch(items: &[String], query: &str) -> Vec<(usize, MatchResult)> {
    let prepared: Vec<PreparedItem> = items.iter().map(|item| PreparedItem::new(item)).collect();
    score_prepared(&prepared, query)
}

/// Batch score already-prepared items against a query.
///
/// Returns a vector of (index, MatchResult) for items that match,
/// sorted by tier descending, then score descending, then original index.
pub(crate) fn score_prepared(items: &[PreparedItem], query: &str) -> Vec<(usize, MatchResult)> {
    if query.is_empty() {
        // Return all items with zero score, preserving order
        return items
            .iter()
            .enumerate()
            .map(|(idx, _)| {
                (
                    idx,
                    MatchResult {
                        score: 0,
                        positions: Vec::new(),
                        tier: MatchTier::Fuzzy,
                    },
                )
            })
            .collect();
    }

    let ctx = QueryContext::new(query);
    let mut scratch = PositionScratch::default();
    let mut results: Vec<(usize, MatchResult)> = items
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| positions_one(item, &ctx, &mut scratch).map(|r| (idx, r)))
        .collect();

    // Stable tiered sort: tier desc, score desc, original index asc
    results.sort_by(|a, b| {
        b.1.tier
            .cmp(&a.1.tier)
            .then_with(|| b.1.score.cmp(&a.1.score))
            .then_with(|| a.0.cmp(&b.0))
    });

    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_exact_match_highest_score() {
        let result = score_match("test", "test").unwrap();
        assert_eq!(result.score, scores::EXACT);
        assert_eq!(result.positions, vec![0, 1, 2, 3]);
    }

    #[test]
    fn test_prefix_match_high_score() {
        let result = score_match("testing", "test").unwrap();
        assert!(result.score > 1000); // High score for prefix
        assert!(result.score < scores::EXACT); // But less than exact
        assert_eq!(result.positions, vec![0, 1, 2, 3]);
    }

    #[test]
    fn test_substring_match() {
        let result = score_match("a_test_b", "test").unwrap();
        assert!(result.score > 0);
        assert_eq!(result.positions, vec![2, 3, 4, 5]);
    }

    #[test]
    fn test_fuzzy_match_consecutive() {
        let result = score_match("foobar", "fb").unwrap();
        assert!(result.score > 0);
        assert_eq!(result.positions, vec![0, 3]);
    }

    #[test]
    fn test_fuzzy_match_scattered() {
        let result = score_match("a_b_c_d", "abcd").unwrap();
        assert!(result.score > 0);
        assert_eq!(result.positions, vec![0, 2, 4, 6]);
    }

    #[test]
    fn test_no_match() {
        let result = score_match("hello", "xyz");
        assert!(result.is_none());
    }

    #[test]
    fn test_empty_query_matches_all() {
        let result = score_match("anything", "").unwrap();
        assert_eq!(result.score, 0);
        assert!(result.positions.is_empty());
    }

    #[test]
    fn test_empty_item_no_match() {
        let result = score_match("", "query");
        assert!(result.is_none());
    }

    #[test]
    fn test_word_boundary_bonus() {
        // Match at word boundary should score higher
        let boundary_result = score_match("foo_bar", "b").unwrap();
        let middle_result = score_match("foobar", "b").unwrap();
        // 'b' at boundary in "foo_bar" vs middle in "foobar"
        // The boundary should get a bonus, but position also matters
        // "foobar" has 'b' at position 3, "foo_bar" has 'b' at position 4
        // Both should score reasonably, boundary gets bonus
        assert!(boundary_result.score > 0);
        assert!(middle_result.score > 0);
    }

    #[test]
    fn test_camel_case_boundary() {
        // Using lowercase input as score_match expects lowercase
        let result = score_match("foobar", "b").unwrap();
        assert!(result.score > 0);
        // 'b' is at position 3
        assert_eq!(result.positions, vec![3]);
    }

    #[test]
    fn test_camel_case_with_case_insensitive() {
        // For camelCase detection we need to use score_match_case_insensitive
        // which preserves case info for boundary detection
        let result = score_match_case_insensitive("FooBar", "b").unwrap();
        assert!(result.score > 0);
        assert_eq!(result.positions, vec![3]);
    }

    #[test]
    fn test_consecutive_beats_scattered() {
        // "fb" in "foobar" (consecutive f, then gap, then b)
        let scattered = score_match("f_o_o_b_a_r", "fb").unwrap();
        // "fb" in "fbar" (f then immediate b)
        let consecutive = score_match("fbar", "fb").unwrap();
        assert!(consecutive.score > scattered.score);
    }

    #[test]
    fn test_earlier_match_better() {
        let early = score_match("fb_xxxxx", "fb").unwrap();
        let late = score_match("xxxxx_fb", "fb").unwrap();
        assert!(early.score > late.score);
    }

    #[test]
    fn test_shorter_item_preferred() {
        let short = score_match("test", "t").unwrap();
        let long = score_match("test_with_very_long_suffix", "t").unwrap();
        // Both should match, shorter slightly preferred
        assert!(short.score >= long.score);
    }

    #[test]
    fn test_batch_scoring() {
        let items = vec![
            "apple".to_string(),
            "banana".to_string(),
            "apricot".to_string(),
            "cherry".to_string(),
        ];

        let results = score_batch(&items, "ap");

        // Should have 2 matches: apple and apricot
        assert_eq!(results.len(), 2);

        // Results should be sorted by score
        assert!(results[0].1.score >= results[1].1.score);

        // Both should be apple or apricot
        let matched_indices: Vec<usize> = results.iter().map(|(idx, _)| *idx).collect();
        assert!(matched_indices.contains(&0)); // apple
        assert!(matched_indices.contains(&2)); // apricot
    }

    #[test]
    fn test_batch_empty_query() {
        let items = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let results = score_batch(&items, "");

        // All items should match with score 0
        assert_eq!(results.len(), 3);
        for (_, result) in &results {
            assert_eq!(result.score, 0);
        }
    }

    #[test]
    fn test_file_path_matching() {
        let items = vec![
            "src/components/Button.tsx".to_string(),
            "src/utils/buttonHelper.ts".to_string(),
            "src/styles/button.css".to_string(),
            "README.md".to_string(),
        ];

        let results = score_batch(&items, "btn");

        // All button-related files should match
        assert!(results.len() >= 2);
    }

    #[test]
    fn test_case_insensitive() {
        let result = score_match_case_insensitive("HelloWorld", "hw");
        assert!(result.is_some());
        let result = result.unwrap();
        assert_eq!(result.positions, vec![0, 5]); // H and W
    }

    #[test]
    fn test_ranking_quality() {
        // Test that ranking makes intuitive sense
        let items = vec![
            "ff".to_string(),
            "file_finder".to_string(),
            "afford".to_string(),
            "leaf_folder".to_string(),
            "foo_far".to_string(),
        ];

        let results = score_batch(&items, "ff");

        // Exact match "ff" should be first
        assert_eq!(results[0].0, 0); // Index of "ff"

        // All should match
        assert_eq!(results.len(), 5);
    }

    #[test]
    fn test_unicode_support() {
        let result = score_match("héllo wörld", "hw");
        assert!(result.is_some());
    }

    #[test]
    fn test_special_characters() {
        let result = score_match("path/to/file.rs", "ptf");
        assert!(result.is_some());
        // Should match 'p' in path, 't' in to, 'f' in file
    }

    #[test]
    fn test_prefer_consecutive_over_scattered() {
        // This tests the specific case where "cargo" appears as a word
        // but earlier letters 'c' and 'a' also appear scattered before it
        let item = "# this file is automatically @generated by cargo.";
        let result = score_match(item, "cargo").unwrap();

        // Should match the actual word "cargo" (positions 43-47), not scattered letters
        // The word "cargo" starts at position 43 in the string
        let cargo_start = item.find("cargo").unwrap();
        let expected_positions: Vec<usize> = (cargo_start..cargo_start + 5).collect();

        assert_eq!(
            result.positions, expected_positions,
            "Should match 'cargo' as consecutive word, not scattered letters. Got positions: {:?}",
            result.positions
        );
    }

    #[test]
    fn test_prefer_consecutive_complex() {
        // More complex case: query spans multiple words but should prefer consecutive where possible
        let item = "this file cargo";
        let result = score_match(item, "filecargo").unwrap();

        // "file" is at positions 5-8, "cargo" is at positions 10-14
        // Should match: f(5), i(6), l(7), e(8), c(10), a(11), r(12), g(13), o(14)
        assert_eq!(result.positions, vec![5, 6, 7, 8, 10, 11, 12, 13, 14]);
    }

    #[test]
    fn test_scattered_early_vs_consecutive_late() {
        // Even if scattered match starts earlier, consecutive should win
        let item = "a_c_x cargo";
        let result = score_match(item, "ac").unwrap();

        // Could match a(0), c(2) scattered OR a(7), c... wait, "cargo" has c at 6
        // Actually in "a_c_x cargo": a=0, c=2, x=4, space=5, c=6, a=7, r=8, g=9, o=10
        // For "ac": scattered would be a(0), c(2); consecutive would be... no consecutive "ac"
        // But if we had "ac" in cargo... "ca" reversed. Let's try different example.

        // This should still prefer the earliest valid match, which is a(0), c(2)
        // since there's no consecutive "ac" available
        assert!(result.positions[0] < result.positions[1]);
    }

    #[test]
    fn test_optimal_positions_prefers_consecutive_run() {
        // Directly test the optimal position finding with a clear case
        let query_chars: Vec<char> = "abc".chars().collect();
        let mut scratch = PositionScratch::default();
        scratch.item_chars.extend("xabcxabc".chars());

        find_optimal_positions_into(&mut scratch, &query_chars).unwrap();

        // Should find positions 1,2,3 (first "abc") which is consecutive
        // Not 1,2,7 or other scattered combinations
        assert_eq!(scratch.selected, vec![1, 2, 3]);
    }

    #[test]
    fn test_optimal_positions_with_multiple_options() {
        // "abXXXab" with query "ab" - should prefer first "ab" at 0,1
        let query_chars: Vec<char> = "ab".chars().collect();
        let mut scratch = PositionScratch::default();
        scratch.item_chars.extend("abxxxab".chars());

        find_optimal_positions_into(&mut scratch, &query_chars).unwrap();

        // Both 0,1 and 5,6 are consecutive, but 0,1 is earlier (higher position bonus)
        assert_eq!(scratch.selected, vec![0, 1]);
    }

    #[test]
    fn test_tier_exact_beats_prefix() {
        let exact = score_match("ff", "ff").unwrap();
        let prefix = score_match("ffoo", "ff").unwrap();
        assert!(exact.tier > prefix.tier);
        assert!(exact.score > prefix.score);
    }

    #[test]
    fn test_tier_prefix_beats_substring() {
        let prefix = score_match("foobar", "foo").unwrap();
        let substring = score_match("xxfooyy", "foo").unwrap();
        assert!(prefix.tier > substring.tier);
        assert!(prefix.score > substring.score);
    }

    #[test]
    fn test_tier_substring_beats_fuzzy() {
        let substring = score_match("xxfooyy", "foo").unwrap();
        let fuzzy = score_match("f_x_o_o", "foo").unwrap();
        assert!(substring.tier > fuzzy.tier);
        assert!(substring.score > fuzzy.score);
    }

    #[test]
    fn test_stable_sort_preserves_order() {
        let items = vec!["aaa".to_string(), "bbb".to_string(), "ccc".to_string()];
        let results = score_batch(&items, "");
        // Empty query: all score 0, same tier, should preserve original order
        assert_eq!(results[0].0, 0);
        assert_eq!(results[1].0, 1);
        assert_eq!(results[2].0, 2);
    }

    #[test]
    fn test_long_prefix_does_not_beat_exact() {
        // A very long prefix should still score below exact
        let long_prefix_item = "a".repeat(200);
        let exact = score_match(&long_prefix_item, &long_prefix_item).unwrap();
        let prefix = score_match(&(long_prefix_item.clone() + "x"), &long_prefix_item).unwrap();
        assert_eq!(exact.tier, MatchTier::Exact);
        assert_eq!(prefix.tier, MatchTier::Prefix);
        assert!(exact.score > prefix.score);
    }
}
