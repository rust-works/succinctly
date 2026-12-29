//! #8180: a metadata write's `env(NAME)` of an unset variable over no node. yq evaluates the right
//! side of `PATH line_comment = ...` once, over an empty context list and for a path that names no
//! node too, and raises there. Without `--eval-all` succinctly exited 0, and `-i` emptied the file
//! `select(.kind == "X") | .b line_comment = env(NOPE)` reads.
//!
//! Every row is captured from yq v4.53.3, with the variables below.

use anyhow::Result;
use std::path::Path;
use std::process::{Command, Stdio};

const TWO: &str = "b: 2\nv: m\n---\nb: 3\nv: n\n";
const UNSET: &str = "value for env variable 'T8180_UNSET' not provided in env()";
const EMPTY: &str = "value for env variable 'T8180_EMPTY' not provided in env()";
const DISABLED: &str = "env operations have been disabled";

/// `(stdout, stderr, code)` over `file`, with `T8180_SET=hello`, `T8180_EMPTY=` and no
/// `T8180_UNSET`.
fn run(filter: &str, file: &Path, args: &[&str]) -> Result<(String, String, i32)> {
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .arg(filter)
        .arg(file)
        .env("T8180_SET", "hello")
        .env("T8180_EMPTY", "")
        .env_remove("T8180_UNSET")
        .stdin(Stdio::null())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code().unwrap_or(-1),
    ))
}

fn assert_raises(filter: &str, input: &str, args: &[&str], message: &str) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("in.yaml");
    std::fs::write(&file, input)?;
    let (stdout, stderr, code) = run(filter, &file, args)?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", format!("Error: {message}").as_str(), 1),
        "{filter} {args:?}"
    );
    assert_eq!(std::fs::read_to_string(&file)?, input, "{filter} {args:?}");
    Ok(())
}

/// Right sides raised over an empty list and for a path that names no node.
const RIGHT_SIDES: &[(&str, &str)] = &[
    ("env(T8180_UNSET)", UNSET),
    ("env(T8180_EMPTY)", EMPTY),
    ("(env(T8180_UNSET) // \"d\")", UNSET),
    ("(env(T8180_UNSET) | tostring)", UNSET),
    ("(\"v\" + env(T8180_UNSET))", UNSET),
    ("(env(T8180_UNSET) + \"v\")", UNSET),
    (r#""v\(env(T8180_UNSET))""#, UNSET),
    (r#""\(.v) \(strenv(T8180_SET)) \(env(T8180_UNSET))""#, UNSET),
];

#[test]
fn an_unset_env_in_a_metadata_write_over_no_node_raises_8180() -> Result<()> {
    for (rhs, message) in RIGHT_SIDES {
        for write in ["select(.z) | .b", "(select(.z) | .b)", ".zz[].k"] {
            for args in [&[][..], &["-i"][..], &["--eval-all"][..]] {
                let filter = format!("{write} line_comment = {rhs}");
                assert_raises(&filter, TWO, args, message)?;
            }
        }
    }
    for slot in [
        "head_comment",
        "foot_comment",
        "comments",
        "style",
        "tag",
        "anchor",
        "alias",
    ] {
        let filter = format!("select(.kind == \"X\") | .b {slot} = env(T8180_UNSET)");
        assert_raises(&filter, TWO, &["-i"], UNSET)?;
    }
    Ok(())
}

/// Behind other writes, behind a `select` that reads more than values, and before a stage that
/// drops comments.
#[test]
fn an_unset_env_raises_behind_and_before_other_stages_8180() -> Result<()> {
    for filter in [
        "select(.z) | .b line_comment = strenv(T8180_SET) | .v line_comment = env(T8180_UNSET)",
        "select(.z) | .b line_comment = env(T8180_SET) | .v line_comment = env(T8180_UNSET)",
        "select(.z) | .b = env(T8180_UNSET) | .b line_comment = env(T8180_UNSET)",
        "select(.z) | .b line_comment = env(T8180_UNSET) | .c = 1",
        "select(.z) | .b line_comment = env(T8180_UNSET) | 1",
        "select(.z) | .b line_comment = (.v, env(T8180_UNSET))",
        "select(.z) | .b line_comment = (false // env(T8180_UNSET))",
        "select(has(\"q\")) | .b line_comment = env(T8180_UNSET)",
        "select(.v == strenv(T8180_SET)) | .b line_comment = env(T8180_UNSET)",
        ".b as $x | select(.z) | .b line_comment = env(T8180_UNSET)",
    ] {
        assert_raises(filter, TWO, &[], UNSET)?;
    }
    for read in ["env(T8180_SET)", "strenv(T8180_SET)"] {
        for write in ["select(.z) | .b", "(select(.z) | .b)"] {
            let filter = format!("{write} line_comment = {read}");
            assert_raises(&filter, TWO, &["--security-disable-env-ops"], DISABLED)?;
        }
    }
    Ok(())
}

/// What yq answers is still answered: a set variable, `strenv` of an unset one, a `|=`, a key
/// rename, a value write, and a read that no node or operand reaches.
#[test]
fn a_write_yq_answers_over_no_node_still_answers_8180() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("in.yaml");
    std::fs::write(&file, TWO)?;
    for (filter, expected) in [
        ("select(.z) | .b line_comment = env(T8180_SET)", ""),
        ("select(.z) | .b line_comment = strenv(T8180_UNSET)", ""),
        ("select(.z) | .b line_comment |= env(T8180_UNSET)", ""),
        ("select(.z) | (.b | key) = env(T8180_UNSET)", ""),
        ("select(.z) | .b = env(T8180_UNSET)", ""),
        ("select(.z) | .b line_comment = (.v + env(T8180_UNSET))", ""),
        (
            "select(.z) | .b line_comment = (.v // env(T8180_UNSET))",
            "",
        ),
        ("select(.z) | .b line_comment = [env(T8180_UNSET)]", ""),
        ("(select(.z) | .b) line_comment = env(T8180_SET)", TWO),
        ("(select(.z) | .b) line_comment |= env(T8180_UNSET)", TWO),
    ] {
        let (stdout, stderr, code) = run(filter, &file, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
