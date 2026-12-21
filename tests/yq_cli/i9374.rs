//! #9374: under a `<<` merge chain, a yq wildcard keeps keys spelled `null`, as numbers, or as
//! collections two or more merges deep (with or without a sibling boolean key). Every expected
//! output is yq v4.53.3's.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

/// `-o=json -I=0 filter` over `input` prints `expected`.
fn check(input: &str, cases: &[(&str, &str)]) {
    for &(filter, expected) in cases {
        assert_eq!(
            run_yq_stdin(filter, input, &["-o=json", "-I=0"]).unwrap(),
            (expected.to_string(), 0),
            "`{filter}` over {input:?}"
        );
    }
}

#[test]
fn a_wildcard_keeps_null_and_boolean_keys_two_merges_deep_9374() {
    check(
        "d: &d {~: 1, null: 2, True: 3}\nf: &f {<<: *d, b: 1}\nm: {<<: *f, c: 5}\n",
        &[
            ("[.m.*]", "[1,2,3,1,5]\n"),
            ("[.m.[]]", "[1,2,3,1,5]\n"),
            ("[.m.* | key]", "[null,null,true,\"b\",\"c\"]\n"),
            (
                "[.m.* | path]",
                "[[\"d\",\"~\"],[\"d\",\"null\"],[\"d\",\"True\"],[\"f\",\"b\"],[\"m\",\"c\"]]\n",
            ),
            ("[.m[\"~*\"]]", "[1]\n"),
            ("[.m[\"n*\"]]", "[2]\n"),
            ("[.m[\"T*\"]]", "[3]\n"),
            ("[.m[\"t*\"]]", "[null]\n"),
        ],
    );
}

#[test]
fn a_wildcard_keeps_numeric_and_null_keys_two_merges_deep_9374() {
    let keys = [
        "null", "~", "Null", "NULL", "1", "0x10", "0o7", "-0", "007", "+1", "1_000", "1.50", "1e3",
        ".inf", "-.inf", ".NaN", "true", "false", "FALSE", "plain",
    ];
    for key in keys {
        for sibling in ["True: 2", "a: 2"] {
            let input = format!(
                "d: &d {{{key}: 1, {sibling}}}\nf: &f {{<<: *d, b: 3}}\nm: {{<<: *f, c: 4}}\n"
            );
            check(&input, &[("[.m.*]", "[1,2,3,4]\n")]);
        }
    }
}

#[test]
fn a_wildcard_glob_matches_typed_key_spellings_two_merges_deep_9374() {
    let input = concat!(
        "d: &d {0x10: 1, 0o7: 2, -0: 3, 1.50: 4, 1e3: 5, .inf: 6, .NaN: 7, ~: 8, null: 9, Null: 10, True: 11, true: 12}\n",
        "f: &f {<<: *d, b: 13}\n",
        "m: {<<: *f, c: 14}\n",
    );
    check(
        input,
        &[
            ("[.m.*]", "[1,2,3,4,5,6,7,8,9,10,11,12,13,14]\n"),
            ("[.m[\"0x*\"]]", "[1]\n"),
            ("[.m[\"16*\"]]", "[null]\n"),
            ("[.m[\"0o*\"]]", "[2]\n"),
            ("[.m[\"7*\"]]", "[null]\n"),
            ("[.m[\"-*\"]]", "[3]\n"),
            ("[.m[\"0*\"]]", "[1,2]\n"),
            ("[.m[\"1.5*\"]]", "[4]\n"),
            ("[.m[\"*0\"]]", "[1,3,4]\n"),
            ("[.m[\"1e*\"]]", "[5]\n"),
            ("[.m[\"1000*\"]]", "[null]\n"),
            ("[.m[\".i*\"]]", "[6]\n"),
            ("[.m[\".N*\"]]", "[7]\n"),
            ("[.m[\"~*\"]]", "[8]\n"),
            ("[.m[\"n*\"]]", "[9]\n"),
            ("[.m[\"N*\"]]", "[10]\n"),
            ("[.m[\"T*\"]]", "[11]\n"),
            ("[.m[\"t*\"]]", "[12]\n"),
            ("[.m[\"z*\"]]", "[null]\n"),
        ],
    );
}

#[test]
fn a_wildcard_keeps_typed_keys_three_merges_deep_and_through_merge_lists_9374() {
    check(
        "e: &e {~: 1, null: 2, 0x10: 3, -0: 4, 1.50: 5, True: 6}\nd: &d {<<: *e, FALSE: 7}\nf: &f {<<: *d, b: 8}\nm: {<<: *f, c: 9}\n",
        &[
            ("[.m.*]", "[1,2,3,4,5,6,7,8,9]\n"),
            (
                "[.m.* | key]",
                "[null,null,16,-0.0,1.50,true,false,\"b\",\"c\"]\n",
            ),
            ("[.m[\"n*\"]]", "[2]\n"),
            ("[.m[\"0x*\"]]", "[3]\n"),
            ("[.m[\"T*\"]]", "[6]\n"),
            ("[.m[\"F*\"]]", "[7]\n"),
        ],
    );
    check(
        "d: &d {null: 1, 0x10: 2, True: 3}\ne: &e {1.50: 4, FALSE: 5}\nf: &f {<<: [*d, *e], b: 6}\nm: {<<: *f, c: 7}\n",
        &[
            ("[.m.*]", "[1,2,3,4,5,6,7]\n"),
            ("[.m[\"n*\"]]", "[1]\n"),
            ("[.m[\"0x*\"]]", "[2]\n"),
            ("[.m[\"1.5*\"]]", "[4]\n"),
            ("[.m[\"T*\"]]", "[3]\n"),
            ("[.m[\"F*\"]]", "[5]\n"),
        ],
    );
}

