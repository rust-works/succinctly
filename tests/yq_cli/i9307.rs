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
