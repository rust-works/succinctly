//! A property after an explicit `?` or `:` on the same line as a compact mapping belongs to the
//! mapping's first key, and the mapping starts at its column (#8696). Output is from yq v4.53.3.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const JSON: &[&str] = &["-o=json", "-I=0"];

#[test]
fn an_alias_reads_the_key_the_property_stands_before_8696() -> Result<()> {
    for (input, want) in [
        ("? x\n: &k a: 2\nz: *k\n", r#""a""#),
        ("? &k a: 2\n: v\nz: *k\n", r#""a""#),
        ("?\n  &k a: 2\n: v\nz: *k\n", r#""a""#),
        ("? x\n: &k \"q\": 2\nz: *k\n", r#""q""#),
        ("? x\n: &k 'q': 2\nz: *k\n", r#""q""#),
        ("? x\n: !t &k a: 2\nz: *k\n", r#""a""#),
        ("? &k !!str a: 2\n: v\nz: *k\n", r#""a""#),
        ("? &k a b: 2 # c\n: v\nz: *k\n", r#""a b""#),
        ("? x\n: &k a:\n    b: 1\nz: *k\n", r#""a""#),
    ] {
        let (out, code) = run_yq_stdin(".z", input, JSON)?;
        assert_eq!((out.trim_end(), code), (want, 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn the_property_is_written_back_on_the_key_8696() -> Result<()> {
    for (input, want) in [
        ("? x\n: &k a: 2\nz: *k\n", "x:\n  &k a: 2\nz: *k\n"),
        ("? &k a: 2\n: v\nz: *k\n", "? &k a: 2\n: v\nz: *k\n"),
        ("? x\n: !!str 1: 2\n", "x:\n  !!str 1: 2\n"),
        ("? !!map a: 2\n: v\n", "? !!map a: 2\n: v\n"),
        ("? x\n: &k : y\n", "x:\n  &k '': y\n"),
    ] {
        let (out, code) = run_yq_stdin(".", input, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn the_mapping_starts_at_the_column_of_the_property_8696() -> Result<()> {
    for (input, want) in [
        ("? x\n: &k a: 2\n  b: 3\n", r#"{"x":{"a":2,"b":3}}"#),
        ("? &k a: 2\n  b: 3\n: v\n", r#"{"":"v"}"#),
        // A sequence at that column is the key's value (the rest of #6847).
        ("? &k k:\n  - 1\n", r#"{"":null}"#),
        ("? !!str k:\n  - 1\n", r#"{"":null}"#),
        ("? a\n: &x k:\n  - 1\n", r#"{"a":{"k":[1]}}"#),
    ] {
        let (out, code) = run_yq_stdin(".", input, JSON)?;
        assert_eq!((out.trim_end(), code), (want, 0), "{input:?}");
    }
    // A line at the key's own column is deeper than the mapping, which yq refuses.
    for input in ["? x\n: &k a: 2\n     b: 3\n", "? &k a: 2\n     b: 3\n: v\n"] {
        let (_, _, code) = run_yq_stdin_with_stderr(".", input, JSON)?;
        assert_eq!(code, 1, "{input:?}");
    }
    Ok(())
}

#[test]
fn a_property_before_a_node_that_is_no_mapping_stays_on_that_node_8696() -> Result<()> {
    for (input, want) in [
        ("? x\n: &k\n  a: 2\nz: *k\n", r#"{"a":2}"#),
        ("? &k\n  a: 2\n: v\nz: *k\n", r#"{"a":2}"#),
        ("? x\n:\n  &k a: 2\nz: *k\n", r#""a""#),
        ("? x\n: &k a # c: d\nz: *k\n", r#""a""#),
        ("? x\n: &k [1, 2] # c\nz: *k\n", "[1,2]"),
        ("? x\n: &k |\n    a: b\nz: *k\n", r#""a: b\n""#),
    ] {
        let (out, code) = run_yq_stdin(".z", input, JSON)?;
        assert_eq!((out.trim_end(), code), (want, 0), "{input:?}");
    }
    // Still refused: a property before a `?` or a `-` on the indicator's line.
    for input in [
        "? x\n: &k ? a: b\n",
        "? &k ? a: b\n: v\n",
        "? x\n: &k - a: b\n",
    ] {
        let (_, _, code) = run_yq_stdin_with_stderr(".", input, JSON)?;
        assert_eq!(code, 1, "{input:?}");
    }
    Ok(())
}

#[test]
fn the_library_loader_reads_a_block_header_after_a_property_as_without_one_8696() {
    use succinctly::yaml::YamlIndex;

    // `succinctly yq` refuses these earlier; here the `|` must not be taken for the start of a key.
    for (with, without) in [
        ("? x\n: &a |a: 1\n", "? x\n: |a: 1\n"),
        ("? &a |a: 1\n", "? |a: 1\n"),
    ] {
        assert_eq!(
            YamlIndex::build(with.as_bytes()).is_ok(),
            YamlIndex::build(without.as_bytes()).is_ok(),
            "{with:?}"
        );
    }
}
