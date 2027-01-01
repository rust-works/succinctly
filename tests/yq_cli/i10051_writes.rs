//! #10051: a plain date copied over a quoted string stays a date where the targets of the one `=`
//! iterate or `select`, and where the read is a `//`. Every row was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const FLOW: &str = "t: 2024-01-02\nq: \"old\"\nc: [{v: \"x\"}, {v: y}]\n";

const BLOCK: &str = "t: 2024-01-02 # tc
u: \"2024-01-02\"
q: \"old\"
c:
  - v: \"x\"
  - v: 'z'
  - v: !foo \"w\"
  - v: !!timestamp \"2020-01-01\"
";

/// (input, filter, the lines of yq's output that differ from the input: line number from 0, text).
type Row = (&'static str, &'static str, &'static [(usize, &'static str)]);

fn check(rows: &[Row]) -> Result<()> {
    for (input, filter, changed) in rows {
        let mut lines: Vec<&str> = input.lines().collect();
        for &(at, text) in *changed {
            lines[at] = text;
        }
        let expected = lines.join("\n") + "\n";
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected.as_str(), 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

#[test]
fn a_plain_date_copied_to_picked_targets_stays_a_date_10051() -> Result<()> {
    check(&[
        (
            FLOW,
            ".c[].v = .t",
            &[(2, "c: [{v: 2024-01-02}, {v: 2024-01-02}]")],
        ),
        (
            FLOW,
            "(.c[] | select(.v == \"x\") | .v) = .t",
            &[(2, "c: [{v: 2024-01-02}, {v: y}]")],
        ),
        (
            FLOW,
            "(.c[].v | select(. == \"x\")) = .t",
            &[(2, "c: [{v: 2024-01-02}, {v: y}]")],
        ),
        (
            FLOW,
            "(.q, .c[].v) = .t",
            &[
                (1, "q: 2024-01-02"),
                (2, "c: [{v: 2024-01-02}, {v: 2024-01-02}]"),
            ],
        ),
        (
            BLOCK,
            ".c[].v = .t",
            &[
                (4, "  - v: 2024-01-02 # tc"),
                (5, "  - v: 2024-01-02 # tc"),
                (6, "  - v: !foo 2024-01-02 # tc"),
                // The target has the source's type, so it keeps its tag and quotes.
                (7, "  - v: !!timestamp \"2024-01-02\" # tc"),
            ],
        ),
        (
            BLOCK,
            "(.c[] | select(.v == \"z\")).v = .t",
            &[(5, "  - v: 2024-01-02 # tc")],
        ),
    ])
}

#[test]
fn a_plain_date_read_through_an_alternative_stays_a_date_10051() -> Result<()> {
    check(&[
        (FLOW, ".q = (.zz // .t)", &[(1, "q: 2024-01-02")]),
        (FLOW, ".q = (.t // \"x\")", &[(1, "q: 2024-01-02")]),
        (FLOW, ".q = (.zz // .yy // .t)", &[(1, "q: 2024-01-02")]),
        (
            FLOW,
            ".c[].v = (.zz // .t)",
            &[(2, "c: [{v: 2024-01-02}, {v: 2024-01-02}]")],
        ),
        (BLOCK, ".q = (.zz // .t)", &[(2, "q: 2024-01-02 # tc")]),
    ])
}

/// A quoted source is a string, and so is one the filter spells: the target keeps its quotes.
#[test]
fn a_date_shaped_string_written_to_such_a_target_stays_a_string_10051() -> Result<()> {
    check(&[
        (BLOCK, ".q = (.zz // .u)", &[(2, "q: \"2024-01-02\"")]),
        (
            BLOCK,
            "(.c[] | select(.v == \"z\") | .v) = .u",
            &[(5, "  - v: '2024-01-02'")],
        ),
        (
            BLOCK,
            ".q = (.zz // \"2024-01-02\")",
            &[(2, "q: \"2024-01-02\"")],
        ),
        (
            BLOCK,
            "(.c[] | select(.v == \"x\") | .v) = \"2024-01-02\"",
            &[(4, "  - v: \"2024-01-02\"")],
        ),
        (
            BLOCK,
            "(.c[] | select(.v == \"x\") | .v) = (.zz // \"2024-01-02\")",
            &[(4, "  - v: \"2024-01-02\"")],
        ),
    ])
}
