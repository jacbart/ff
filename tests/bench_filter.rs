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
