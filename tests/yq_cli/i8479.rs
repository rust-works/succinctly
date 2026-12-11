//! #8479: a `del` that moves an alias along its sequence still shows the anchor's new value
//! there, and writes nothing into whatever else moved. Expected output captured from yq v4.53.3.

use crate::run_yq_stdin;

fn assert_yq(doc: &str, filter: &str, expected: &str) {
    let (out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
    assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
}

#[test]
fn a_moved_alias_follows_the_anchor() {
    let doc = "x: &a [1, 2]\ns: [*a, 5, *a, 6]\n";
    for filter in ["del(.x[0], .s[1])", "del(.s[0][0], .s[1])"] {
        assert_yq(doc, filter, "x: &a [2]\ns: [*a, *a, 6]\n");
    }
    assert_yq(doc, "del(.s[0], .x[0], .s[3])", "x: &a [2]\ns: [5, *a]\n");
    assert_yq(
        "x: [1, 2]\ns: [&a [1, 2], 5, *a, 6]\n",
        "del(.s[1], .s[2][0])",
        "x: [1, 2]\ns: [&a [2], *a, 6]\n",
    );
}

#[test]
fn a_removal_ahead_of_an_anchor_writes_nothing_else() {
    assert_yq(
        "s: [5, &a 1, 2, *a, *a]\n",
        "del(.s[0])",
        "s: [&a 1, 2, *a, *a]\n",
    );
}

#[test]
fn an_alias_that_did_not_move_still_follows() {
    assert_yq(
        "s: &s [&a [1, 2], *a, 5]\nt: *s\n",
        "del(.s[0][0], .s[2])",
        "s: &s [&a [2], *a]\nt: *s\n",
    );
    assert_yq(
        "x: &a [1, 2]\ns: &s [*a, 5]\nt: *s\n",
        "del(.x[0], .s[1])",
        "x: &a [2]\ns: &s [*a]\nt: *s\n",
    );
    assert_yq(
        "s: [&a {p: 1, q: 2}, 5]\nt: *a\n",
        ".s |= (del(.[1]) | .[0].p = 9)",
        "s: [&a {p: 9, q: 2}]\nt: *a\n",
    );
}

#[test]
fn two_equal_aliases_side_by_side_both_follow() {
    let doc = "x: &a [1, 2]\ns: &s [*a, *a]\nt: *s\n";
    for filter in [
        "del(.x[0], .s[1])",
        "del(.s[0][0], .s[1])",
        "del(.s[0], .s[1][0])",
        "del(.x[0], .s[0])",
    ] {
        assert_yq(doc, filter, "x: &a [2]\ns: &s [*a]\nt: *s\n");
    }
}
