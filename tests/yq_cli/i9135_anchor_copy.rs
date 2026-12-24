//! #9135: a variable bound to an anchored node before the filter's first write is that node, so
//! writing it over an alias after another write puts a copy there, as yq does.
//! Every expected output was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "b: &b\n  d: 1\n  e: 2\nc: *b\nc2: *b\nk: &k 1\nkk: *k\no: &o\n  d: 1\n  e: 2\no2: *o\ns:\n  - &i\n    p: 1\n  - *i\n";

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, DOC, &["-o", "json", "-I0"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out.trim_end(), want, "{filter}");
    }
    Ok(())
}

/// The position that takes the variable is a copy: no write through the anchor, another alias or the
/// copy itself reaches across.
#[test]
fn test_9135_the_copy_is_cut_from_its_anchor() -> Result<()> {
    check(&[
        (
            ".b as $x | .x = 5 | .c = $x | .b.d = 9",
            r#"{"b":{"d":9,"e":2},"c":{"d":1,"e":2},"c2":{"d":9,"e":2},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
        (
            ".b as $x | .x = 5 | .c = $x | .c.d = 9",
            r#"{"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
        (
            ".b as $x | .x = 5 | .c = $x | .c2.d = 9",
            r#"{"b":{"d":9,"e":2},"c":{"d":1,"e":2},"c2":{"d":9,"e":2},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
        (
            ".b as $x | .x = 5 | .c = $x | .b = 9",
            r#"{"b":9,"c":{"d":1,"e":2},"c2":9,"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
        (
            ".b as $x | .x = 5 | .c = $x | del(.c.d)",
            r#"{"b":{"d":1,"e":2},"c":{"e":2},"c2":{"d":1,"e":2},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
        (
            ".b as $x | .x = 5 | .c |= $x | .b.d = 9",
            r#"{"b":{"d":9,"e":2},"c":{"d":1,"e":2},"c2":{"d":9,"e":2},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
        (
            ".b as $x | .x = 5 | (.c, .c2) = $x | .b.d = 9",
            r#"{"b":{"d":9,"e":2},"c":{"d":1,"e":2},"c2":{"d":1,"e":2},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
        (
            ".b as $x | .x = 5 | .c = ($x | select(true)) | .b.d = 9",
            r#"{"b":{"d":9,"e":2},"c":{"d":1,"e":2},"c2":{"d":9,"e":2},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
        (
            ".b as $x | $x as $y | .x = 5 | .c = $y | .b.d = 9",
            r#"{"b":{"d":9,"e":2},"c":{"d":1,"e":2},"c2":{"d":9,"e":2},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
        (
            ".b as $x | .b.d = 5 | .c = $x | .c2.e = 9",
            r#"{"b":{"d":5,"e":9},"c":{"d":1,"e":2},"c2":{"d":5,"e":9},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}]}"#,
        ),
        (
            ".b as $x | .x = 5 | .o2 = $x | .o.d = 9",
            r#"{"b":{"d":1,"e":2},"c":{"d":1,"e":2},"c2":{"d":1,"e":2},"k":1,"kk":1,"o":{"d":9,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
        (
            ".k as $x | .x = 5 | .kk = $x | .k = 2",
            r#"{"b":{"d":1,"e":2},"c":{"d":1,"e":2},"c2":{"d":1,"e":2},"k":2,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
        (
            ".s[0] as $x | .x = 5 | .s[1] = $x | .s[0].p = 9",
            r#"{"b":{"d":1,"e":2},"c":{"d":1,"e":2},"c2":{"d":1,"e":2},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":9},{"p":1}],"x":5}"#,
        ),
    ])
}

/// Shapes in which yq still shares the write: the anchor written over itself, an alias written
/// last, a variable bound to an alias.
#[test]
fn test_9135_aliases_that_stay_linked() -> Result<()> {
    check(&[
        (
            ".b as $x | .x = 5 | .b = $x | .c.d = 9",
            r#"{"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
        (
            ".b as $x | .x = 5 | .c = ($x, .c2) | .b.d = 9",
            r#"{"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
        (
            ".b as $x | .x = 5 | .c = $x | .c = .c2 | .b.d = 9",
            r#"{"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
        (
            ".b as $x | .b.y = .o2 | .b = $x | .c.d = 9",
            r#"{"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}]}"#,
        ),
        (
            ".c as $x | .x = 5 | .c2 = $x | .b.d = 9",
            r#"{"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"k":1,"kk":1,"o":{"d":1,"e":2},"o2":{"d":1,"e":2},"s":[{"p":1},{"p":1}],"x":5}"#,
        ),
    ])
}
