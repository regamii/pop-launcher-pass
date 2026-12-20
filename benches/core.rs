//! Hot-path benchmarks. Run with `make bench` (or `cargo bench`).
//!
//! Each benchmark reports time and, via divan's `AllocProfiler`, allocations.
//! Timing on shared machines is noisy, so CI doesn't gate on it; the
//! allocation counts are gated deterministically in `tests/alloc_budget.rs`.
#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::path::Path;

use divan::{AllocProfiler, Bencher, black_box};
use pop_launcher_pass::config::Config;
use pop_launcher_pass::ipc::{JsonLines, Request};
use pop_launcher_pass::plugin::Plugin;
use pop_launcher_pass::search::{self, Scratch};
use pop_launcher_pass::store::StoreIndex;
use pop_launcher_pass::{actions, cli};

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

fn main() {
    divan::main();
}

/// A store with `n` entries spread over `n / 100` directories.
fn make_store(n: usize) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..n {
        let sub = dir.path().join(format!("group{:03}", i / 100));
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join(format!("site{i:05}.example.com.gpg")), b"").unwrap();
    }
    dir
}

fn plugin_for(root: &Path) -> Plugin {
    Plugin::with_config(Config {
        program: "pass".into(),
        notify: false,
        log: false,
        extension: ".gpg".into(),
        store_dir: Some(root.to_path_buf()),
    })
}

const SIZES: [usize; 2] = [150, 10_000];
const QUERIES: [&str; 4] = ["", "site01", "group0 example", "s0e1m"];

/// Walking the store from scratch (first search, or after a change).
#[divan::bench(args = SIZES)]
fn index(bencher: Bencher, n: usize) {
    let dir = make_store(n);
    bencher.bench(|| StoreIndex::build(black_box(dir.path()), ".gpg"));
}

/// Checking that a cached index is still current (every later keystroke).
#[divan::bench(args = SIZES)]
fn index_refresh_unchanged(bencher: Bencher, n: usize) {
    let dir = make_store(n);
    let mut index = StoreIndex::build(dir.path(), ".gpg");
    bencher.bench_local(|| index.refresh(black_box(dir.path()), ".gpg"));
}

#[divan::bench(args = QUERIES)]
fn filter_10k(bencher: Bencher, query: &str) {
    let dir = make_store(10_000);
    let index = StoreIndex::build(dir.path(), ".gpg");
    let mut scratch = Scratch::default();
    bencher.bench_local(|| search::filter(index.entries(), black_box(query), &mut scratch).len());
}

/// A full keystroke: config check, index freshness, filter, serialize.
#[divan::bench(args = SIZES)]
fn search_request(bencher: Bencher, n: usize) {
    let dir = make_store(n);
    let mut plugin = plugin_for(dir.path());
    let mut out = JsonLines(Vec::with_capacity(1 << 16));
    bencher.bench_local(|| {
        out.0.clear();
        plugin
            .handle(Request::Search(black_box("pass site01").into()), &mut out)
            .unwrap()
    });
}

/// The stdio loop: parse a request line, answer, flush (into memory).
#[divan::bench]
fn serve_one_search(bencher: Bencher) {
    let dir = make_store(150);
    let mut plugin = plugin_for(dir.path());
    let mut output = Vec::with_capacity(1 << 16);
    bencher.bench_local(|| {
        output.clear();
        cli::serve(
            &mut plugin,
            black_box(&b"{\"Search\":\"pass site01\"}\n"[..]),
            &mut output,
        )
        .unwrap();
    });
}

#[divan::bench]
fn parse_query() -> search::Query<'static> {
    search::parse_query(black_box("pass work github"))
}

#[divan::bench]
fn parse_login() -> usize {
    actions::parse_login(black_box(
        "hunter2\nurl: https://x\nnotes: a\nlogin: alice\n",
    ))
    .map_or(0, str::len)
}
