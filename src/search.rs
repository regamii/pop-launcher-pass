//! Query parsing and entry matching.
//!
//! [`filter`] runs on every keystroke, so it works on the cached index's
//! lowercase arena and writes into caller-owned [`Scratch`] buffers: once those
//! have grown to fit, a search allocates nothing.

use memchr::memmem;

use crate::store::StoreIndex;

/// Maximum number of results returned for a search.
pub const MAX_RESULTS: usize = 50;

/// How a query reached the plugin (plugin.ron routes both forms to it).
/// Completion writes the query back with the same one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Trigger {
    /// `pass <terms>`, the form shown in the launcher's help.
    #[default]
    Word,
    /// `p:<terms>`, the short form (like the terminal plugin's `t:`).
    Short,
}

impl Trigger {
    /// What goes before the terms in a query using this trigger.
    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Word => "pass ",
            Self::Short => "p:",
        }
    }
}

/// Split a raw launcher query into its trigger and its search terms: `pass`
/// as a word of its own, or `p:` (lowercase, with or without a space after
/// it). Surrounding whitespace is dropped. A query with neither is all terms.
#[must_use]
pub fn parse_query(input: &str) -> (Trigger, &str) {
    let trimmed = input.trim();
    if let Some(rest) = trimmed.strip_prefix("pass")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return (Trigger::Word, rest.trim_start());
    }
    match trimmed.strip_prefix("p:") {
        Some(rest) => (Trigger::Short, rest.trim_start()),
        None => (Trigger::Word, trimmed),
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

/// A matching entry, packed so that integer order is rank order: sorting
/// hits ascending puts the best first, with no name comparisons.
///
/// From the most significant bits down:
/// - 16 bits of cost: lower is better (see [`substring_cost`] and
///   [`fuzzy_cost`]);
/// - 16 bits of display-name length: shorter first;
/// - 32 bits of index: the index is sorted by name, so for names of equal
///   length this is alphabetical order.
///
/// Comparing the names themselves made ranking the bulk of a query that
/// matches thousands of entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Hit(u64);

impl Hit {
    fn new(cost: u16, name_len: usize, index: u32) -> Self {
        // Longer than any name a filesystem allows; ties then fall back to
        // alphabetical order.
        let name_len = u16::try_from(name_len).unwrap_or(u16::MAX);
        Self(u64::from(cost) << 48 | u64::from(name_len) << 32 | u64::from(index))
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the low 32 bits are the index"
    )]
    const fn index(self) -> u32 {
        self.0 as u32
    }
}

/// Filter and rank the entries of `index` for `query`; returns their indices,
/// best first, at most [`MAX_RESULTS`].
///
/// Every whitespace-separated term must appear (case-insensitively) somewhere
/// in the entry. If that yields nothing, fall back to a fuzzy subsequence
/// match of the whole query, so `wgh` still finds `work/github.com`. An empty
/// query lists the first entries in store order.
pub fn filter<'s>(index: &StoreIndex, query: &str, scratch: &'s mut Scratch) -> &'s [u32] {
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
        // At most MAX_RESULTS: always fits in u32.
        let first = u32::try_from(index.count().min(MAX_RESULTS)).unwrap_or(0);
        results.extend(0..first);
        return results;
    }
    rank_matches(index, lowered, hits, results);
    results
}

/// The part of [`filter`] for a query with terms. Not inlined: its
/// searchers' stack space would otherwise be set up for blank queries too.
#[inline(never)]
fn rank_matches(index: &StoreIndex, lowered: &str, hits: &mut Vec<Hit>, results: &mut Vec<u32>) {
    collect_substring_hits(index, lowered, hits);
    if hits.is_empty() {
        collect_hits(index, hits, |entry, _| {
            fuzzy_score(entry, lowered).map(fuzzy_cost)
        });
    }

    if hits.len() > MAX_RESULTS {
        // Only the best MAX_RESULTS need sorting.
        hits.select_nth_unstable(MAX_RESULTS - 1);
        hits.truncate(MAX_RESULTS);
    }
    hits.sort_unstable();
    results.extend(hits.iter().map(|hit| hit.index()));
}

