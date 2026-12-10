//! #8617: a blank line ending in a lone `\r` ahead of the content was printed back as header, so every output of the
//! document started with a stray blank line. yq reads its header in `\n`-terminated lines, so such a line is the
//! first content line's and the header ends before it. Each row is a live yq v4.53.3 capture.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin};

/// (document, extra arguments, filter, yq's output).
type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

const ROWS: &[Row] = &[
    ("\rk: 1\n", &[], ".", "k: 1\n"),
    ("\rk: 1\n", &[], ".k = 2", "k: 2\n"),
    ("\r\rk: 1\n", &[], ".", "k: 1\n"),
    ("\r  k: 1\n", &[], ".", "k: 1\n"),
    (" \r- a\n", &[], ".", "- a\n"),
    ("\rk: 1\n", &["-o=props"], ".", "k = 1\n"),
    ("\rk: 1\n", &[], ".. | line", "2\n2\n"),
    ("# c\n\rk: 1\n", &[], ".", "# c\nk: 1\n"),
    ("# c\n\rk: 1\n", &[], ".k = 2", "# c\nk: 2\n"),
    ("# c\n\n\rk: 1\n", &[], ".", "# c\n\nk: 1\n"),
    ("---\n\rk: 1\n", &[], ".", "---\nk: 1\n"),
    ("---\n# d\n\r{k: 1}\n", &[], ".", "---\n# d\n{k: 1}\n"),
    (
        "%YAML 1.2\n---\n\rk: 1\n",
        &[],
        ".",
        "%YAML 1.2\n---\nk: 1\n",
    ),
    // A lone `\r` before a comment keeps the line in the header.
    ("\r# c\nk: 1\n", &[], ".", "\r# c\nk: 1\n"),
    // The head comment ends at the header: the `\r` lines under it add no line break.
    ("# c\n\rk: 1\n", &[], "head_comment", "c\n"),
    ("# c\n\r\rk: 1\n", &[], "head_comment", "c\n"),
    ("# c\n\r  k: 1\n", &[], "head_comment", "c\n"),
    ("# c\n\n\rk: 1\n", &[], "head_comment", "c\n\n"),
    ("---\n# c\n\rk: 1\n", &[], "head_comment", "c\n"),
    ("# c\n\r\n!!map\nk: 1\n", &[], "head_comment", "c\n\r\n"),
    // A tag line under the `\r` is the document's too, and adds no blank line to the header.
    ("# c\n\r!!map\nk: 1\n", &[], ".k = 2", "# c\n!!map\nk: 2\n"),
];

#[test]
fn a_lone_cr_blank_line_ahead_of_the_content_is_not_header() -> Result<()> {
    for &(document, args, filter, expected) in ROWS {
        let (output, code) = run_yq_stdin(filter, document, args)?;
        assert_eq!(
            (output.as_str(), code),
            (expected, 0),
            "{document:?} {args:?} {filter}"
        );
    }
    Ok(())
}

/// A lone `\r` ahead of the `---` marker leaves the header as it was: these runs matched yq before.
#[test]
fn a_lone_cr_ahead_of_the_marker_is_left_alone() -> Result<()> {
    let mut first = NamedTempFile::new()?;
    first.write_all(b"# top\na: 1\n")?;
    let mut later = NamedTempFile::new()?;
    later.write_all(b"\r---\n\rk: 1\n")?;
    for (filter, args, paths, expected) in [
        (
            ".k = 2",
            &[][..],
            [first.path(), later.path()],
            "# top\na: 1\nk: 2\n---\nk: 2\n",
        ),
        (
            ".",
            &["ea", "-N"][..],
            [later.path(), first.path()],
            "k: 1\n# top\na: 1\n",
        ),
    ] {
        let (output, _, code) = run_yq_files(filter, &paths, args)?;
        assert_eq!((output.as_str(), code), (expected, 0), "{args:?} {filter}");
    }
    Ok(())
}

/// `eval-all` picks a route for each later file by whether it has a header to print.
#[test]
fn a_later_eval_all_file_has_no_header_either() -> Result<()> {
    let mut first = NamedTempFile::new()?;
    first.write_all(b"a: 1\n")?;
    for (document, expected) in [
        ("\rk: 1\n", "a: 1\n---\nk: 1\n"),
        ("# c\n\rk: 1\n", "a: 1\n---\n# c\nk: 1\n"),
        (" \r- a\n", "a: 1\n---\n- a\n"),
    ] {
        let mut later = NamedTempFile::new()?;
        later.write_all(document.as_bytes())?;
        let paths = [first.path(), later.path()];
        let (output, _, code) = run_yq_files(".", &paths, &["ea"])?;
        assert_eq!((output.as_str(), code), (expected, 0), "{document:?}");
    }
    Ok(())
}
