//! #8210: an `as` whose body reads the variable's position (`$v | path`, `$v | key`) binds a source
//! of navigation followed by `.`, a literal, `. OP literal` or `[.]`, or by a union of those, alone
//! or inside a `with_dtf` whose layout reads no node, at the positions yq gives its values, in yq's
//! order. yq runs an `as` source over a list like any pipe: a union is branch-major over it,
//! `with_dtf(L; E)` runs `E` over it under the layout, and a value computed from a node (`. + 1`,
//! `[.]`) stands where that node stood. Any other source or body keeps the bind it had.
//!
//! Every row was captured from yq v4.53.3 under `TZ=UTC`, over `x: [[1, 2, 3]]` unless it says
//! otherwise.

use std::process::{Command, Stdio};

use anyhow::Result;

const XS: &str = "x: [[1, 2, 3]]\n";

/// (filter, yq's `-o json -I0` stdout) over [`XS`], each with exit status 0 and nothing on stderr.
const FIXED: &[(&str, &str)] = &[
    (
        "[.x[] | ([(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | path], 5) | select(path | length >= 0)]",
        "[[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]],5]\n",
    ),
    (
        "[.x[] | [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | path]]",
        "[[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]]\n",
    ),
    (
        "[.x[] | [(.[] | (., . + 1)) as $v | $v | path]]",
        "[[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]]\n",
    ),
    (
        "[.x[] | [(.[] | with_dtf(\"2006\"; ., [.])) as $v | $v | path]]",
        "[[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]]\n",
    ),
    (
        "[.x[] | [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | key]]",
        "[[0,1,2,0,1,2]]\n",
    ),
    (
        "[.x[] | [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | {\"a\": ($v|path)}]]",
        "[[{\"a\":[\"x\",0,0]},{\"a\":[\"x\",0,1]},{\"a\":[\"x\",0,2]},{\"a\":[\"x\",0,0]},{\"a\":[\"x\",0,1]},{\"a\":[\"x\",0,2]}]]\n",
    ),
    (
        "[.x[] | {\"a\": [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | path]}]",
        "[{\"a\":[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]}]\n",
    ),
    (
        "[(.x[0][] | (., . + 1)) as $v | 1 | $v | path]",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n",
    ),
    (
        ".x[0] | [(.[] | . + 1) as $v | $v | path]",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n",
    ),
    (
        ".x[0] | {\"a\": ((.[] | . + 1) as $v | $v | path)}",
        "{\"a\":[\"x\",0,0]}\n{\"a\":[\"x\",0,1]}\n{\"a\":[\"x\",0,2]}\n",
    ),
    (
        "(.x[0][] | . + 1) as $v | $v | path",
        "[\"x\",0,0]\n[\"x\",0,1]\n[\"x\",0,2]\n",
    ),
    (
        "[(.x[0][] | . * 2) as $v | $v | path]",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n",
    ),
    (
        "[(.x[0][] | (., \"z\", [.])) as $v | $v | path | length]",
        "[3,3,3,0,0,0,3,3,3]\n",
    ),
    (
        "[.x[] | (.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | path]",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n",
    ),
    (
        "[.x[0] | (.[] | with_dtf(\"2006\"; \"a\", . + 1)) as $v | $v | path]",
        "[[],[],[],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n",
    ),
    (
        "[.x[0] | (.[] | (., . + 1)) as $v | $v | key]",
        "[0,1,2,0,1,2]\n",
    ),
    (
        "\"2006\" as $l | [(.x[] | with_dtf($l; ., . + 1)) as $v | [$v | path]]",
        "[[[\"x\",0]],[[\"x\",0]]]\n",
    ),
    (
        "[(.x[0][] | (., . / 0)) as $v | $v | path]",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n",
    ),
];

