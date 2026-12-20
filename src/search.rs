//! Query parsing and entry matching.
//!
//! [`filter`] runs on every keystroke, so it works on the cached, lowercased
//! [`Entry`]s and writes into caller-owned [`Scratch`] buffers: once those have
//! grown to fit, a search allocates nothing.

use std::cmp::Ordering;

use crate::store::Entry;

/// Maximum number of results returned for a search.
pub const MAX_RESULTS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Query<'a> {
    /// Search the store for entries matching these terms.
    Find(&'a str),
    /// `pass gen <path>` / `pass generate <path>`.
    Generate(&'a str),
}

/// Parse the raw launcher query (including the `pass` trigger).
#[must_use]
pub fn parse_query(input: &str) -> Query<'_> {
    let rest = strip_trigger(input);
    for keyword in ["generate", "gen"] {
        if let Some(after) = rest.strip_prefix(keyword)
            && after.starts_with(char::is_whitespace)
        {
            return Query::Generate(after.trim());
        }
    }
    Query::Find(rest.trim())
}

fn strip_trigger(input: &str) -> &str {
    let trimmed = input.trim_start();
    match trimmed.strip_prefix("pass") {
        Some(rest) if rest.is_empty() || rest.starts_with(char::is_whitespace) => rest.trim_start(),
        _ => trimmed,
    }
}

/// Buffers reused across calls to [`filter`].
#[derive(Debug, Default)]
pub struct Scratch {
    /// The query, lowercased.
    query: String,
    hits: Vec<Hit>,
    results: Vec<u32>,
}

#[derive(Debug, Clone, Copy)]
struct Hit {
    score: u32,
    index: u32,
}

/// Filter and rank `entries` for `query`; returns indices into `entries`,
/// best first, at most [`MAX_RESULTS`].
///
/// Every whitespace-separated term must appear (case-insensitively) somewhere
/// in the entry. If that yields nothing, fall back to a fuzzy subsequence
/// match of the whole query, so `wgh` still finds `work/github.com`. An empty
/// query lists the first entries in store order.
pub fn filter<'s>(entries: &[Entry], query: &str, scratch: &'s mut Scratch) -> &'s [u32] {
    let Scratch {
        query: lowered,
        hits,
        results,
    } = scratch;
    hits.clear();
    results.clear();
    lowered.clear();
    lowered.extend(query.chars().flat_map(char::to_lowercase));
    let lowered = lowered.as_str();

    if lowered.split_whitespace().next().is_none() {
        results.extend((0..entries.len().min(MAX_RESULTS)).filter_map(|i| u32::try_from(i).ok()));
        return results;
    }

    collect_hits(entries, hits, |entry| substring_score(entry, lowered));
    if hits.is_empty() {
        collect_hits(entries, hits, |entry| fuzzy_score(entry, lowered));
    }

    let order = |a: &Hit, b: &Hit| rank(entries, *a, *b);
    if hits.len() > MAX_RESULTS {
        // Only the best MAX_RESULTS need sorting.
        hits.select_nth_unstable_by(MAX_RESULTS - 1, order);
        hits.truncate(MAX_RESULTS);
    }
    hits.sort_unstable_by(order);
    results.extend(hits.iter().map(|hit| hit.index));
    results
}

fn collect_hits(entries: &[Entry], hits: &mut Vec<Hit>, score: impl Fn(&str) -> Option<u32>) {
    for (i, entry) in entries.iter().enumerate() {
        let Ok(index) = u32::try_from(i) else { break };
        if let Some(score) = score(entry.lower()) {
            hits.push(Hit { score, index });
        }
    }
}

/// Higher score first, then shorter names, then alphabetical. Total, so the
/// unstable sorts above are deterministic.
fn rank(entries: &[Entry], a: Hit, b: Hit) -> Ordering {
    let name = |hit: Hit| entries[hit.index as usize].name();
    let (na, nb) = (name(a), name(b));
    b.score
        .cmp(&a.score)
        .then_with(|| na.len().cmp(&nb.len()))
        .then_with(|| na.cmp(nb))
}

/// Higher is better. `None` if any term of `query` is missing from `entry`.
fn substring_score(entry: &str, query: &str) -> Option<u32> {
    let basename = entry.rsplit('/').next().unwrap_or(entry);
    let mut score = 0;
    for term in query.split_whitespace() {
        if !entry.contains(term) {
            return None;
        }
        score += if basename.starts_with(term) {
            3
        } else if entry
            .match_indices(term)
            .any(|(at, _)| at == 0 || entry.as_bytes()[at - 1] == b'/')
        {
            // At the start of a path component.
            2
        } else {
            1
        };
    }
    Some(score)
}

