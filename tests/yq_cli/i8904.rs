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
