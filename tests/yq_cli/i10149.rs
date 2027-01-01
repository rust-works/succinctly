//! #10149: a variable written to each node of a `[]` or a `select`, or in a `with` over them, keeps its
//! node's tag, comment and style, as the same write to one fixed path does (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "r: !Ref X # rc
f: {a: 1, b: [2, 3]} # fc
p:
  - x: 1 # one
  - x: 2
    y: 'o'
m:
  k:
    y: 5
  l:
    w: 3
z: 1
";

const ONE: &str = "  - x: 1 # one\n";
const TWO: &str = "  - x: 2\n    y: 'o'\n";
const REF: (&str, &str) = (ONE, "  - x: 1 # one\n    y: !Ref X # rc\n");
const REF_2: (&str, &str) = (TWO, "  - x: 2\n    y: !Ref 'X' # rc\n");
const FLOW: (&str, &str) = (ONE, "  - x: 1 # one\n    y: {a: 1, b: [2, 3]} # fc\n");
const FLOW_2: (&str, &str) = (TWO, "  - x: 2\n    y: {a: 1, b: [2, 3]} # fc\n");
const LIST: (&str, &str) = (ONE, "  - x: 1 # one\n    y: [2, 3]\n");
const LIST_2: (&str, &str) = (TWO, "  - x: 2\n    y: [2, 3]\n");

/// Runs each filter on [`DOC`] and expects it with each text replaced once, which has to read back.
fn check(rows: &[(&str, &[(&str, &str)])]) -> Result<()> {
    for (filter, edits) in rows {
        let mut want = DOC.to_string();
        for (old, new) in *edits {
            assert_eq!(want.matches(old).count(), 1, "{filter}: {old}");
            want = want.replacen(old, new, 1);
        }
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((out, code), (want.clone(), 0), "{filter}");
        let (_, code) = run_yq_stdin(".", &want, &["-o=json"])?;
        assert_eq!(code, 0, "{filter}: read back");
    }
    Ok(())
}

#[test]
fn a_variable_written_to_each_node() -> Result<()> {
    check(&[
        (".r as $d | .p[].y = $d", &[REF, REF_2]),
        (".r as $d | .p[].y |= $d", &[REF, REF_2]),
        (
            ".r as $d | .p[].x = $d",
            &[("x: 1 # one", "x: !Ref X # rc"), ("x: 2", "x: !Ref X # rc")],
        ),
        (
            ".r as $d | .p[] = $d",
            &[(ONE, "  - !Ref X # rc\n"), (TWO, "  - !Ref X # rc\n")],
        ),
        (
            ".r as $d | .m[].y = $d",
            &[
                ("y: 5\n", "y: !Ref X # rc\n"),
                ("w: 3\n", "w: 3\n    y: !Ref X # rc\n"),
            ],
        ),
        (".f as $d | .p[].y = $d", &[FLOW, FLOW_2]),
        (".f as $d | .p[].y = $d.b", &[LIST, LIST_2]),
        (
            ".p[0].x as $d | .p[].y = $d",
            &[
                (ONE, "  - x: 1 # one\n    y: 1 # one\n"),
                (TWO, "  - x: 2\n    y: 1 # one\n"),
            ],
        ),
        (
            ". as $d | .p[].y = $d.z",
            &[(ONE, "  - x: 1 # one\n    y: 1\n"), ("y: 'o'", "y: 1")],
        ),
        (".r as $d | (.p[] | select(.x == 2)).y = $d", &[REF_2]),
        (".r as $d | .p[.z].y = $d", &[REF_2]),
    ])
}

#[test]
fn a_variable_written_in_a_with_over_each_node() -> Result<()> {
    check(&[
        (".r as $d | with(.p[]; .y = $d)", &[REF, REF_2]),
        (
            ".f as $d | with(.p[] | select(.x == 2); .y = $d)",
            &[FLOW_2],
        ),
        (".f as $d | .p[] |= (.y = $d.b)", &[LIST, LIST_2]),
    ])
}

#[test]
fn beside_other_writes() -> Result<()> {
    const SOURCE: &str = "f: {a: 1, b: [2, 3]} # fc\n";
    check(&[
        (
            ".r as $d | .p[].y = $d | .m[].w = $d",
            &[
                REF,
                REF_2,
                ("w: 3\n", "w: !Ref X # rc\n"),
                ("y: 5\n", "y: 5\n    w: !Ref X # rc\n"),
            ],
        ),
        (
            ".f as $d | .m[].y = 7 | .p[].y = $d",
            &[
                FLOW,
                FLOW_2,
                ("y: 5\n", "y: 7\n"),
                ("w: 3\n", "w: 3\n    y: 7\n"),
            ],
        ),
        (
            ".f as $d | .p[].y = $d | del(.f)",
            &[(SOURCE, ""), FLOW, FLOW_2],
        ),
        (
            ".f as $d | del(.f) | .p[].y = $d",
            &[(SOURCE, ""), FLOW, FLOW_2],
        ),
        (
            ".r as $d | .p[].y = $d | .r = 5",
            &[("r: !Ref X", "r: !Ref 5"), REF, REF_2],
        ),
    ])
}

/// Not followed: the node the variable names and a target are both written by other stages. The
/// target keeps its own tag and quoting, as in yq.
#[test]
fn a_target_written_before_keeps_its_own_tag_and_quoting() -> Result<()> {
    const P: &str = "p:\n  - y: 'o'\n  - y: !T \"o\"\n";
    const WANT: &str = "p:\n  - y: 'X'\n  - y: !T \"X\"\n";
    for (filter, r, rest) in [
        (
            r#".r as $d | . *= {"z": 4} | .p[].y = $d"#,
            "r: X\n",
            "z: 4\n",
        ),
        (
            r#".r as $d | .r = 1 | .p[1].y = "q" | .p[].y = $d"#,
            "r: 1\n",
            "",
        ),
        (
            r#".r as $d | .p[1].y = "q" | .p[].y = $d | .r = 1"#,
            "r: 1\n",
            "",
        ),
        (
            r#".r as $d | .r = 1 | .c = $d | .p[1].y = "q" | .p[].y = .c"#,
            "r: 1\n",
            "c: X\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, &format!("r: X\n{P}"), &[])?;
        assert_eq!((out, code), (format!("{r}{WANT}{rest}"), 0), "{filter}");
    }
    Ok(())
}

/// Not followed: the first target holds the node the variable names.
#[test]
fn a_target_around_the_source_keeps_its_value() -> Result<()> {
    check(&[(
        ".m.k.y as $d | .m[] = $d",
        &[("  k:\n    y: 5\n  l:\n    w: 3\n", "  k: 5\n  l: 5\n")],
    )])
}