#[test]
fn as_source_binds_at_yqs_positions_8210() -> Result<()> {
    for (filter, yq) in FIXED {
        let got = run("yq", &["-o", "json", "-I0"], filter, XS)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (*yq, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Shapes that keep the answer they had before #8210 (each row prints what it printed on main),
/// with yq's answer where it differs.
const KEPT: &[(&str, &str, &str)] = &[
    (
        "[.x[0] | (.[] | with_dtf(\"2006\"; ., 0)) as $v | $v | path]",
        "[[\"x\",0,0],[],[\"x\",0,1],[],[\"x\",0,2],[]]\n",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[]]\n",
    ),
    (
        "[.x[] | [(.[] | with_dtf(\"2006\"; ., 0)) as $v | $v | path]]",
        "[[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[]]]\n",
        "[[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[]]]\n",
    ),
    (
        "[(.x[0][] | select(. > 5) | (., 0)) as $v | $v | path]",
        "[[]]\n",
        "[[]]\n",
    ),
    (
        "[.x[0] | (.[] | select(. > 5) | (., 0)) as $v | $v | path]",
        "[[]]\n",
        "[[]]\n",
    ),
    (
        "[(.x[0][] | (now, . + 1)) as $v | $v | path] | length",
        "4\n",
        "4\n",
    ),
    (
        "[.x[0] | (.[] | . + 1 | (., 0)) as $v | $v | parent]",
        "[[1,2,3],[1,2,3],[1,2,3]]\n",
        "[[1,2,3],[1,2,3],[1,2,3]]\n",
    ),
    (
        "(.x[0] | (., . + [4])) as $v | $v | path",
        "[\"x\",0]\n[]\n",
        "[\"x\",0]\n[\"x\",0]\n",
    ),
    (
        "[(.x[0] | to_entries | .[] | (., .value)) as $v | $v | path]",
        "[[],[],[],[],[],[]]\n",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0,\"value\"],[\"x\",0,1,\"value\"],[\"x\",0,2,\"value\"]]\n",
    ),
    (
        "[.x[0] | (.[] | (., 7) | (., . + 1)) as $v | $v | path]",
        "[[\"x\",0,0],[\"x\",0,0],[],[],[\"x\",0,1],[\"x\",0,1],[],[],[\"x\",0,2],[\"x\",0,2],[],[]]\n",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[]]\n",
    ),
    (
        "[.x[0] | (.[] | select(. > 1) | (., 7)) as $v | $v | path]",
        "[[\"x\",0,1],[],[\"x\",0,2],[]]\n",
        "[[\"x\",0,1],[\"x\",0,2],[],[]]\n",
    ),
    (
        "[.x[0] | (.[] | with_dtf(\"2006\"; ., (. + 1, 0))) as $v | $v | path]",
        "[[\"x\",0,0],[\"x\",0,0],[\"x\",0,0],[\"x\",0,1],[\"x\",0,1],[\"x\",0,1],[\"x\",0,2],[\"x\",0,2],[\"x\",0,2]]\n",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[]]\n",
    ),
    (
        "[.x[] | [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | parent]]",
        "[[[1,2,3],[1,2,3],[1,2,3]]]\n",
        "[[[1,2,3],[1,2,3],[1,2,3],[1,2,3],[1,2,3],[1,2,3]]]\n",
    ),
    (
        "[.x[] | [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | select(path|length>0)]]",
        "[[1,2,3]]\n",
        "[[1,2,3,2,3,4]]\n",
    ),
    (
        "[.x[] | .[] | (., . + 1) | path]",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[]]\n",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n",
    ),
    (
        "[(.x[][] | (key, 0)) as $v | ($v | path), 5]",
        "[[],[],[],[],[],[],5]\n",
        "[[\"x\",0,\"0\"],[\"x\",0,\"1\"],[\"x\",0,\"2\"],[],[],[],5]\n",
    ),
    (
        "[(.x[0][] | with_dtf(.; ., . + 1)) as $v | $v | path]",
        "[[],[],[],[],[],[]]\n",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n",
    ),
    (
        "[.x[0] | (.[] | with_dtf(.; ., . + 1)) as $v | $v | path]",
        "[[\"x\",0,0],[\"x\",0,0],[\"x\",0,1],[\"x\",0,1],[\"x\",0,2],[\"x\",0,2]]\n",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n",
    ),
    (
        "[.x[0] | (.[] | (now, .)) as $v | $v | path] | length",
        "6\n",
        "4\n",
    ),
    (
        "[.x[0] | (.[] | with_dtf(\"2006\"; now)) as $v | $v | path]",
        "[[\"x\",0]]\n",
        "[[]]\n",
    ),
    (
        "[.x | (.[0] | (key, 0)) as $v | ($v | path)]",
        "[[\"x\",0],[]]\n",
        "[[\"x\",\"0\"],[]]\n",
    ),
    (
        ".x[] |= [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | path | length]",
        "{\"x\":[[0,0,0,0,0,0]]}\n",
        "{\"x\":[[3,3,3,3,3,3]]}\n",
    ),
];

#[test]
fn other_shapes_keep_their_bind_8210() -> Result<()> {
    for (filter, here, yq) in KEPT {
        let got = run("yq", &["-o", "json", "-I0"], filter, XS)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (*here, "", 0),
            "{filter} (yq: {yq})"
        );
    }
    // A value the source's own route reads from the document (a flow sequence's `tostring`) is
    // not one of the shape's stages (yq: `[["x",0],[]]`).
    let got = run(
        "yq",
        &["-o", "json", "-I0"],
        "[(.x[0] | (tostring, 0)) as $v | $v | path]",
        "x: [[1, 2], [3]]\n",
    )?;
    assert_eq!((got.0.as_str(), got.2), ("[[],[]]\n", 0));
    Ok(())
}

