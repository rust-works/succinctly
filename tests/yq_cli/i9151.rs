//! #9151: `-S` writes `<<` ahead of a local key that sorts after it, and yq then drops the key `1`
//! a `<<` sequence's second source supplies. Such a merge is written out instead of folded.
//!
//! The yq side was captured from yq v4.53.3: with `<<: [*b0, *b1]` followed by a local key,
//! `1` in `*b1` is missing from `.m`; with the local key first, or no local key, it is there.

use crate::run_yq_stdin;

const FIRST: &[&str] = &["-S"];
const JSON: &[&str] = &["-S", "-o=json", "-I=0"];

const INPUT: &str = "b0: &b0 {z: 9}\nb1: &b1 {1: 6, b: 9}\nm:\n  _x: 1\n  <<: [*b0, *b1]\n";

fn run(filter: &str, input: &str, args: &[&str]) -> String {
    let (out, code) = run_yq_stdin(filter, input, args).expect("yq runs");
    assert_eq!(code, 0, "{filter}: {out}");
    out
}

/// The merge is expanded, so the key survives a read by yq.
#[test]
fn a_merge_whose_second_source_has_key_one_is_expanded_under_sort_keys_9151() {
    let out = run(".zz = 1", INPUT, FIRST);
    assert_eq!(
        out,
        "b0: &b0 {z: 9}\nb1: &b1 {1: 6, b: 9}\nm:\n  1: 6\n  _x: 1\n  b: 9\n  z: 9\nzz: 1\n"
    );
    assert_eq!(
        run(".m", &out, JSON),
        "{\"1\":6,\"_x\":1,\"b\":9,\"z\":9}\n"
    );
}

/// Where yq keeps the key, the merge still folds: the key is in the first source, there is no
/// local key after the merge, or the run does not sort.
#[test]
fn a_merge_yq_reads_back_whole_still_folds_9151() {
    let first = "b0: &b0 {1: 6}\nb1: &b1 {b: 9}\nm:\n  _x: 1\n  <<: [*b0, *b1]\n";
    assert_eq!(
        run(".zz = 1", first, FIRST),
        "b0: &b0 {1: 6}\nb1: &b1 {b: 9}\nm:\n  !!merge <<: [*b0, *b1]\n  _x: 1\nzz: 1\n"
    );
    let alone = "b0: &b0 {z: 9}\nb1: &b1 {1: 6}\nm:\n  <<: [*b0, *b1]\n";
    assert_eq!(
        run(".zz = 1", alone, FIRST),
        "b0: &b0 {z: 9}\nb1: &b1 {1: 6}\nm:\n  !!merge <<: [*b0, *b1]\nzz: 1\n"
    );
    assert_eq!(
        run(".zz = 1", INPUT, &[]),
        "b0: &b0 {z: 9}\nb1: &b1 {1: 6, b: 9}\nm:\n  _x: 1\n  !!merge <<: [*b0, *b1]\nzz: 1\n"
    );
}

/// yq keeps the key under `--yaml-fix-merge-anchor-to-spec`, so that merge still folds.
#[test]
fn a_spec_mode_merge_still_folds_9151() {
    let out = run(".zz = 1", INPUT, &["-S", "--yaml-fix-merge-anchor-to-spec"]);
    assert!(out.contains("<<: [*b0, *b1]"), "{out}");
    assert!(!out.contains("\n  1: 6"), "{out}");
}
