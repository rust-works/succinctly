//! Under `--yaml-fix-merge-anchor-to-spec`, a `<<` that is not a mapping *inside* a merge source is
//! refused as a mapping's own `<<` is (#8631). yq's encoder walks the merge chain depth first and
//! in listed order, so the tag it names is the first such node. Output is from yq v4.53.3.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const SPEC: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];

fn refused(filter: &str, input: &str, tag: &str) -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(filter, input, SPEC)?;
    assert_eq!(code, 1, "{filter} over {input:?}");
    // yq prints nothing before it refuses; the streaming writer has already begun the enclosing
    // mapping when the refused one is not the whole result.
    if filter != "." {
        assert_eq!(out, "", "{filter} over {input:?}");
    }
    let want = format!(
        "can only use merge anchors with maps (!!map) or sequences (!!seq) of maps, but got \
         sequence containing {tag}"
    );
    assert!(err.contains(&want), "{filter} over {input:?}: {err}");
    Ok(())
}

fn written(filter: &str, input: &str, args: &[&str], want: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, input, args)?;
    assert_eq!((out.trim_end(), code), (want, 0), "{filter} over {input:?}");
    Ok(())
}

#[test]
fn a_non_mapping_inside_a_merge_source_is_refused() -> Result<()> {
    for (input, filter, tag) in [
        ("a: {<<: {<<: 5, w: 3}}\n", ".", "!!int"),
        ("a: {<<: {<<: 5, w: 3}}\n", ".a", "!!int"),
        ("a: {<<: {<<: {<<: 6}, w: 3}}\n", ".", "!!int"),
        ("a: {<<: {<<: [5]}}\n", ".", "!!int"),
        ("a: {<<: {<<: ~}}\n", ".", "!!null"),
        ("a: {<<: !!merge {<<: 5}}\n", ".", "!!int"),
        ("a: {<<: {!!merge <<: 5}}\n", ".", "!!int"),
        ("a: {<<: [{x: 1}, {<<: 5}]}\n", ".", "!!int"),
        ("a: {<<: {<<: [{<<: 5}]}}\n", ".", "!!int"),
        // A source named by an alias, the anchor's own mapping not being printed.
        ("b: &s {<<: 5, w: 3}\na: {<<: *s}\n", ".a", "!!int"),
        ("b: &s {<<: {<<: 5}}\na: {<<: [*s]}\n", ".a", "!!int"),
    ] {
        refused(filter, input, tag)?;
    }
    Ok(())
}

#[test]
fn the_first_refused_node_in_listed_order_is_the_one_named() -> Result<()> {
    for (input, tag) in [
        ("a: {<<: {<<: 1.5}, <<: 7}\n", "!!float"),
        ("a: {<<: 7, <<: {<<: 1.5}}\n", "!!int"),
        ("a: {<<: [{<<: 1.5}, 5]}\n", "!!float"),
        ("a: {<<: [5, {<<: 1.5}]}\n", "!!int"),
        ("a: {<<: {<<: [{<<: 1.5}, 5]}}\n", "!!float"),
        ("a: {<<: {<<: [[1], {<<: 1.5}]}}\n", "!!seq"),
        ("a: {<<: {x: 1, <<: {<<: 1.5}}}\n", "!!float"),
    ] {
        refused(".", input, tag)?;
    }
    Ok(())
}

#[test]
fn sources_that_are_mappings_all_the_way_down_are_still_written() -> Result<()> {
    for (input, want) in [
        ("a: {<<: {<<: {x: 1}, w: 3}}\n", r#"{"a":{"x":1,"w":3}}"#),
        ("a: {<<: {<<: {}}}\n", r#"{"a":{}}"#),
        ("a: {<<: {<<: []}}\n", r#"{"a":{}}"#),
        // A quoted `<<` is a key, not a merge.
        ("a: {<<: {\"<<\": 5, w: 3}}\n", r#"{"a":{"w":3}}"#),
        (
            "z: &z {k: 1}\na: {<<: {<<: *z}}\n",
            r#"{"z":{"k":1},"a":{"k":1}}"#,
        ),
    ] {
        written(".", input, SPEC, want)?;
    }
    Ok(())
}

#[test]
fn the_refusal_belongs_to_the_json_encoder_and_the_spec_flag() -> Result<()> {
    let input = "a: {<<: {<<: 5, w: 3}}\nb: 1\n";
    // Only what is written is walked: a lookup that reaches a plain value is untouched.
    written(".b", input, SPEC, "1")?;
    written(".a.w", input, SPEC, "3")?;
    // Without the flag a source's own `<<` is written as it is.
    written(
        ".",
        "a: {<<: {<<: 5, w: 3}}\n",
        &["-o=json", "-I=0"],
        r#"{"a":{}}"#,
    )?;
    Ok(())
}

#[test]
fn a_source_that_merges_itself_does_not_loop() -> Result<()> {
    // yq overflows its stack on this; the walk stops at a mapping it has already visited.
    let (_, _, code) = run_yq_stdin_with_stderr(".", "a: &a {<<: *a, k: 1}\n", SPEC)?;
    assert!(code == 0 || code == 1, "exit code {code}");
    Ok(())
}
