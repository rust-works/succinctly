//! #8180: a `style =` read from the environment that names no style, over no node. yq evaluates the
//! right side over the empty list and raises `unknown style`; succinctly exited 0, and `-i` emptied
//! the file.
//!
//! Every row is captured from yq v4.53.3, with the variables below.

use anyhow::Result;
use std::process::{Command, Stdio};

const TWO: &str = "b: 2\nr: 5\n---\nb: 3\nr: 6\n";

/// `(stdout, stderr, code, file afterwards)` over a file holding `TWO`.
fn run(filter: &str, args: &[&str]) -> Result<(String, String, i32, String)> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("in.yaml");
    std::fs::write(&file, TWO)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .arg(filter)
        .arg(&file)
        .env("T8180_BOGUS", "bogus")
        .env("T8180_NULL", "null")
        .env("T8180_FALSE", "false")
        .env("T8180_LIST", "[1]")
        .env("T8180_FLOW", "flow")
        .env("T8180_QUOTED", "\"flow\"")
        .env("T8180_EMPTY", "")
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

fn assert_raises(filter: &str, args: &[&str], message: &str) -> Result<()> {
    assert_eq!(
        run(filter, args)?,
        (
            String::new(),
            format!("Error: {message}"),
            1,
            TWO.to_string()
        ),
        "{filter} {args:?}"
    );
    Ok(())
}

#[test]
fn a_refused_environment_style_over_an_empty_list_raises_8180() -> Result<()> {
    for (filter, text) in [
        ("select(.z) | .b style = strenv(T8180_BOGUS)", "bogus"),
        ("select(.z) | .b style = env(T8180_BOGUS)", "bogus"),
        ("select(.z) | .b style = strenv(T8180_NULL)", "null"),
        ("select(.z) | .b style = env(T8180_NULL)", "null"),
        ("select(.z) | .b style = strenv(T8180_LIST)", "[1]"),
        ("select(.z) | .b style = strenv(T8180_QUOTED)", "\"flow\""),
        ("select(.z) | .b style = (strenv(T8180_BOGUS))", "bogus"),
        (
            "select(.z) | .b style = (null // strenv(T8180_BOGUS))",
            "bogus",
        ),
        ("select(.z) | .b style = strenv(T8180_BOGUS) | 1", "bogus"),
        ("[select(.z) | .b style = strenv(T8180_BOGUS)]", "bogus"),
        ("select(.z) | (.b style = strenv(T8180_BOGUS), 1)", "bogus"),
    ] {
        for args in [&["-i"][..], &["--eval-all", "-i"][..]] {
            assert_raises(filter, args, &format!("unknown style {text}"))?;
        }
    }
    Ok(())
}

#[test]
fn a_refused_environment_style_for_a_path_that_names_no_node_raises_8180() -> Result<()> {
    for filter in [
        ".r.x style = strenv(T8180_BOGUS)",
        ".zz[] style = env(T8180_BOGUS)",
    ] {
        assert_raises(filter, &["-i"], "unknown style bogus")?;
    }
    Ok(())
}

#[test]
fn a_style_name_from_the_environment_passes_on_to_the_next_write_8180() -> Result<()> {
    for args in [&["-i"][..], &["--eval-all", "-i"][..]] {
        assert_raises(
            "select(.z) | .b style = strenv(T8180_FLOW) | .r line_comment = error(\"x\")",
            args,
            "x",
        )?;
    }
    Ok(())
}

#[test]
fn an_environment_style_yq_takes_or_never_runs_raises_nothing_8180() -> Result<()> {
    for filter in [
        "select(.z) | .b style = strenv(T8180_FLOW)",
        "select(.z) | .b style = strenv(T8180_EMPTY)",
        "select(.z) | .b style = strenv(T8180_UNSET)",
        "select(.z) | .b style = env(T8180_FLOW)",
        "select(.z) | .b style = env(T8180_LIST)",
        "select(.z) | .b style = env(T8180_QUOTED)",
        "select(.z) | .b style |= strenv(T8180_BOGUS)",
        "select(.z) | .b line_comment = strenv(T8180_BOGUS)",
    ] {
        for args in [&[][..], &["--eval-all"][..]] {
            let got = run(filter, args)?;
            assert_eq!(
                (
                    got.0.lines().all(|line| line == "---"),
                    got.1.as_str(),
                    got.2
                ),
                (true, "", 0),
                "{filter} {args:?}: {got:?}"
            );
        }
    }
    // yq answers these under `--eval-all` too, where succinctly raises: a body's right side is
    // read behind its path there (`.d | strenv(..)`), which is evaluated over the empty list
    // (recorded in `docs/compliance/yq/limitations.md`).
    for filter in [
        "select(.z) | .d |= (.b style = strenv(T8180_BOGUS))",
        "select(.z) | with(.b; . style = strenv(T8180_BOGUS))",
    ] {
        let got = run(filter, &[])?;
        assert_eq!((got.1.as_str(), got.2), ("", 0), "{filter}: {got:?}");
    }
    Ok(())
}

/// `//` passes over a `false` or `null`, read from the environment or not.
#[test]
fn a_falsy_left_side_of_an_alternative_asks_the_right_8180() -> Result<()> {
    for args in [&[][..], &["--eval-all"][..]] {
        for filter in [
            "select(.z) | .b style = (env(T8180_FALSE) // \"flow\")",
            "select(.z) | .b style = (env(T8180_FALSE) // \"flow\") | 1",
            "select(.z) | .b style = (env(T8180_NULL) // \"flow\")",
            "select(.z) | .b style = (env(T8180_NULL) // \"flow\") | 1",
            "select(.z) | .b style = ((env(T8180_FALSE), \"flow\") // \"double\")",
            "select(.z) | .b style = ((false, \"flow\") // \"double\")",
        ] {
            let got = run(filter, args)?;
            assert_eq!(
                (got.1.as_str(), got.2),
                ("", 0),
                "{filter} {args:?}: {got:?}"
            );
        }
    }
    for args in [&["-i"][..], &["--eval-all", "-i"][..]] {
        for name in ["T8180_FALSE", "T8180_NULL"] {
            let filter = format!("select(.z) | .b style = (env({name}) // \"bogus\")");
            assert_raises(&filter, args, "unknown style bogus")?;
        }
        assert_raises(
            "select(.z) | .b style = (strenv(T8180_FALSE) // \"flow\")",
            args,
            "unknown style false",
        )?;
    }
    Ok(())
}
