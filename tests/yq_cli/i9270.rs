//! #9270: a pattern in a bracket's list of keys matches keys, as it does alone. Every expected
//! output is yq v4.53.3's.

use crate::run_yq_stdin;

const MAP: &str = "m: {a: 1, ab: 3, b: 5}\n";

fn yq(filter: &str, input: &str) -> (String, i32) {
    run_yq_stdin(filter, input, &[]).unwrap()
}

fn check(cases: &[(&str, &str, &str)]) {
    for &(input, filter, expected) in cases {
        assert_eq!(
            yq(filter, input),
            (expected.to_string(), 0),
            "`{filter}` over {input:?}"
        );
    }
}

#[test]
fn a_pattern_in_a_key_list_matches_keys() {
    check(&[
        (MAP, r#".m["a*", "b"]"#, "1\n3\n5\n"),
        (MAP, r#".m["b", "a*"]"#, "5\n1\n3\n"),
        (MAP, r#".m["a*", 0]"#, "1\n3\nnull\n"),
        (MAP, r#".["m"]["a*", "*b"] | key"#, "a\nab\nab\nb\n"),
        (MAP, r#"[.m["z*", "y*"]] | length"#, "2\n"),
        ("n: 1\n", r#".m["a*", "b"]"#, "null\nnull\n"),
    ]);
}

#[test]
fn a_write_reaches_every_matched_key() {
    check(&[
        (MAP, r#".m["a*", "b"] = 9"#, "m: {a: 9, ab: 9, b: 9}\n"),
        (MAP, r#".m["a?", "b"] += 1"#, "m: {a: 1, ab: 4, b: 6}\n"),
        (
            MAP,
            r#".m["a*", "b"] |= . * 10"#,
            "m: {a: 10, ab: 30, b: 50}\n",
        ),
        (MAP, r#"del(.m["a*", "b"])"#, "m: {}\n"),
    ]);
}

#[test]
fn del_turns_a_null_into_a_mapping_for_a_pattern_in_brackets() {
    check(&[
        ("m: ~\n", r#"del(.m["a*"])"#, "m: {}\n"),
        ("m: ~\n", r#"del(.m.["a*"])"#, "m: {}\n"),
        ("m: ~\n", r#"del(.["m"]["a*"])"#, "m: {}\n"),
        ("m: ~\n", r#"del(.m["a*", 0])"#, "m: {}\n"),
        ("m: ~\n", r#"del(.m["a*", "*b"])"#, "m: {}\n"),
        ("m: ~\n", r#"del(.m["a*", "b"][])"#, "m: {}\n"),
    ]);
}

#[test]
fn del_leaves_a_null_for_a_wildcard_field_step() {
    check(&[
        ("m: ~\n", "del(.m.a*)", "m: ~\n"),
        ("m: null\n", "del(.m.a*)", "m: null\n"),
        ("m:\n", "del(.m.*)", "m:\n"),
    ]);
}

#[test]
fn a_pattern_over_a_built_value_is_not_refused() {
    check(&[
        ("m: ~\n", r#"del([{"a": 1}][0]["b", "a*"])"#, "m: ~\n"),
        ("m: ~\n", r#"del([{"a": 1}][0].a*)"#, "m: ~\n"),
        ("m: ~\n", r#"del({"q": 1} | .a*)"#, "m: ~\n"),
        (
            "{m: {}, a: 1, ab: 2}\n",
            r#"map([{"a": 1}][0]["z*", "a"])"#,
            "[null, 1, null, 1, null, 1]\n",
        ),
    ]);
}

#[test]
fn a_pattern_over_a_sequence_is_an_error() {
    let (out, code) = yq(r#".m["a*", "b"]"#, "m: [1, 2]\n");
    assert_eq!((out.as_str(), code), ("", 1));
}
