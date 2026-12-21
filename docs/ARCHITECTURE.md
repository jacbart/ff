# Architecture

How `ff` is put together, for someone changing it. The rules a change has to
follow — and the gates it has to pass — are in [`AGENTS.md`](../AGENTS.md).

`ff` is a terminal fuzzy finder with three entry points: a CLI binary (`ff`), a
file navigator (`ff-nav`), and an embeddable Rust library (`ff` crate). All
three share the same engine and TUI.

- **Goal:** a fast, small `fzf` alternative — `bin/ff` is held under 1 MiB (§7).
- **Scale:** ~10.6k lines across 21 Rust files under `src/` (~11.7k / 26 counting `build.rs` and `tests/`).
- **Runtime:** Tokio multi-thread runtime, `crossterm` for terminal control.

---

## 1. Crate layout

| Path | Responsibility |
|---|---|
| `src/bin/ff.rs` | Binary entry point; delegates to `ff::cli_main()`. |
| `src/bin/ff_nav.rs` | Fuzzy file navigator: directory listing, entry classification (icon/color/stat), preview cascades (tool tables, the `preview.toml` parser, the built-in document/hex extractors), open/`cd` actions. Owns no drawing. |
| `src/lib.rs` | Public API surface, session handles, build info. |
| `src/cli/planner.rs` | Pure argv → `CliAction` planning (no I/O). |
| `src/cli/main.rs` | Executes a `CliAction`: reads input, runs the TUI, prints results. |
| `src/cli/tty.rs` | TTY detection (`stdin`/`stdout`/`stderr`). |
| `src/help.rs` | `--help` text. |
| `src/input.rs` | Input sources: file, directory, `unix://`, `http(s)://`, inline, piped stdin. |
| `src/fuzzy/finder.rs` | Finder state machine: query, results, selection, cursor, cache. |
| `src/fuzzy/scoring.rs` | Single-pass subsequence matcher, scoring, tiers, batch sort. |
| `src/fuzzy/stream.rs` | `ItemStream`: ordered item buffer, keyed by original index. |
| `src/tui/ui.rs` | Single interactive loop (`run_event_loop`), layout, channels, drawing orchestration. |
| `src/tui/events.rs` | Key event → `Action` translation (async, used by the loop). |
| `src/tui/controls.rs` | Legacy synchronous key handler and the `Action` enum. |
| `src/tui/buffer.rs` | `Cell`/`Style`/`ScreenBuffer`; double-buffered ANSI rendering. |
| `src/tui/preview.rs` | Preview rules, command building/escaping, ANSI parsing, pane state. |
| `src/tui/logview.rs` | The built-in log renderer: severity detection for rows, and JSON/syslog/logfmt/plain formatting, wrapped, for the pane. Pure — no I/O, no process. |
| `src/tui/shellsyntax.rs` | Shell lexer behind `--highlight`: dialect-aware spans over the clean item text, applied when a row is drawn. Pure — no I/O, no process. |
| `src/tui/layout.rs` | Cursor/size fallbacks via `stderr` queries and `stty`. |
| `src/cli/mod.rs`, `src/fuzzy/mod.rs` | Module wiring only. |
| `src/tui/mod.rs` | Module wiring plus the `tui` re-export surface (§5). |
| `src/tests.rs` | Tests that must survive `--no-default-features`. |
| `build.rs` | Emits the build-timestamp env var read back by `get_build_info`. |
| `shell/` | Sourceable shell and tmux integrations (not Rust) — see [`WORKFLOW.md`](WORKFLOW.md). |
| `docs/preview.example.toml` | The built-in preview cascades written out as a config file; installed alongside `shell/` into `$out/share/ff`. |
| `docs/LIBRARY.md` | The embedding guide; its Rust snippets are compile-checked by `examples/readme_snippets.rs`. |

Dependency direction is strictly one-way: `bin → cli → tui → fuzzy`, with `input`
used by `cli` and `tui`-adjacent helpers. `fuzzy` never depends on `tui`.

### 1.1 Cargo features

Modules are gated so an embedding crate only compiles what it uses. The `ff`
binary enables `cli`, so nothing below changes the binary's build.

