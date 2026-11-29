//! #8154: under `--eval-all` yq sets only the first file's leading lines aside as a header; a later
//! file goes to its YAML decoder as it is. A later file that holds one `---` document and nothing
//! else is therefore printed as an empty line, under `-N` too, and without the comments around the
//! marker. `succinctly yq` printed it as a first file's header: nothing for a bare `---` under
//! `-N`, and the comments (with their markers, without `-N`) otherwise. Every expected output was
//! captured from yq v4.53.3 unless a test says otherwise.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::TempDir;

const A: &str = "a: 1\n";
const B: &str = "b: 2\n";

/// Later files that hold one `---` document and no content.
const MARKERS: &[&str] = &[
    "---\n",
    "---",
    "--- ",
    "---  \n\n",
    "---\n\n\n",
    "\n---\n",
    "---\r\n",
    "--- # c\n",
    "--- #c\n",
    "---\t# c\n",
    "# c\n---\n",
    "# c\n---",
    "---\n# c\n",
    "  # c\n---\n  # d\n",
    "# c\r\n--- # d\r\n",
    "--- # c\n# d\n",
];

/// Writes `contents` to `f0.yaml`, `f1.yaml`, ... and runs `succinctly yq FLAGS FILTER` over
/// them, with `stdin` named last as `-` when given. Returns stdout and each file's bytes
/// after the run.
fn run(
    flags: &[&str],
    filter: &str,
    contents: &[&str],
    stdin: Option<&str>,
) -> Result<(String, Vec<String>)> {
    let dir = TempDir::new()?;
    let mut names = Vec::new();
    for (i, text) in contents.iter().enumerate() {
        let name = format!("f{i}.yaml");
        std::fs::write(dir.path().join(&name), text)?;
        names.push(name);
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(flags)
        .arg(filter)
        .args(&names)
        .args(stdin.map(|_| "-"))
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdin.take().expect("stdin is piped");
    // A run that reads no `-` may have exited before the write.
    let _ = pipe.write_all(stdin.unwrap_or("").as_bytes());
    drop(pipe);
    let output = child.wait_with_output()?;
    assert_eq!(
        output.status.code(),
        Some(0),
        "{flags:?} {filter} {contents:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let after = names
        .iter()
        .map(|name| std::fs::read_to_string(dir.path().join(name)))
        .collect::<std::io::Result<_>>()?;
    Ok((String::from_utf8(output.stdout)?, after))
}

fn check(flags: &[&str], filter: &str, contents: &[&str], want: &str) -> Result<()> {
    let (out, _) = run(flags, filter, contents, None)?;
    assert_eq!(out, want, "{flags:?} {filter} {contents:?}");
    Ok(())
}

#[test]
fn a_later_marker_document_prints_an_empty_line_8154() -> Result<()> {
    for marker in MARKERS {
        check(&["ea", "-N"], ".", &[A, marker], "a: 1\n\n")?;
        check(&["ea"], ".", &[A, marker], "a: 1\n---\n\n")?;
        check(&["ea", "-N"], ".", &[A, marker, B], "a: 1\n\nb: 2\n")?;
        check(&["ea"], ".", &[A, marker, B], "a: 1\n---\n\n---\nb: 2\n")?;
    }
    Ok(())
}

/// A blank or comment-only file is no document (#8127), so it adds no line of its own.
#[test]
fn a_file_with_no_document_adds_no_line_before_a_marker_document_8154() -> Result<()> {
    for skipped in ["\n", "# c\n", "\u{feff}# c\n"] {
        check(&["ea", "-N"], ".", &[A, skipped, "---\n"], "a: 1\n\n")?;
    }
    check(&["ea", "-N"], ".", &["", "---\n"], "\n")?;
    check(&["ea"], ".", &["", "---\n"], "\n")?;
    check(&["ea", "-N"], ".", &["", "---\n", B], "\nb: 2\n")
}

#[test]
fn every_per_document_filter_prints_the_later_marker_document_8154() -> Result<()> {
    for marker in ["---\n", "--- # c\n", "# c\n---\n", "---\n# c\n"] {
        for (filter, want) in [
            ("(.)", "a: 1\n\n"),
            (". | .", "a: 1\n\n"),
            ("..", "a: 1\n1\n\n"),
            ("del(.a)", "{}\n\n"),
            ("select(di == 0)", "a: 1\n\n"),
            ("select(fi == 1)", "\n"),
        ] {
            check(&["ea", "-N"], filter, &[A, marker], want)?;
        }
        check(
            &["ea", "-N", "-o=json", "-I=0"],
            ".",
            &[A, marker],
            "{\"a\":1}\nnull\n",
        )?;
    }
    Ok(())
}

#[test]
fn a_later_marker_document_from_stdin_prints_an_empty_line_8154() -> Result<()> {
    for marker in ["---\n", "# c\n---\n"] {
        let (out, _) = run(&["ea", "-N"], ".", &[A], Some(marker))?;
        assert_eq!(out, "a: 1\n\n", "{marker:?}");
    }
    Ok(())
}

/// The first file of an `--eval-all` run, and every file without it, keeps its header.
#[test]
fn a_header_yq_sets_aside_is_still_printed_8154() -> Result<()> {
    for (flags, contents, want) in [
        (&["ea", "-N"][..], ["---\n", A], "a: 1\n"),
        (&["ea"], ["---\n", A], "---\n---\na: 1\n"),
        (&["ea", "-N"], ["# c\n---\n", A], "# c\na: 1\n"),
        (&["-N"], [A, "---\n"], "a: 1\n"),
        (&["-N"], [A, "# c\n---\n"], "a: 1\n# c\n"),
    ] {
        check(flags, ".", &contents, want)?;
    }
    Ok(())
}

/// `--unwrapScalar=false` prints the comment under a later file's marker. A file with a comment
/// keeps the header there, which gives yq's bytes where a blank line follows the marker.
#[test]
fn unwrap_scalar_false_keeps_the_comment_under_a_later_marker_8154() -> Result<()> {
    let flags = &["ea", "-N", "--unwrapScalar=false"];
    check(flags, ".", &[A, "---\n"], "a: 1\n\n")?;
    check(flags, ".", &[A, "---\n\n# c\n"], "a: 1\n\n# c\n")
}

/// A known difference: `-i` writes the owned values of the one evaluation, where a document with
/// no content is `null` (yq v4.53.3 writes an empty line for it). The later file is not written.
#[test]
fn inplace_writes_a_later_marker_document_as_null_8154() -> Result<()> {
    for flags in [&["ea", "-N", "-i"][..], &["ea", "-i"]] {
        let (out, after) = run(flags, ".", &[A, "# c\n---\n"], None)?;
        let first = if flags.contains(&"-N") {
            "a: 1\nnull\n"
        } else {
            "a: 1\n---\nnull\n"
        };
        assert_eq!(out, "");
        assert_eq!(after, [first, "# c\n---\n"], "{flags:?}");
    }
    Ok(())
}
