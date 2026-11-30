//! #8119: the decline #8076 added for a `with_dtf` scope whose list a later stage reads the
//! position of (`ScopesDeclined`) no longer reaches a scope inside a collect (`[...]`) or an
//! object construction that stands between the scope and the reader. Such a construction builds a
//! new node whose members stand at their own index or key (`{"a": .x[0]} | .a | path` is `["a"]`
//! in yq), so the scope hands the reader nothing of its own and runs over its whole context list,
//! branch-major, as yq's `withDateTimeFormat` does. The decline still covers a scope whose own
//! outputs reach the reader, also one after a construction in the same pipe.
//!
//! Every row was captured from yq v4.53.3 under `TZ=UTC`, over `x: [[1, 2, 3]]`.

use std::process::{Command, Stdio};

use anyhow::Result;

const XS: &str = "x: [[1, 2, 3]]\n";

/// (filter, yq's `-o json -I0` stdout) over [`XS`], each with exit status 0 and nothing on stderr.
const ROWS: &[(&str, &str)] = &[
    // The issue's row: a collect in a union branch, read by a position reader after the union.
    (
        "[.x[] | ([.[] | with_dtf(\"2006\"; . + 1, 0)], 5) | select(path | length >= 0)]",
        "[[2,3,4,0,0,0],5]\n",
    ),
    (
        "[.x[] | ([.[] | with_dtf(\"2006\"; tostring, 1)], 5) | select(path | length >= 0)]",
        "[[\"1\",\"2\",\"3\",1,1,1],5]\n",
    ),
    // The collect as the second branch, beside `.`, nested, and under an object.
    (
        "[.x[] | (5, [.[] | with_dtf(\"2006\"; . + 1, 0)]) | select(path | length >= 0)]",
        "[5,[2,3,4,0,0,0]]\n",
    ),
    (
        "[.x[0] | ([.[] | with_dtf(\"2006\"; . + 1, 0) | (., 7)], ., 5) | select(path | length >= 0)]",
        "[[2,3,4,0,0,0,7,7,7,7,7,7],[1,2,3],5]\n",
    ),
    (
        "[.x[] | ([[.[] | with_dtf(\"2006\"; . + 1, 0)]], 5) | select(path | length >= 0)]",
        "[[[2,3,4,0,0,0]],5]\n",
    ),
    (
        "[.x[] | ({\"a\": [.[] | with_dtf(\"2006\"; . + 1, 0)]}, 5) | select(path | length >= 0)]",
        "[{\"a\":[2,3,4,0,0,0]},5]\n",
    ),
    // An object entry without a collect: one object per answer, in the scope's order.
    (
        "[.x[0] | ({\"a\": (.[] | with_dtf(\"2006\"; . + 1, 0))}, 5) | select(path | length >= 0)]",
        "[{\"a\":2},{\"a\":3},{\"a\":4},{\"a\":0},{\"a\":0},{\"a\":0},5]\n",
    ),
    // A collect read after the construction, and bound to a variable.
    (
        "[.x[] | ([.[] | with_dtf(\"2006\"; tostring, 1)] | .[], ., 5) | select(path | length >= 0)]",
        "[\"1\",\"2\",\"3\",1,1,1,[1,2,3],5]\n",
    ),
    (
        "[.x[0] | (5, [.[] | with_dtf(\"2006\"; (. + 1, 0) | tostring)] as $v | $v) | select(path | length >= 0)]",
        "[5,[\"2\",\"3\",\"4\",\"0\",\"0\",\"0\"]]\n",
    ),
    // A metadata reader after the union lifts the same way.
    (
        "[.x[] | ([.[] | with_dtf(\"2006\"; tostring, 1)], 5) | line]",
        "[0,0]\n",
    ),
];

