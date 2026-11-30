//! #8210: an `as` whose body reads where a node stands binds the values of a source with a union,
//! a `with_dtf` or a computed stage in it at the positions yq gives them, in yq's order. yq runs an
//! `as` source over a list like any pipe: a union is branch-major over it, `with_dtf(L; E)` runs
//! `E` over it under the layout, and a value computed from a node (`. + 1`, `[.]`) stands where
//! that node stood. An `as` evaluated on its own (the body of a collect or an object entry, or the
//! whole program) bound such a value at no position, and an `as` that is a stage of a pipe reading
//! a position ran a union in its source once per node.
//!
//! Every row was captured from yq v4.53.3 under `TZ=UTC`, over `x: [[1, 2, 3]]` unless it says
//! otherwise.

use std::process::{Command, Stdio};

use anyhow::Result;

const XS: &str = "x: [[1, 2, 3]]\n";

/// The six positions yq gives `.[] | with_dtf("2006"; ., . + 1)` (and the same union without the
/// `with_dtf`) over `.x[0]`.
const SIX: &str = "[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]";

/// (filter, yq's `-o json -I0` stdout) over [`XS`], each with exit status 0 and nothing on stderr.
fn rows() -> Vec<(&'static str, String)> {
    vec![
        // The issue's row, and the plain collect without the union.
        (
            "[.x[] | ([(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | path], 5) | select(path | length >= 0)]",
            format!("[[{SIX}],5]\n"),
        ),
        (
            "[.x[] | [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | path]]",
            format!("[[{SIX}]]\n"),
        ),
        // The same source without the `with_dtf`, and with a collect in a branch.
        (
            "[.x[] | [(.[] | (., . + 1)) as $v | $v | path]]",
            format!("[[{SIX}]]\n"),
        ),
        (
            "[.x[] | [(.[] | with_dtf(\"2006\"; ., [.])) as $v | $v | path]]",
            format!("[[{SIX}]]\n"),
        ),
        // `key`, `parent` and a select on the path, which kept only the nodes.
        (
            "[.x[] | [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | key]]",
            "[[0,1,2,0,1,2]]\n".to_owned(),
        ),
        (
            "[.x[] | [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | parent]]",
            "[[[1,2,3],[1,2,3],[1,2,3],[1,2,3],[1,2,3],[1,2,3]]]\n".to_owned(),
        ),
        (
            "[.x[] | [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | select(path|length>0)]]",
            "[[1,2,3,2,3,4]]\n".to_owned(),
        ),
        // Under an object, as an entry and around the collect, and after another binding.
        (
            "[.x[] | [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | {\"a\": ($v|path)}]]",
            "[[{\"a\":[\"x\",0,0]},{\"a\":[\"x\",0,1]},{\"a\":[\"x\",0,2]},{\"a\":[\"x\",0,0]},{\"a\":[\"x\",0,1]},{\"a\":[\"x\",0,2]}]]\n".to_owned(),
        ),
        (
            "[.x[] | {\"a\": [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | path]}]",
            format!("[{{\"a\":[{SIX}]}}]\n"),
        ),
        (
            "[(.x[0][] | (., . + 1)) as $v | 1 | $v | path]",
            format!("[{SIX}]\n"),
        ),
        // A computed source with no union, inside a collect, an object entry and at the root.
        (
            ".x[0] | [(.[] | . + 1) as $v | $v | path]",
            "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n".to_owned(),
        ),
        (
            ".x[0] | {\"a\": ((.[] | . + 1) as $v | $v | path)}",
            "{\"a\":[\"x\",0,0]}\n{\"a\":[\"x\",0,1]}\n{\"a\":[\"x\",0,2]}\n".to_owned(),
        ),
        (
            "(.x[0][] | . + 1) as $v | $v | path",
            "[\"x\",0,0]\n[\"x\",0,1]\n[\"x\",0,2]\n".to_owned(),
        ),
        (
            "(.x[0] | (., . + [4])) as $v | $v | path",
            "[\"x\",0]\n[\"x\",0]\n".to_owned(),
        ),
        (
            "[(.x[0] | to_entries | .[] | (., .value)) as $v | $v | path]",
            "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0,\"value\"],[\"x\",0,1,\"value\"],[\"x\",0,2,\"value\"]]\n".to_owned(),
        ),
        // An `as` stage of a pipe that reads a position: branch-major now, a literal at none,
        // also a literal in the `with_dtf` body, a union after the union and a select around it.
        (
            "[.x[] | (.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | path]",
            format!("[{SIX}]\n"),
        ),
        (
            "[.x[0] | (.[] | with_dtf(\"2006\"; ., 0)) as $v | $v | path]",
            "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[]]\n".to_owned(),
        ),
        (
            "[.x[0] | (.[] | with_dtf(\"2006\"; \"a\", . + 1)) as $v | $v | path]",
            "[[],[],[],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n".to_owned(),
        ),
        (
            "[.x[0] | (.[] | with_dtf(\"2006\"; ., (. + 1, 0))) as $v | $v | path]",
            format!("[{SIX},[],[],[]]\n"),
        ),
        (
            "[.x[0] | (.[] | (., 7) | (., . + 1)) as $v | $v | path]",
            "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[]]\n".to_owned(),
        ),
        (
            "[.x[0] | (.[] | select(. > 1) | (., 7)) as $v | $v | path]",
            "[[\"x\",0,1],[\"x\",0,2],[],[]]\n".to_owned(),
        ),
        (
            "[.x[0] | (.[] | (., 7) | select(. > 2)) as $v | $v | path]",
            "[[\"x\",0,2],[],[],[]]\n".to_owned(),
        ),
        (
            "[.x[0] | (.[] | (., . + 1)) as $v | $v | key]",
            "[0,1,2,0,1,2]\n".to_owned(),
        ),
        // A layout from a variable bound outside the source.
        (
            "\"2006\" as $l | [(.x[] | with_dtf($l; ., . + 1)) as $v | [$v | path]]",
            "[[[\"x\",0]],[[\"x\",0]]]\n".to_owned(),
        ),
        // Answers that were already yq's: navigation and a literal, a source over an empty list
        // (the walk's empty-context rule re-emits the literal), and a once-built stage.
        (
            "[.x[] | [(.[] | with_dtf(\"2006\"; ., 0)) as $v | $v | path]]",
            "[[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[]]]\n".to_owned(),
        ),
        (
            "[(.x[0][] | select(. > 5) | (., 0)) as $v | $v | path]",
            "[[]]\n".to_owned(),
        ),
        (
            "[.x[0] | (.[] | select(. > 5) | (., 0)) as $v | $v | path]",
            "[[]]\n".to_owned(),
        ),
        (
            "[(.x[0][] | (now, . + 1)) as $v | $v | path] | length",
            "4\n".to_owned(),
        ),
        (
            "[.x[0] | (.[] | . + 1 | (., 0)) as $v | $v | parent]",
            "[[1,2,3],[1,2,3],[1,2,3]]\n".to_owned(),
        ),
    ]
}

