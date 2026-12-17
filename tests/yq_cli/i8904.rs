//! #8904: a multi-source merge with an override and another local key folds back on a write.
//!
//! Expected outputs are yq v4.53.3's on the same input and filter.

use crate::run_yq_stdin;

const SOURCES: &str = "a: &a\n  e: 1\n  p: 2\nb: &b\n  q: 1\n";

fn check(y: &str, filter: &str, want: &str) {
    let input = format!("{SOURCES}{y}");
    let (out, code) = run_yq_stdin(filter, &input, &[]).expect("yq runs");
    assert_eq!(code, 0, "{filter}: {out}");
    assert_eq!(out, format!("{SOURCES}{want}"), "{filter}");
}

const Y: &str = "y:\n  <<: [*b, *a]\n  k: 3\n  e: 9\n";

#[test]
fn an_override_after_another_local_key_keeps_the_merge_8904() {
    check(
        Y,
        ".z = 1",
        "y:\n  !!merge <<: [*b, *a]\n  k: 3\n  e: 9\nz: 1\n",
    );
    check(
        Y,
        ".y.k = 4",
        "y:\n  !!merge <<: [*b, *a]\n  k: 4\n  e: 9\n",
    );
    check(
        Y,
        ".y.e = 7",
        "y:\n  !!merge <<: [*b, *a]\n  k: 3\n  e: 7\n",
    );
}

#[test]
fn an_override_in_a_flow_mapping_and_a_list_folds_8904() {
    check(
        "y: {<<: [*b, *a], k: 3, e: 9}\n",
        ".z = 1",
        "y: {!!merge <<: [*b, *a], k: 3, e: 9}\nz: 1\n",
    );
    check(
        "l:\n  - <<: [*b, *a]\n    k: 3\n    e: 9\n",
        ".l[0].k = 5",
        "l:\n  - !!merge <<: [*b, *a]\n    k: 5\n    e: 9\n",
    );
}

#[test]
fn a_fold_that_would_read_back_in_another_order_is_still_expanded_8904() {
    // A local key written twice is emitted at its first place.
    let (out, code) = run_yq_stdin(
        ".z = 1",
        "x: &x {p: 1}\ny:\n  b: 1\n  <<: *x\n  a: 2\n  b: 8\n",
        &[],
    )
    .expect("yq runs");
    assert_eq!(
        (out.as_str(), code),
        ("x: &x {p: 1}\ny:\n  p: 1\n  a: 2\n  b: 8\nz: 1\n", 0)
    );
    // An override the write appends lands after the local keys.
    let (out, code) = run_yq_stdin(
        ".y |= . + {\"b\": 5}",
        "a: &a {b: 1}\nd: &d {e: 1}\ny:\n  <<: [*a, *d]\n  k: 3\n  e: 9\n",
        &[],
    )
    .expect("yq runs");
    assert_eq!(
        (out.as_str(), code),
        (
            "a: &a {b: 1}\nd: &d {e: 1}\ny:\n  e: 9\n  b: 5\n  k: 3\n",
            0
        )
    );
}
