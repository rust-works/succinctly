//! Under `--yaml-fix-merge-anchor-to-spec` (#8638): a `<<` key tagged anything but `!!merge` is an
//! ordinary key, and the merge-source refusal (#8631) names the first bad `<<` in document order,
//! which includes an ordinary field's value before a later `<<` of the same mapping. Output is from
//! yq v4.53.3.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const SPEC: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];

fn written(filter: &str, input: &str, want: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, input, SPEC)?;
    assert_eq!((out.trim_end(), code), (want, 0), "{filter} over {input:?}");
    Ok(())
}

fn refused(input: &str, tag: &str) -> Result<()> {
    let (_, err, code) = run_yq_stdin_with_stderr(".a", input, SPEC)?;
    assert_eq!(code, 1, "{input:?}");
    let want = format!(
        "can only use merge anchors with maps (!!map) or sequences (!!seq) of maps, but got \
         sequence containing {tag}"
    );
    assert!(err.contains(&want), "{input:?}: {err}");
    Ok(())
}

#[test]
fn a_merge_key_with_another_tag_is_an_ordinary_key() -> Result<()> {
    for (input, want) in [
        ("a: {!!str <<: {k: 1}, w: 2}\n", r#"{"<<":{"k":1},"w":2}"#),
        ("a: {!!str \"<<\": 5, w: 2}\n", r#"{"<<":5,"w":2}"#),
        ("a: {\"<<\": {k: 1}, w: 2}\n", r#"{"<<":{"k":1},"w":2}"#),
        // The `!!merge` tag keeps a key a merge key, quoted or not.
        ("a: {!!merge <<: {k: 1}, w: 2}\n", r#"{"k":1,"w":2}"#),
        ("a: {!!merge \"<<\": {k: 1}, w: 2}\n", r#"{"k":1,"w":2}"#),
        ("a: {!!merge '<<': {k: 1}, w: 2}\n", r#"{"k":1,"w":2}"#),
        (
            "a: {<<: [{k: 1}, {!!merge \"<<\": {j: 2}}]}\n",
            r#"{"k":1,"j":2}"#,
        ),
    ] {
        written(".a", input, want)?;
    }
    Ok(())
}

#[test]
fn a_bad_merge_key_before_a_later_one_is_the_one_named() -> Result<()> {
    for (input, tag) in [
        ("a: {y: {<<: true}, <<: 1.5}\n", "!!bool"),
        ("a: {<<: {x: {<<: 5}, <<: 1.5}}\n", "!!int"),
        ("a: {<<: 1.5, y: {<<: true}}\n", "!!float"),
        ("a: {y: [{<<: true}], <<: 1.5}\n", "!!bool"),
        ("a: {!!merge \"<<\": 5, w: 3}\n", "!!int"),
        ("a: {<<: {!!merge \"<<\": 5}}\n", "!!int"),
    ] {
        refused(input, tag)?;
    }
    Ok(())
}

#[test]
fn what_an_alias_names_is_not_walked_from_an_ordinary_field() -> Result<()> {
    // yq writes `y`'s value without merging it, so only the mapping's own `<<` is named.
    for input in [
        "b: &m {<<: true}\na: {y: *m, <<: 1.5}\n",
        "b: &m {<<: true}\na: {y: [*m], <<: 1.5}\n",
    ] {
        refused(input, "!!float")?;
    }
    Ok(())
}

#[test]
fn a_bad_merge_key_inside_a_complex_key_comes_first() -> Result<()> {
    for input in [
        "a: {? {x: {<<: true}} : 1, <<: 1.5}\n",
        "a: {? [{<<: true}] : 1, <<: 1.5}\n",
    ] {
        refused(input, "!!bool")?;
    }
    Ok(())
}
