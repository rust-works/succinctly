//! #4548: yq reads its header in `\n`-terminated lines, so a blank line ending in a lone `\r` with
//! content after it (`\rk: 1`) is the document's first line, not part of the header: it is not
//! printed back, and `line` counts it. A comment line holding a lone `\r` (`# c\rk: 1`) is the other
//! way round: yq takes `k: 1` as comment text and loses it, which succinctly does not do.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const POSITIONS: &str = "[(..|[line,column])]";

#[test]
fn a_blank_line_ending_in_a_lone_cr_is_not_header_4548() -> Result<()> {
    for (input, filter, expected) in [
        ("\rk: 1\n", ".", "k: 1\n"),
        ("\rk: 1\n", ".k = 2", "k: 2\n"),
        ("\r\rk: 1\n", ".", "k: 1\n"),
        ("# c\n\rk: 1\n", ".", "# c\nk: 1\n"),
        (" \r- a\n", ".", "- a\n"),
        ("---\n\rk: 1\n", ".", "---\nk: 1\n"),
        ("---\n\rk: 1\n", ".k = 2", "---\nk: 2\n"),
        ("\r---x\n", ".", "---x\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{input:?} {filter}");
    }
    let (out, code) = run_yq_stdin(".", "\rk: 1\n", &["-P"])?;
    assert_eq!((out.as_str(), code), ("k: 1\n", 0));
    Ok(())
}

#[test]
fn line_counts_the_blank_lines_ending_in_a_lone_cr_4548() -> Result<()> {
    for (input, expected) in [
        ("\rk: 1\nm: 2\n", "[[2,1],[2,4],[3,4]]\n"),
        ("\r\rk: 1\nm: 2\n", "[[3,1],[3,4],[4,4]]\n"),
        ("\r\n\rk: 1\n", "[[2,1],[2,4]]\n"),
        ("---\n\rk: 1\n", "[[2,1],[2,4]]\n"),
        ("\r  k: 1\n", "[[2,3],[2,6]]\n"),
        ("\r- a\n- b\n", "[[2,1],[2,3],[3,3]]\n"),
        ("\r&x [1]\n", "[[2,1],[2,5]]\n"),
        // The `\r` is part of a header line here, so nothing is counted.
        ("\r# c\nk: 1\n", "[[1,1],[1,4]]\n"),
        ("  \r  \nk: 1\n", "[[1,1],[1,4]]\n"),
        ("\r--- a: 1\n", "[[1,1],[1,4]]\n"),
        ("\r\r\n# c\nk: 1\n", "[[1,1],[1,4]]\n"),
    ] {
        let (out, code) = run_yq_stdin(POSITIONS, input, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{input:?}");
    }
    Ok(())
}

/// yq reads `{"m":2}` here; the divergence is recorded in `docs/compliance/yq/limitations.md`.
#[test]
fn a_comment_line_with_a_lone_cr_keeps_the_data_after_it_4548() -> Result<()> {
    let (out, code) = run_yq_stdin(".", "# c\rk: 1\nm: 2\n", &["-o=json", "-I=0"])?;
    assert_eq!((out.as_str(), code), ("{\"k\":1,\"m\":2}\n", 0));
    Ok(())
}
