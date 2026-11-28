//! #8100: yq's `map(f)` builds a sequence that copies the style of the node it maps (`mapOperator`,
//! v4.53.3), so over a flow sequence or mapping its result prints in flow whatever `f` is. A `map`
//! whose body is answered over the list of members (a union, a literal or `env(NAME)` stage, a
//! once-built stage after a filter) is parsed as `(if has-members then [.[] | f] else . end) |
//! map(.)`, and it printed a block sequence, where a `map` over any other body kept the flow style
//! (#6986). Both now print as yq does.
//!
//! Every row was captured from yq v4.53.3 under `X=hi`.

use std::process::{Command, Stdio};

use anyhow::Result;

const INPUT: &str = "x: [1, 2, 3]\nm: {a: 1, b: 2, c: 3}\ne: []\nf: {}\nb:\n  - 1\n  - 2\n  - 3\nitems: [[1, 2], [3]]\n";

fn run_yq(args: &[&str], filter: &str, stdin: &str) -> Result<(String, String, i32)> {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .arg(filter)
        .env("X", "hi")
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

fn assert_rows(args: &[&str], input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let got = run_yq(args, filter, input)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (*want, "", 0),
            "{args:?} {filter}"
        );
    }
    Ok(())
}

/// The issue's rows, and the same bodies over a flow mapping.
#[test]
fn a_map_over_the_list_keeps_flow_style_8100() -> Result<()> {
    assert_rows(
        &[],
        INPUT,
        &[
            (".x | map(1, 2)", "[1, 1, 1, 2, 2, 2]\n"),
            (".x | map(select(. > 1) | \"x\")", "[x, x]\n"),
            (".x | map(env(X))", "[hi]\n"),
            (
                ".x | map(select(. > 1) | (strenv(X) + \"a\"))",
                "[hia, hia]\n",
            ),
            (".x | map({})", "[{}]\n"),
            (".x | (map(1, 2))", "[1, 1, 1, 2, 2, 2]\n"),
            (".m | map(1, 2)", "[1, 1, 1, 2, 2, 2]\n"),
            (
                ".m | map(select(. > 1) | (strenv(X) + \"a\"))",
                "[hia, hia]\n",
            ),
            // A new inner array takes its style from the flow sequence around it.
            (".x | map([1, 2])", "[[1, 2], [1, 2], [1, 2]]\n"),
            (
                ".items | map(map(1, 2), 3)",
                "[[1, 1, 2, 2], [1, 2], 3, 3]\n",
            ),
            (".items | map(map(1, 2))", "[[1, 1, 2, 2], [1, 2]]\n"),
            (".items | map(map(. // error(key)))", "[[1, 2], [3]]\n"),
            // An empty source is answered as itself.
            (".e | map(1, 2)", "[]\n"),
            (".f | map(1, 2)", "{}\n"),
            // The control: a write keeps the node's style either way.
            (
                ".x |= map(select(. > 1) | \"x\")",
                "x: [x, x]\nm: {a: 1, b: 2, c: 3}\ne: []\nf: {}\nb:\n  - 1\n  - 2\n  - 3\nitems: [[1, 2], [3]]\n",
            ),
        ],
    )?;
    // The document itself, and a comment inside the flow sequence, which yq does not keep.
    assert_rows(&[], "[1, 2, 3]\n", &[("map(1, 2)", "[1, 1, 1, 2, 2, 2]\n")])?;
    assert_rows(
        &[],
        "x: [1, # one\n  2, 3]\nm: {a: 1, # c\n  b: 2}\n",
        &[
            (".x | map(1, 2)", "[1, 1, 1, 2, 2, 2]\n"),
            (".m | map(select(. > 1) | \"x\")", "[x]\n"),
        ],
    )
}

/// What printed block before prints block still: a block source, `-P`, JSON input, and JSON output.
#[test]
fn a_map_over_the_list_elsewhere_is_unchanged_8100() -> Result<()> {
    let block = "- 1\n- 1\n- 1\n- 2\n- 2\n- 2\n";
    assert_rows(&[], INPUT, &[(".b | map(1, 2)", block)])?;
    assert_rows(&["-P"], INPUT, &[(".x | map(1, 2)", block)])?;
    assert_rows(
        &["-p", "json", "-o", "yaml"],
        "{\"x\": [1, 2, 3]}\n",
        &[(".x | map(1, 2)", block)],
    )?;
    assert_rows(
        &["-o", "json", "-I0"],
        INPUT,
        &[
            (".x | map(1, 2)", "[1,1,1,2,2,2]\n"),
            (".m | map(select(. > 1) | \"x\")", "[\"x\",\"x\"]\n"),
        ],
    )
}

/// Each document's result takes the style of its own node. yq prints no `---` between them, a
/// difference every `map` over a document's node has here (recorded in limitations.md).
#[test]
fn a_map_over_the_list_per_document_8100() -> Result<()> {
    let docs = "x: [1, 2]\n---\nx:\n  - 3\n  - 4\n---\nx: [5]\n";
    let want = "[1, 1, 2, 2]\n---\n- 1\n- 1\n- 2\n- 2\n---\n[1, 2]\n";
    assert_rows(&[], docs, &[(".x | map(1, 2)", want)])
}

/// Recorded in limitations.md: the list walk builds new nodes, so a member the body passes through
/// loses its quoting and the comments inside the flow node, which yq keeps (`["a", 'b', c, 0, 0, 0]`
/// and `[1, # one` / `2, 3, 0, 0, 0]` there). The flow style is yq's.
#[test]
fn a_passed_through_member_loses_quoting_and_comments_8100() -> Result<()> {
    assert_rows(
        &[],
        "s: [\"a\", 'b', c]\n",
        &[(".s | map(., 0)", "[a, b, c, 0, 0, 0]\n")],
    )?;
    assert_rows(
        &[],
        "x: [1, # one\n  2, 3]\n",
        &[(".x | map(., 0)", "[1, 2, 3, 0, 0, 0]\n")],
    )
}