| Feature | Modules | Third-party crates |
|---|---|---|
| *(none)* | `fuzzy` | none — zero dependencies |
| `tui` | `tui` | `crossterm`, `libc`, `tokio` (`rt`, `sync`) |
| `input` | `input` | `libc`, `tokio` (`fs`, `io-util`, `net`, `sync`) |
| `cli` | `cli`, `help` (implies `tui` + `input`) | + `tokio` (`rt-multi-thread`, `macros`) |

`fuzzy` is the invariant that makes this work: it imports nothing outside
itself, which `cargo check --lib --no-default-features` enforces in CI. Adding a
`crossterm`, `tokio` or `crate::tui` reference to `src/fuzzy/` breaks that build
immediately.

`src/bin/ff.rs` declares `required-features = ["cli"]`, so a minimal build does
not try to link a binary whose entry point is compiled out. `src/bin/ff_nav.rs`
declares `["tui", "input"]` — it draws through the TUI and needs `libc` for the
local-time conversion in its size/time column. `cli` implies both, so `bin/ff`'s
build is unaffected.

---

## 2. Execution flow

### 2.1 Startup

```
argv
 └─ ff::cli_main()                       src/cli/main.rs
     ├─ planner::plan_cli_action(&args) → CliAction::{ShowVersion,ShowHelp,Run,Filter,Error}
     │    ├─ parse_args(&args)           // flags + positionals; pure
     │    └─ resolve_input(positionals, stdin_piped) → InputSpec::{Stdin,Source,Items}
     ├─ ShowHelp / ShowVersion            // win over every other flag
     ├─ Filter { input, query }           // no TTY needed: print matches, exit 1 if none
     └─ Run { input, options }
          ├─ validate_tty_requirements() // stderr must be a TTY
          ├─ Stdin → read_piped_stdin() + reopen_stdin_from_tty() (dup2 /dev/tty → fd 0)
          ├─ Source/Items → producer task
          └─ tui::run_tui_with_config(rx, multi_select, TuiConfig)
               └─ Result<Vec<(original_index, String)>>
                    ├─ empty (cancelled) → exit 130, nothing printed
                    └─ println! to stdout (optionally with line numbers)
```

`parse_args` never touches the filesystem or the environment, so it is fully
unit-tested; `resolve_input` takes `stdin_piped` as a parameter for the same
reason. Explicit positionals win over piped stdin, so `ff file.txt` behaves the
same inside a pipeline as it does interactively. Flags may appear before, after,
or between positionals, and `--` ends flag parsing.

### 2.2 Item ingestion

`input::send_input_to_channel(source, sender)` dispatches on the source prefix:

| Source | Handling |
|---|---|
| `unix://path` | `tokio::net::UnixStream` |
| `http://` | hand-rolled HTTP/1.0 GET (no TLS; `https://` errors, suggesting `curl \| ff`) |
| `dir:path` | Directory listing, sorted |
| existing path | File lines, or directory listing |
| anything else | Whitespace-split inline items |

Items cross `mpsc::channel(1000)` into the TUI; the TUI drains up to 1000 per
tick and appends them to the finder's buffer, which never blocks. The producer
dropping the sender marks the stream as exhausted, which switches the status line
from spinner to ready.

Piped stdin is the one streaming source: `stream_piped_stdin` runs a plain OS
thread doing `read_until(b'\n')` + `blocking_send`, so `find / | ff` shows paths
immediately and a full channel parks the thread rather than the runtime. It
reads **bytes, not `lines()`** — `lines()` yields `Err(InvalidData)` on the first
non-UTF-8 byte, and the old `break` on that error discarded the remainder of the
stream with no error and no indication, flipping the status to Ready as if it had
read everything. `ErrorKind::Interrupted` is retried for the same reason: a
signal arriving mid-read on a live `docker logs -f` is not EOF.

Every reader is lossy (`from_utf8_lossy`), including the `--filter` path, which
used to abort the whole run with "stream did not contain valid UTF-8". One bad
byte costs one replacement character.

