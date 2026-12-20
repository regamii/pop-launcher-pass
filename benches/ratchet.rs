//! Deterministic performance ratchet: instruction counts under Valgrind's
//! Callgrind, via gungraun. Run with `make perf-ratchet`, which compares the
//! counts against the ceilings in `perf/ratchet.toml`.
//!
//! Unlike timings, instruction counts don't depend on machine load, so CI can
//! gate on them. They do depend on the compiler, which is why the ratchet
//! runs with the toolchain pinned by `flake.lock`.
//!
//! Setup (building stores, warming buffers) happens in `setup` functions and
//! isn't measured; results are returned so dropping them isn't measured
//! either. Matching benchmarks use in-memory indexes: directory order differs
//! between filesystems and would make the counts machine-dependent.
//!
//! Only benchmarks whose counts are identical run after run are included;
//! `make perf-ratchet` is a gate, so it must not be flaky.
#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::hint::black_box;
use std::path::PathBuf;

use gungraun::prelude::*;
use pop_launcher_pass::config::Config;
use pop_launcher_pass::ipc::{JsonLines, Request};
use pop_launcher_pass::plugin::Plugin;
use pop_launcher_pass::search::{self, Scratch};
use pop_launcher_pass::store::StoreIndex;
use pop_launcher_pass::{actions, cli};

/// The name of entry `i` in every fixture: 100 entries per directory.
fn entry_name(i: usize) -> String {
    format!("group{:03}/site{i:05}.example.com", i / 100)
}

/// A store of `n` entries, created once and reused across runs.
///
/// It lives on tmpfs (`/dev/shm`) on purpose: directory order decides how
/// much work sorting the index takes, and it differs between filesystems
/// (measured: 5-8% more instructions on a disk filesystem than on tmpfs).
/// tmpfs lists entries in an order fixed by creation order, so the counts
/// are the same on every machine.
fn store(n: usize) -> PathBuf {
    let dir = PathBuf::from(format!("/dev/shm/pop-launcher-pass-ratchet/n{n}"));
    let done = dir.join(".complete");
    if !done.exists() {
        let _ = fs::remove_dir_all(&dir);
        for i in 0..n {
            let file = dir.join(format!("{}.gpg", entry_name(i)));
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, b"").unwrap();
        }
        fs::write(done, b"").unwrap();
    }
    dir
}

fn plugin_for(n: usize) -> Plugin {
    Plugin::with_config(Config {
        program: "pass".into(),
        notify: false,
        log: false,
        extension: ".gpg".into(),
        store_dir: Some(store(n)),
    })
}

// ---- A keystroke: freshness check, filter, serialized results ----

type Session = (Plugin, JsonLines<Vec<u8>>);

fn warm_session(n: usize) -> Session {
    let mut plugin = plugin_for(n);
    let mut out = JsonLines(Vec::with_capacity(1 << 16));
    plugin
        .handle(Request::Search("pass site01".into()), &mut out)
        .unwrap();
    out.0.clear();
    (plugin, out)
}

#[library_benchmark]
#[bench::n150(args = (150), setup = warm_session)]
#[bench::n10000(args = (10_000), setup = warm_session)]
fn keystroke(mut session: Session) -> Session {
    let (plugin, out) = &mut session;
    black_box(
        plugin
            .handle(Request::Search(black_box("pass site01").into()), out)
            .unwrap(),
    );
    session
}

// ---- Matching, in memory ----

type Filtering = (StoreIndex, Scratch, &'static str);

fn warm_filter(query: &'static str) -> Filtering {
    let index = StoreIndex::from_names((0..10_000).map(entry_name));
    let mut scratch = Scratch::default();
    let _ = search::filter(&index, query, &mut scratch);
    (index, scratch, query)
}

#[library_benchmark]
#[bench::one_term(args = ("site01"), setup = warm_filter)]
#[bench::two_terms(args = ("group0 example"), setup = warm_filter)]
#[bench::fuzzy(args = ("s0e1m"), setup = warm_filter)]
#[bench::empty(args = (""), setup = warm_filter)]
fn filter_10k(mut filtering: Filtering) -> Filtering {
    let (index, scratch, query) = &mut filtering;
    black_box(search::filter(index, black_box(query), scratch).len());
    filtering
}

// ---- The store on disk ----
//
// Building the index isn't measured here: its instruction count varies from
// run to run (the walker's loop detection uses std's randomly seeded
// `HashSet`) and between machines (libc's directory and path routines pick
// CPU-specific code paths). The walk is gated by deterministic metrics
// instead: exact syscall counts (scripts/syscall-probe.sh) and the
// allocation budget (tests/alloc_budget.rs). `benches/core.rs` still times it.

fn built_index(n: usize) -> (StoreIndex, PathBuf) {
    let root = store(n);
    (StoreIndex::build(&root, ".gpg"), root)
}

#[library_benchmark]
#[bench::n2000(args = (2_000), setup = built_index)]
fn index_refresh_unchanged(mut built: (StoreIndex, PathBuf)) -> (StoreIndex, PathBuf) {
    let (index, root) = &mut built;
    assert!(!black_box(index.refresh(root, ".gpg")));
    built
}

// ---- Small pieces ----

#[library_benchmark]
fn parse_query() -> (search::Trigger, &'static str) {
    black_box(search::parse_query(black_box("pass work github")))
}

#[library_benchmark]
fn parse_login() -> usize {
    black_box(
        actions::parse_login(black_box(
            "hunter2\nurl: https://x\nnotes: a\nlogin: alice\n",
        ))
        .map_or(0, str::len),
    )
}

fn serving() -> (Plugin, Vec<u8>) {
    (warm_session(150).0, Vec::with_capacity(1 << 16))
}

#[library_benchmark]
#[bench::one_search(setup = serving)]
fn serve(mut serving: (Plugin, Vec<u8>)) -> (Plugin, Vec<u8>) {
    let (plugin, output) = &mut serving;
    cli::serve(
        plugin,
        black_box(&b"{\"Search\":\"pass site01\"}\n"[..]),
        &mut *output,
    )
    .unwrap();
    serving
}

library_benchmark_group!(
    name = ratchet,
    benchmarks = [
        keystroke,
        filter_10k,
        index_refresh_unchanged,
        parse_query,
        parse_login,
        serve
    ]
);

main!(library_benchmark_groups = ratchet);
