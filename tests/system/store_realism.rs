//! Stores shaped like real ones: large.

use std::fs;
use std::time::{Duration, Instant};

use crate::common::Sandbox;
use crate::real::Launcher;

/// Gap: performance was only measured in-process. Through the real launcher
/// (pipes, launcher, plugin process) a large store must stay responsive per
/// keystroke once indexed.
///
/// The budget is generous for shared CI machines, so this catches gross
/// slowness (per-keystroke decryption, blocking I/O, timeouts in the
/// protocol), not fine-grained regressions: re-walking 3,000 entries costs
/// only milliseconds. The index cache itself is guarded by the allocation
/// budgets and benchmarks.
#[test]
#[ignore = "system: run `make e2e`"]
fn large_store_stays_responsive_through_the_launcher() {
    const ENTRIES: usize = 3_000;
    const BUDGET: Duration = Duration::from_millis(500);
    let sb = Sandbox::new();
    for i in 0..ENTRIES {
        let dir = sb.store().join(format!("group{:02}", i / 100));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("site{i:04}.example.com.gpg")), b"").unwrap();
    }
    let mut launcher = Launcher::start(&sb);
    launcher.search("pass site"); // builds the index

    let mut slowest = Duration::ZERO;
    for query in [
        "pass s",
        "pass si",
        "pass sit",
        "pass site",
        "pass site1",
        "pass site12",
        "pass site123",
    ] {
        let start = Instant::now();
        let results = launcher.search(query);
        slowest = slowest.max(start.elapsed());
        assert!(
            results
                .iter()
                .all(|r| r["name"].as_str().is_some_and(|n| n.contains(&query[5..]))),
            "{query:?}: {results:?}"
        );
    }
    assert!(slowest < BUDGET, "slowest keystroke took {slowest:?}");
}
