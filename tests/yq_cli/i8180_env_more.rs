//! #8180: an `env(NAME)` yq refuses in a metadata write behind another write, a navigation or in a
//! collect or union branch over an empty list. yq raises there as it does an `error("x")`;
//! succinctly exited 0 under `--eval-all` (and in a collect or a union in both modes), and `-i`
//! emptied the file.
//!
//! Every row is captured from yq v4.53.3, with the variables below.

use anyhow::Result;
use std::process::{Command, Stdio};

const TWO: &str = "b: 2\nv: m\n---\nb: 3\nv: n\n";
const UNSET: &str = "Error: value for env variable 'T8180_UNSET' not provided in env()";

/// `(stdout, stderr, code, file afterwards)` over a file holding [`TWO`], with `T8180_SET=hello`
/// and no `T8180_UNSET`.
fn run(filter: &str, args: &[&str]) -> Result<(String, String, i32, String)> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("in.yaml");
    std::fs::write(&file, TWO)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .arg(filter)
        .arg(&file)
        .env("T8180_SET", "hello")
        .env_remove("T8180_UNSET")
        .stdin(Stdio::null())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?.trim_end().to_string(),
        output.status.code().unwrap_or(-1),
        std::fs::read_to_string(&file)?,
    ))
}

/// Adds a line to `failures` unless `filter` raises [`UNSET`], prints nothing and keeps the file.
fn check_raises(failures: &mut Vec<String>, filter: &str, args: &[&str]) -> Result<()> {
    let got = run(filter, args)?;
    if (got.0.as_str(), got.1.as_str(), got.2, got.3.as_str()) != ("", UNSET, 1, TWO) {
        failures.push(format!("{filter} {args:?}: {got:?}"));
    }
    Ok(())
}

#[test]
fn an_eval_all_unset_env_behind_another_write_raises_8180() -> Result<()> {
    let mut failures = Vec::new();
    for prefix in [
        "select(.z) | .b line_comment = \"q\"",
        "select(.z) | .b line_comment = strenv(T8180_SET)",
        "select(.z) | .b line_comment = env(T8180_SET)",
        "select(.z) | .b line_comment = \"q\" | .c",
        "select(.z) | .b = 1",
        "select(.z) | .b |= 1",
        "select(.z) | .b = env(T8180_UNSET)",
        "select(.z) | del(.b)",
        ".zz[]",
        ".zz[] | .b = 1",
        ".zz[] | .b line_comment = \"q\"",
    ] {
        for args in [&["--eval-all"][..], &["--eval-all", "-i"][..]] {
            let filter = format!("{prefix} | .v line_comment = env(T8180_UNSET)");
            check_raises(&mut failures, &filter, args)?;
        }
    }
    for rhs in [
        "(env(T8180_UNSET) // \"d\")",
        "(env(T8180_UNSET) | tostring)",
        "(\"v\" + env(T8180_UNSET))",
        "(env(T8180_UNSET) + \"v\")",
        r#""\(.v) \(strenv(T8180_SET)) \(env(T8180_UNSET))""#,
    ] {
        let filter = format!(".zz[] | .b |= 1 | .v line_comment = {rhs}");
        check_raises(&mut failures, &filter, &["--eval-all"])?;
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[test]
fn an_unset_env_in_a_collect_or_union_over_no_node_raises_8180() -> Result<()> {
    let mut failures = Vec::new();
    for filter in [
        "[select(.z) | .b line_comment = env(T8180_UNSET)]",
        "[select(.z) | .b = 1 | .v line_comment = env(T8180_UNSET)]",
        "select(false) | (.b line_comment = env(T8180_UNSET), 1)",
        "select(false) | (1, .b line_comment = env(T8180_UNSET))",
    ] {
        for args in [&[][..], &["--eval-all"][..], &["--eval-all", "-i"][..]] {
            check_raises(&mut failures, filter, args)?;
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// What yq answers is still answered: a set variable, `strenv` of an unset one, a `|=`, a key
/// rename, a value write, and a read that no node or operand reaches.
#[test]
fn a_write_yq_answers_behind_another_write_still_answers_8180() -> Result<()> {
    let mut failures = Vec::new();
    for write in [
        ".v line_comment = env(T8180_SET)",
        ".v line_comment = strenv(T8180_UNSET)",
        ".v line_comment |= env(T8180_UNSET)",
        "(.v | key) = env(T8180_UNSET)",
        ".v = env(T8180_UNSET)",
        ".v line_comment = (.v + env(T8180_UNSET))",
        ".v line_comment = (.v // env(T8180_UNSET))",
        ".v line_comment = (1 // env(T8180_UNSET))",
        ".v line_comment = [env(T8180_UNSET)]",
    ] {
        for prefix in ["select(.z) | .b |= 1", ".zz[]"] {
            let filter = format!("{prefix} | {write}");
            let got = run(&filter, &["--eval-all"])?;
            if (got.0.as_str(), got.1.as_str(), got.2) != ("", "", 0) {
                failures.push(format!("{filter}: {got:?}"));
            }
        }
    }
    for (filter, expected) in [
        (
            "[select(.z) | .b line_comment = (.v + env(T8180_UNSET))]",
            "[]\n",
        ),
        ("[select(.z) | .b line_comment |= env(T8180_UNSET)]", "[]\n"),
        (
            "select(false) | (.b line_comment |= env(T8180_UNSET), 1)",
            "1\n",
        ),
    ] {
        let got = run(filter, &["--eval-all"])?;
        if (got.0.as_str(), got.1.as_str(), got.2) != (expected, "", 0) {
            failures.push(format!("{filter}: {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// yq runs the body of a `|=` or a `with` once per target, so a refused read in it raises nothing
/// where nothing is there to update. The parser makes such a write a stage of the pipe, which must
/// not be taken for one that yq runs over the empty list.
#[test]
fn an_unset_env_in_an_update_body_without_a_target_answers_8180() -> Result<()> {
    let mut failures = Vec::new();
    for rhs in [
        "env(T8180_UNSET)",
        "(env(T8180_UNSET) // \"d\")",
        "(env(T8180_UNSET) | tostring)",
        "(\"v\" + env(T8180_UNSET))",
        r#""v\(env(T8180_UNSET))""#,
    ] {
        for (before, after) in [
            (".d |= (.b line_comment = ", ")"),
            ("with(.d; .b line_comment = ", ")"),
            ("with(.d; .e | .b line_comment = ", ")"),
            (".b |= 1 | with(.d; .b line_comment = ", ")"),
            (".d |= (.b line_comment = \"q\" | .c line_comment = ", ")"),
            ("with(.; .b line_comment = ", ")"),
            (". |= (.b line_comment = ", ")"),
        ] {
            let write = format!("{before}{rhs}{after}");
            for (filter, expected) in [
                (format!(".zz[] | {write}"), ""),
                (format!("(.zz[] | {write}) // 3"), "3\n3\n"),
                (format!("[.zz[] | {write}]"), "[]\n"),
                (format!("select(false) | ({write}, 1)"), "1\n"),
            ] {
                let got = run(&filter, &["--eval-all"])?;
                if (got.0.as_str(), got.1.as_str(), got.2) != (expected, "", 0) {
                    failures.push(format!("{filter}: {got:?}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