/// Substring hits, found with one SIMD scan of the whole lowercase arena
/// instead of a search per entry.
///
/// The longest term (usually the rarest) drives the scan with
/// `memchr::memmem`. Each match is mapped to its entry by a galloping search
/// from the previous one (see [`StoreIndex::entry_at`]), that entry is
/// scored with [`Terms::score`] (which checks the other terms), and the
/// scan jumps past it, so an entry is scored at most once. Hits come
/// out in index order, exactly as a scan of every entry would produce them.
fn collect_substring_hits(index: &StoreIndex, query: &str, hits: &mut Vec<Hit>) {
    let Some(driver) = query.split_whitespace().max_by_key(|term| term.len()) else {
        return;
    };
    // Names never contain NUL (it separates them in the arena), so a term
    // that does can't match, and mustn't match across two names.
    if driver.contains('\0') {
        return;
    }
    let arena = index.arena().as_bytes();
    let finder = memmem::Finder::new(driver.as_bytes());
    let terms = Terms::new(query);
    let (mut from, mut entry) = (0, 0);
    while let Some(found) = finder.find(&arena[from..]) {
        entry = index.entry_at(from + found, entry);
        let (lower, base) = index.lower(entry);
        if let Some(score) = terms.score(lower, base)
            && let Ok(at) = u32::try_from(entry)
        {
            hits.push(Hit::new(substring_cost(score), index.name_len(at), at));
        }
        // Past this entry and its NUL separator.
        from = index.entry_end(entry) + 1;
    }
}

/// Hits for every entry that `cost` accepts, in index order.
fn collect_hits(
    index: &StoreIndex,
    hits: &mut Vec<Hit>,
    cost: impl Fn(&str, usize) -> Option<u16>,
) {
    for i in 0..index.count() {
        let Ok(entry) = u32::try_from(i) else { break };
        let (lower, base) = index.lower(i);
        if let Some(cost) = cost(lower, base) {
            hits.push(Hit::new(cost, index.name_len(entry), entry));
        }
    }
}

/// A [`Terms::score`] as a [`Hit`] cost: higher scores cost less.
/// Scores above `u16::MAX` (a query of more than 20,000 terms) rank as equal.
fn substring_cost(score: u32) -> u16 {
    u16::MAX - u16::try_from(score).unwrap_or(u16::MAX)
}

/// A [`fuzzy_score`] as a [`Hit`] cost: the number of skipped characters,
/// which a name of at most `u16::MAX` bytes keeps below `u16::MAX`.
fn fuzzy_cost(score: u32) -> u16 {
    u16::try_from(u32::MAX - score).unwrap_or(u16::MAX)
}

/// Terms with a prebuilt searcher each; more are rare and use `str`'s.
const FAST_TERMS: usize = 8;

/// The terms of a query, each with a SIMD substring searcher built once per
/// query and kept on the stack. Building `str`'s searcher afresh for every
/// entry and term was the largest cost of a query matching many entries.
struct Terms<'q> {
    query: &'q str,
    finders: [Option<memmem::Finder<'q>>; FAST_TERMS],
}

impl<'q> Terms<'q> {
    fn new(query: &'q str) -> Self {
        let mut finders = [const { None }; FAST_TERMS];
        for (slot, term) in finders.iter_mut().zip(query.split_whitespace()) {
            *slot = Some(memmem::Finder::new(term));
        }
        Self { query, finders }
    }

    /// Higher is better. `None` if any term is missing from `entry`, whose
    /// basename starts at byte `base`. Per term: 3 if the basename starts
    /// with it, 2 if a path component does, 1 if it occurs elsewhere.
    fn score(&self, entry: &str, base: usize) -> Option<u32> {
        let bytes = entry.as_bytes();
        let basename = &bytes[base..];
        let starts_component = |at: usize| at == 0 || bytes[at - 1] == b'/';
        let mut score = 0;
        for (i, term) in self.query.split_whitespace().enumerate() {
            // One pass per term at most: a basename prefix needs no search,
            // and otherwise the matches tell both whether the term occurs
            // and whether one starts a path component.
            score += if basename.starts_with(term.as_bytes()) {
                3
            } else if let Some(Some(finder)) = self.finders.get(i) {
                occurrence_score(finder.find_iter(bytes), starts_component)?
            } else {
                let matches = entry.match_indices(term).map(|(at, _)| at);
                occurrence_score(matches, starts_component)?
            };
        }
        Some(score)
    }
}

/// 2 if any of the (non-overlapping, in order) match positions starts a
/// path component, else 1; `None` if there are none.
fn occurrence_score(
    mut positions: impl Iterator<Item = usize>,
    starts_component: impl Fn(usize) -> bool,
) -> Option<u32> {
    let first = positions.next()?;
    Some(
        if starts_component(first) || positions.any(starts_component) {
            2
        } else {
            1
        },
    )
}