#[test]
fn a_wildcard_respects_shadowing_and_distinct_spellings_two_merges_deep_9374() {
    check(
        "d: &d {null: 1, 0x10: 2, True: 3}\nf: &f {<<: *d, null: 10}\nm: {<<: *f, 0x10: 20, True: 30}\n",
        &[
            ("[.m.*]", "[10,20,30]\n"),
            ("[.m.* | key]", "[null,16,true]\n"),
            ("[.m[\"n*\"]]", "[10]\n"),
            ("[.m[\"0x*\"]]", "[20]\n"),
            ("[.m[\"T*\"]]", "[30]\n"),
        ],
    );
    check(
        "d: &d {~: 1, null: 2, 16: 3, 0x10: 4, true: 5, True: 6}\nf: &f {<<: *d}\nm: {<<: *f}\n",
        &[
            ("[.m.*]", "[1,2,3,4,5,6]\n"),
            ("[.m[\"0x*\"]]", "[4]\n"),
            ("[.m[\"16*\"]]", "[3]\n"),
            ("[.m[\"t*\"]]", "[5]\n"),
            ("[.m[\"T*\"]]", "[6]\n"),
        ],
    );
}

#[test]
fn a_wildcard_handles_collection_keys_aliases_tags_and_computed_patterns_two_merges_deep_9374() {
    check(
        "d: &d {? [1]: 1, a: 2, True: 3}\nf: &f {<<: *d, b: 4}\nm: {<<: *f, c: 5}\n",
        &[("[.m.*]", "[1,2,3,4,5]\n")],
    );
    check("m: {? !t [1]: a, b: 2}\n", &[("[.m.*]", "[\"a\",2]\n")]);
    check("m: {? !t {x: 1}: a, b: 2}\n", &[("[.m.*]", "[\"a\",2]\n")]);
    check(
        "m: {!!map foo: a, b: 2}\n",
        &[("[.m.*]", "[\"a\",2]\n"), ("[.m[\"f*\"]]", "[\"a\"]\n")],
    );
    check(
        "m: {!!seq foo: a, b: 2}\n",
        &[("[.m.*]", "[\"a\",2]\n"), ("[.m[\"f*\"]]", "[\"a\"]\n")],
    );
    check(
        "d: &d {? !t [1]: a, True: 1}\nf: &f {<<: *d}\nm: {<<: *f, b: 2}\n",
        &[("[.m.*]", "[\"a\",1,2]\n")],
    );
    check(
        "d: &d {!!map foo: a, True: 1}\nf: &f {<<: *d}\nm: {<<: *f, b: 2}\n",
        &[("[.m.*]", "[\"a\",1,2]\n"), ("[.m[\"f*\"]]", "[\"a\"]\n")],
    );
    check(
        "d: &d {~: 1, null: 2, 0x10: 3, True: 4}\nf: &f {<<: *d, b: 5}\nm: &m {<<: *f, c: 6}\na: *m\n",
        &[
            ("[.a.*]", "[1,2,3,4,5,6]\n"),
            ("[.a[\"n*\"]]", "[2]\n"),
            ("[.a[\"0x*\"]]", "[3]\n"),
            ("[.a[\"T*\"]]", "[4]\n"),
        ],
    );
    check(
        "d: &d {null: 1, 0x10: 2, True: 3}\nf: &f {<<: *d}\nm: !tag {<<: *f, c: 4}\n",
        &[("[.m.*]", "[1,2,3,4]\n")],
    );
    check(
        "m: {\"<<\": {a: 1}, null: 2, 1: 3, True: 4}\n",
        &[("[.m.*]", "[{\"a\":1},2,3,4]\n")],
    );
    check(
        "d: &d {~: 1, null: 2, 0x10: 3, True: 4}\nf: &f {<<: *d, b: 5}\nm: {<<: *f, c: 6}\np: \"*\"\n",
        &[
            ("[.m[.p]]", "[1,2,3,4,5,6]\n"),
            ("[.m[\"0x\" + \"*\"]]", "[3]\n"),
            ("[.m[\"n\" + \"*\"]]", "[2]\n"),
        ],
    );
}

#[test]
fn a_wildcard_keeps_non_mapping_behaviour_without_has_filter_9374() {
    let input = "s: &s [a, b]\nas: *s\nn: null\n";
    for filter in [".s.*", ".as.*"] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"]).unwrap();
        assert_eq!((stdout.as_str(), code), ("", 1), "`{filter}`");
        assert!(
            stderr.contains("Cannot index array with string \"*\""),
            "`{filter}` stderr: {stderr:?}"
        );
    }
    check(
        input,
        &[
            (".n.*", "null\n"),
            (
                ".n.* = 1",
                "{\"s\":[\"a\",\"b\"],\"as\":[\"a\",\"b\"],\"n\":{\"*\":1}}\n",
            ),
            (
                "del(.n.a*)",
                "{\"s\":[\"a\",\"b\"],\"as\":[\"a\",\"b\"],\"n\":null}\n",
            ),
            (
                "del(.n[\"a*\"])",
                "{\"s\":[\"a\",\"b\"],\"as\":[\"a\",\"b\"],\"n\":{}}\n",
            ),
        ],
    );
}
