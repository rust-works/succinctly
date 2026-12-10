//! #8111: once a stage has built a value (`[1, 2, 3]`, `sort`, `to_entries`, a write's right
//! side), the pipe after it ran on the owned-value route, once per value, so a union after a stage
//! with several outputs came out node-major: `[1, 2, 3] | [.[] | (., 0)]` was `[1,0,2,0,3,0]`.
//! yq runs a pipe a stage at a time over its whole context list, branch-major, as the document
//! route already did. Every yq row is captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

const X: &str = "x: [3, 1, 2]\nm: {b: 2, a: 1}\ns: \"a,b,c\"\n";

/// `(filter, flags, stdout)` over [`X`]: yq exits 0 with this output.
const BRANCH_MAJOR: &[(&str, &[&str], &str)] = &[
    ("[1, 2, 3] | [.[] | (., 0)]", &[], "[1,2,3,0,0,0]\n"),
    (".x | sort | [.[] | (., 0)]", &[], "[1,2,3,0,0,0]\n"),
    (
        ".x | sort | [.[] | ((., 1), 0)]",
        &[],
        "[1,2,3,1,1,1,0,0,0]\n",
    ),
    (
        ".x | sort | [.[] | (., 0) | (., 9)]",
        &[],
        "[1,2,3,0,0,0,9,9,9,9,9,9]\n",
    ),
    (".x | sort | [first(.[] | (., 0))]", &[], "[1]\n"),
    (
        ".x | map(. + 1) | [.[] | select(. != 2) | (., 0)]",
        &[],
        "[4,3,0,0]\n",
    ),
    (
        ".m | to_entries | [.[] | (.key, .value)]",
        &[],
        "[\"b\",\"a\",2,1]\n",
    ),
    (".m | keys | [.[] | (., 0)]", &[], "[\"b\",\"a\",0,0]\n"),
    (
        "{\"a\": 1, \"b\": 2} | [.[] | (., [.])]",
        &[],
        "[1,2,[1],[2]]\n",
    ),
    (
        ".x | sort | [.[] | ({\"k\": .}, .)]",
        &[],
        "[{\"k\":1},{\"k\":2},{\"k\":3},1,2,3]\n",
    ),
    (".x | sort | [.[] | (., 0)] | length", &[], "6\n"),
    (".x | sort | [(.[] | (., 0)), 7]", &[], "[1,2,3,0,0,0,7]\n"),
    ("[.x | sort] | [.[] | .[] | (., 0)]", &[], "[1,2,3,0,0,0]\n"),
    (
        ".s | split(\",\") | [.[] | (., 0) | tostring]",
        &[],
        "[\"a\",\"b\",\"c\",\"0\",\"0\",\"0\"]\n",
    ),
    (
        "[.x[]] | [.[] | (type, .)]",
        &[],
        "[\"!!int\",\"!!int\",\"!!int\",3,1,2]\n",
    ),
    (
        ".x | sort | {\"r\": [.[] | (., 0)]}",
        &[],
        "{\"r\":[1,2,3,0,0,0]}\n",
    ),
    (".x | sort | [.[] | [(., 0)]]", &[], "[[1,0],[2,0],[3,0]]\n"),
    (
        ".x | sort | [.[] | with_dtf(\"2006\"; ., 0)]",
        &[],
        "[1,2,3,0,0,0]\n",
    ),
    (
        "[with_dtf(\"2006\"; .x | sort | .[] | (. + 1, 0))]",
        &[],
        "[2,3,4,0,0,0]\n",
    ),
    (".x | sort | .[] | (., 0)", &[], "1\n2\n3\n0\n0\n0\n"),
    // A write's right side runs on the owned-value route too.
    (".y = [.x[] | (. + 1, 0)] | .y", &[], "[4,2,3,0,0,0]\n"),
    (".y = [.x[] | ({}, {})] | .y", &[], "[{},{}]\n"),
    (".y += [.x[] | ({}, {})] | .y", &[], "[{},{}]\n"),
    (".x |= [.[] | ({}, {})] | .x", &[], "[{},{}]\n"),
    (".x |= (sort | [.[] | (., 0)]) | .x", &[], "[1,2,3,0,0,0]\n"),
    // Default YAML output.
    (
        ".x | sort | [.[] | (., 0)]",
        &["-o", "yaml"],
        "- 1\n- 2\n- 3\n- 0\n- 0\n- 0\n",
    ),
    (
        ".m | to_entries | [.[] | (.key, .value)]",
        &["-o", "yaml"],
        "- b\n- a\n- 2\n- 1\n",
    ),
];

#[test]
fn a_union_after_a_built_value_is_branch_major_8111() -> Result<()> {
    for (filter, flags, want) in BRANCH_MAJOR {
        let mut args: Vec<&str> = vec!["-o", "json", "-I0"];
        args.extend_from_slice(flags);
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, X, &args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want, "", 0),
            "{filter} {flags:?}"
        );
    }
    Ok(())
}