Each line then goes through `input::sanitize_line`, the producer-side sanitiser:
tabs become single spaces, other C0 characters and `DEL` are dropped, and `ESC`
is kept because ANSI colour is supported input. `ScreenBuffer` holds one char per
cell and writes it verbatim, so an unfiltered tab would advance the terminal to
the next tab stop and a carriage return would return it to column 0 — shifting
every column after it, the preview divider included. `buffer::printable` enforces
the same guarantee at `Cell::new`/`Cell::styled`, covering the paths producers do
not own (library embedders pushing into `create_items_channel`, preview-command
output, `InputSpec::Items`). It substitutes rather than drops, because `put_str`
returns a written-column count that callers advance `col` by.

Note what this does *not* cover: `docker logs` writes the container's stderr to
its own stderr, which is where the TUI draws, so those lines never reach ff at
all without `2>&1`. That is not detectable from inside — a quiet container looks
the same — so it is documented rather than worked around.

### 2.3 Interactive loop (`run_event_loop`)

Both public entry points — `run_tui_with_config` (plain items) and
`run_tui_with_indicators` (commands) — call the same loop. `ItemFeed` adapts the
receiver: a plain channel maps each item to `TuiCommand::AddItem`, a command
channel passes messages through. This is the only interactive loop in the code
base.

Each tick:

1. Drain up to `MAX_BATCH_SIZE = 1000` messages from the feed (`try_recv`) and
   feed new items to `FuzzyFinder::add_items`. Commands update per-item
   indicators or the global status line.
   Then, if follow mode is armed, re-pin the cursor to the last row
   (`move_cursor_to_last`). That is the whole of auto-scroll: the existing
   cursor-derived scroll clamp pulls the viewport along and `maybe_update_preview`
   picks the new record up. It is sound only because a follow session orders
   chronologically — see §6.
2. Drain at most one preview result from the preview channel.
3. Recompute terminal size and effective `tui_height`.
4. If dirty: clear `ScreenBuffer`, draw prompt/status, visible rows, preview
   pane, instructions; render to one ANSI string and write+flush **stderr**.
5. `event::poll(50ms)`; on a key, `events::handle_async_key_event` returns
   `Action::{Continue,Exit,Select}`.
6. Advance the spinner every 80 ms while items are still streaming or anything
   is showing a spinner.

Row styling is deliberately background-free: the cursor is a `▌` in column 0 of
a one-column gutter and matched characters are recoloured (`MATCH_COLOR`), so
nothing has to assume what colour the terminal already is. `draw_ansi_item_text`
also scrolls a row sideways through `hscroll_offset` when its first match falls
past the right edge — without it a `--logs` stream showed identical truncated
timestamp prefixes and no visible highlight at all. The scroll is a no-op for
rows with no match, which is every row under an empty query.

`--highlight` adds a third colour source to the same row. `RowWriter` walks the
syntax spans with a second advancing cursor alongside the match positions, and
the precedence is fixed: a matched character takes `MATCH_COLOR`, an unmatched
one takes its syntax colour, and anything with neither falls back to the row's
base colour. Seeing what matched outranks seeing what is a string. An item that
arrived with its own ANSI keeps it and gets no spans at all — they are lexed
from text that still has the escapes in it, so their indices would not line up
with the characters the segments yield.

When the feed disconnects, a `Loading` status becomes `Ready(ready_message)`; an
explicit `Ready`/`Custom`/`Hidden` status set by the producer is left alone.

Terminal restoration (leave alternate screen / clear inline rows / show cursor /
`disable_raw_mode`) runs on every exit path.

### 2.4 Preview pane

`maybe_update_preview` runs when the preview is visible and the cursor moved to a
different item. `match_rule` picks the rule first, because one rule does not
become a command at all:

```
item + rules → match_rule()              // {ext} filters, then the default rule
  ├─ "logs" sentinel → logview::render(item, pane_width)   // in-process, no child
  │                  → PreviewState::apply_result / cache
  └─ otherwise      → build_preview_command()   // "auto" sentinel, shell escaping
                    → inject_color_flag()       // bat/eza/exa get --color=always
                    → spawn_preview_task()      // blocking worker: sh -c … drained
                    → parse_ansi_output()       // → StyledLine (text, fg, bg, bold, underline)
                    → std::sync::mpsc → PreviewState::apply_result / cache
```