/// [`Terms::score`] for a one-off query.
#[cfg(test)]
fn substring_score(entry: &str, base: usize, query: &str) -> Option<u32> {
    Terms::new(query).score(entry, base)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The pre-index API, for readable tests: names in, matching names out.
    /// Shadows the glob-imported [`super::filter`].
    fn filter<'a>(names: &'a [String], query: &str) -> Vec<&'a str> {
        let index = StoreIndex::from_names(names);
        let mut scratch = Scratch::default();
        super::filter(&index, query, &mut scratch)
            .iter()
            .map(|&i| {
                let found = index.name(i);
                names.iter().find(|n| *n == found).unwrap().as_str()
            })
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
        assert_eq!(parse_query("pass github"), (Trigger::Word, "github"));
        assert_eq!(
            parse_query("pass   work  git "),
            (Trigger::Word, "work  git")
        );
        assert_eq!(parse_query("pass "), (Trigger::Word, ""));
        assert_eq!(parse_query("pass"), (Trigger::Word, ""));
        // A query that merely starts with "pass" is not the trigger.
        assert_eq!(parse_query("passport"), (Trigger::Word, "passport"));
        // There are no subcommands: "gen" is a search term like any other.
        assert_eq!(
            parse_query("pass gen web/new"),
            (Trigger::Word, "gen web/new")
        );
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
        // Tightness ranks before length: "abd" skips 1 character in the
        // longer name and 8 in the shorter one.
        let s: Vec<String> = vec!["axxxxbxxxxd".into(), "ab-d-a-longer-name".into()];
        assert_eq!(filter(&s, "abd"), vec!["ab-d-a-longer-name", "axxxxbxxxxd"]);
    }

    #[test]
    fn one_hit_more_than_shown_drops_the_worst() {
        // The boundary of the partial selection: MAX_RESULTS + 1 hits, the
        // longest name ranks last and is the one left out.
        let mut names: Vec<String> = (0..MAX_RESULTS).map(|i| format!("site{i:02}")).collect();
        names.push("site-with-the-longest-name".into());
        let got = filter(&names, "site");
        assert_eq!(got.len(), MAX_RESULTS);
        assert!(!got.contains(&"site-with-the-longest-name"), "{got:?}");
        assert_eq!(got[0], "site00");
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
        // Sorted: 0 bank, 1 work/github.com, 2 work/mail.
        let index = StoreIndex::from_names(["bank", "work/mail", "work/github.com"]);
        let mut scratch = Scratch::default();
        assert_eq!(super::filter(&index, "work", &mut scratch), [2, 1]);
        assert_eq!(super::filter(&index, "BANK", &mut scratch), [0]);
        assert_eq!(super::filter(&index, "", &mut scratch), [0, 1, 2]);
        assert_eq!(super::filter(&index, "zzz", &mut scratch), [0u32; 0]);
    }

    #[test]
    fn trigger_tolerates_leading_whitespace_and_is_case_sensitive() {
        assert_eq!(parse_query("   pass  bank"), (Trigger::Word, "bank"));
        // The trigger is lowercase only; anything else is a search term.
        assert_eq!(parse_query("Pass bank"), (Trigger::Word, "Pass bank"));
    }

    #[test]
    fn short_trigger() {
        for (query, terms) in [
            ("p:github", "github"),
            ("p: work git ", "work git"),
            ("  p:bank", "bank"),
            ("p:", ""),
            ("p:pass x", "pass x"),
        ] {
            assert_eq!(parse_query(query), (Trigger::Short, terms), "{query:?}");
        }
        // Lowercase only, and the colon must follow directly.
        assert_eq!(parse_query("P:bank"), (Trigger::Word, "P:bank"));
        assert_eq!(parse_query("p :bank"), (Trigger::Word, "p :bank"));
        assert_eq!(parse_query("pgadmin"), (Trigger::Word, "pgadmin"));
        // Completion writes the query back with the trigger it came with.
        assert_eq!(Trigger::Short.prefix(), "p:");
        assert_eq!(Trigger::Word.prefix(), "pass ");
    }

    #[test]
    fn arena_scan_edge_cases() {
        let index = StoreIndex::from_names(["git/git", "gitlab", "x"]);
        let mut hits = Vec::new();
        // Several matches inside one entry: scored once.
        collect_substring_hits(&index, "git", &mut hits);
        assert_eq!(hits.iter().map(|h| h.index()).collect::<Vec<_>>(), [0, 1]);
        // NUL separates names in the arena; it must not match across them.
        hits.clear();
        collect_substring_hits(&index, "t\0g", &mut hits);
        assert_eq!(hits, []);
        // No terms at all (`filter` answers that case before getting here).
        collect_substring_hits(&index, " ", &mut hits);
        assert_eq!(hits, []);
    }

    #[test]
    fn hits_pack_into_one_word() {
        assert_eq!(std::mem::size_of::<Hit>(), 8);
        // Cost dominates length, length dominates index.
        assert!(Hit::new(0, 9, 9) < Hit::new(1, 0, 0));
        assert!(Hit::new(1, 0, 9) < Hit::new(1, 1, 0));
        assert_eq!(Hit::new(7, 3, u32::MAX).index(), u32::MAX);
        // Out-of-range parts saturate instead of spilling into others.
        assert_eq!(Hit::new(0, usize::MAX, 5), Hit::new(0, 0xFFFF, 5));
        assert_eq!(substring_cost(u32::MAX), 0);
        assert_eq!(substring_cost(3), u16::MAX - 3);
        assert_eq!(fuzzy_cost(u32::MAX - 2), 2);
        assert_eq!(fuzzy_cost(0), u16::MAX);
    }

    #[test]
    fn terms_past_the_prebuilt_searchers_score_the_same() {
        // More terms than FAST_TERMS: the rest use `str`'s searcher, and must
        // score exactly as they would with a prebuilt one.
        let (entry, base) = ("abc/def/ghij.k", 8);
        let terms = [
            "c", "a", "def", "e", "g", "h", "i", "j", "f", "gh", "/", "k",
        ];
        assert!(terms.len() > FAST_TERMS);
        let one_by_one: u32 = terms
            .iter()
            .map(|term| substring_score(entry, base, term).unwrap())
            .sum();
        assert_eq!(
            substring_score(entry, base, &terms.join(" ")),
            Some(one_by_one)
        );
        // And a term past them that is missing still rejects the entry.
        let missing = format!("{} zz", terms.join(" "));
        assert_eq!(substring_score(entry, base, &missing), None);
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
            fn blank_query_lists_in_index_order(es in entries(120), blank in "[ \t]{0,3}") {
                // The index keeps entries sorted, as the store walk does.
                let mut sorted: Vec<&str> = es.iter().map(String::as_str).collect();
                sorted.sort_unstable();
                let expected: Vec<&str> = sorted.into_iter().take(MAX_RESULTS).collect();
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


            /// The arena scan must find exactly what scoring every entry
            /// finds, in the same order, for any store and query.
            #[test]
            fn arena_scan_matches_the_per_entry_scan(
                es in entries(150),
                query in "[a-zäö./ -]{0,6}( [a-zäö.]{1,3}){0,2}",
            ) {
                let index = StoreIndex::from_names(&es);
                let lowered: String = query.chars().flat_map(char::to_lowercase).collect();
                // `filter` answers blank queries itself; hit collection always
                // gets at least one term.
                prop_assume!(lowered.split_whitespace().next().is_some());
                let mut fast = Vec::new();
                super::super::collect_substring_hits(&index, &lowered, &mut fast);
                let mut reference = Vec::new();
                super::super::collect_hits(&index, &mut reference, |entry, base| {
                    super::super::substring_score(entry, base, &lowered).map(super::super::substring_cost)
                });
                prop_assert_eq!(fast, reference);
            }


            /// The single-pass scorer must agree with the straightforward
            /// one it replaced (kept here as the reference).
            #[test]
            fn scoring_matches_the_reference(
                name in "[a-z./]{0,24}",
                query in "[a-z./]{1,4}( [a-z./]{1,2}){0,9}",
            ) {
                fn reference(entry: &str, base: usize, query: &str) -> Option<u32> {
                    let basename = &entry[base..];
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
                            2
                        } else {
                            1
                        };
                    }
                    Some(score)
                }
                let base = name.rfind('/').map_or(0, |slash| slash + 1);
                prop_assert_eq!(
                    super::super::substring_score(&name, base, &query),
                    reference(&name, base, &query)
                );
            }


            /// Ranking by packed integer keys must give exactly the order
            /// of the name-comparing ranking it replaced (kept here as the
            /// reference): score, then name length, then name.
            #[test]
            fn packed_ranking_matches_the_reference(
                es in entries(200),
                query in "[a-zäö./ ]{1,8}",
            ) {
                let index = StoreIndex::from_names(&es);
                let lowered: String = query.chars().flat_map(char::to_lowercase).collect();
                prop_assume!(lowered.split_whitespace().next().is_some());
                let score_all = |score: &dyn Fn(&str, usize) -> Option<u32>| {
                    (0..index.count())
                        .filter_map(|i| {
                            let (lower, base) = index.lower(i);
                            let at = u32::try_from(i).unwrap();
                            score(lower, base).map(|s| (s, index.name(at)))
                        })
                        .collect::<Vec<_>>()
                };
                let mut hits = score_all(&|e, b| super::super::substring_score(e, b, &lowered));
                if hits.is_empty() {
                    hits = score_all(&|e, _| super::super::fuzzy_score(e, &lowered));
                }
                hits.sort_by(|(sa, na), (sb, nb)| {
                    sb.cmp(sa).then(na.len().cmp(&nb.len())).then(na.cmp(nb))
                });
                let reference: Vec<&str> =
                    hits.iter().take(MAX_RESULTS).map(|(_, name)| *name).collect();
                prop_assert_eq!(filter(&es, &query), reference);
            }

            #[test]
            fn parse_query_never_panics(s in "\\PC{0,40}") {
                let _ = parse_query(&s);
            }
        }
    }
}
