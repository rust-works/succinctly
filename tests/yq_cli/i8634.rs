//! #8634: yq cuts its header into `\n`-terminated lines and trims a `---` marker line's blanks, a lone `\r` among them,
//! so `\r---` prints as `---`. A `\r` that ends a comment line stays in the comment. Each row is a live yq v4.53.3
//! capture.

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
    ("\r---\nk: 1\n", &[], ".", "---\nk: 1\n"),
    ("\r\r---\nk: 1\n", &[], ".", "---\nk: 1\n"),
    (" \r---\nk: 1\n", &[], ".", "---\nk: 1\n"),
    ("\r---\r\nk: 1\n", &[], ".", "---\r\nk: 1\n"),
    ("#c\n\r---\nk: 1\n", &[], ".", "#c\n---\nk: 1\n"),
    // A marker line that ends the text is a line too.
    ("\r---", &[], ".", "---\n\n"),
    (" \r---", &[], ".", "---\n\n"),
    ("\r\r---", &[], ".", "---\n\n"),
    ("---\n\r---\nk: 1\n", &[], ".", "---\n---\nk: 1\n"),
    ("\r---\nk: 1\n", &[], ".k=2", "---\nk: 2\n"),
    (" \r---\r\nk: 1\n", &[], ".k=2", "---\r\nk: 2\n"),
    ("\r---\nk: 1\n", &["-N"], ".", "k: 1\n"),
    // A lone `\r` that ends a comment line is the comment's.
    ("# d\r---\nk: 1\n", &[], ".", "# d\r---\nk: 1\n"),
];

#[test]
fn a_lone_cr_ahead_of_a_marker_is_trimmed_as_yq_does() -> Result<()> {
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

/// The later files of a multi-file run print their header the same way.
#[test]
fn a_file_among_several_prints_the_marker_trimmed_too() -> Result<()> {
    let mut top = NamedTempFile::new()?;
    top.write_all(b"# top\na: 1\n")?;
    let mut marked = NamedTempFile::new()?;
    marked.write_all(b"\r---\n\rk: 1\n")?;
    for (filter, args, paths, expected) in [
        (
            ".k=2",
            &[][..],
            [top.path(), marked.path()],
            "# top\na: 1\nk: 2\n---\nk: 2\n",
        ),
        (
            ".",
            &["ea"][..],
            [top.path(), marked.path()],
            "# top\na: 1\n---\nk: 1\n",
        ),
        (
            ".",
            &["ea", "-N"][..],
            [marked.path(), top.path()],
            "k: 1\n# top\na: 1\n",
        ),
    ] {
        let (output, _, code) = run_yq_files(filter, &paths, args)?;
        assert_eq!((output.as_str(), code), (expected, 0), "{args:?} {filter}");
    }
    Ok(())
}
