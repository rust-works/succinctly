//! The engine of jq-mode regex: Oniguruma at the commit jq 1.7.1 bundles, in the pure-Rust port of
//! the `oniguruma-rs` crate (#9860, ADR-0038). jq's `f_match` is ported on top of [`OnigRegex`] in
//! `eval.rs`.
//!
//! The crate compiles with UTF-8 and `ONIG_SYNTAX_PERL_NG`, as jq does; `ONIG_OPTION_CAPTURE_GROUP`
//! and the flag letters are the caller's. This module adds jq 1.8.1's parse depth limit and turns
//! names and messages into strings. It has no global state, so compiles and searches on different
//! threads need no lock.

use oniguruma_rs::options::OnigOptionType;
pub(crate) use oniguruma_rs::options::{
    ONIG_OPTION_CAPTURE_GROUP, ONIG_OPTION_EXTEND, ONIG_OPTION_FIND_LONGEST,
    ONIG_OPTION_FIND_NOT_EMPTY, ONIG_OPTION_IGNORECASE, ONIG_OPTION_MULTILINE, ONIG_OPTION_NONE,
    ONIG_OPTION_SINGLELINE,
};
/// The spans and match stack of a search, kept for the next one ([`OnigRegex::search_in`]).
pub(crate) use oniguruma_rs::Scratch;

/// The parse depth limit jq 1.8.1 sets in `main.c` (GHSA-f946-j5j2-4w5m, #7528). Oniguruma's
/// default is 4096, which a deeply nested pattern can turn into a native stack overflow.
const PARSE_DEPTH_LIMIT: u32 = 1024;

/// An Oniguruma error: its code and message. The message is bytes, since it can cut a pattern's
/// name inside a multibyte character, and jq prints those bytes as they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OnigError(oniguruma_rs::Error);

impl OnigError {
    /// The message, lossily decoded.
    pub(crate) fn text(&self) -> String {
        self.0.to_string()
    }
}

/// A pattern compiled by Oniguruma with UTF-8 and the Perl_NG syntax.
pub(crate) struct OnigRegex(oniguruma_rs::Regex);

impl OnigRegex {
    /// `onig_new` on `pattern` with `options`, UTF-8 and Perl_NG, as jq's `f_match` calls it.
    pub(crate) fn new(pattern: &str, options: OnigOptionType) -> Result<Self, OnigError> {
        oniguruma_rs::Regex::with_parse_depth_limit(pattern.as_bytes(), options, PARSE_DEPTH_LIMIT)
            .map(Self)
            .map_err(OnigError)
    }

    /// The number of capture groups, not counting the whole match.
    pub(crate) fn captures_len(&self) -> usize {
        self.0.captures_len()
    }

    /// Each group name with the group numbers it names, in Oniguruma's order.
    pub(crate) fn names(&self) -> Vec<(String, Vec<usize>)> {
        let name = |(name, groups): (&[u8], &[i32])| {
            (
                String::from_utf8_lossy(name).into_owned(),
                groups
                    .iter()
                    .filter_map(|&g| usize::try_from(g).ok())
                    .collect(),
            )
        };
        self.0.names().map(name).collect()
    }

    /// `onig_search_with_param` forward from byte `start` to the end of `subject`, with the
    /// library's default limits (jq sets none): `true` when it matched, and the spans are then
    /// `scratch`'s, which a loop of searches reuses as jq's `f_match` reuses its region.
    pub(crate) fn search_in(
        &self,
        scratch: &mut Scratch,
        subject: &[u8],
        start: usize,
    ) -> Result<bool, OnigError> {
        self.0.search_in(scratch, subject, start).map_err(OnigError)
    }

