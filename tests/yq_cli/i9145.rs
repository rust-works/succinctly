//! #9145: `-S` sorts a flow mapping's keys after a write, as it does on a read.

use crate::run_yq_stdin;

const INPUT: &str = "b: {d: 1, c: 2}\na: 2\n";

fn check(input: &str, filter: &str, want: &str) {
    let (out, code) = run_yq_stdin(filter, input, &["-S"]).expect("yq runs");
    assert_eq!(code, 0, "{filter}: {out}");
    assert_eq!(out, want, "{filter}");
}

#[test]
fn a_flow_mapping_is_sorted_after_a_write_9145() {
    check(INPUT, ".", "a: 2\nb: {c: 2, d: 1}\n");
    check(INPUT, ".z = 1", "a: 2\nb: {c: 2, d: 1}\nz: 1\n");
    check(INPUT, "del(.a)", "b: {c: 2, d: 1}\n");
    check(
        "l: [{d: 1, c: {f: 1, e: 2}}]\n",
        ".z = 1",
        "l: [{c: {e: 2, f: 1}, d: 1}]\nz: 1\n",
    );
}

/// Sorting may move an alias above its anchor; it is then written as its value.
#[test]
fn a_sorted_flow_mapping_stays_readable_9145() {
    let (out, code) = run_yq_stdin(".z = 1", "m: {z: &x 1, a: *x}\n", &["-S"]).expect("yq runs");
    assert_eq!(code, 0, "{out}");
    assert_eq!(out, "m: {a: 1, z: &x 1}\nz: 1\n");
    let (again, code) = run_yq_stdin(".", &out, &[]).expect("yq runs");
    assert_eq!(code, 0, "{again}");
}
