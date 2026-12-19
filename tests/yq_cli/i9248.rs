//! #9248: a document that opens with its `---` line got a second one, adding an empty document:
//! `-o=kyaml` encodes the line into the result, and `split_doc` wrote its own separator ahead of
//! it. yq prints the line once. Every row was captured from yq v4.53.3.

use std::process::{Command, Stdio};

use anyhow::Result;

/// `succinctly yq args...` run over `files`, written to a directory as `f0`, `f1`, ...; returns
/// stdout and what the first file holds afterwards.
fn over_files(args: &[&str], files: &[&str]) -> Result<(String, String)> {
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
    Ok((
        String::from_utf8(output.stdout)?,
        std::fs::read_to_string(dir.path().join("f0"))?,
    ))
}

const FIRST: &str = "a: 1\n";
const MARKED: &str = "---\nb: 2\n";
const KYAML_FIRST: &str = "{\n  a: 1,\n}\n";
const KYAML_MARKED: &str = "---\n{\n  b: 2,\n}\n";

#[test]
fn kyaml_writes_a_documents_marker_once_9248() -> Result<()> {
    for (args, files, expected) in [
        (
            &["."][..],
            &[FIRST, MARKED][..],
            format!("{KYAML_FIRST}{KYAML_MARKED}"),
        ),
        (
            &["."],
            &[MARKED, MARKED],
            format!("{KYAML_MARKED}{KYAML_MARKED}"),
        ),
        (
            &["split_doc"],
            &[FIRST, MARKED],
            format!("{KYAML_FIRST}{KYAML_MARKED}"),
        ),
        // A comment above the marker is not the marker: the separator stays.
        (
            &["."],
            &[FIRST, "# c\n---\nb: 2\n"],
            format!("{KYAML_FIRST}---\n# c\n{KYAML_MARKED}"),
        ),
        (
            &["."],
            &[FIRST, "---\r\nb: 2\r\n"],
            format!("{KYAML_FIRST}---\r\n{{\n  b: 2,\n}}\n"),
        ),
        (
            &["-r=true", "."],
            &[FIRST, "---\n- 1\n"],
            format!("{KYAML_FIRST}---\n[\n  1,\n]\n"),
        ),
    ] {
        let args = [&["-o=kyaml"], args].concat();
        assert_eq!(over_files(&args, files)?.0, expected, "{args:?} {files:?}");
    }
    Ok(())
}

/// A string `-r` unwraps is not the encoder's text, so one that starts with `---` keeps the
/// separator ahead of it.
#[test]
fn an_unwrapped_string_keeps_its_separator_9248() -> Result<()> {
    assert_eq!(
        over_files(
            &["-o=kyaml", "-r=true", ".b"],
            &[FIRST, "b: \"---\\n{x}\"\n"]
        )?
        .0,
        "null\n---\n---\n{x}\n"
    );
    Ok(())
}

#[test]
fn split_doc_writes_a_documents_marker_once_9248() -> Result<()> {
    for (files, expected) in [
        (&[FIRST, MARKED][..], "a: 1\n---\nb: 2\n"),
        (&[FIRST, "# c\n---\nb: 2\n"], "a: 1\n---\n# c\n---\nb: 2\n"),
        (&[FIRST, "---\r\nb: 2\r\n"], "a: 1\n---\r\nb: 2\n"),
        (&[FIRST, "# c\nb: 2\n"], "a: 1\n---\n# c\nb: 2\n"),
    ] {
        assert_eq!(over_files(&["split_doc"], files)?.0, expected, "{files:?}");
    }
    assert_eq!(
        over_files(&["-0", "split_doc"], &[FIRST, MARKED])?.0,
        "a: 1\0---\nb: 2\0"
    );
    Ok(())
}

#[test]
fn an_in_place_write_keeps_one_marker_9248() -> Result<()> {
    for (args, expected) in [
        (&["-i", "-o=kyaml", "."][..], KYAML_MARKED),
        (&["-i", "split_doc"], MARKED),
    ] {
        assert_eq!(over_files(args, &[MARKED])?.1, expected, "{args:?}");
    }
    assert_eq!(
        over_files(&["-i", "-o=kyaml", "."], &["---\nb: 2\n---\nc: 3\n"])?.1,
        "---\n{\n  b: 2,\n}\n---\n{\n  c: 3,\n}\n"
    );
    Ok(())
}