    /// Whether a search from byte `start` finds a match, with no spans: jq's test mode, which
    /// asks the library for none (its `f_match` stops at the first match).
    pub(crate) fn matches_in(
        &self,
        scratch: &mut Scratch,
        subject: &[u8],
        start: usize,
    ) -> Result<bool, OnigError> {
        self.0
            .matches_in(scratch, subject, start)
            .map_err(OnigError)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(p: &str) -> OnigRegex {
        OnigRegex::new(p, ONIG_OPTION_CAPTURE_GROUP).unwrap_or_else(|e| panic!("{p}: {}", e.text()))
    }

    fn refusal(p: &str) -> String {
        match OnigRegex::new(p, ONIG_OPTION_CAPTURE_GROUP) {
            Ok(_) => panic!("{p} compiled"),
            Err(e) => e.text(),
        }
    }

    #[test]
    fn the_engine_is_the_pin_jq_1_7_1_bundles() {
        // The pin is 18 commits before the 6.9.9 release and has not bumped the version yet.
        assert_eq!(oniguruma_rs::ONIGURUMA_VERSION, "6.9.8");
        // 6.9.10 added `ONIG_SYN_ALLOW_CHAR_TYPE_FOLLOWED_BY_MINUS_IN_CC` to Perl_NG (upstream
        // #298); jq 1.7.1 and the pin refuse a class type followed by `-`.
        assert_eq!(
            refusal("[\\d-a]"),
            "unmatched range specifier in char-class"
        );
    }

    #[test]
    fn a_search_reports_byte_spans_and_groups_that_took_no_part() {
        let re = compile("a(b)?(c)");
        assert_eq!(re.captures_len(), 2);
        assert_eq!(
            re.0.search(b"xac", 0).unwrap(),
            Some(vec![Some((1, 3)), None, Some((2, 3))])
        );
        assert_eq!(
            re.0.search(b"xabc", 0).unwrap(),
            Some(vec![Some((1, 4)), Some((2, 3)), Some((3, 4))])
        );
        assert_eq!(re.0.search(b"xabc", 2).unwrap(), None);
        assert_eq!(re.0.search(b"xabc", 9).unwrap(), None);
        let multibyte = compile("é");
        assert_eq!(
            multibyte.0.search("aé".as_bytes(), 0).unwrap(),
            Some(vec![Some((1, 3))])
        );
    }

    #[test]
    fn a_refusal_carries_oniguruma_s_words_and_the_name_it_names() {
        assert_eq!(refusal("("), "end pattern with unmatched parenthesis");
        // Each as jq 1.7.1 (`/usr/bin/jq`) words it.
        assert_eq!(refusal("*"), "target of repeat operator is not specified");
        assert_eq!(
            refusal("a{2,1}"),
            "upper is smaller than lower in repeat range"
        );
        assert_eq!(refusal("[b-a]"), "empty range in char class");
        assert_eq!(refusal("\\k<nope>"), "undefined name <nope> reference");
    }

    #[test]
    fn group_names_map_to_their_numbers() {
        let re = compile("(?<x>a)(?<y>b)(?<x>c)");
        let mut names = re.names();
        names.sort();
        assert_eq!(
            names,
            vec![("x".to_string(), vec![1, 3]), ("y".to_string(), vec![2])]
        );
    }

    #[test]
    fn the_parse_depth_limit_is_jq_1_8_1_s() {
        let nested = |depth: usize| format!("{}a{}", "(".repeat(depth), ")".repeat(depth));
        assert!(OnigRegex::new(&nested(200), ONIG_OPTION_CAPTURE_GROUP).is_ok());
        assert_eq!(refusal(&nested(2000)), "parse depth limit over");
    }

    #[test]
    fn compiles_and_searches_run_on_several_threads_at_once() {
        let threads: Vec<_> = (0..8)
            .map(|i| {
                std::thread::spawn(move || {
                    for _ in 0..200 {
                        let re = compile(&format!("(?<n>a{{{i}}})b"));
                        let subject = format!("{}b", "a".repeat(i));
                        assert_eq!(
                            re.0.search(subject.as_bytes(), 0).unwrap().map(|s| s[0]),
                            Some(Some((0, i + 1)))
                        );
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
    }

    /// No caller sets a limit, since jq sets none; this holds that one would be honoured.
    #[test]
    fn a_scratch_takes_per_search_limits() {
        let re = compile("(?:a|b)*c");
        let subject = "a".repeat(5000) + "c";
        let mut scratch = Scratch::new();
        scratch.set_match_stack_limit(1000);
        let refused = re.search_in(&mut scratch, subject.as_bytes(), 0);
        assert_eq!(refused.unwrap_err().text(), "match-stack limit over");
    }

    /// A `Scratch` keeps the match stack for the next search. A reused one must answer every search
    /// as a fresh one does: after a search that grew the stack, after one with no match, after a
    /// test-mode search with no spans, and when one `Scratch` serves patterns whose stacks are laid
    /// out for different numbers of groups.
    #[test]
    fn a_reused_scratch_answers_as_a_fresh_search_does() {
        let patterns = [
            "(a|b)*c",
            "((((((a))))))+",
            "x",
            "(?<n>\\w+)\\s+\\k<n>",
            "(?:a*)*b",
            "",
            "(?=(a))a",
        ];
        let subjects = [
            "",
            "abc",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaac",
            "hello hello",
            "bbbb",
            "zzz",
        ];
        let compiled: Vec<OnigRegex> = patterns.iter().map(|p| compile(p)).collect();
        let mut shared = Scratch::new();
        for round in 0..3 {
            for (re, p) in compiled.iter().zip(patterns) {
                let mut own = Scratch::new();
                for subject in subjects {
                    let bytes = subject.as_bytes();
                    for start in 0..=bytes.len() {
                        let fresh = re.0.search(bytes, start).unwrap();
                        for scratch in [&mut own, &mut shared] {
                            let found = re.search_in(scratch, bytes, start).unwrap();
                            let spans = found
                                .then(|| (0..scratch.len()).map(|i| scratch.span(i)).collect());
                            assert_eq!(
                                spans, fresh,
                                "{p:?} on {subject:?} from {start}, round {round}"
                            );
                            assert_eq!(
                                re.matches_in(scratch, bytes, start).unwrap(),
                                fresh.is_some()
                            );
                        }
                    }
                }
            }
        }
    }
}
