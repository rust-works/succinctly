//! #9238: a later file whose text starts with its `---` line printed that line and yq's own
//! separator, adding an empty document. yq prints the file's line as the separator. Every row was
//! captured from yq v4.53.3.

use std::process::{Command, Stdio};

use anyhow::Result;

/// `succinctly yq args...` run over `files`, written to a directory as `f0`, `f1`, ...
fn over_files(args: &[&str], files: &[&str]) -> Result<String> {
    let dir = tempfile::tempdir()?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
    command
        .arg("yq")
        .args(args)
        .current_dir(dir.path())
        .stdin(Stdio::null());
    for (i, contents) in files.iter().enumerate() {
        let name = format!("f{i}");
        std::fs::write(dir.path().join(&name), contents)?;
        command.arg(name);
    }
    let output = command.output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

const FIRST: &str = "a: 1\n";
const MARKED: &str = "---\nb: 2\n";
const CRLF: &str = "---\r\nb: 2\r\n";

#[test]
fn a_later_files_marker_is_the_separator_9238() -> Result<()> {
    for (files, expected) in [
        (&[FIRST, MARKED][..], "a: 1\n---\nb: 2\n"),
        (&[MARKED, MARKED], "---\nb: 2\n---\nb: 2\n"),
        (&[FIRST, "---\n# h\nb: 2\n"], "a: 1\n---\n# h\nb: 2\n"),
        (&[FIRST, CRLF], "a: 1\n---\r\nb: 2\n"),
        // Only the first document of a file prints its own line.
        (
            &[FIRST, "---\nb: 2\n---\nc: 3\n"],
            "a: 1\n---\nb: 2\n---\nc: 3\n",
        ),
        // A comment above the marker is not the marker: the separator stays.
        (&[FIRST, "# c\n---\nb: 2\n"], "a: 1\n---\n# c\n---\nb: 2\n"),
    ] {
        for filter in [".", "select(true)", ".. style=\"\""] {
            assert_eq!(
                over_files(&[filter], files)?,
                expected,
                "{filter} {files:?}"
            );
        }
    }
    Ok(())
}

/// Content on the marker's own line, a marker with no line break and a CR break are the file's
/// marker all the same.
#[test]
fn a_marker_with_content_on_its_line_is_the_separator_9238() -> Result<()> {
    for (later, expected) in [
        ("--- {b: 2}\n", "a: 1\n---\n{b: 2}\n"),
        ("--- b\n", "a: 1\n---\nb\n"),
        ("--- &x 5\n", "a: 1\n---\n5\n"),
        ("--- [1]\n", "a: 1\n---\n[1]\n"),
        ("---", "a: 1\n---\n\n"),
    ] {
        assert_eq!(over_files(&["."], &[FIRST, later])?, expected, "{later:?}");
    }
    Ok(())
}

#[test]
fn a_later_files_marker_is_the_separator_after_a_write_9238() -> Result<()> {
    for (files, expected) in [
        (&[FIRST, MARKED][..], "a: 1\nx: 1\n---\nb: 2\nx: 1\n"),
        (&[FIRST, CRLF], "a: 1\nx: 1\n---\r\nb: 2\nx: 1\n"),
        (&[CRLF, CRLF], "---\r\nb: 2\nx: 1\n---\r\nb: 2\nx: 1\n"),
    ] {
        assert_eq!(over_files(&[".x = 1"], files)?, expected, "{files:?}");
    }
    Ok(())
}

#[test]
fn a_later_files_marker_is_the_separator_however_it_prints_9238() -> Result<()> {
    assert_eq!(
        over_files(&["-0", "."], &[FIRST, MARKED])?,
        "a: 1\0---\nb: 2\0"
    );
    assert_eq!(
        over_files(&["-0", ".x = 1"], &[FIRST, MARKED])?,
        "a: 1\nx: 1\0---\nb: 2\nx: 1\0"
    );
    // Every result of a later file is separated, and only the first by its own marker.
    assert_eq!(
        over_files(&[".."], &[FIRST, MARKED])?,
        "a: 1\n1\n---\nb: 2\n---\n2\n"
    );
    Ok(())
}