/// Sources whose navigation lands on a missing index or on no node at all keep their bind, and so
/// does one whose head may land on a missing key in a pipe that reads a position, which answers as
/// yq does.
#[test]
fn navigation_edges_8210() -> Result<()> {
    for (input, filter, here) in [
        // A missing index (yq: `[["x",5],["x",5]]`).
        (XS, "[(.x[5] | (., . + 1)) as $v | $v | path]", "[[],[]]\n"),
        (XS, "[(.x[0][][] | (., . + 1)) as $v | $v | path]", "[]\n"),
        (
            "x: [[]]\n",
            "[(.x[0][] | (., . + 1)) as $v | $v | path]",
            "[]\n",
        ),
        (
            "x: [[]]\n",
            "[.x[0] | (.[] | (., . + 1)) as $v | $v | path]",
            "[]\n",
        ),
        (
            XS,
            "[.x | (.[0] | (., . + 1)) as $v | $v | path]",
            "[[\"x\",0],[\"x\",0]]\n",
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

/// The edges of the shape, each as yq answers it: a source with no navigation, a body that reads
/// only its own position, a nested pipe in a pipe stage's source, and a pipe stage's navigation
/// that iterates a scalar (no node; the body runs once with the variable unset).
#[test]
fn shape_edges_8210() -> Result<()> {
    for (filter, yq) in [
        (
            ".x[0][0] | [(., . + 1) as $v | $v | path]",
            "[[\"x\",0,0],[\"x\",0,0]]\n",
        ),
        (
            "[(.x[0][] | (., . + 1)) as $v | path]",
            "[[],[],[],[],[],[]]\n",
        ),
        (
            "[.x[0] | (.[] | (. | (., . + 1))) as $v | $v | path]",
            "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n",
        ),
        ("[.x[0][0] | (.[] | (., . + 1)) as $v | $v | path]", "[]\n"),
        (
            "[.x[0][0] | (.[] | (., . + 1)) as $v | [$v | path, path]]",
            "[[[\"x\",0,0]]]\n",
        ),
    ] {
        let got = run("yq", &["-o", "json", "-I0"], filter, XS)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (yq, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Default YAML output: a body that prints the variable keeps its bind, so the document's nodes
/// print as they stand (yq also prints the `[.]` values); one that reads only the position is
/// placed, and prints paths.
#[test]
fn yaml_output_keeps_the_nodes_presentation_8210() -> Result<()> {
    let flow = "x: [[[1, 2], {a: 1}, \"q\", 's']]\n";
    for (filter, here) in [
        (
            "(.x[0][] | (., [.])) as $v | $v | select(path | length > 0)",
            "[1, 2]\n{a: 1}\nq\ns\n",
        ),
        (
            "[(.x[0][] | (., [.])) as $v | $v | path]",
            "- - x\n  - 0\n  - 0\n- - x\n  - 0\n  - 1\n- - x\n  - 0\n  - 2\n- - x\n  - 0\n  - 3\n- - x\n  - 0\n  - 0\n- - x\n  - 0\n  - 1\n- - x\n  - 0\n  - 2\n- - x\n  - 0\n  - 3\n",
        ),
    ] {
        let got = run("yq", &[], filter, flow)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (here, "", 0),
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
        "[[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]],[[\"x\",0,0],[\"x\",0,0]]]\n"
    );
    Ok(())
}

/// An error in the source is raised as before, from the navigation and from a branch.
#[test]
fn source_errors_are_raised_8210() -> Result<()> {
    for (filter, message) in [
        (
            "[(.x[0][] | split(\",\") | (., 0)) as $v | $v | path]",
            "cannot split !!int",
        ),
        ("[(.x[0][] | (error(\"e\"), 1)) as $v | $v | path]", "e"),
        (
            "[(.x[0][] | (., . - \"a\")) as $v | $v | path]",
            "cannot be added",
        ),
        (
            "[(.x[0][] | . - \"a\") as $v | $v | path]",
            "cannot be added",
        ),
        (
            "[(.x[0][] | (., . + 1)) as $v | ($v | path) as $p | error(\"x\")]",
            "x",
        ),
        (
            "[(.x[0][] | . + 1) as $v | ($v | path) as $p | error(\"x\")]",
            "x",
        ),
        (
            "[(.x | .a | (., . + 1)) as $v | $v | path]",
            "Cannot index array",
        ),
    ] {
        let got = run("yq", &["-o", "json", "-I0"], filter, XS)?;
        assert_eq!(got.0, "", "{filter}");
        assert!(got.1.contains(message), "{filter}: {}", got.1);
        assert_ne!(got.2, 0, "{filter}");
    }
    Ok(())
}

/// In place, the write's right side is left as it was (#8023; yq writes six keys).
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
            "{\"x\": [[1, 2, 3]]}\n",
            "[.x[0][] | (., . + 1) as $v | $v | tostring]",
            "[\"1\",\"2\",\"2\",\"3\",\"3\",\"4\"]\n",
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
