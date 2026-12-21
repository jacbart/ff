//! Ignored micro-benchmark for the per-keystroke filter path.
//!
//! Run with:
//! ```text
//! cargo test --release --test bench_filter -- --ignored --nocapture
//! ```
//!
//! It measures `FuzzyFinder::set_query` (the work done on every keystroke) by
//! typing a query one character at a time, so each step is a cache miss.

use ff::fuzzy::FuzzyFinder;
use std::time::Instant;

fn items(count: usize) -> Vec<String> {
    (0..count)
        .map(|i| format!("src/module_{}/file_{i}.rs", i % 97))
        .collect()
}

async fn bench_corpus(count: usize) {
    let mut finder = FuzzyFinder::with_items_async(items(count), false).await;

    // Warm up (page in the allocations, exercise the cache).
    finder.set_query("module".to_string()).await;
    finder.set_query(String::new()).await;

    let typed = "module_97/file_1234";
    let mut query = String::new();
    let mut total = std::time::Duration::ZERO;
    let mut worst = std::time::Duration::ZERO;

    for ch in typed.chars() {
        query.push(ch);
        let start = Instant::now();
        finder.set_query(query.clone()).await;
        let elapsed = start.elapsed();
        total += elapsed;
        worst = worst.max(elapsed);
    }

    let keystrokes = typed.chars().count() as u32;
    println!(
        "items={count:>7}  keystrokes={keystrokes:>2}  \
         mean={:>8.0}us  worst={:>8.0}us  final_matches={}",
        total.as_micros() as f64 / f64::from(keystrokes),
        worst.as_micros(),
        finder.get_filtered_items().len()
    );
}

#[tokio::test]
#[ignore = "performance benchmark"]
async fn bench_keystroke_latency() {
    for count in [10_000, 100_000] {
        bench_corpus(count).await;
    }
}

/// The TUI path: lean finder, deferred refilter, window-sized prepare_view.
async fn bench_corpus_lean(count: usize) {
    let mut finder = FuzzyFinder::new_lean(false);
    finder.add_items(items(count)).await;

    // Warm up (page in the allocations, exercise the cache).
    finder.set_query("module".to_string()).await;
    finder.ensure_filtered().await;
    finder.set_query(String::new()).await;
    finder.ensure_filtered().await;

    let typed = "module_97/file_1234";
    let mut query = String::new();
    let mut total = std::time::Duration::ZERO;
    let mut worst = std::time::Duration::ZERO;

    for ch in typed.chars() {
        query.push(ch);
        let start = Instant::now();
        finder.set_query(query.clone()).await;
        finder.ensure_filtered().await;
        finder.prepare_view(0..40); // one terminal's worth of rows
        let elapsed = start.elapsed();
        total += elapsed;
        worst = worst.max(elapsed);
    }

    let keystrokes = typed.chars().count() as u32;
    println!(
        "lean  items={count:>7}  keystrokes={keystrokes:>2}  \
         mean={:>8.0}us  worst={:>8.0}us  final_matches={}",
        total.as_micros() as f64 / f64::from(keystrokes),
        worst.as_micros(),
        finder.filtered_len()
    );
}

#[tokio::test]
#[ignore = "performance benchmark"]
async fn bench_keystroke_latency_lean() {
    for count in [10_000, 100_000] {
        bench_corpus_lean(count).await;
    }
}

/// Severity detection, which `--logs` runs once per ingested line.
///
/// It sits on the producer's path rather than the event loop, but a follow
/// stream can deliver a lot of lines, so it has to stay far cheaper than the
/// filtering it feeds. Gated: the rest of this file proves the matcher stands
/// alone, and `detect_level` lives behind the `tui` feature.
#[cfg(feature = "tui")]
#[tokio::test]
#[ignore = "performance benchmark"]
async fn bench_detect_level() {
    let count = 100_000;
    // A mix of the shapes the detector has to tell apart, so neither the early
    // structured-field exits nor the full word scan dominates the average.
    let lines: Vec<String> = (0..count)
        .map(|i| match i % 4 {
            0 => format!(
                r#"{{"PRIORITY":"{}","MESSAGE":"request {i} handled"}}"#,
                i % 8
            ),
            1 => format!("ts={i} level=error msg=\"conn refused\" code=502"),
            2 => format!("Dec 19 22:00:04 cork nginx[{i}]: WARN upstream slow"),
            _ => format!("plain line {i} with no level at all in it"),
        })
        .collect();

    let start = Instant::now();
    let mut levels = 0usize;
    for line in &lines {
        if ff::tui::detect_level(line) != ff::tui::LogLevel::Unknown {
            levels += 1;
        }
    }
    let elapsed = start.elapsed();
    println!(
        "detect_level lines={count:>7}  total={:>8.1}ms  per_line={:>6}ns  classified={levels}",
        elapsed.as_secs_f64() * 1000.0,
        elapsed.as_nanos() / count as u128,
    );
}

/// Ingestion under a live query: N items in batches of 1000 (the TUI's batch
/// size), with a visible window prepared after each batch.
#[tokio::test]
#[ignore = "performance benchmark"]
async fn bench_streaming_ingest() {
    for count in [100_000] {
        let all = items(count);
        let mut finder = FuzzyFinder::new_lean(false);
        finder.set_query("module_9".to_string()).await;
        finder.ensure_filtered().await;

        let start = Instant::now();
        for chunk in all.chunks(1000) {
            finder.add_items(chunk.to_vec()).await;
            finder.prepare_view(0..40);
        }
        println!(
            "ingest items={count:>7}  batches={:>4}  total={:>8.1}ms  matches={}",
            count.div_ceil(1000),
            start.elapsed().as_secs_f64() * 1000.0,
            finder.filtered_len()
        );
    }
}

/// The producer-side sanitiser, on the same path as `detect_level`.
///
/// Two corpora, because the fast path is the one that matters: real input is
/// almost all frame-safe, and only the dirty corpus pays for a rebuild.
#[cfg(feature = "input")]
#[tokio::test]
#[ignore = "performance benchmark"]
async fn bench_sanitize_line() {
    let count = 100_000;

    let clean: Vec<Vec<u8>> = (0..count)
        .map(|i| format!("2026-12-21T10:00:00Z INFO request {i} handled in 12ms\n").into_bytes())
        .collect();
    // Tabs, a carriage return, stray C0 bytes and ANSI colour -- the shapes a
    // container log actually produces.
    let dirty: Vec<Vec<u8>> = (0..count)
        .map(|i| match i % 4 {
            0 => format!("go\tstyle\ttabs\tfield {i}\n").into_bytes(),
            1 => format!("progress {i}\rprogress {i} done\n").into_bytes(),
            2 => format!("\x01\x00\x00\x00\x00\x00\x00\x0cframed {i}\n").into_bytes(),
            _ => format!("\x1b[32mINFO\x1b[0m coloured line {i}\n").into_bytes(),
        })
        .collect();

    for (label, corpus) in [("clean", &clean), ("dirty", &dirty)] {
        let start = Instant::now();
        let mut bytes = 0usize;
        for raw in corpus {
            bytes += ff::input::sanitize_line(raw).len();
        }
        let elapsed = start.elapsed();
        println!(
            "sanitize_line[{label:>5}] lines={count:>7}  total={:>8.1}ms  per_line={:>6}ns  bytes={bytes}",
            elapsed.as_secs_f64() * 1000.0,
            elapsed.as_nanos() / count as u128,
        );
    }
}
