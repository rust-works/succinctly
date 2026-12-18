//! #9137: a mapping that keeps a copied `<<: *anchor` after a key that merge would replace is
//! written as its keys, so a write to that key is not lost when the output is read again.

use crate::run_yq_stdin;

const SOURCES: &str = "a: &a {k: 3, p: 1}\nb: &b {<<: *a, p: 2}\nc: &c {k: s, <<: *b}\n";

/// `filter` over `input`, then `probe` over what it wrote.
fn write_then_read(input: &str, filter: &str, args: &[&str], probe: &str) -> (String, String) {
    let (out, code) = run_yq_stdin(filter, input, args).expect("yq runs");
    assert_eq!(code, 0, "{filter}: {out}");
    let (read, code) = run_yq_stdin(probe, &out, &["-o=json", "-I=0"]).expect("yq runs");
    assert_eq!(code, 0, "{probe}: {read}");
    (out, read)
}

#[test]
fn a_write_before_a_copied_merge_reads_back_9137() {
    let input = format!("{SOURCES}y: {{<<: *c}}\n");
    let (out, read) = write_then_read(&input, ".y.k = 9", &[], "[.y.k, .y.p]");
    assert!(out.ends_with("\ny: {k: 9, p: 2}\n"), "{out}");
    assert_eq!(read, "[9,2]\n", "{out}");
}

#[test]
fn a_write_before_a_copied_multi_source_merge_reads_back_9137() {
    let input = "a: &a {k: 3, p: 1}\nd: &d {k: 4, q: 1}\nb: &b {<<: [*d, *a], q: 2, p: 2}\n\
                 c: &c {k: s, <<: *b}\ny: {<<: *c}\n";
    let (out, read) = write_then_read(input, ".y.k = 9", &[], "[.y.k, .y.p, .y.q]");
    assert_eq!(read, "[9,2,2]\n", "{out}");
}

/// `-S` leaves a flow mapping's keys in their order on a write and sorts a block mapping's.
#[test]
fn a_write_before_a_copied_merge_reads_back_with_sorted_keys_9137() {
    let input = format!("{SOURCES}y: {{<<: *c}}\n");
    let (out, read) = write_then_read(&input, ".y.k = 9", &["-S"], "[.y.k, .y.p]");
    assert_eq!(read, "[9,2]\n", "{out}");
}

/// A key after the `<<` wins on a read, so the merge stays as written.
#[test]
fn a_key_after_a_copied_merge_keeps_it_9137() {
    let input = "a: &a {k: 3, p: 1}\nb: &b {<<: *a, p: 2}\nc: &c {<<: *b, k: s}\ny: {<<: *c}\n";
    let (out, read) = write_then_read(input, ".z = 1", &[], "[.y.k, .y.p]");
    assert!(out.ends_with("\ny: {!!merge <<: *c}\nz: 1\n"), "{out}");
    assert_eq!(read, "[\"s\",2]\n", "{out}");
}

/// Under the spec's order the held key wins over the merge, so nothing is rewritten for it.
#[test]
fn the_spec_merge_order_keeps_the_merge_9137() {
    let input = format!("{SOURCES}y: {{<<: *c}}\n");
    let flag = ["--yaml-fix-merge-anchor-to-spec"];
    let (out, code) = run_yq_stdin(".y.k = 9", &input, &flag).expect("yq runs");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("<<: *b"), "{out}");
}