#[test]
fn as_source_binds_at_yqs_positions_8210() -> Result<()> {
    for (filter, yq) in rows() {
        let got = run("yq", &["-o", "json", "-I0"], filter, XS)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (yq.as_str(), "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Over two documents under `--eval-all`, each document's `as` binds its own nodes.
#[test]
fn eval_all_8210() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (one, two) = (dir.path().join("1.yaml"), dir.path().join("2.yaml"));
    std::fs::write(&one, XS)?;
    std::fs::write(&two, "x: [[4]]\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "ea", "-o", "json", "-I0"])
        .arg("[.x[] | [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | path]]")
        .args([&one, &two])
        .env("TZ", "UTC")
        .output()?;
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout)?,
        format!("[[{SIX}],[[\"x\",0,0],[\"x\",0,0]]]\n")
    );
    Ok(())
}

/// Shapes that keep the answer they had before #8210. Each row prints what it printed on main;
/// yq's answer is in the comment.
#[test]
fn shapes_left_as_they_were_8210() -> Result<()> {
    for (input, filter, here) in [
        // A union outside an `as`: the walk hands its computed values on with no position (yq:
        // every value placed).
        (
            XS,
            "[.x[] | .[] | (., . + 1) | path]",
            "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[]]\n",
        ),
        // A value the source's own route reads from the document (a flow sequence's text), which
        // the walk would read from a copy: the bind is left as it was (yq: `[["x",0],[]]`).
        (
            "x: [[1, 2], [3]]\n",
            "[(.x[0] | (tostring, 0)) as $v | $v | path]",
            "[[],[]]\n",
        ),
        // A source that reads a position itself (yq: `[["x",0,"0"],["x",0,"1"],["x",0,"2"],[],[],[],5]`).
        (
            XS,
            "[(.x[][] | (key, 0)) as $v | ($v | path), 5]",
            "[[],[],[],[],[],[],5]\n",
        ),
        // A `with_dtf` whose layout reads a node (yq: the six positions, branch-major).
        (
            XS,
            "[(.x[0][] | with_dtf(.; ., . + 1)) as $v | $v | path]",
            "[[],[],[],[],[],[]]\n",
        ),
        (
            XS,
            "[.x[0] | (.[] | with_dtf(.; ., . + 1)) as $v | $v | path]",
            "[[\"x\",0,0],[\"x\",0,0],[\"x\",0,1],[\"x\",0,1],[\"x\",0,2],[\"x\",0,2]]\n",
        ),
        // A once-built stage in the source, also as a `with_dtf` body (yq: `4` and `[[]]`).
        (
            XS,
            "[.x[0] | (.[] | (now, .)) as $v | $v | path] | length",
            "6\n",
        ),
        (
            XS,
            "[.x[0] | (.[] | with_dtf(\"2006\"; now)) as $v | $v | path]",
            "[[\"x\",0]]\n",
        ),
        // A head that may land on a missing key, in a source that reads a position (yq:
        // `[["x","0"],[]]`).
        (
            XS,
            "[.x | (.[0] | (key, 0)) as $v | ($v | path)]",
            "[[\"x\",0],[]]\n",
        ),
        // A write's right side (#8023; yq: `{"x":[[3,3,3,3,3,3]]}`).
        (
            XS,
            ".x[] |= [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | path | length]",
            "{\"x\":[[0,0,0,0,0,0]]}\n",
        ),
    ] {
        let got = run("yq", &["-o", "json", "-I0"], filter, input)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (here, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// An error in the source is raised as before, from the head and from a branch.
#[test]
fn source_errors_are_raised_8210() -> Result<()> {
    for (filter, message) in [
        (
            "[(.x[0][] | split(\",\") | (., 0)) as $v | $v | path]",
            "cannot split !!int",
        ),
        ("[(.x[0][] | (error(\"e\"), 1)) as $v | $v | path]", "e"),
    ] {
        let got = run("yq", &["-o", "json", "-I0"], filter, XS)?;
        assert_eq!(got.0, "", "{filter}");
        assert!(got.1.contains(message), "{filter}: {}", got.1);
        assert_ne!(got.2, 0, "{filter}");
    }
    Ok(())
}

/// In place, the write's right side is left as it was (yq writes `- - 0` ... `- 2`, six keys).
#[test]
fn in_place_8210() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("in.yaml");
    std::fs::write(&file, XS)?;
    let status = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i"])
        .arg(".y = [.x[] | [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | key]]")
        .arg(&file)
        .env("TZ", "UTC")
        .status()?;
    assert!(status.success());
    assert_eq!(
        std::fs::read_to_string(&file)?,
        "x: [[1, 2, 3]]\ny:\n  - []\n"
    );
    Ok(())
}

/// `succinctly jq` shares the evaluator and has no list walk: a union in an `as` source runs
/// once per value, depth-first, as in jq 1.7.1.
#[test]
fn jq_is_unchanged_8210() -> Result<()> {
    for (input, filter, jq) in [
        (
            "{\"x\": [[1, 2, 3]]}\n",
            "[.x[] | [(.[] | (., . + 1)) as $v | $v]]",
            "[[1,2,2,3,3,4]]\n",
        ),
        (
            "{\"x\": {\"a\": [1], \"b\": 2}}\n",
            "(.x[] | (tostring, .)) as $v | [$v]",
            "[\"[1]\"]\n[[1]]\n[\"2\"]\n[2]\n",
        ),
        (
            "{\"x\": [{\"a\": 1}, {\"a\": 2}]}\n",
            "(.x[] | (., .)) as $v | $v",
            "{\"a\":1}\n{\"a\":1}\n{\"a\":2}\n{\"a\":2}\n",
        ),
    ] {
        let got = run("jq", &["-c"], filter, input)?;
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
