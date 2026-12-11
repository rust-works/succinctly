//! The `<<` refusal checks of one JSON result share what they have walked (#8670): a nested merged
//! mapping an outer check cleared is not walked again, so a chain of them costs its size, not the
//! square of its depth. What is refused, and which tag is named, stays as it was. Output is from yq
//! v4.53.3 (`-o=json -I=0`).

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const SPEC: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];
const DEFAULT: &[&str] = &["-o=json", "-I=0"];

/// A chain of merged mappings with a complex key at each level, ending in `last`.
fn chain(last: &str) -> String {
    format!(
        "m: &m {{q: 1}}\ns: &s 1\na:\n  <<: *m\n  ? {{x: [1, {{z: 3}}]}}\n  : 1\n  n:\n    <<: *m\n    \
         ? {{x: [1, {{z: 3}}]}}\n    : 2\n    n:\n      {last}\n"
    )
}

/// Sources merged at several depths, one of them twice, and one sibling that names a scalar.
const SHARED: &str = "m: &m {q: 1}\ns: &s 1\nt: &t {<<: *m, r: 2}\n\
                      a: {<<: *t, b: {<<: *t}, c: {<<: *m, d: {<<: [*m, *t]}}, e: {<<: [*t, *s]}}\n";

fn written(args: &[&str], input: &str, filter: &str, json: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, input, args)?;
    assert_eq!(
        (out.trim_end(), code),
        (json, 0),
        "{args:?} {filter} over {input:?}"
    );
    Ok(())
}

fn refused(args: &[&str], input: &str, filter: &str, tag: &str) -> Result<()> {
    let (_, err, code) = run_yq_stdin_with_stderr(filter, input, args)?;
    let message = format!(
        "can only use merge anchors with maps (!!map) or sequences (!!seq) of maps, but got \
         sequence containing {tag}"
    );
    assert_eq!(code, 1, "{args:?} {filter} over {input:?}: {err}");
    assert!(
        err.contains(&message),
        "{args:?} {filter} over {input:?}: {err}"
    );
    Ok(())
}

#[test]
fn a_merged_chain_is_written_once_its_checks_clear_it() -> Result<()> {
    let input = chain("end: 1");
    for args in [SPEC, DEFAULT] {
        written(
            args,
            &input,
            ".a",
            r#"{"q":1,"":1,"n":{"q":1,"":2,"n":{"end":1}}}"#,
        )?;
        written(args, &input, ".a.n", r#"{"q":1,"":2,"n":{"end":1}}"#)?;
    }
    Ok(())
}

#[test]
fn a_refusal_at_the_bottom_of_a_merged_chain_is_still_named() -> Result<()> {
    let input = chain("<<: *s");
    for args in [SPEC, DEFAULT] {
        refused(args, &input, ".a", "!!int")?;
        refused(args, &input, ".a.n", "!!int")?;
    }
    Ok(())
}

/// A source merged at several depths, written in one result or in two, and a later sibling's
/// refusal still reached after the source was walked.
#[test]
fn a_source_merged_at_several_depths_is_written_and_a_later_refusal_named() -> Result<()> {
    written(SPEC, SHARED, ".a.c", r#"{"q":1,"d":{"q":1,"r":2}}"#)?;
    written(
        SPEC,
        SHARED,
        ".a.b, .a.c",
        "{\"q\":1,\"r\":2}\n{\"q\":1,\"d\":{\"q\":1,\"r\":2}}",
    )?;
    // The default reading writes a source's own `<<` as a member.
    written(
        DEFAULT,
        SHARED,
        ".a.c",
        r#"{"q":1,"d":{"<<":{"q":1},"r":2,"q":1}}"#,
    )?;
    written(
        DEFAULT,
        SHARED,
        ".a.b, .a.c",
        "{\"<<\":{\"q\":1},\"r\":2}\n{\"q\":1,\"d\":{\"<<\":{\"q\":1},\"r\":2,\"q\":1}}",
    )?;
    for args in [SPEC, DEFAULT] {
        refused(args, SHARED, ".a", "!!int")?;
        refused(args, SHARED, ".a.e", "!!int")?;
    }
    Ok(())
}
