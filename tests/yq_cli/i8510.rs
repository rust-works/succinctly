//! `-o=json` refuses a `<<` whose alias names a node that is not a mapping, where it left the entry
//! out and exited 0 (#8510). Messages are from yq v4.53.3.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const JSON: &[&str] = &["-o=json", "-I=0"];

fn refused(filter: &str, input: &str, args: &[&str], tag: &str) -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(filter, input, args)?;
    assert_eq!((out.as_str(), code), ("", 1), "{filter} over {input:?}");
    let want = format!(
        "can only use merge anchors with maps (!!map) or sequences (!!seq) of maps, but got \
         sequence containing {tag}"
    );
    assert!(err.contains(&want), "{filter} over {input:?}: {err}");
    Ok(())
}

#[test]
fn an_alias_to_a_non_mapping_is_refused_with_its_tag() -> Result<()> {
    for (node, tag) in [
        ("5", "!!int"),
        ("\"5\"", "!!str"),
        ("~", "!!null"),
        ("1.5", "!!float"),
        ("true", "!!bool"),
        ("2001-12-14", "!!timestamp"),
        ("[{p: 1}]", "!!seq"),
        ("!foo x", "!foo"),
        ("!<tag:yaml.org,2002:str> 5", "!!str"),
    ] {
        let input = format!("o: &o {node}\na: {{<<: *o, z: 3}}\n");
        refused(".a", &input, JSON, tag)?;
    }
    Ok(())
}

#[test]
fn the_named_node_is_the_one_yq_names() -> Result<()> {
    let head = "o: &o 5\np: &p [1]\n";
    let last = format!("{head}a: {{<<: [*o, *p]}}\n");
    refused(".a", &last, JSON, "!!seq")?;
    refused(
        ".a",
        &last,
        &["--yaml-fix-merge-anchor-to-spec", "-o=json"],
        "!!int",
    )?;
    refused(
        ".a",
        &format!("{head}a:\n  <<: *p\n  <<: *o\n"),
        JSON,
        "!!seq",
    )
}

#[test]
fn merges_yq_accepts_are_still_written() -> Result<()> {
    for (input, want) in [
        ("m: &m {p: 1}\na: {<<: *m, z: 3}\n", r#"{"p":1,"z":3}"#),
        ("m: &m {p: 1}\na: {<<: [5, *m], z: 3}\n", r#"{"p":1,"z":3}"#),
        ("o: &o !foo {p: 1}\na: {<<: *o}\n", r#"{"p":1}"#),
        // Written in place, with no alias: left out.
        ("a: {<<: 5, z: 3}\n", r#"{"z":3}"#),
    ] {
        let (out, code) = run_yq_stdin(".a", input, JSON)?;
        assert_eq!((out.trim_end(), code), (want, 0), "{input:?}");
    }
    // A mapping holding such a `<<` is only refused when it is written.
    let (out, code) = run_yq_stdin(".a.z", "o: &o 5\na: {<<: *o, z: 3}\n", JSON)?;
    assert_eq!((out.as_str(), code), ("3\n", 0));
    Ok(())
}

/// Under `--yaml-fix-merge-anchor-to-spec` yq walks an alias to a sequence, and only an unquoted
/// `<<` merges.
#[test]
fn the_spec_flag_reads_merges_as_yq_does() -> Result<()> {
    const SPEC: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];
    for (input, want) in [
        (
            "m: &m {p: 1}\ns: &s [*m]\na: {<<: *s, w: 3}\n",
            r#"{"p":1,"w":3}"#,
        ),
        ("e: &e []\na: {<<: *e, w: 3}\n", r#"{"w":3}"#),
        (
            "o: &o 5\nm: &m {p: 1}\na:\n  <<: *m\n  \"<<\": *o\n",
            r#"{"p":1,"<<":5}"#,
        ),
    ] {
        let (out, code) = run_yq_stdin(".a", input, SPEC)?;
        assert_eq!((out.trim_end(), code), (want, 0), "{input:?}");
    }
    refused(".a", "s: &s [5, [1]]\na: {<<: *s}\n", SPEC, "!!int")?;
    refused(
        ".a",
        "m: &m {p: 1}\ns: &s [*m]\na: {<<: [*s]}\n",
        SPEC,
        "!!seq",
    )
}
