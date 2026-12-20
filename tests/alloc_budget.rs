//! Allocation budgets for the per-keystroke path, enforced in CI.
//!
//! Timing benchmarks (`benches/core.rs`) are too noisy to gate on, but
//! allocation counts are deterministic. Once its buffers have grown, a search
//! must not allocate at all, whatever the store size. If a change makes one of
//! these fail, either remove the new allocation or, if it is genuinely
//! needed, raise the budget here deliberately and say why in the commit.

use std::fs;
use std::path::Path;

use allocation_counter::measure;
use pop_launcher_pass::config::Config;
use pop_launcher_pass::ipc::{JsonLines, Request};
use pop_launcher_pass::plugin::Plugin;
use pop_launcher_pass::search::{self, Scratch};
use pop_launcher_pass::store::StoreIndex;

const QUERIES: [&str; 6] = [
    "pass ",
    "pass site01",
    "pass group0 example",
    "pass s0e1m",
    "pass ZZZ-no-match",
    "pass SITE0001",
];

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

#[test]
fn warm_searches_do_not_allocate() {
    for n in [150, 3_000] {
        let dir = make_store(n);
        let mut plugin = plugin_for(dir.path());
        let mut out = JsonLines(Vec::with_capacity(1 << 16));
        // Warm-up: builds the index and grows the reusable buffers.
        for query in QUERIES {
            plugin
                .handle(Request::Search(query.into()), &mut out)
                .unwrap();
            out.0.clear();
        }
        for query in QUERIES {
            let info = measure(|| {
                plugin
                    .handle(Request::Search(query.into()), &mut out)
                    .unwrap();
            });
            assert_ne!(out.0, b"");
            out.0.clear();
            assert_eq!(info.count_total, 0, "{n} entries, {query:?}: {info:?}");
        }
    }
}

#[test]
fn warm_filter_does_not_allocate() {
    let dir = make_store(1_000);
    let index = StoreIndex::build(dir.path(), ".gpg");
    let mut scratch = Scratch::default();
    for query in QUERIES {
        let _ = search::filter(&index, query, &mut scratch);
    }
    for query in QUERIES {
        let info = measure(|| {
            let _ = search::filter(&index, query, &mut scratch);
        });
        assert_eq!(info.count_total, 0, "{query:?}: {info:?}");
    }
}

#[test]
fn building_the_index_allocates_a_handful_per_build() {
    // Directories are read into a stack buffer with names borrowed from it,
    // and names go into growable arenas, so a build allocates for buffer
    // growth (logarithmic in the store's size), not per entry. Before the
    // arena index and the zero-allocation walk this was about 3 per entry.
    //
    // Budgets are the measured counts (allocation-counter also counts each
    // buffer growth): exact and deterministic. Ratchet: lower them when a
    // change improves them; raise one only with a reason in the commit.
    for (n, budget) in [(1_000, 42), (10_000, 59)] {
        let dir = make_store(n);
        let info = measure(|| {
            let _ = StoreIndex::build(dir.path(), ".gpg");
        });
        assert!(info.count_total <= budget, "{n} entries: {info:?}");
    }
}

#[test]
fn serving_requests_costs_nothing_per_request() {
    // `serve` sets up its buffers once; after that, more requests must not
    // mean more allocations.
    let dir = make_store(150);
    let mut plugin = plugin_for(dir.path());
    let lines = |n: usize| "{\"Search\":\"pass site01\"}\n".repeat(n);
    let (few, many) = (lines(5), lines(50));
    let mut output = Vec::with_capacity(1 << 20);
    pop_launcher_pass::cli::serve(&mut plugin, few.as_bytes(), &mut output).unwrap();

    let mut count = |input: &str| {
        output.clear();
        measure(|| {
            pop_launcher_pass::cli::serve(&mut plugin, input.as_bytes(), &mut output).unwrap();
        })
        .count_total
    };
    let (few_count, many_count) = (count(&few), count(&many));
    assert_eq!(few_count, many_count, "per-request allocations crept in");
}
