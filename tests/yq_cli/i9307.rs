//! #9307: a yq wildcard matches a key by its text, so a key that reads as null or a boolean is a
//! member like any other. Every expected output is yq v4.53.3's.

use crate::run_yq_stdin;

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
fn a_wildcard_matches_a_null_or_boolean_key_by_its_spelling_9307() {
    check(
        "n: {~: z, Null: z2, True: n, FALSE: f, s: str}\n",
        &[
            (".n.*", "\"z\"\n\"z2\"\n\"n\"\n\"f\"\n\"str\"\n"),
            (".n[\"~*\"]", "\"z\"\n"),
            (".n[\"N*\"]", "\"z2\"\n"),
            (".n[\"T*\"]", "\"n\"\n"),
            (".n[\"F*\"]", "\"f\"\n"),
            (".n[\"t*\"]", "null\n"),
            ("[.n.*] | length", "5\n"),
            (
                ".n.* | path",
                "[\"n\",\"~\"]\n[\"n\",\"Null\"]\n[\"n\",\"True\"]\n[\"n\",\"FALSE\"]\n[\"n\",\"s\"]\n",
            ),
        ],
    );
}

#[test]
fn a_wildcard_writes_and_deletes_a_null_or_boolean_key_9307() {
    check(
        "n: {~: z, True: n, s: str}\n",
        &[
            (".n.* = 1", "{\"n\":{\"~\":1,\"True\":1,\"s\":1}}\n"),
            (
                ".n[\"T*\"] |= . + \"!\"",
                "{\"n\":{\"~\":\"z\",\"True\":\"n!\",\"s\":\"str\"}}\n",
            ),
            ("del(.n[\"T*\"])", "{\"n\":{\"~\":\"z\",\"s\":\"str\"}}\n"),
            ("del(.n.*)", "{\"n\":{}}\n"),
        ],
    );
}

#[test]
fn a_wildcard_matches_a_boolean_key_under_a_merge_map_9307() {
    check(
        "d: &d {~: dz, True: dt, a: 1}\nn:\n  <<: *d\n  b: 2\n  FALSE: f\n",
        &[
            (".n.*", "\"dz\"\n\"dt\"\n1\n2\n\"f\"\n"),
            (".n[\"T*\"]", "\"dt\"\n"),
            (".n[\"F*\"]", "\"f\"\n"),
        ],
    );
}

#[test]
fn a_wildcard_answers_each_member_once_among_spellings_of_one_boolean_9307() {
    check(
        "m: {<<: &d {true: 1}, True: 5, TRUE: 6, false: 7}\n",
        &[("[.m.*]", "[1,5,6,7]\n"), ("[.m[\"T*\"]]", "[5,6]\n")],
    );
    check(
        "m:\n  True: 5\n  <<: {z: 1, TRUE: 2}\n  true: 3\n",
        &[("[.m.*]", "[5,1,2,3]\n")],
    );
}

#[test]
fn a_wildcard_matches_a_null_or_boolean_key_two_merges_deep_9307() {
    check(
        "e: &e {~: n, True: t}\nf: &f {<<: *e, FALSE: f}\nm: {<<: *f, b: 2}\n",
        &[
            ("[.m.*]", "[\"n\",\"t\",\"f\",2]\n"),
            ("[.m[\"T*\"]]", "[\"t\"]\n"),
            ("[.m[\"F*\"]]", "[\"f\"]\n"),
        ],
    );
}

#[test]
fn a_wildcard_keeps_an_integer_key_beside_a_boolean_one_under_a_merge_map_9307() {
    check(
        "d: &d {a: 1, 0x10: 2, -0: 4, 007: 5, +1: 6, 1_000: 7}\nm:\n  <<: *d\n  true: 3\n  0o7: 8\n",
        &[
            ("[.m.*]", "[1,2,4,5,6,7,3,8]\n"),
            ("[.m.* | key]", "[\"a\",16,-0.0,7,1,1000,true,7]\n"),
        ],
    );
}
