//! #9283: yq matches a computed key holding `*` or `?` against the keys of what it indexes, as
//! it does a written `.["a*"]`. Every expected output is yq v4.53.3's.

use crate::run_yq_stdin;

const DOC: &str = "m: {a: 1, ab: 2, b: 3, \"a*\": 7}\np: a*\n";

/// `-o=json -I=0 filter` over `input` prints `expected`.
fn check_over(input: &str, cases: &[(&str, &str)]) {
    for &(filter, expected) in cases {
        assert_eq!(
            run_yq_stdin(filter, input, &["-o=json", "-I=0"]).unwrap(),
            (expected.to_string(), 0),
            "`{filter}` over {input:?}"
        );
    }
}

#[test]
fn a_computed_pattern_reads_every_member_it_matches_9283() {
    check_over(
        DOC,
        &[
            (".m[.p]", "1\n2\n7\n"),
            (".p as $p | .m[$p]", "1\n2\n7\n"),
            (".m[\"a\" + \"*\"]", "1\n2\n7\n"),
            (".m[.p, \"b\"]", "1\n2\n7\n3\n"),
            (".m[.p]?", "1\n2\n7\n"),
            ("[.m[.p]] | length", "3\n"),
            (".m[.p] | select(. == 2)", "2\n"),
        ],
    );
}

#[test]
fn key_and_path_see_the_matched_members_9283() {
    check_over(
        DOC,
        &[
            (".m[.p] | key", "\"a\"\n\"ab\"\n\"a*\"\n"),
            (".m[.p] | . | key", "\"a\"\n\"ab\"\n\"a*\"\n"),
            ("[.m[.p] | key]", "[\"a\",\"ab\",\"a*\"]\n"),
            (
                ".m[.p] | path",
                "[\"m\",\"a\"]\n[\"m\",\"ab\"]\n[\"m\",\"a*\"]\n",
            ),
        ],
    );
}

#[test]
fn a_computed_pattern_writes_and_deletes_every_member_it_matches_9283() {
    let all = |m: &str| format!("{{\"m\":{m},\"p\":\"a*\"}}\n");
    check_over(
        DOC,
        &[
            (".m[.p] = 9", &all("{\"a\":9,\"ab\":9,\"b\":3,\"a*\":9}")),
            (
                ".m[.p] |= . + 1",
                &all("{\"a\":2,\"ab\":3,\"b\":3,\"a*\":8}"),
            ),
            (".m[.p] += 1", &all("{\"a\":2,\"ab\":3,\"b\":3,\"a*\":8}")),
            (
                "with(.m[.p]; . = 0)",
                &all("{\"a\":0,\"ab\":0,\"b\":3,\"a*\":0}"),
            ),
            (
                ".p as $p | .m[$p] = 9",
                &all("{\"a\":9,\"ab\":9,\"b\":3,\"a*\":9}"),
            ),
            ("del(.m[.p])", &all("{\"b\":3}")),
            (".p as $p | del(.m[$p])", &all("{\"b\":3}")),
            ("del(.m[.p, \"b\"])", &all("{}")),
        ],
    );
}

#[test]
fn a_computed_pattern_that_matches_nothing_is_the_key_as_written_9283() {
    check_over(
        "m: {b: 3}\np: a*\nn: null\n",
        &[
            (".m[.p]", "null\n"),
            (".n[.p]", "null\n"),
            (
                ".n[.p] = 1",
                "{\"m\":{\"b\":3},\"p\":\"a*\",\"n\":{\"a*\":1}}\n",
            ),
            (
                ".m[.p] = 1",
                "{\"m\":{\"b\":3,\"a*\":1},\"p\":\"a*\",\"n\":null}\n",
            ),
        ],
    );
}

#[test]
fn a_computed_pattern_is_matched_in_each_target_9283() {
    check_over(
        "items:\n  - {aa: 1, b: 2}\n  - {ac: 3}\np: a*\n",
        &[
            (".items[][.p]", "1\n3\n"),
            (".p as $k | .items[] | .[$k]", "1\n3\n"),
            (
                "del(.items[][.p])",
                "{\"items\":[{\"b\":2},{}],\"p\":\"a*\"}\n",
            ),
        ],
    );
}

#[test]
fn a_matched_name_is_not_matched_again_9283() {
    // A target the position walk declines, so `key` and `path` take the identity route.
    let input = "m: {a: 1, ab: 2, b: 3, \"a*\": 7}\nn: ~\n";
    check_over(
        input,
        &[
            ("(.m // .n)[\"a*\"] | key", "\"a\"\n\"ab\"\n\"a*\"\n"),
            (
                "(.m // .n).a* | path",
                "[\"m\",\"a\"]\n[\"m\",\"ab\"]\n[\"m\",\"a*\"]\n",
            ),
        ],
    );
}

#[test]
fn key_sees_the_matched_members_under_eval_all_9283() {
    for filter in [
        ".p as $p | .m[$p] | key",
        ".p as $p | .m | .[$p] | key",
        ".m[.p] | key",
    ] {
        assert_eq!(
            run_yq_stdin(filter, DOC, &["ea", "-o=json", "-I=0"]).unwrap(),
            ("\"a\"\n\"ab\"\n\"a*\"\n".to_string(), 0),
            "`ea {filter}`"
        );
    }
}