The log branch is the only preview that renders without a process. It can be
synchronous because formatting one record is microseconds, so the pane fills in
the same frame the cursor moved. Its cache key carries the pane width
(`__logs__:<width>:<item>`) since the lines are pre-wrapped to it — a resize has
to re-render, where a command preview does not. Nothing else in the codebase
wraps: `render_preview_to_buffer` draws one `StyledLine` per row and clips.

Lifetime rules:

- The returned `PreviewTask` owns a cancellation flag. Dropping it (cursor moved,
  TUI exited) makes the worker kill and reap the child within ~5 ms.
  `JoinHandle::abort` could not do this: blocking tasks cannot be aborted, which
  is why previews used to leak a process per cursor move.
- A run is also killed after `PREVIEW_TIMEOUT` (5 s), so a command that hangs on
  a FIFO or a network path cannot pin a worker.
- Results are tagged with the item they were rendered for (`PreviewUpdate`);
  `apply_result` drops anything that no longer matches `current_item`, so a slow
  command cannot overwrite the pane after the cursor moved on.

---

## 3. Data model and invariants

`FuzzyFinder` holds:

```rust
stream: ItemStream,
query: String,
results: Vec<ScoredMatch>,        // display order: { idx, tier, score }, Copy
sorted_len: usize,                // results[..sorted_len] is in final order
positions: HashMap<usize, MatchPositions>, // highlight spans, keyed by ORIGINAL index
results_query_lower: String,      // the query `results` were computed for
filtered_items: Vec<String>,      // eager mode only, parallel to results
selected_items: HashSet<usize>,   // keyed by ORIGINAL index
cursor_position: usize,           // index into results
query_cache: HashMap<String, CachedQuery>, // results + sorted_len + positions, 16 queries
eager: bool,                      // new() = eager, new_lean() = the TUI's mode
query_dirty: bool,                // lean: a set_query awaiting ensure_filtered
scratch: PositionScratch,         // reused fuzzy-DP buffers
```

`ItemStream` holds the raw items plus their precomputed `PreparedItem` search
keys (`clean`, `lower`), updated together in `add_items` only.

Invariants to preserve:

1. **Selection is keyed by original index.** `ScoredMatch::idx` maps a visual row
   back to its source row; re-filtering must never invalidate a selection.
2. **Results go to stdout, UI goes to stderr.** The TUI writes only to stderr so
   `ff | next-command` stays clean.
3. **Esc is two-stage:** with a non-empty query it clears the query; with an
   empty query it exits.
4. **An empty selection means cancellation, and exits 130.** `Enter` on a
   non-empty list always yields at least the row under the cursor, and `Enter`
   on an empty list does not exit at all, so the CLI can treat "no items
   selected" as "the user cancelled" and match fzf's exit code.
5. **The query cache is invalidated** on every `add_items`; it is keyed by the
   exact query string.
6. **`results` is the single source of display order.** `positions` is keyed by
   original index precisely so sorting never has to move it; eager mode's
   `filtered_items` is parallel to `results` and must be rebuilt whenever
   `results` changes. In lean mode the order is final only up to `sorted_len` —
   anything that reads a row goes through `ensure_filtered`/`prepare_view` first.
7. **Terminal state is restored** regardless of how the loop ends.

Scoring ranks by tier first, then score, then original index:

```
MatchTier: Exact > Prefix > Substring > Fuzzy
```

---

## 4. Terminal and I/O model

- Raw mode is enabled on the process terminal; rendering goes to `stderr`.
- Two render modes. Fullscreen uses the alternate screen; inline draws under the
  cursor and clears those rows on exit. The CLI starts inline (`--fullscreen`
  opts out), the library defaults to fullscreen via `TuiConfig::default()`, and
  `Ctrl+F` switches at runtime — `config.fullscreen` is live state inside
  `run_event_loop`, not a copy taken at startup. `--height` and
  `--height-percentage` do not select the mode; they cap the inline box, which
  otherwise shrinks to fit its items under a 50% ceiling.
