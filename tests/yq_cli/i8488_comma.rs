//! #8488: an element of a slice keeps its node through a stage that rebuilds the list when a comma
//! follows that stage, or when a branch of a comma builds the list.
//!
//! Every expected line was captured from yq v4.53.3 (`-o=json -I=0`).

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

/// An alias, a tag, comments and a flow sequence among the elements.
const ALIASES: &str = concat!(
    "k: 1\n",
    "j: 3\n",
    "a: &arr\n",
    "  - &one {p: 1} # line of one\n",
    "  # head of two\n",
    "  - two # line of two\n",
    "  - *one # line of alias\n",
    "  - !!str 3 # tagged\n",
    "  - [3, 4]\n",
    "  # foot of a\n",
    "c: *arr\n",
);

/// The same shapes with no alias in the document.
const PLAIN: &str = concat!(
    "k: 1\n",
    "j: 3\n",
    "a: # head\n",
    "  - {p: 1} # line of one\n",
    "  # head of two\n",
    "  - two # line of two\n",
    "  - {p: 2} # line of three\n",
    "  - !!str 3 # tagged\n",
    "  - [3, 4]\n",
    "  # foot of a\n",
    "z: 9\n",
);

/// Reports every wrong row at once.
fn check(doc: &str, rows: &[(&str, &[&str])]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, lines) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        if code != 0 || !stdout.lines().eq(lines.iter().copied()) {
            wrong.push(format!(
                "{filter}\n  want {lines:?}\n  got {stdout:?} {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn a_comma_after_the_rebuilding_stage_beside_an_alias() -> Result<()> {
    check(
        ALIASES,
        &[
            (".a[1:] | reverse | (.[0], .[1]) | line", &["9", "8"]),
            (
                ".a[1:] | reverse | (.[0], .[1]) | [key, line, line_comment, path]",
                &[r#"[0,9,"",["a",0]]"#, r#"[1,8,"tagged",["a",1]]"#],
            ),
            (
                ".a[1:] | reverse | (.[1], .[0]) | [line, line_comment, style, tag, kind]",
                &[
                    r#"[8,"tagged","tagged","!!str","scalar"]"#,
                    r#"[9,"","flow","!!seq","seq"]"#,
                ],
            ),
            (
                ".a[1:] | reverse | (.[], .[0]) | line",
                &["9", "8", "7", "6", "9"],
            ),
            (
                ".a[1:] | reverse | (.[0], .[1]) | select(line < 9)",
                &[r#""3""#],
            ),
            (
                ".a[1:] | reverse | ((.[0] | line), (.[1] | line_comment))",
                &["9", r#""tagged""#],
            ),
            (
                ".a[1:] | reverse | (map(line), length)",
                &["[9,8,7,6]", "4"],
            ),
            (
                ".a[1:] | reverse | (.[0], .[1]) | (line, line_comment)",
                &["9", "8", r#""""#, r#""tagged""#],
            ),
            (
                ".a[1:] | reverse | (.[0], .[1]) | [.] | .[0] | line",
                &["9", "8"],
            ),
            (
                ".a[1:] | reverse | (.[0:2], .[1:3]) | reverse | .[0] | line",
                &["8", "7"],
            ),
            (
                ".a[1:] | reverse | reverse | (.[0], .[1]) | line",
                &["6", "7"],
            ),
            (
                ".a[1:] | reverse | .[0:2] | (.[0], .[1]) | line",
                &["9", "8"],
            ),
            (
                ".a[1:] | sort_by(tag) | (.[0], .[2]) | [line, line_comment]",
                &[r#"[7,"line of alias"]"#, r#"[6,"line of two"]"#],
            ),
            (
                ".a[1:] | group_by(tag) | (.[0], .[1]) | .[] | line",
                &["6", "8", "7"],
            ),
            (".a[1:] | unique_by(tag) | (.[0], .[1]) | line", &["6", "7"]),
            (".a[1:] | flatten | (.[0], .[4]) | line", &["6", "9"]),
            (
                ".a[1:] | map(.) | (.[0], .[1]) | [line, line_comment, style, tag, kind]",
                &[
                    r#"[6,"line of two","","!!str","scalar"]"#,
                    r#"[7,"line of alias","","","alias"]"#,
                ],
            ),
            (
                ".a[1:] | filter(line > 6) | (.[0], .[1]) | line",
                &["7", "8"],
            ),
            (".a[1:] | [.[2], .[0]] | (.[0], .[1]) | line", &["8", "6"]),
            (
                ".a[1:] | [.[2], .[0]] | (.[0], .[1]) | [key, line]",
                &["[0,8]", "[1,6]"],
            ),
            (".a[1:] | ([.[0]], [.[1]]) | .[0] | line", &["6", "7"]),
            (
                ".a[1:] | (reverse, sort) | (.[0], .[1]) | [key, line]",
                &["[0,9]", "[0,9]", "[1,8]", "[1,8]"],
            ),
            ("(.a[1:]) | reverse | (.[0], .[1]) | line", &["9", "8"]),
        ],
    )
}

#[test]
fn a_comma_after_the_rebuilding_stage() -> Result<()> {
    check(
        PLAIN,
        &[
            (
                ".a[1:] | reverse | (.[0], .[1]) | [key, line, line_comment, path]",
                &[r#"[0,9,"",["a",0]]"#, r#"[1,8,"tagged",["a",1]]"#],
            ),
            (
                ".a[1:] | reverse | (.[0], .[1]) | select(line < 9)",
                &[r#""3""#],
            ),
            (
                ".a[1:] | sort_by(tag) | (.[0], .[2]) | [line, line_comment]",
                &[r#"[7,"line of three"]"#, r#"[6,"line of two"]"#],
            ),
            (
                ".a[1:] | group_by(tag) | (.[0], .[1]) | .[] | line",
                &["6", "8", "7"],
            ),
            (
                ".a[1:] | map(.) | (.[0], .[1]) | [line, line_comment, style, tag, kind]",
                &[
                    r#"[6,"line of two","","!!str","scalar"]"#,
                    r#"[7,"line of three","flow","!!map","map"]"#,
                ],
            ),
            (".a[1:] | [.[2], .[0]] | (.[0], .[1]) | line", &["8", "6"]),
            (
                ".a[1:] | (reverse, sort) | (.[0], .[1]) | [key, line]",
                &["[0,9]", "[0,7]", "[1,8]", "[1,9]"],
            ),
        ],
    )
}

#[test]
fn a_list_built_in_a_branch_of_a_comma() -> Result<()> {
    check(
        ALIASES,
        &[
            (".a[1:] | [.[0], [.[1]]] | .[1] | .[0] | line", &["7"]),
            (
                ".a[1:] | [.[0], (.[1] | [.])] | .[1] | .[0] | [line, line_comment]",
                &[r#"[7,"line of alias"]"#],
            ),
            (".a[1:] | [.[] | (., [.])] | .[4] | .[0] | line", &["6"]),
            (
                ".a[1:] | [reverse | (.[0], .[1])] | .[] | line",
                &["9", "8"],
            ),
            (".a[1:] | map([.], .) | .[0] | .[0] | line", &["6"]),
        ],
    )?;
    check(
        PLAIN,
        &[
            (
                ".a[1:] | [.[0], (.[1] | [.])] | .[1] | .[0] | [line, line_comment]",
                &[r#"[7,"line of three"]"#],
            ),
            (".a[1:] | [.[] | (., [.])] | .[4] | .[0] | line", &["6"]),
        ],
    )
}

/// A value the filter built has line 0, and a comma whose nodes are all dropped still leaves an
/// empty list for the stage after it to fill.
#[test]
fn built_values_and_empty_lists_beside_the_nodes() -> Result<()> {
    check(
        PLAIN,
        &[
            (".a[1:] | reverse | (.[0], 5) | line", &["9", "0"]),
            (
                ".a[1:] | reverse | (.[9], .[1]) | [key, line]",
                &["[9,0]", "[1,8]"],
            ),
            (".a[1:] | reverse | (., .[0]) | line", &["0", "9"]),
            (".a[1:] | reverse | (select(false), .[0]) | line", &["9"]),
            (
                ".a[1:] | reverse | (.[0], .[1]) | select(line > 90) | 3",
                &["3"],
            ),
            (
                ".a[1:] | [.[0]] | (.[0], .[0]) | select(line > 90) | 3",
                &["3"],
            ),
            (".a[9:] | reverse | (.[], 5) | line", &["0"]),
            (".a[1:] | reverse | (.[0], .[1]) | length", &["2", "1"]),
        ],
    )
}
