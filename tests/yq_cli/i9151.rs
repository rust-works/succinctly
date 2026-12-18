//! #9151: `-S` writes `<<` ahead of a local key that sorts after it, and yq then drops a key a
//! `<<` sequence's later source supplies when a local scalar value is that key's name. Such a
//! merge is written out instead of folded.
//!
//! The yq side was captured from yq v4.53.3: with `<<: [*b0, *b1]` followed by a local key
//! whose scalar value is a key of `*b1` (`_x: 1` and `1`, or `type: name` and `name`), that key
//! is missing from `.m`; with the local key first, or no local key, it is there.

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

const NAMED: &str = "base: &base {host: h1}\nlive: &live {name: api, port: 80}\nm:\n  type: name\n  <<: [*base, *live]\n";

/// The reviewer's shape: a local value that names a key of a later source, not the key `1`.
#[test]
fn a_local_value_naming_a_later_source_key_expands_the_merge_9151() {
    let out = run(".zz = 1", NAMED, FIRST);
    assert!(!out.contains("!!merge"), "{out}");
    assert_eq!(
        run(".m", &out, JSON),
        "{\"host\":\"h1\",\"name\":\"api\",\"port\":80,\"type\":\"name\"}\n"
    );
}

/// A local value that names no key of a later source leaves the merge folded.
#[test]
fn a_local_value_naming_no_later_source_key_still_folds_9151() {
    let out = run(
        ".zz = 1",
        &NAMED.replace("type: name", "type: other"),
        FIRST,
    );
    assert!(out.contains("!!merge <<: [*base, *live]"), "{out}");
    // Naming a key of the FIRST source is read back whole by yq, so it folds too.
    let out = run(".zz = 1", &NAMED.replace("type: name", "type: host"), FIRST);
    assert!(out.contains("!!merge <<: [*base, *live]"), "{out}");
}

/// The reviewer's counterexamples: the local keys sort before `<<`, and a source past index 1
/// supplies the key. yq reads the folded form without it, so both are written out.
#[test]
fn a_local_value_naming_a_later_source_key_expands_wherever_the_local_key_sorts_9151() {
    let one = "b0: &b0 {h: 9}\nb1: &b1 {name: api}\nm:\n  2: name\n  1: x\n  <<: [*b0, *b1]\n";
    let out = run(".zz = 1", one, FIRST);
    assert!(!out.contains("!!merge"), "{out}");
    assert_eq!(
        run(".m", &out, JSON),
        "{\"1\":\"x\",\"2\":\"name\",\"h\":9,\"name\":\"api\"}\n"
    );
    let four = "s0: &s0 {h: 9}\ns1: &s1 {i: 8}\ns2: &s2 {j: 7}\ns3: &s3 {name: api}\nm:\n  _a: x\n  _b: name\n  <<: [*s0, *s1, *s2, *s3]\n";
    let out = run(".zz = 1", four, FIRST);
    assert!(!out.contains("!!merge"), "{out}");
    assert!(run(".m", &out, JSON).contains("\"name\":\"api\""), "{out}");
}

/// yq compares the value's raw spelling with the key's text: `0x1F` and `~` lose the key like
/// `name` does, and the same spellings stay whole when they differ (`0x1F` against `31`).
#[test]
fn a_local_value_spelled_as_a_later_source_key_expands_the_merge_9151() {
    for (key, value) in [
        ("0x1F", "0x1F"),
        ("\"~\"", "~"),
        ("\"True\"", "True"),
        ("1.50", "1.50"),
    ] {
        let doc = format!(
            "b0: &b0 {{h: 9}}\nb1: &b1 {{{key}: api}}\nm:\n  t: {value}\n  <<: [*b0, *b1]\n"
        );
        let out = run(".zz = 1", &doc, FIRST);
        assert!(!out.contains("!!merge"), "{key}/{value}: {out}");
    }
    let doc = "b0: &b0 {h: 9}\nb1: &b1 {0x1F: api}\nm:\n  t: 31\n  <<: [*b0, *b1]\n";
    assert!(run(".zz = 1", doc, FIRST).contains("!!merge"));
}