- Inline anchoring needs the cursor row, and asks for it through
  `tui::layout::cursor_position` rather than crossterm's `cursor::position`,
  which writes its `ESC[6n` to `io::stdout()` — the caller's capture pipe for
  every `sel=$(list | ff)`. Only when the terminal does not answer does the box
  fall back to reserving rows at the bottom of the screen.
- `anchor_inline` opens the rows the box needs by scrolling **from the last
  row**, not from wherever the prompt happened to be. A newline above the last
  row only moves the cursor, so emitting them in place scrolled fewer rows than
  the anchor assumed and the box was painted over lines that were still on
  screen and had never reached the scrollback — they were simply gone. The
  anchor is `term_height - height` whenever anything scrolled at all.
- Row geometry comes from `Layout`, not from the draw loop: `prompt_row`,
  `item_row(i)`, `help_row` and `preview_top`/`preview_rows`. `--bottom`
  (`TuiConfig::bottom`) flips the prompt to the last row and has items climb
  away from it, which is why `handle_async_key_event` takes `invert_arrows` —
  the arrows follow the screen, not the index. Everything else stays in index
  space: the finder, `scroll_offset` and `prepare_view` are unchanged by it.
- Switching back from fullscreen wipes the inline rows the alternate screen
  restored, then re-anchors with a fresh `size()` (`anchor_inline`) in case the
  terminal was resized meanwhile. Teardown is two independent questions: leave
  the alternate screen if it is up, and clean the inline rows if any were ever
  anchored — a session can need both.
- The mode and the preview pane are per-run state, so a caller that runs the
  finder once per screen would reset both every time. `run_tui_resumable`
  borrows the config and writes them back (`fullscreen`, and the pane through
  `preview_auto`); `ff-nav` feeds the same config into every directory, which is
  what makes `Ctrl+F` and `Ctrl+P` stick while you navigate.
  `run_tui_with_indicators_resumable` is the same deal over the command channel,
  which is the entry point `ff-nav` actually uses — it needs decoration *and*
  resumption at once.
- Per-row decoration is a sibling of the item text, never part of it.
  `ItemIndicator::Decorated` carries a glyph for the two-column indicator slot,
  a color and weight for the name, and a right-aligned trailing column, and
  `draw_item_with_indicator_to_buffer_left` reserves the right edge for that
  column before drawing the name. This separation is load-bearing: scoring runs
  on the raw item string while `draw_ansi_item_text` indexes `MatchPositions` by
  ANSI-stripped offsets, so metadata folded into the item would both be matched
  by the query and desync the match underline. The trailing column is dropped
  when fewer than `MIN_NAME_COLS` would survive, so halving the pane for the
  preview costs the metadata rather than the filenames.