#[test]
fn collect_and_object_lift_the_scope_decline_8119() -> Result<()> {
    for (filter, yq) in ROWS {
        let got = run("yq", &["-o", "json", "-I0"], filter, XS)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (*yq, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// The same under `--eval-all`, and in place: yq writes `x: [[2, 3, 4, 0, 0, 0]]`.
#[test]
fn eval_all_and_in_place_8119() -> Result<()> {
    let got = run(
        "yq",
        &["ea", "-o", "json", "-I0"],
        "[.x[] | ([.[] | with_dtf(\"2006\"; . + 1, 0)], 5) | select(path | length >= 0)]",
        XS,
    )?;
    assert_eq!(
        (got.0.as_str(), got.1.as_str(), got.2),
        ("[[2,3,4,0,0,0],5]\n", "", 0)
    );
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("in.yaml");
    std::fs::write(&file, XS)?;
    let status = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i"])
        .arg(".x[] |= (([.[] | with_dtf(\"2006\"; . + 1, 0)], 5) | select(path | length >= 0))")
        .arg(&file)
        .env("TZ", "UTC")
        .status()?;
    assert!(status.success());
    assert_eq!(std::fs::read_to_string(&file)?, "x: [[2, 3, 4, 0, 0, 0]]\n");
    Ok(())
}

/// A scope whose own outputs reach the reader still declines, also one after a construction in
/// the same pipe or the same branch, and so do one with a reader inside the collect and one in an
/// `as` binding's source. Each row prints what it printed before #8119; yq's answer is in the
/// comment.
#[test]
fn reader_of_the_scope_still_declines_8119() -> Result<()> {
    for (filter, here) in [
        // yq: `[["k"],["k"],[],[],[]]`.
        (
            "[.x[] | (({\"k\": (1, 2)} | with_dtf(\"2006\"; .k + 1, 0)), 5) | path]",
            "[[],[],[],[],[]]\n",
        ),
        // The object's outputs reach the call in the same branch, which the decline still covers
        // (yq: `[2,3,0,0,5]`).
        (
            "[.x[] | (({\"k\": (1, 2)} | with_dtf(\"2006\"; .k + 1, 0)), 5) | select(path | length >= 0)]",
            "[2,0,3,0,5]\n",
        ),
        // yq: `[["x",0,0],[],[]]`.
        (
            "[.x[] | (([.[]] | with_dtf(\"2006\"; .[0] + 1, 0)), 5) | path]",
            "[[],[],[]]\n",
        ),
        // yq: `[5,[["x",0,0],["x",0,1],["x",0,2],[],[],[]]]`.
        (
            "[.x[] | (5, [.[] | with_dtf(\"2006\"; tostring, 1) | path]) | select(true)]",
            "[5,[[\"x\",0,0],[\"x\",0,0],[\"x\",0,1],[\"x\",0,1],[\"x\",0,2],[\"x\",0,2]]]\n",
        ),
        // A call in an `as` binding's source is still declined (yq: `[[2],[3],[4],[0],[0],[0],5]`).
        (
            "[.x[0] | ((.[] | with_dtf(\"2006\"; . + 1, 0)) as $v | [$v], 5) | select(path | length >= 0)]",
            "[[2],[0],[3],[0],[4],[0],5]\n",
        ),
        // A collect in a union branch has no position here, before and after #8119 (yq:
        // `[["x",0],[]]`); its members are the scope's, branch-major.
        (
            "[.x[] | ([.[] | with_dtf(\"2006\"; . + 1, 0)], 5) | path]",
            "[[],[]]\n",
        ),
    ] {
        let got = run("yq", &["-o", "json", "-I0"], filter, XS)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (here, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// `succinctly jq` shares the evaluator and has no `with_dtf` scope: a collect and an object in a
/// union branch answer as jq's depth-first union does.
#[test]
fn jq_is_unchanged_8119() -> Result<()> {
    for (filter, jq) in [
        (
            "[.x[] | ([.[] | (. + 1, 0)], 5) | select(path(.) | length >= 0)]",
            "[[2,0,3,0,4,0],5]\n",
        ),
        (
            "[.x[0] | ({\"a\": (.[] | (. + 1, 0))}, 5)]",
            "[{\"a\":2},{\"a\":0},{\"a\":3},{\"a\":0},{\"a\":4},{\"a\":0},5]\n",
        ),
    ] {
        let got = run("jq", &["-c"], filter, "{\"x\": [[1, 2, 3]]}\n")?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (jq, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

fn run(tool: &str, args: &[&str], filter: &str, stdin: &str) -> Result<(String, String, i32)> {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg(tool)
        .args(args)
        .arg(filter)
        .env("TZ", "UTC")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(stdin.as_bytes())?;
    let output = child.wait_with_output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code().unwrap_or(-1),
    ))
}
