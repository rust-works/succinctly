//! #8615: a leading `---` line with only a comment on it is header to yq (with the line the comment
//! takes with it, #6276), so `line` counts from what follows. Where yq preprocesses no header (the
//! flag off, a byte-order mark) every line counts.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

#[test]
fn a_marker_line_with_a_comment_is_not_counted_8615() -> Result<()> {
    for (input, expected) in [
        ("--- # c\na: 1\nb: 2\n", "[[1,1],[1,4]]\n"),
        ("--- #c\nz: 0\nb:\n  - 1\n", "[[1,1],[2,3],[2,5]]\n"),
        ("---\t# c\nz\n- a\n- b\n", "[[1,1],[1,3],[2,3]]\n"),
        ("# h\n--- # c\na: 1\nb: 2\n", "[[1,1],[1,4]]\n"),
        ("--- # c\n# d\na: 1\nb: 2\n", "[[1,1],[1,4],[2,4]]\n"),
        ("--- # c\nz: 0\n# d\na: 1\n", "[[1,1],[1,4]]\n"),
        ("--- # c\n---\nz: 0\nb: 1\n", "[[1,1],[1,4],[2,4]]\n"),
        // Not a first marker, so the line is counted as any other.
        ("a: 1\n--- # c\nb: 2\n", "[[1,1],[1,4]]\n[[3,1],[3,4]]\n"),
    ] {
        let (out, code) = run_yq_stdin("[(..|[line,column])]", input, JSON)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn a_marker_comment_is_counted_where_no_header_is_preprocessed_8615() -> Result<()> {
    let off: &[&str] = &["--header-preprocess=false", "-o=json", "-I=0"];
    let front_matter: &[&str] = &[
        "--header-preprocess=false",
        "--front-matter=extract",
        "-o=json",
        "-I=0",
    ];
    for (input, args) in [
        ("--- # c\nz: 0\n", off),
        ("\u{feff}--- # c\nz: 0\n", JSON),
        ("--- # c\nz: 0\n---\nbody\n", front_matter),
    ] {
        let (out, code) = run_yq_stdin("[(..|[line,column])]", input, args)?;
        assert_eq!(
            (out.as_str(), code),
            ("[[2,1],[2,4]]\n", 0),
            "{input:?} {args:?}"
        );
    }
    Ok(())
}
