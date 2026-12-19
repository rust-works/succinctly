//! #9278: a wildcard read looks through a `<<` merge key, as `.[]` does. Every expected output
//! is yq v4.53.3's.

use crate::run_yq_stdin;

const ANCHORS: &str = "d: &d {a: 1, ac: 2}\ne: &e {a: 10, ae: 3}\n";

fn check(map: &str, cases: &[(&str, &str)]) {
    let input = format!("{ANCHORS}{map}");
    for &(filter, expected) in cases {
        assert_eq!(
            run_yq_stdin(filter, &input, &[]).unwrap(),
            (expected.to_string(), 0),
            "`{filter}` over {map:?}"
        );
    }
}

#[test]
fn a_pattern_matches_the_merged_keys() {
    check(
        "m:\n  <<: *d\n  b: 5\n",
        &[
            (".m.a*", "1\n2\n"),
            (".m.a* | key", "a\nac\n"),
            ("[.m.*] | length", "3\n"),
            (r#".m["a*", "b"]"#, "1\n2\n5\n"),
            (".m.z*", "null\n"),
        ],
    );
}

#[test]
fn merged_keys_keep_the_order_the_traversal_visits() {
    check(
        "m:\n  <<: *d\n  a: 7\n",
        &[(".m.a*", "7\n2\n"), (".m.a* | key", "a\nac\n")],
    );
    check(
        "m:\n  <<: [*d, *e]\n  ac: 9\n",
        &[(".m.a*", "10\n9\n3\n"), (".m.a* | key", "a\nac\nae\n")],
    );
}

#[test]
fn a_merge_inside_a_merged_mapping_is_followed() {
    check(
        "f: &f\n  <<: *d\n  q: 1\nm:\n  <<: *f\n  b: 5\n",
        &[(".m.a*", "1\n2\n"), ("[.m.*] | length", "4\n")],
    );
}

#[test]
fn a_merged_key_that_is_not_a_string_still_matches() {
    check(
        "t: &t {1: x, true: y}\nm:\n  <<: *t\n  a: 1\n",
        &[(".m.*", "x\ny\n1\n")],
    );
}
