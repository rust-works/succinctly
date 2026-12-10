//! #8635: a write keeps the blank line between the first document's header comment and indented
//! content. yq slurps the leading comment and blank lines off as one header and prints it back as
//! written, so the blank line stays whether or not the content under it is indented; `succinctly
//! yq` took it for a blank line between a comment and an indented node, which yq drops in the
//! middle of a document (#4093), and lost it.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

fn assert_write(filter: &str, input: &str, expected: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, input, &[])?;
    assert_eq!(
        (out.as_str(), code),
        (expected, 0),
        "{filter} over {input:?}"
    );
    Ok(())
}

#[test]
fn a_write_keeps_the_blank_line_under_a_header_comment_over_indented_content_8635() -> Result<()> {
    for (filter, input, expected) in [
        (".z = 2", "# c\n\n  k: 1\n", "# c\n\nk: 1\nz: 2\n"),
        (".z = 2", "# c\n# d\n\n  k: 1\n", "# c\n# d\n\nk: 1\nz: 2\n"),
        (
            ".z = 2",
            "# c\n\n  k: 1\n  j: 2\n",
            "# c\n\nk: 1\nj: 2\nz: 2\n",
        ),
        (
            ".z = 2",
            "# c\n\n  k:\n    j: 1\n",
            "# c\n\nk:\n  j: 1\nz: 2\n",
        ),
        (".[0] = 5", "# c\n\n  - 1\n", "# c\n\n- 5\n"),
        (".z = 2", "# c\n\n  &a {k: 1}\n", "# c\n\n&a {k: 1, z: 2}\n"),
        (".z = 2", "# c\n\n&a {k: 1}\n", "# c\n\n&a {k: 1, z: 2}\n"),
        (
            ".z = 2",
            "# c\n\n  !!map {k: 1}\n",
            "# c\n\n!!map {k: 1, z: 2}\n",
        ),
        // After a `---` the header is the document's preamble, which was always printed as written.
        (".z = 2", "---\n# c\n\n  k: 1\n", "---\n# c\n\nk: 1\nz: 2\n"),
    ] {
        assert_write(filter, input, expected)?;
    }
    Ok(())
}

/// An anchor or tag on its own line above the node is not one of the blank lines.
#[test]
fn a_property_line_is_not_counted_as_a_blank_line_8635() -> Result<()> {
    for (input, expected) in [
        ("# c\n  &a\n  k: 1\n", "# c\n&a\nk: 1\nz: 2\n"),
        ("# c\n&a\nk: 1\n", "# c\n&a\nk: 1\nz: 2\n"),
        ("# c\n\n&a\nk: 1\n", "# c\n\n&a\nk: 1\nz: 2\n"),
        ("# c\n\n  !t\n  k: 1\n", "# c\n\n!t\nk: 1\nz: 2\n"),
        ("# c\n&a\n\n  k: 1\n", "# c\n&a\nk: 1\nz: 2\n"),
        ("# c\n\n  &a\n\n  k: 1\n", "# c\n\n&a\nk: 1\nz: 2\n"),
    ] {
        assert_write(".z = 2", input, expected)?;
    }
    Ok(())
}

/// Unchanged: the header is printed as written when a line in it is indented or holds only blanks,
/// or when a run of blank lines is in it.
#[test]
fn a_header_that_was_already_printed_as_written_still_is_8635() -> Result<()> {
    for (input, expected) in [
        ("# c\n\n\n  k: 1\n", "# c\n\n\nk: 1\nz: 2\n"),
        ("# c\n\n   \n  k: 1\n", "# c\n\n#    \nk: 1\nz: 2\n"),
        ("  # c\n\n  k: 1\n", "  # c\n\nk: 1\nz: 2\n"),
        ("# c\n\n  # d\n  k: 1\n", "# c\n\n  # d\nk: 1\nz: 2\n"),
        ("# c\n\nk: 1\n", "# c\n\nk: 1\nz: 2\n"),
        ("# c\n  k: 1\n", "# c\nk: 1\nz: 2\n"),
        // A lone CR ahead of the indent is no blank line of the header.
        ("# c\n\r  k: 1\n", "# c\nk: 1\nz: 2\n"),
        // A header of blanks first, CRLF breaks, a byte-order mark and a later document.
        ("   \n# c\n\n  k: 1\n", "#    \n# c\n\nk: 1\nz: 2\n"),
        ("# c\r\n\r\n  k: 1\r\n", "# c\r\n# \r\nk: 1\nz: 2\n"),
        ("\u{feff}# c\n\n  k: 1\n", "# c\nk: 1\nz: 2\n"),
        ("\u{feff}---\n# c\n\n  k: 1\n", "# c\nk: 1\nz: 2\n"),
        (
            "a: 1\n---\n# c\n\n  k: 1\n",
            "a: 1\nz: 2\n# c\n---\nk: 1\nz: 2\n",
        ),
        (
            "# c\n\n  k: 1\n---\n# d\n\n  m: 2\n",
            "# c\n\nk: 1\nz: 2\n# d\n---\nm: 2\nz: 2\n",
        ),
    ] {
        assert_write(".z = 2", input, expected)?;
    }
    Ok(())
}
