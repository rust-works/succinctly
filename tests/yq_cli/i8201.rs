//! #8201: the remainder of #8178. yq prints the empty scalar of a document with no content as a node
//! under `--unwrapScalar=false`, an empty line after the header (`# h` is `# h` and an empty line);
//! it reads the comment beside a `---` above content as the content's head comment (`--- # c` /
//! `b: 2`); and it reads each `---` of a later `--eval-all` file as a document of its own. Every
//! expected output was captured from yq v4.53.3 unless a test says otherwise.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

const A: &str = "a: 1\n";
const WRAP: &str = "--unwrapScalar=false";

/// What one run printed, its exit code, and each file's bytes after it.
struct Ran {
    out: String,
    err: String,
    code: Option<i32>,
    after: Vec<String>,
}

/// Writes `contents` to `f0.yaml`, `f1.yaml`, ... and runs `succinctly yq FLAGS FILTER` over them.
fn run(flags: &[&str], filter: &str, contents: &[&str]) -> Result<Ran> {
    let dir = TempDir::new()?;
    let mut names = Vec::new();
    for (i, text) in contents.iter().enumerate() {
        let name = format!("f{i}.yaml");
        std::fs::write(dir.path().join(&name), text)?;
        names.push(name);
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(flags)
        .arg(filter)
        .args(&names)
        .current_dir(dir.path())
        .output()?;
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
    let ran = run(flags, filter, contents)?;
    assert_eq!(
        (ran.out.as_str(), ran.code),
        (want, Some(0)),
        "{flags:?} {filter} {contents:?}: {}",
        ran.err
    );
    Ok(())
}

/// A successful `-i` run prints nothing and leaves `want` in the first file, the others as they were.
fn check_inplace(flags: &[&str], contents: &[&str], want: &str) -> Result<()> {
    let ran = run(flags, ".", contents)?;
    assert_eq!(
        (ran.out.as_str(), ran.code),
        ("", Some(0)),
        "{flags:?} {contents:?}: {}",
        ran.err
    );
    assert_eq!(ran.after[0], want, "{flags:?} {contents:?}");
    assert_eq!(ran.after[1..], contents[1..], "{flags:?} {contents:?}");
    Ok(())
}

#[test]
fn unwrap_scalar_false_prints_an_empty_documents_line_8201() -> Result<()> {
    // The issue's repro.
    check(&["ea", WRAP], ".", &["# h\n", A], "# h\n\n---\na: 1\n")?;
    check(&["ea", "-N", WRAP], ".", &["# h\n", A], "# h\n\na: 1\n")?;
    check(&[WRAP], ".", &["# h\n", A], "# h\n\n---\na: 1\n")?;
    for (text, want) in [
        ("# h\n", "# h\n\n"),
        ("---\n", "---\n\n"),
        ("\n", "\n\n"),
        ("# h\n---\n", "# h\n---\n\n"),
    ] {
        check(&[WRAP], ".", &[text], want)?;
        // The evaluated route prints the same.
        check(&[WRAP], "select(true)", &[text], want)?;
    }
    check(&[WRAP, "-N"], ".", &["---\n"], "\n")?;
    check(&[WRAP, "-N"], "select(true)", &["---\n"], "\n")?;
    // Under `-0` the NUL follows that line, on either route.
    check(&[WRAP, "-0"], ".", &["# h\n"], "# h\n\0")?;
    check(&[WRAP, "-0"], "select(true)", &["# h\n"], "# h\n\0")?;
    check(&[WRAP, "-C"], ".", &["# h\n"], "\x1b[90m# h\n\x1b[0m\n")?;
    // Unchanged: the default prints the header alone, and JSON prints `null`.
    check(&[], ".", &["# h\n"], "# h\n")?;
    check(&["-0"], ".", &["# h\n"], "# h\0")?;
    check(&[WRAP, "-o=j"], ".", &["# h\n"], "null\n")
}

/// The blank line ahead of a later file's content no longer stands in for that line: the file is
/// read with no header under `--unwrapScalar=false` as without it (#8178).
#[test]
fn a_later_files_blank_line_is_not_printed_under_unwrap_scalar_false_8201() -> Result<()> {
    check(&["ea", "-N", WRAP], ".", &[A, "\nb: 2\n"], "a: 1\nb: 2\n")?;
    check(
        &["ea", WRAP],
        ".",
        &["# h\n", "\nb: 2\n"],
        "# h\n\n---\nb: 2\n",
    )?;
    check(
        &["ea", "-N", WRAP],
        ".",
        &["# h\n", "\nb: 2\n"],
        "# h\n\nb: 2\n",
    )
}

/// Single-file `-i` writes the empty line under `--unwrapScalar=false`, as yq does (#8259); a
/// failing multi-file run writes no file (#8252). A file after the first in a plain multi-file
/// `-i` keeps main's bytes without the extra line: yq's `-i` over several files writes every
/// result to the first and leaves later files untouched, where `succinctly yq` writes each file
/// back to itself.
#[test]
fn inplace_keeps_mains_bytes_8201() -> Result<()> {
    // Single-file `-i` matches yq v4.53.3: `# h` and an empty line, and an empty line.
    for (flags, text, written) in [
        (&["-i", WRAP][..], "# h\n", "# h\n\n"),
        (&["-i", "-N", WRAP][..], "---\n", "\n"),
    ] {
        let ran = run(flags, ".", &[text])?;
        assert_eq!(
            (ran.code, ran.after[0].as_str()),
            (Some(0), written),
            "{}",
            ran.err
        );
    }
    for later in ["# h\n---\n", "---\n---\n", "---\n# h\n"] {
        let ran = run(&["-i", WRAP], ".", &[A, later])?;
        assert_eq!(
            (ran.code, ran.after[1].as_str()),
            (Some(0), later),
            "{}",
            ran.err
        );
    }
    // yq fails on the second file and writes neither.
    let ran = run(&["-i", WRAP], ".", &["# h\n", "[\n"])?;
    assert_eq!(
        (ran.code, ran.after[0].as_str()),
        (Some(1), "# h\n"),
        "{}",
        ran.err
    );
    Ok(())
}

/// The first document's `---` comment with no content after it stays its foot, as in yq, after a
/// byte-order mark and under `--header-preprocess=false` (it is not the content's head).
#[test]
fn an_empty_first_documents_marker_comment_stays_its_foot_8201() -> Result<()> {
    check(&[], "head_comment", &["\u{feff}--- # c\n"], "\n")?;
    check(
        &["--header-preprocess=false"],
        "head_comment",
        &["--- # c\n"],
        "\n",
    )?;
    // A known difference, as on main: yq answers `c`.
    check(&[], "foot_comment", &["\u{feff}--- # c\n"], "\n")?;
    // A known difference, as on main: yq writes `# c` under `b: 3`.
    check(&[], ".b = 3", &["\u{feff}--- # c\n"], "b: 3\n")?;
    check(&["ea"], "head_comment", &[A, "--- # c\n"], "\n\n")
}

/// A later file's `---` document with a comment keeps the header route (#8154), whose lines print
/// as written with no empty line of the document's own: yq's answer where the marker has a blank
/// line under it.
#[test]
fn a_later_marker_document_prints_no_line_of_its_own_8201() -> Result<()> {
    check(
        &["ea", WRAP],
        ".",
        &[A, "---\n\n# c\n"],
        "a: 1\n---\n\n# c\n",
    )?;
    check(
        &["ea", "-N", WRAP],
        ".",
        &[A, "---\n\n# c\n"],
        "a: 1\n\n# c\n",
    )?;
    check(
        &["ea", "-N", WRAP],
        ".",
        &[A, "---\n\n# c\n\n# d\n"],
        "a: 1\n\n# c\n\n# d\n",
    )?;
    // The first file's document prints its line.
    check(&["ea", "-N", WRAP], ".", &["---\n", "\n---\n\n"], "\n\n")
}

#[test]
fn a_later_files_marker_comment_heads_its_content_8201() -> Result<()> {
    for (later, without_n, with_n) in [
        // The issue's repro.
        (
            "--- # c\nb: 2\n",
            "a: 1\n---\n# c\nb: 2\n",
            "a: 1\n# c\nb: 2\n",
        ),
        (
            "# h\n--- # c\n\nb: 2\n",
            "a: 1\n---\n# h\n# c\nb: 2\n",
            "a: 1\n# h\n# c\nb: 2\n",
        ),
        (
            "# h\n\n--- # c\n# d\n\nb: 2\n",
            "a: 1\n---\n# h\n\n# c\n# d\nb: 2\n",
            "a: 1\n# h\n\n# c\n# d\nb: 2\n",
        ),
        (
            "--- # c\nb: 2\n--- # e\nd: 3\n",
            "a: 1\n---\n# c\nb: 2\n---\n# e\nd: 3\n",
            "a: 1\n# c\nb: 2\n# e\nd: 3\n",
        ),
        (
            "\n--- # c\n\n- 1\n",
            "a: 1\n---\n# c\n- 1\n",
            "a: 1\n# c\n- 1\n",
        ),
        (
            "--- # c\n\n# d\nb: 2\n",
            "a: 1\n---\n# c\n\n# d\nb: 2\n",
            "a: 1\n# c\n\n# d\nb: 2\n",
        ),
        (
            "# c\n--- # d\nb: 2\n",
            "a: 1\n---\n# c\n# d\nb: 2\n",
            "a: 1\n# c\n# d\nb: 2\n",
        ),
    ] {
        check(&["ea"], ".", &[A, later], without_n)?;
        check(&["ea", "-N"], ".", &[A, later], with_n)?;
    }
    check(
        &["ea", WRAP],
        ".",
        &[A, "--- # c\nb: 2\n"],
        "a: 1\n---\n# c\nb: 2\n",
    )?;
    // The comment is the content's, not the document's.
    check(&["ea"], "head_comment", &[A, "--- # c\nb: 2\n"], "\n\n")
}

/// A byte-order mark leaves yq no header either, so the first document's marker comment is read
/// the same way.
#[test]
fn a_marker_comment_after_a_byte_order_mark_8201() -> Result<()> {
    check(&[], ".", &["\u{feff}--- # c\n- 1\n"], "# c\n- 1\n")?;
    check(
        &[],
        ".",
        &["\u{feff}# h\n--- # c\n\nb: 2\n"],
        "# h\n# c\nb: 2\n",
    )
}

/// A later document's marker comment heads content that follows it with no blank line, in any file.
#[test]
fn a_later_documents_marker_comment_8201() -> Result<()> {
    check(
        &[],
        ".",
        &["a: 1\n--- # e\nd: 3\n"],
        "a: 1\n---\n# e\nd: 3\n",
    )?;
    check(
        &[],
        ".",
        &["a: 1\n...\n--- # e\nd: 3\n"],
        "a: 1\n---\n# e\nd: 3\n",
    )?;
    check(
        &["-N"],
        ".",
        &["a: 1\n--- # e\n# f\nd: 3\n"],
        "a: 1\n# e\n# f\nd: 3\n",
    )?;
    check(&[], "head_comment", &["a: 1\n--- # e\nd: 3\n"], "\n\n")?;
    // A document with no content keeps its empty line.
    check(&[], ".", &["a: 1\n--- # e\n"], "a: 1\n---\n\n")?;
    check(
        &["-N"],
        ".",
        &["a: 1\n--- # e\n---\nd: 3\n"],
        "a: 1\n\nd: 3\n",
    )?;
    check(
        &["-N"],
        ".",
        &["a: 1\n--- # e\n%YAML 1.1\n---\nd: 3\n"],
        "a: 1\n\nd: 3\n",
    )?;
    // yq fails on the tab.
    let ran = run(&["-N"], ".", &["a: 1\n--- # e\n\td: 3\n"])?;
    assert_eq!((ran.out.as_str(), ran.code), ("", Some(1)), "{}", ran.err);
    Ok(())
}

/// Shapes that keep main's answer, each a known difference from yq, which prints the marker's
/// comment above the content in every one of them (`--- # e` / blank line / `d: 3` is `# e` /
/// `d: 3`): a blank line between the comment and the content of a later document, a comment line
/// that ends in `\r`, the content a sequence item with a comment after its `- ` (whose comment
/// would be printed above the marker's), and the `-i` route, which prints no head
/// comment of a later file.
#[test]
fn marker_comments_that_keep_mains_answer_8201() -> Result<()> {
    check(&[], ".", &["a: 1\n--- # e\n\nd: 3\n"], "a: 1\n---\nd: 3\n")?;
    check(
        &["ea", "-N"],
        ".",
        &[A, "--- # c\r\nb: 2\r\n"],
        "a: 1\nb: 2\n",
    )?;
    check(
        &["-N"],
        ".",
        &["a: 1\n--- # e\n# f\r\nd: 3\n"],
        "a: 1\n# f\nd: 3\n",
    )?;
    check(
        &["ea", "-N"],
        ".",
        &[A, "--- # c\n- # d\n  1\n"],
        "a: 1\n# d\n- 1\n",
    )?;
    check(
        &["-N"],
        ".",
        &["a: 1\n--- # e\n- # d\n  1\n"],
        "a: 1\n# d\n- 1\n",
    )?;
    // Now matches yq (#8788): the comment after a `--- # e` line stays on the empty last document
    // rather than leaking back onto `a: 1`.
    check(&["-N"], ".", &["a: 1\n--- # e\n# f"], "a: 1\n\n")?;
    // Now matches yq (#9259): `-o=props` under `ea` keeps the comment above `b = 2`.
    check(
        &["ea", "-o=props"],
        ".",
        &[A, "--- # c\nb: 2\n"],
        "a = 1\n# c\nb = 2\n",
    )?;
    // Now matches yq (#4380): keeps `# c` above `b: 2`.
    check_inplace(
        &["ea", "-i"],
        &[A, "--- # c\nb: 2\n"],
        "a: 1\n---\n# c\nb: 2\n",
    )
}

#[test]
fn a_later_file_with_two_markers_reads_two_documents_8201() -> Result<()> {
    for (later, out, count) in [
        ("---\n---\nb: 2\n", "a: 1\n---\n\n---\nb: 2\n", "3\n"),
        (
            "# x\n---\n# y\n---\nb: 2\n",
            "a: 1\n---\n\n---\nb: 2\n",
            "3\n",
        ),
        (
            "--- # c\n--- # d\nb: 2\n",
            "a: 1\n---\n\n---\n# d\nb: 2\n",
            "3\n",
        ),
        ("---\n\n---\nb: 2\n", "a: 1\n---\n\n---\nb: 2\n", "3\n"),
        (
            "---\n---\n---\nb: 2\n",
            "a: 1\n---\n\n---\n\n---\nb: 2\n",
            "4\n",
        ),
        ("---\n--- b\n", "a: 1\n---\n\n---\nb\n", "3\n"),
    ] {
        check(&["ea"], ".", &[A, later], out)?;
        check(&["ea", "-N"], "[.] | length", &[A, later], count)?;
    }
    check(
        &["ea", "-N"],
        ".",
        &[A, "---\n---\nb: 2\n"],
        "a: 1\n\nb: 2\n",
    )?;
    check(
        &["ea", WRAP],
        ".",
        &[A, "---\n---\nb: 2\n"],
        "a: 1\n---\n\n---\nb: 2\n",
    )
}

/// Two-marker shapes that keep the header route, each a known difference from yq, which reads two
/// documents from them: comments among the markers under `--unwrapScalar=false` (yq prints them
/// below the empty line), a comment and a blank line among them (yq moves the comment), and a
/// directive after the first marker. `ea -i` writes the three documents as yq does (#9106).
#[test]
fn two_marker_shapes_that_differ_from_yq_8201() -> Result<()> {
    // yq prints `a: 1`, `---`, an empty line, `# x`, `# y`, `---`, `b: 2`.
    check(
        &["ea", WRAP],
        ".",
        &[A, "# x\n---\n# y\n---\nb: 2\n"],
        "a: 1\n---\n# x\n---\n# y\n---\nb: 2\n",
    )?;
    // yq prints `a: 1`, `---`, an empty line, `---`, `b: 2`.
    check(
        &["ea"],
        ".",
        &[A, "---\n# y\n\n---\nb: 2\n"],
        "a: 1\n---\n# y\n\n---\nb: 2\n",
    )?;
    check(
        &["ea"],
        ".",
        &[A, "---\n%YAML 1.1\n---\nb: 2\n"],
        "a: 1\n---\n%YAML 1.1\n---\nb: 2\n",
    )?;
    // yq writes `a: 1`, `---`, an empty line, `---`, `b: 2`.
    check_inplace(
        &["ea", "-i"],
        &[A, "---\n---\nb: 2\n"],
        "a: 1\n---\n\n---\nb: 2\n",
    )?;
    check_inplace(
        &["ea", "-i", "-N"],
        &[A, "---\n---\nb: 2\n"],
        "a: 1\n\nb: 2\n",
    )
}