- Decoration that arrives *with* an item is stored by the item's **original
  index** (`ui.rs`'s `Indicators`), not by its text. A text-keyed map meant a
  second copy of every decorated line — unaffordable for `ff --logs`, where every
  line of a stream carries a tint — and collapsed duplicate lines onto one entry.
  `UpdateIndicator` names its item by text, so that path keeps a map holding only
  the items a caller actually named, and a text entry wins over an index entry: it
  is always the later, deliberate override. Clearing stores `ItemIndicator::None`
  rather than removing, so the clear wins too.
- The cursor row is queried *unconditionally*, not only when stdout is a
  terminal: `layout::cursor_position` dups fd 1 aside, points it at `/dev/tty`
  for the duration of the `ESC[6n` round trip, and restores it. Reserving rows
  at the bottom is the fallback for a terminal that never answers, not for a
  redirected stdout — which is what makes the box land on the real cursor row
  inside `sel=$(list | ff)`. Size falls back to `stty size -F /dev/stderr`
  (`layout::get_terminal_size_from_stderr`).
- In stdin-pipeline mode, fd 0 is replaced with `/dev/tty` via `libc::dup2`
  so `crossterm` can read keys after the pipe is consumed. `unsafe` appears in
  exactly three files: here, the fd swap in `layout::cursor_position` just
  above, and `ff-nav`'s `libc::localtime_r`, `TIOCGWINSZ` and `kill(-pgid)`
  calls — the last of which is how a wedged preview candidate's whole process
  group is reaped. All of them are FFI into `libc` and nothing else — see hard
  rule 6 in [`AGENTS.md`](../AGENTS.md).

---

## 5. Library surface

What a consumer does with it is [`LIBRARY.md`](LIBRARY.md); this section is the
surface itself.

`src/lib.rs` re-exports:

- Engine: `FuzzyFinder`, `fuzzy::{score_match, score_batch, …}`.
- TUI: `run_tui`, `run_tui_with_config`, `run_tui_resumable`,
  `run_tui_with_indicators`, `run_tui_with_indicators_resumable`,
  `create_items_channel`, `create_command_channel`, `TuiConfig`,
  `ItemIndicator`, `GlobalStatus`, `TuiCommand`, `PreviewState`, `PreviewResult`,
  `PreviewUpdate`, `PreviewRule`, `Color` (re-exported from crossterm so that
  building an indicator needs no direct dependency on it).
- Log rendering: `tui::{LogLevel, detect_level}` plus `tui::logview::render`,
  which keeps its module prefix because a bare `render` would not say what it
  renders.
- Sessions: `FuzzyFinderSession`, `FuzzyFinderWithIndicators`, `SessionResult`.
- Build metadata: `get_build_info` (populated by `build.rs`).

All of these are behind a Cargo feature (see §1.1):

- Engine `fuzzy` items — `FuzzyFinder`, `fuzzy::{score_match, score_batch, …}` —
  are always available and pull in nothing.
- TUI items (`run_tui`, `TuiConfig`, `TuiCommand`, `PreviewState`, …, and both
  session handles) require the `tui` feature.
- `cli_main` requires the `cli` feature.

Default features are `["cli"]`, so a plain dependency behaves as before; the split
only matters to consumers who opt out with `default-features = false`.

---

## 6. Performance characteristics

The finder runs in one of two modes. *Eager* (`FuzzyFinder::new`) is the
compatibility pipeline: every refilter scores the whole corpus, sorts fully,
computes highlight positions for every match, and clones the matched items for
`get_filtered_items() -> &[String]`. *Lean* (`FuzzyFinder::new_lean`, what the
TUI uses) defers everything deferrable. The per-frame hot path is:

```
set_query                       // marks the query dirty, nothing else
ensure_filtered                 // once per frame, even for a pasted burst
  └─ update_filter
       ├─ query extends the previous one?  rescore only `results`
       │    (subsequence matching is monotone: whatever matches "ab" matched "a")
       ├─ otherwise scan stream.prepared() with scoring::score_one
       │    ├─ cheap subsequence reject (no allocation) for non-matching items
       │    └─ fuzzy-tier DP runs in reused PositionScratch buffers
       └─ results: Vec<ScoredMatch> — Copy records, unsorted, no clones
prepare_view(visible_rows)      // before drawing
  ├─ ensure_sorted_to(end): select_nth + sort of the window, not the tail
  └─ positions_one for drawn rows only, memoized by original index
```

What each item costs:

- **On arrival** (`ItemStream::add_items`): one ANSI strip and one lowercase,
  stored alongside the raw item. With a live query, `FuzzyFinder::add_items`
  scores only the new batch and merges two sorted runs of `Copy` records —
  streaming N items in B batches no longer costs B full rescans.
- **On every keystroke**: a slice scan (narrowed to the previous result set
  when the query extends it) with no per-item allocation. Items that fail the
  subsequence check exit before any buffer is touched; matching items reuse
  the scratch buffers instead of allocating.

`ff --logs` adds one `logview::detect_level` per ingested line, on the producer's
path rather than the event loop: ~209 ns per line, 21 ms for 100k, against the
~45 ms the ingest itself costs. `input::sanitize_line` sits on the same path, and
is cheaper than the classifier it runs beside: **~81 ns per line** on frame-safe
input (the overwhelming majority — one byte scan for C0 characters, then a single
allocation, as the old `trim().to_string()` did) and **~138 ns** on lines that
actually need rebuilding. `bench_sanitize_line` measures both corpora.

**Follow mode orders chronologically.** `FuzzyFinder` carries a `chronological`
flag that selects `by_index` over `rank` through a function pointer (`order()`),
swapped in at the five sort sites. Rank ordering cannot express "the newest
line": under a live query `add_items` merges a new batch by score, so an arriving
match lands anywhere in the list. Chronological ordering makes the last row the
newest by construction, which is what the loop's `move_cursor_to_last` re-pin
depends on.

Two things fall out of it. It costs no extra sorting — under both an empty query
and the live-query merge path, `add_items` already leaves `sorted_len ==
results.len()`, so the `ensure_sorted_to(len)` that following the tail implies is
a no-op. And it fixes a pre-existing cursor drift: under rank ordering a new
match merging in *above* a parked cursor shifts the record being read down a row
while `cursor_position` stays put, so the user silently ends up on a different
line. A function pointer rather than a generic parameter keeps this to one extra
`fn` body instead of monomorphising every sort twice.

Measured on a 100k-item corpus (`cargo test --release --test bench_filter --
--ignored --nocapture`, x86_64-linux, 2026-12): the lean/TUI path's
per-keystroke mean is **~2.9 ms** against the eager pipeline's ~15.5 ms on the
same machine (worst case 17 ms vs 50 ms); at 10k items, 0.26 ms vs 1.4 ms.
Streaming 100k items through 100 batches under a live query costs ~45 ms total.
`tests/fuzzy_integration_tests.rs` pins lean ≡ eager for items, order, indices
and positions across extensions, backspaces, edits and ingestion.

Remaining costs, in order:

1. The first keystroke of a query is always a full scan, and a one-character
   query sorts a huge match set — `ensure_sorted_to` bounds the sort to the
   window, but `select_nth` still touches every match once.
2. The DP is O(m·k²) in query length × occurrences per char; degenerate inputs
   (very long lines of repeated characters) are slow per item. The ascending
   `break` prunes the invalid half of the transitions.
3. Eager mode keeps the old costs by design; embedders who care switch to
   `new_lean` + `filtered_len`/`filtered_item`/`prepare_view`.

Item ingestion itself is O(1) per item and never blocks: `ItemStream` is a
plain `Vec<String>`. (It used to mirror every item into an `mpsc` channel that
nothing drained, which froze the TUI once 1000 items had accumulated.)

---

## 7. Size budget

`bin/ff` must stay below **1 MiB** (`1,048,576` bytes). `bin/ff-nav` and the
data files in `shell/` are not counted.

Measured on x86_64-linux, Rust 1.99.0, after v2.0.2:

| Build | Size | Headroom |
|---|---|---|
| `cargo build --release` | 973,304 bytes (950 KiB) | 75,272 bytes |
| `nix build` | 959,768 bytes (937 KiB) | 88,808 bytes |

Lenient ingest and follow mode together cost ~11.5 KiB (nix; ~13.4 KiB cargo),
almost all of it the former: `from_utf8_lossy` on every reader pulls in the UTF-8
replacement machinery, which no path needed before. Follow mode itself is close
to free — one comparator, one function-pointer indirection at the five sort
sites, two parse arms and a status badge — because `order()` returns a `fn`
pointer rather than being generic over the comparator.

Log mode costs ~59 KiB of that: ~45 KiB for the renderer
(`src/tui/logview.rs`) and ~14 KiB for routing the CLI through the command
channel. The renderer's cost is spread across the module rather than
concentrated anywhere — `render` ~9 KiB with the four parsers inlined into it,
`render_fields` ~5.7 KiB, `wrap_tokens` ~5.4 KiB, and a long tail. Trimming
generic string parameters and runtime-width `format!` calls was measured and
changed nothing, so the cost is the four formats, not the plumbing.

The Nix build is the one the gate measures (`checks.<system>.binary-size` via
`nix flake check`). It used to sit 169 KiB *above* the cargo build with only
6 KiB of headroom left; the whole gap turned out to be the symbol table.
stdenv's fixup strips with `strip -S`, which removes debug sections but keeps
`.symtab`/`.strtab`, while cargo's `strip = true` removes everything —
`default.nix` now sets `stripAllList = [ "bin" ]` so both builds strip alike.
Do not remove that line without re-measuring. (`--remap-path-prefix` was tried
for the same purpose and *grew* the binary; the Nix build's `/build/source`
paths are already shorter than local cargo-registry ones.)

- Enforced by `scripts/check-size.sh` and by `checks.<system>.binary-size`.
- Release profile: `opt-level = 3`, `lto = true`, `codegen-units = 1`,
  `panic = "abort"`, `strip = true`.
- If the budget is exceeded, prefer removing a dependency or trimming `tokio`
  features before changing `opt-level`. Both builds dropped ~16 KiB in the 1.2
  cycle when the `tokio/time` feature stopped being enabled, since nothing uses
  a timer now. The 2.1 cycle turned crossterm's default features off (`events`
  and `use-dev-tty` are the two the TUI uses) and dropped the unused `vergen`
  build-dependency.

