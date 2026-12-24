//! The right side of `=` and `op=` reads a slice and the `length` of an alias node as yq does
//! (#8519): the node itself, which has no members, and not its anchor's value.
//!
//! Every answer is yq v4.53.3's, except in [`what_is_not_read_as_yq_yet_8519`].

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str = "a: &x [1, 2, 3]\nb: *x\ns: &s hello\nt: *s\nn: &n\nu: *n\nm: {k: *x, l: [*x, 3]}\nc: z\ni: 5\n";

const JSON: &[&str] = &["-o=json", "-I=0"];

fn assert_answers(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        let got = (out.trim_end(), err.as_str(), code);
        assert_eq!(got, (*want, "", 0), "{filter}");
    }
    Ok(())
}

/// The issue's own rows, over its document.
#[test]
fn the_rows_of_the_issue_8519() -> Result<()> {
    let head = "k: 1\nn: 2\na: &s\n  - x # c0\n  - 'x' # c1\n  - \"x\" # c2\n  - x # c3\nb: *s\n";
    let doc = format!("{head}c: z\n");
    for (filter, c) in [
        (".c = (.b[1:] | .[0])", "null"),
        (".c = (.b[1:][1])", "null"),
        (".c = (.b[-2:] | .[0])", "null"),
        (".c = (.b | .[1:] | .[0])", "null"),
        (".c = (.b[1:])", "[]"),
        (".c = (.b[1:] | length)", "0"),
    ] {
        let (out, code) = run_yq_stdin(filter, &doc, &[])?;
        assert_eq!((out, code), (format!("{head}c: {c}\n"), 0), "{filter}");
    }
    let (out, err, code) = run_yq_stdin_with_stderr(".c = (.b[1:] | .[-1])", &doc, &[])?;
    let want = "Error: index [-1] out of range, array size is 0";
    assert_eq!(
        (out.as_str(), err.lines().next(), code),
        ("", Some(want), 1)
    );
    Ok(())
}

#[test]
fn a_right_side_reads_the_alias_node_8519() -> Result<()> {
    assert_answers(&[
        (".c = .b[1:] | .c", "[]"),
        (".c = .t[1:] | .c", "[]"),
        (".c = .u[1:] | .c", "[]"),
        (".c = (.t | length) | .c", "0"),
        (".c = .m.k[1:] | .c", "[]"),
        (".c = .m.l[-2][1:] | .c", "[]"),
        (".zz = (.b | length) | .zz", "0"),
        // Inside a construction or an operator, and below another stage.
        (".c = [.b[1:], .t[1:], (.u | length)] | .c", "[[],[],0]"),
        (".c = [.m.k, .b[1:]] | .c", "[[1,2,3],[]]"),
        (".c = [.b[1:] | .[]] | .c", "[]"),
        (".c = {\"v\": .b[1:]} | .c", "{\"v\":[]}"),
        (".c = (.b[1:] + [\"z\"]) | .c", "[\"z\"]"),
        (".c = (.b | length | . + 2) | .c", "2"),
        (".c = (.a[1:], .b[1:]) | .c", "[]"),
        (
            ".c = ((.b | length) == 0 and (.a | length) == 3) | .c",
            "true",
        ),
        (".c = (.b | [length, .[1]]) | .c", "[0,2]"),
        (
            ".c = (.m | {\"k\": (.k | length), \"s\": .k[1:]}) | .c",
            "{\"k\":0,\"s\":[]}",
        ),
        (".c = ((.m | .k) | (.[1:] | .[0])) | .c", "null"),
        // The alias itself as the target, and below a stage that steps into the document.
        (".b = .b[1:] | [.a, .b]", "[[1,2,3],[]]"),
        (
            ".m | .l[1] = (.k | length)",
            "{\"k\":[1,2,3],\"l\":[[1,2,3],0]}",
        ),
    ])
}

#[test]
fn a_compound_right_side_and_several_targets_8519() -> Result<()> {
    for (filter, line) in [
        (".i += (.b | length)", "i: 5"),
        (".i -= (.b[1:] | length)", "i: 5"),
        (".i += ((.b | length) + 4)", "i: 9"),
        ("(.c, .i) = (.b | length)", "c: 0"),
    ] {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert!(
            code == 0 && out.lines().any(|l| l == line),
            "{filter}: {out}"
        );
    }
    // `length` answers a number, which an alias cannot be added to (#9511).
    let filter = ".c = ((.b | length) + .b)";
    let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
    let want = "Error:  () cannot be added to a !!int ()";
    assert_eq!(
        (out.as_str(), err.lines().next(), code),
        ("", Some(want), 1)
    );
    Ok(())
}

/// A node that is no alias is read as before, also where it holds one.
#[test]
fn a_node_that_is_no_alias_is_read_as_before_8519() -> Result<()> {
    assert_answers(&[
        (".c = .a[1:] | .c", "[2,3]"),
        (".c = (.a | length) | .c", "3"),
        (".c = .m.l[1:] | .c", "[3]"),
        (".c = .m.l[0:1] | .c", "[[1,2,3]]"),
        (".c = .b[0] | .c", "1"),
        (".c = [.b[]] | .c", "[1,2,3]"),
        ("(.a, .i) = (.a[1:] | length) | .a", "2"),
    ])
}

/// Where the alias table does not tell what yq reads, the anchor's value is still read: after
/// another write, where a target may replace the alias, and through `<<`. yq answers `[]` and `0`.
#[test]
fn what_is_not_read_as_yq_yet_8519() -> Result<()> {
    assert_answers(&[
        (".i = 1 | .c = .b[1:] | .c", "[2,3]"),
        ("(.b, .c) = .b[1:] | .b", "[2,3]"),
    ])?;
    let merged = "a: &x [1, 2]\nb: *x\no: &o {j: 7}\nn: {<<: *o}\n";
    let (out, _) = run_yq_stdin(".c = (.b | length) | .c", merged, JSON)?;
    assert_eq!(out, "2\n");
    Ok(())
}
