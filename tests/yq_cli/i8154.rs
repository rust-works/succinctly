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

/// What one run printed, its exit code, and each file's bytes after it.
struct Ran {
    out: String,
    err: String,
    code: Option<i32>,
    after: Vec<String>,
}

/// Writes `contents` to `f0.yaml`, `f1.yaml`, ... and runs `succinctly yq FLAGS FILTER` over
/// them, with `stdin` named last as `-` when given.
fn run(flags: &[&str], filter: &str, contents: &[&str], stdin: Option<&str>) -> Result<Ran> {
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
    let after = names
        .iter()
        .map(|name| std::fs::read_to_string(dir.path().join(name)))
        .collect::<std::io::Result<_>>()?;
    Ok(Ran {
        out: String::from_utf8(output.stdout)?,
        err: String::from_utf8(output.stderr)?,
        code: output.status.code(),
        after,
    })
}

fn check(flags: &[&str], filter: &str, contents: &[&str], want: &str) -> Result<()> {
    let ran = run(flags, filter, contents, None)?;
    assert_eq!(
        (ran.out.as_str(), ran.code),
        (want, Some(0)),
        "{flags:?} {filter} {contents:?}: {}",
        ran.err
    );
    Ok(())
}

/// A successful `-i` run prints nothing and leaves `want` in the first file, the others as they were.
fn check_inplace(flags: &[&str], filter: &str, contents: &[&str], want: &str) -> Result<()> {
    let ran = run(flags, filter, contents, None)?;
    assert_eq!(
        (ran.out.as_str(), ran.code),
        ("", Some(0)),
        "{flags:?} {filter} {contents:?}: {}",
        ran.err
    );
    assert_eq!(ran.after[0], want, "{flags:?} {filter} {contents:?}");
    assert_eq!(
        ran.after[1..],
        contents[1..],
        "{flags:?} {filter} {contents:?}"
    );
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
        let ran = run(&["ea", "-N"], ".", &[A], Some(marker))?;
        assert_eq!(
            (ran.out.as_str(), ran.code),
            ("a: 1\n\n", Some(0)),
            "{marker:?}: {}",
            ran.err
        );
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
    let files = [A, "# c\n---\n"];
    check_inplace(&["ea", "-N", "-i"], ".", &files, "a: 1\nnull\n")?;
    check_inplace(&["ea", "-i"], ".", &files, "a: 1\n---\nnull\n")
}

/// A lone `\r` or a Unicode line break ends a comment, so what follows it is read: such a file is
/// not taken for a lone marker.
#[test]
fn content_after_another_line_break_is_still_read_8154() -> Result<()> {
    // yq's answers.
    let hidden = "--- #c\r---\ra: 1\n";
    check(&["ea", "-o=xml"], ".", &[A, hidden], "<a>1</a>\n<a>1</a>\n")?;
    check(
        &["ea"],
        ".",
        &[A, "---\n# c\rb: 2\n"],
        "a: 1\n---\n# c\nb: 2\n",
    )?;
    // Known differences, each answered as before #8154. yq reads an empty document ahead of
    // `a: 1` in the first, reads `# c` / `b: 2` in the second, and prints empty lines for the
    // third.
    check(&["ea"], ".", &[A, hidden], "a: 1\n---\na: 1\n")?;
    check_inplace(&["ea", "-i"], ".", &[A, hidden], "a: 1\n---\na: 1\n")?;
    check_inplace(&["ea", "-i"], "select(fi == 1)", &[A, hidden], "a: 1\n")?;
    check_inplace(
        &["ea", "-i"],
        "select(fi == 0) * select(fi == 1)",
        &[A, hidden],
        "a: 1\n",
    )?;
    for later in ["---\n# c\u{2028}b: 2\n", "---\n# c\r---\n"] {
        check(
            &["ea"],
            ".",
            &[A, later],
            &format!("a: 1\n---\n{}", &later[4..]),
        )?;
    }
    check(&["ea"], ".", &[A, "--- # c\u{85}b: 2\n"], "a: 1\n---\n\n")
}

/// yq fails to read a control character or U+FFFE, even in a comment. A file holding one keeps the
/// route it had.
#[test]
fn a_marker_file_yq_refuses_keeps_its_route_8154() -> Result<()> {
    // yq fails here too.
    let ran = run(&["ea", "-0"], "select(fi == 1)", &[A, "---\n# \0\n"], None)?;
    assert_eq!((ran.out.as_str(), ran.code), ("", Some(1)), "{}", ran.err);
    // Known differences: yq fails on both of these.
    for later in ["---\n# \u{1}\n", "---\n# \u{fffe}\n"] {
        check(
            &["ea", "-N"],
            ".",
            &[A, later],
            &format!("a: 1\n{}", &later[4..]),
        )?;
    }
    Ok(())
}

/// Known differences, where a run matched yq before #8154 by chance. Here it is now one line
/// short: another file of the list prints one line fewer than in yq (a first file's marker or a
/// commented later one under `--unwrapScalar=false`, a later file of two markers), and the lines
/// once printed around a later marker made up for it.
#[test]
fn a_line_another_file_leaves_out_is_not_made_up_8154() -> Result<()> {
    // yq v4.53.3 prints two empty lines.
    check(
        &["ea", "-N", "--unwrapScalar=false"],
        ".",
        &["---\n", "\n---\n\n"],
        "\n",
    )?;
    // yq v4.53.3 prints `a: 1` and two empty lines.
    for files in [
        [A, "---\n---\n", "\n---\n\n"],
        [A, "\n---\n\n", "---\n---\n"],
    ] {
        check(&["ea", "-N"], "select(di == 0)", &files, "a: 1\n\n")?;
    }
    // yq v4.53.3 prints `- 1`, two empty lines and `# d`.
    check(
        &["ea", "-N", "--unwrapScalar=false"],
        ".",
        &["- 1\n", "\n---\n\n", "---\n# d\n"],
        "- 1\n\n# d\n",
    )
}

/// Known differences, where a run matched yq before #8154 by chance. Here it is now one line long:
/// a later file with content under a blank line keeps that line, which yq drops, and nothing is
/// missing any more to cancel it.
#[test]
fn a_line_a_content_file_adds_is_no_longer_cancelled_8154() -> Result<()> {
    // yq v4.53.3 prints `a: 1`, one empty line and `b: 2`.
    check(
        &["ea", "-N"],
        ".",
        &[A, "---\n", "\nb: 2\n"],
        "a: 1\n\n\nb: 2\n",
    )?;
    // The extra line is the content file's own, with no marker file in the run: yq prints none.
    check(&["ea", "-N"], ".", &[A, "\nb: 2\n"], "a: 1\n\nb: 2\n")
}