/// Subsequence match of `query` without its whitespace; tighter matches
/// (fewer skipped characters) score higher.
fn fuzzy_score(entry: &str, query: &str) -> Option<u32> {
    let mut chars = entry.chars();
    let mut gaps = 0u32;
    for wanted in query.chars().filter(|c| !c.is_whitespace()) {
        loop {
            match chars.next() {
                Some(c) if c == wanted => break,
                Some(_) => gaps += 1,
                None => return None,
            }
        }
    }
    Some(u32::MAX - gaps)
}

/// Whether `path` is acceptable as a new entry name for `pass generate`.
#[must_use]
pub fn is_valid_new_entry(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('-')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pre-index API, for readable tests: names in, matching names out.
    /// Shadows the glob-imported [`super::filter`].
    fn filter<'a>(names: &'a [String], query: &str) -> Vec<&'a str> {
        let entries: Vec<Entry> = names.iter().map(|n| Entry::new(n)).collect();
        let mut scratch = Scratch::default();
        super::filter(&entries, query, &mut scratch)
            .iter()
            .map(|&i| names[i as usize].as_str())
            .collect()
    }

    fn store() -> Vec<String> {
        [
            "bank/ING",
            "email/fastmail",
            "personal/gitlab.com",
            "social/mastodon",
            "work/github.com",
            "work/jira",
            "work/legacy-github-enterprise",
        ]
        .iter()
        .map(ToString::to_string)
        .collect()
    }

    #[test]
    fn strips_trigger() {
        assert_eq!(parse_query("pass github"), Query::Find("github"));
        assert_eq!(parse_query("pass   work  git "), Query::Find("work  git"));
        assert_eq!(parse_query("pass "), Query::Find(""));
        assert_eq!(parse_query("pass"), Query::Find(""));
        // A query that merely starts with "pass" is not the trigger.
        assert_eq!(parse_query("passport"), Query::Find("passport"));
    }

    #[test]
    fn parses_generate_subcommand() {
        assert_eq!(parse_query("pass gen web/new"), Query::Generate("web/new"));
        assert_eq!(
            parse_query("pass generate web/new "),
            Query::Generate("web/new")
        );
        assert_eq!(parse_query("pass gen "), Query::Generate(""));
        // Without a following space it's an ordinary search.
        assert_eq!(parse_query("pass gen"), Query::Find("gen"));
        assert_eq!(parse_query("pass general"), Query::Find("general"));
    }

    #[test]
    fn empty_query_lists_everything_in_order() {
        let s = store();
        assert_eq!(
            filter(&s, ""),
            s.iter().map(String::as_str).collect::<Vec<_>>()
        );
    }

    #[test]
    fn case_insensitive() {
        let s = store();
        assert_eq!(filter(&s, "ing"), vec!["bank/ING"]);
        assert_eq!(filter(&s, "JIRA"), vec!["work/jira"]);
    }

    #[test]
    fn multi_token_and() {
        let s = store();
        assert_eq!(
            filter(&s, "work git"),
            vec!["work/github.com", "work/legacy-github-enterprise"]
        );
        assert_eq!(
            filter(&s, "git com"),
            vec!["work/github.com", "personal/gitlab.com"]
        );
    }

    #[test]
    fn ranks_basename_prefix_first() {
        let s = store();
        assert_eq!(
            filter(&s, "git"),
            vec![
                "work/github.com",
                "personal/gitlab.com",
                "work/legacy-github-enterprise"
            ]
        );
    }

    #[test]
    fn fuzzy_fallback() {
        let s = store();
        assert_eq!(
            filter(&s, "wgh"),
            vec!["work/github.com", "work/legacy-github-enterprise"]
        );
        assert_eq!(filter(&s, "zzz"), Vec::<&str>::new());
    }

    #[test]
    fn caps_results() {
        let many: Vec<String> = (0..200).map(|i| format!("site{i:03}")).collect();
        assert_eq!(filter(&many, "site").len(), MAX_RESULTS);
        assert_eq!(filter(&many, "").len(), MAX_RESULTS);
    }

    #[test]
    fn validates_new_entry_paths() {
        assert!(is_valid_new_entry("web/example.com"));
        assert!(is_valid_new_entry("My Bank"));
        assert!(!is_valid_new_entry(""));
        assert!(!is_valid_new_entry("-rf"));
        assert!(!is_valid_new_entry("../escape"));
        assert!(!is_valid_new_entry("a/../b"));
        assert!(!is_valid_new_entry("/abs"));
        assert!(!is_valid_new_entry("trailing/"));
        assert!(!is_valid_new_entry(".hidden"));
        assert!(!is_valid_new_entry("bad\nname"));
    }

    #[test]
    fn unicode_case_folding() {
        let s: Vec<String> = vec!["Ärzte/portal".into(), "misc".into()];
        assert_eq!(filter(&s, "ärzte"), vec!["Ärzte/portal"]);
        assert_eq!(filter(&s, "ÄRZTE"), vec!["Ärzte/portal"]);
    }

    #[test]
    fn fuzzy_fallback_prefers_tighter_matches() {
        // "wgc" skips 2 characters in "w/g/c" and 10 in "work/github.com".
        let s: Vec<String> = vec!["work/github.com".into(), "w/g/c".into()];
        assert_eq!(filter(&s, "wgc"), vec!["w/g/c", "work/github.com"]);
    }

    #[test]
    fn many_hits_keep_the_best_in_order() {
        // More hits than MAX_RESULTS: the partial selection must still return
        // exactly the best MAX_RESULTS, fully ordered.
        let names: Vec<String> = (0..500).map(|i| format!("g{}/site{i:03}", i % 7)).collect();
        let got = filter(&names, "site");
        let mut expected: Vec<&str> = names.iter().map(String::as_str).collect();
        expected.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        expected.truncate(MAX_RESULTS);
        assert_eq!(got, expected);
    }

    #[test]
    fn scratch_is_reusable_across_queries() {
        let entries: Vec<Entry> = ["bank", "work/mail", "work/github.com"]
            .into_iter()
            .map(Entry::new)
            .collect();
        let mut scratch = Scratch::default();
        assert_eq!(super::filter(&entries, "work", &mut scratch), [1, 2]);
        assert_eq!(super::filter(&entries, "BANK", &mut scratch), [0]);
        assert_eq!(super::filter(&entries, "", &mut scratch), [0, 1, 2]);
        assert_eq!(super::filter(&entries, "zzz", &mut scratch), [0u32; 0]);
    }

    #[test]
    fn trigger_tolerates_leading_whitespace_and_is_case_sensitive() {
        assert_eq!(parse_query("   pass  bank"), Query::Find("bank"));
        // The keyword is lowercase only; anything else is a search term.
        assert_eq!(parse_query("pass GEN x"), Query::Find("GEN x"));
        assert_eq!(parse_query("pass Generate x"), Query::Find("Generate x"));
    }

    mod props {
        use super::super::*;
        use super::filter;
        use proptest::prelude::*;

        fn entries(max: usize) -> impl Strategy<Value = Vec<String>> {
            prop::collection::vec("[a-zA-Z0-9äÖ/._ -]{1,24}", 0..max)
        }

        proptest! {
            #[test]
            fn filter_returns_a_bounded_subset(es in entries(200), query in "\\PC{0,12}") {
                let out = filter(&es, &query);
                prop_assert!(out.len() <= MAX_RESULTS);
                for hit in &out {
                    prop_assert!(es.iter().any(|e| e == hit), "{} not in store", hit);
                }
            }

            #[test]
            fn blank_query_lists_in_store_order(es in entries(120), blank in "[ \t]{0,3}") {
                let expected: Vec<&str> =
                    es.iter().take(MAX_RESULTS).map(String::as_str).collect();
                prop_assert_eq!(filter(&es, &blank), expected);
            }

            #[test]
            fn substring_hits_contain_every_term(
                es in entries(80),
                query in "[a-z]{1,4}( [a-z]{1,4}){0,2}",
            ) {
                let terms: Vec<String> =
                    query.split_whitespace().map(str::to_lowercase).collect();
                let contains_all = |e: &str| {
                    let lower = e.to_lowercase();
                    terms.iter().all(|t| lower.contains(t.as_str()))
                };
                // Only when substring matching applies (no fuzzy fallback).
                if es.iter().any(|e| contains_all(e)) {
                    for hit in filter(&es, &query) {
                        prop_assert!(contains_all(hit), "{} lacks a term of {:?}", hit, terms);
                    }
                }
            }

            #[test]
            fn parse_query_never_panics(s in "\\PC{0,40}") {
                let _ = parse_query(&s);
            }

            #[test]
            fn dot_or_empty_components_are_never_valid(
                prefix in "[a-z]{0,5}",
                bad in prop::sample::select(vec!["..", ".", ".hidden", ""]),
                suffix in "[a-z]{0,5}",
            ) {
                let path = [prefix.as_str(), bad, suffix.as_str()]
                    .iter()
                    .filter(|p| !p.is_empty() || bad.is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join("/");
                prop_assert!(!is_valid_new_entry(&path), "{:?} accepted", path);
            }
        }
    }
}