#[test]
fn an_error_in_a_branch_raises_before_any_output_8111() -> Result<()> {
    for (filter, error) in [
        (".x | sort | [.[] | (., error(\"boom\"))]", "Error: boom\n"),
        (".x | sort | [.[] | (error(\"e1\"), .)]", "Error: e1\n"),
        (".x | sort | .[] | (., error(\"boom\"))", "Error: boom\n"),
        (
            "[.x | sort | .[] | (., 0)] | .[] | (., error(\"z\"))",
            "Error: z\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, X, &["-o", "json"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", error, 1),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn every_document_and_eval_all_8111() -> Result<()> {
    let input = "x: [2, 1]\n---\nx: [9]\n";
    let filter = ".x | sort | [.[] | (., 0)]";
    let (stdout, _, code) = run_yq_stdin_with_stderr(filter, input, &["-o", "json", "-I0"])?;
    assert_eq!((stdout.as_str(), code), ("[1,2,0,0]\n[9,0]\n", 0));
    let (stdout, _, code) = run_yq_stdin_with_stderr(filter, input, &["ea", "-o", "json", "-I0"])?;
    assert_eq!((stdout.as_str(), code), ("[1,2,0,0]\n[9,0]\n", 0));
    let (stdout, _, code) =
        run_yq_stdin_with_stderr(&format!("[{filter}]"), input, &["ea", "-o", "json", "-I0"])?;
    assert_eq!((stdout.as_str(), code), ("[[1,2,0,0],[9,0]]\n", 0));
    Ok(())
}

/// The values keep the presentation they had: a sorted copy of a node prints as it did before,
/// only the order moves. yq keeps `&anc 5 # c`, `!!str 7` and `*anc` there
/// (`- &anc 5 # c\n- !!str 7\n- *anc\n- "q"\n- 0\n...`), on main as well as here.
#[test]
fn presentation_is_unchanged_8111() -> Result<()> {
    let input = "y:\n  - &anc 5   # c\n  - !!str 7\n  - *anc\n  - \"q\"\n";
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".y | sort | [.[] | (., 0)]", input, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("- 5\n- 5\n- \"7\"\n- q\n- 0\n- 0\n- 0\n- 0\n", "", 0)
    );
    Ok(())
}

/// A pipe that reads where a node stands is branch-major too since #8052, on the owned identity
/// route: yq answers `[0,1,2,0,0,0]`.
#[test]
fn a_pipe_that_reads_a_position_is_branch_major_8052() -> Result<()> {
    let (stdout, _, code) =
        run_yq_stdin_with_stderr(".x | sort | [.[] | (key, 0)]", X, &["-o", "json", "-I0"])?;
    assert_eq!((stdout.as_str(), code), ("[0,1,2,0,0,0]\n", 0));
    Ok(())
}

/// Kept once per value: a pipe with an effect prints as before (`--jq-extensions`, which yq does
/// not have), and one that calls a `def`.
#[test]
fn a_pipe_with_an_effect_or_a_def_keeps_its_order_8111() -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "[1, 2, 3] | [.[] | (debug, 0)]",
        X,
        &["--jq-extensions", "-o", "json", "-I0"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (
            "[1,0,2,0,3,0]\n",
            "[\"DEBUG:\",1]\n[\"DEBUG:\",2]\n[\"DEBUG:\",3]\n",
            0
        )
    );
    let (stdout, _, code) = run_yq_stdin_with_stderr(
        "def f: .; [1, 2, 3] | [.[] | (f, 0)]",
        X,
        &["--jq-extensions", "-o", "json", "-I0"],
    )?;
    assert_eq!((stdout.as_str(), code), ("[1,0,2,0,3,0]\n", 0));
    Ok(())
}

/// Under `--jq-extensions` a generator around such a pipe reads it as the document route does
/// (`[limit(2; .x[] | (., 0))]` is `[1,2]` there too).
#[test]
fn jq_extensions_follow_the_document_route_8111() -> Result<()> {
    for (filter, want) in [
        ("[1, 2, 3] | [limit(2; .[] | (., 0))]", "[1,2]\n"),
        (
            "[1, 2, 3] | [foreach (.[] | (., 10)) as $x (0; . + $x)]",
            "[1,3,6,16,26,36]\n",
        ),
        (
            "[1, 2, 3] | reduce (.[] | (., 10)) as $x (0; . + $x)",
            "36\n",
        ),
    ] {
        let (stdout, _, code) =
            run_yq_stdin_with_stderr(filter, X, &["--jq-extensions", "-o", "json", "-I0"])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

/// Kept once per value: a pipe that holds a generator `--jq-extensions` adds, which the walk would
/// run to its end before a `limit` around the pipe could stop it, or an `eval`.
#[test]
fn a_pipe_with_a_generator_keeps_its_order_8111() -> Result<()> {
    for (filter, want) in [
        ("[1] | [limit(3; .[] | repeat(.) | (., 0))]", "[1,0,1]\n"),
        ("[1, 2] | [.[] | range(.) | (., 9)]", "[0,9,0,9,1,9]\n"),
        (
            "[[1], [2]] | [.[] | recurse | (., 0)]",
            "[[1],0,1,0,[2],0,2,0]\n",
        ),
        ("[1, 2] | [.[] | eval(\".\") | (., 0)]", "[1,0,2,0]\n"),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, X, &["--jq-extensions", "-o", "json", "-I0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// `succinctly jq` is unchanged: jq runs a pipe once per value.
#[test]
fn jq_is_unchanged_8111() -> Result<()> {
    let (stdout, code) = run_jq_stdin("[1, 2, 3] | [.[] | (., 0)]", "null", &["-c"])?;
    assert_eq!((stdout.as_str(), code), ("[1,0,2,0,3,0]\n", 0));
    let (stdout, code) = run_jq_stdin("[3, 1, 2] | sort | [first(.[] | (., 0))]", "null", &["-c"])?;
    assert_eq!((stdout.as_str(), code), ("[1]\n", 0));
    Ok(())
}