**Cargo features are per-package, not per-binary.** A crate added for `ff-nav`
behind a feature `ff-nav` needs is also enabled for `bin/ff`, so it costs the
budget even though `bin/ff` never calls it. This still rules out casual
dependencies — which is why `ff-nav` shells out to `unzip` for its document
previews and hand-rolls its `preview.toml` parser rather than taking a zip,
XML or TOML crate.

---

## 8. Known debt

| Item | Impact |
|---|---|
| `controls::handle_key_event` is superseded by `events::handle_async_key_event` | Dead production code kept alive by its own tests. |
| `get_filtered_items() -> &[String]` forces a `String` clone per match per refilter | Eager mode only; the TUI runs lean (`new_lean` + `filtered_item`), which never clones. The eager contract is kept for embedders. |
| `PreparedItem` duplicates each item as `clean` + `lower` | Roughly 2× memory per item; see §6. |
| Inline mode blocks on a cursor-position (DSR) query | A terminal that never answers makes `--height` hang. |
| A follow session's buffer is unbounded | `ItemStream` has no eviction, so `docker logs -f` on a chatty container grows for as long as it runs: the raw `String` + `PreparedItem` + 24 bytes in `results` + (under `--logs`) an `ItemIndicator` in `Indicators::by_index`, roughly 1 KiB per 200-byte line. Capping it means the original index stops being a `Vec` position, which §3/§4's invariants hang off — `results[].idx`, `positions`, `selected_items`, `Indicators.by_index` and `--line-number` all key on it — so the fix is an index base offset, not a truncation. Bound it at the source (`--tail`, `--since`) meanwhile. |

