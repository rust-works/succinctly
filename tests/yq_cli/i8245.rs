//! #8245: a union of leaves after navigation, read by `path`, `key` or `parent` right after it,
//! gives each value a leaf computed from a node (`. + 1`, `[.]`) the position of that node, as yq
//! does. yq runs the union over the list the navigation left, branch-major, and a value computed
//! from a node stands where that node stood; the context-list walk handed such a value on with no
//! position. Any other stage after the union, and any other union, keeps its answer.
//!
//! Every row was captured from yq v4.53.3, over `x: [[1, 2, 3]]` unless it says otherwise.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

const XS: &str = "x: [[1, 2, 3]]\n";

/// (filter, yq's `-o json -I0` stdout) over [`XS`], each with exit status 0 and nothing on stderr.
const FIXED: &[(&str, &str)] = &[
    (
        "[.x[] | .[] | (., . + 1) | path]",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n",
    ),
    (
        "[.x[] | .[] | (. + 1, .) | path]",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n",
    ),
    (
        "[.x[0][] | (., [.], 5) | path]",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[]]\n",
    ),
    ("[.x[0][] | (., . + 1) | key]", "[0,1,2,0,1,2]\n"),
    ("[.x[0][] | (., . * 2) | path | .[-1]]", "[0,1,2,0,1,2]\n"),
    (
        "[.x[0][] | (., . + 1) | parent | path]",
        "[[\"x\",0],[\"x\",0],[\"x\",0],[\"x\",0],[\"x\",0],[\"x\",0]]\n",
    ),
    (
        ".y = [.x[0][] | (., . + 1) | path] | .y",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n",
    ),
];

#[test]
fn computed_union_values_stand_at_their_nodes_8245() -> Result<()> {
    for (filter, want) in FIXED {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, XS, &["-o", "json", "-I0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// `parent` of a computed value is the document node's parent, printed with its own presentation
/// (flow style here), as yq prints it.
#[test]
fn parent_prints_the_document_node_8245() -> Result<()> {
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".x[0][] | (., . + 1) | parent", XS, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("[1, 2, 3]\n".repeat(6).as_str(), "", 0)
    );
    Ok(())
}

/// Map members: `key` of a computed value is its node's key.
#[test]
fn map_members_8245() -> Result<()> {
    let input = "x:\n  - a: 1\n    \"b\": 2\n";
    for (filter, want) in [
        (
            "[.x[0][] | (., . + 1) | path]",
            "[[\"x\",0,\"a\"],[\"x\",0,\"b\"],[\"x\",0,\"a\"],[\"x\",0,\"b\"]]\n",
        ),
        (
            "[.x[0][] | (. + 1, .) | key]",
            "[\"a\",\"b\",\"a\",\"b\"]\n",
        ),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, input, &["-o", "json", "-I0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Every document, and `--eval-all`.
#[test]
fn every_document_and_eval_all_8245() -> Result<()> {
    let input = "x: [1, 2]\n---\nx: [3]\n";
    let filter = "[.x[] | (., . + 1) | path]";
    let (stdout, _, code) = run_yq_stdin_with_stderr(filter, input, &["-o", "json", "-I0"])?;
    assert_eq!(
        (stdout.as_str(), code),
        (
            "[[\"x\",0],[\"x\",1],[\"x\",0],[\"x\",1]]\n[[\"x\",0],[\"x\",0]]\n",
            0
        )
    );
    let (stdout, _, code) = run_yq_stdin_with_stderr(filter, input, &["ea", "-o", "json", "-I0"])?;
    assert_eq!(
        (stdout.as_str(), code),
        (
            "[[\"x\",0],[\"x\",1],[\"x\",0],[\"x\",1],[\"x\",0],[\"x\",0]]\n",
            0
        )
    );
    Ok(())
}

/// An error in a computed branch still ends the union before anything is read, as on main (yq
/// raises it too, naming the position: `cannot be added to a !!map (x[0])`).
#[test]
fn an_error_in_a_branch_still_raises_8245() -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "[.x[] | (., . + 1) | path]",
        "x: [{a: 1}]\n",
        &["-o", "json", "-I0"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("", "Error: !!int () cannot be added to a !!map ()\n", 1)
    );
    Ok(())
}

/// (filter, succinctly's `-o json -I0` stdout, yq's) over [`XS`]: every other shape keeps the
/// answer it had, also where yq places the computed values too. A literal stands nowhere in both.
const KEPT: &[(&str, &str, &str)] = &[
    (
        "[.x[0][] | (., . + 1) | select(path | length > 0)]",
        "[1,2,3]\n",
        "[1,2,3,2,3,4]\n",
    ),
    (
        "[.x[0][] | (., . + 1) | tostring | path]",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[]]\n",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n",
    ),
    (
        "[.x[0][] | (., . + 1) | (path, key)]",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[],[],[],0,1,2]\n",
        "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],[\"x\",0,0],[\"x\",0,1],[\"x\",0,2],0,1,2,0,1,2]\n",
    ),
    (
        "[.x[0][] | select(. > 1) | (., . + 1) | path]",
        "[[\"x\",0,1],[\"x\",0,2],[],[]]\n",
        "[[\"x\",0,1],[\"x\",0,2],[\"x\",0,1],[\"x\",0,2]]\n",
    ),
    (
        "[.x[0][] | (5, \"a\") | path]",
        "[[],[],[],[],[],[]]\n",
        "[[],[],[],[],[],[]]\n",
    ),
    ("[.x[0][] | (., . + 1) | $__loc__]", "[]\n", "[]\n"),
    (
        "[.x[] | .[] | (., . + 1)]",
        "[1,2,3,2,3,4]\n",
        "[1,2,3,2,3,4]\n",
    ),
];

#[test]
fn other_shapes_keep_their_answer_8245() -> Result<()> {
    for (filter, want, yq) in KEPT {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, XS, &["-o", "json", "-I0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want, "", 0),
            "{filter} (yq v4.53.3: {yq})"
        );
    }
    Ok(())
}

/// `succinctly jq` is unchanged.
#[test]
fn jq_is_unchanged_8245() -> Result<()> {
    let (stdout, code) = run_jq_stdin("[.[] | .[] | (., . + 1)]", "[[1,2]]", &["-c"])?;
    assert_eq!((stdout.as_str(), code), ("[1,2,2,3]\n", 0));
    Ok(())
}