---

## 9. Testing

- `cargo test` — unit tests beside the code, integration tests across
  `tests/{cli,fuzzy,input}_integration_tests.rs`, doc-tests, plus one
  `#[ignore]`d benchmark in `tests/bench_filter.rs`. The totals are whatever
  `cargo test` prints; this file deliberately does not quote them.
- `cargo test --no-default-features` must also pass: it is the gate that keeps
  the matcher free of terminal and network dependencies.
- `tests/cli_integration_tests.rs` drives the compiled binary through
  `CARGO_BIN_EXE_ff`, so `--filter`, exit codes, and flag parsing are covered
  end-to-end without a TTY.
- `cargo clippy --all-targets -- -D warnings` — must stay clean.
- `cargo fmt --check` — edition 2024 formatting.
- `nix build` / `nix flake check` — build plus the size budget (§7). The Nix
  build sources from git, so a newly created file under `shell/` or `docs/` has
  to be `git add`ed before the build can see it.
- Interactive behaviours (raw mode, preview, inline height) are not covered by
  automated tests; verify manually with `ff file.txt`, `ls | ff`, `--height 10`,
  and `-p 'cat'`.

`.github/workflows/ci.yml` runs the rust job (fmt, clippy with and without
default features, the feature matrix, both test runs, docs, release build, size
gate) and a nix job that builds the package and then runs `nix flake check`,
which is what actually executes `checks.<system>.binary-size`.
