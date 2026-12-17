//! #8178: under `--eval-all` yq sets only the first file's leading lines aside as a header; a later
//! file goes to its YAML decoder as it is, so its leading blank lines, comments and `---` line are
//! not printed back as a header would be. `succinctly yq` read every later file as a first one:
//! `yq ea -N .` over `a: 1` and a file of a blank line and `b: 2` printed a blank line between the
//! two, `--- # c` above `b: 2` lost `# c`, and `# c` / `---` / `b: 2` kept its `---` without `-N`.
//! Every expected output was captured from yq v4.53.3 unless a test says otherwise.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

const A: &str = "a: 1\n";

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
fn check_inplace(flags: &[&str], filter: &str, contents: &[&str], want: &str) -> Result<()> {
    let ran = run(flags, filter, contents)?;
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
fn a_later_file_prints_no_header_8178() -> Result<()> {
    for (later, with_n, without_n) in [
        ("\nb: 2\n", "a: 1\nb: 2\n", "a: 1\n---\nb: 2\n"),
        ("\n\nb: 2\n", "a: 1\nb: 2\n", "a: 1\n---\nb: 2\n"),
        (
            "---\n# c\nb: 2\n",
            "a: 1\n# c\nb: 2\n",
            "a: 1\n---\n# c\nb: 2\n",
        ),
        (
            "# c\n---\nb: 2\n",
            "a: 1\n# c\nb: 2\n",
            "a: 1\n---\n# c\nb: 2\n",
        ),
        (
            "# c\n\nb: 2\n",
            "a: 1\n# c\nb: 2\n",
            "a: 1\n---\n# c\nb: 2\n",
        ),
        (
            "%YAML 1.1\n---\nb: 2\n",
            "a: 1\nb: 2\n",
            "a: 1\n---\nb: 2\n",
        ),
        (
            "# c\r\n\r\nb: 2\r\n",
            "a: 1\n# c\nb: 2\n",
            "a: 1\n---\n# c\nb: 2\n",
        ),
        (
            "\nb: 2\n---\nc: 3\n",
            "a: 1\nb: 2\nc: 3\n",
            "a: 1\n---\nb: 2\n---\nc: 3\n",
        ),
        ("# c\n5\n", "a: 1\n5\n", "a: 1\n---\n5\n"),
    ] {
        check(&["ea", "-N"], ".", &[A, later], with_n)?;
        check(&["ea"], ".", &[A, later], without_n)?;
    }
    // The first file's header is still set aside and printed.
    check(
        &["ea", "-N"],
        ".",
        &["# h\na: 1\n", "# c\nb: 2\n"],
        "# h\na: 1\n# c\nb: 2\n",
    )
}

#[test]
fn per_document_filters_see_a_later_file_with_no_header_8178() -> Result<()> {
    check(
        &["ea", "-N"],
        "select(fi == 1)",
        &[A, "\n\nb: 2\n"],
        "b: 2\n",
    )?;
    check(&["ea", "-N"], "line", &[A, "# c\n\nb: 2\n"], "1\n3\n")?;
    check(
        &["ea", "-N"],
        ". as $i ireduce ({}; . * $i)",
        &[A, "# c\nb: 2\n"],
        "a: 1\n# c\nb: 2\n",
    )?;
    // A marker file between them no longer leaves an extra line (#8154).
    check(
        &["ea", "-N"],
        ".",
        &[A, "---\n", "\nb: 2\n"],
        "a: 1\n\nb: 2\n",
    )
}

/// `ea -i` writes the owned values of the one evaluation, which carry no comment: the comment above
/// a later file's content is not written, before #8178 or since, where yq writes it.
#[test]
fn inplace_writes_a_later_file_with_no_header_8178() -> Result<()> {
    check_inplace(&["ea", "-i"], ".", &[A, "\nb: 2\n"], "a: 1\n---\nb: 2\n")?;
    check_inplace(&["ea", "-i", "-N"], ".", &[A, "\nb: 2\n"], "a: 1\nb: 2\n")?;
    // A known difference: yq writes `# c` above `b: 2`.
    check_inplace(
        &["ea", "-i", "-N"],
        ".",
        &[A, "# c\n---\nb: 2\n"],
        "a: 1\nb: 2\n",
    )
}

/// `--unwrapScalar=false` prints a scalar root's head comment, from a later file as after a
/// byte-order mark; the default unwraps it away.
#[test]
fn unwrap_scalar_false_prints_a_scalar_roots_head_comment_8178() -> Result<()> {
    let wrap = &["ea", "-N", "--unwrapScalar=false"];
    check(wrap, ".", &[A, "# c\n5\n"], "a: 1\n# c\n5\n")?;
    check(wrap, ".", &[A, "\u{feff}# c\n5\n"], "a: 1\n# c\n5\n")?;
    let bom = "\u{feff}# c\n5\n";
    check(&["-N", "--unwrapScalar=false"], ".", &[bom], "# c\n5\n")?;
    check(&["-N", "--unwrapScalar=false"], ". = 6", &[bom], "# c\n6\n")?;
    check(&["-N"], ". = 6", &[bom], "6\n")
}

/// `--header-preprocess=false`, which reads every file with no header, and runs without `--eval-all`
/// are unchanged.
#[test]
fn flags_that_set_the_header_rule_are_unchanged_8178() -> Result<()> {
    check(
        &["ea", "-N", "--header-preprocess=false"],
        ".",
        &[A, "# c\nb: 2\n"],
        "a: 1\n# c\nb: 2\n",
    )?;
    // Without `--eval-all` every file has its header set aside, as in yq.
    check(&["-N"], ".", &[A, "# c\n\nb: 2\n"], "a: 1\n# c\n\nb: 2\n")
}

/// Shapes that keep the route they had, each answered as before #8178. A `...` line or an indented
/// `---` ahead of the content fails in yq. yq prints a `!!merge` key with the comments above it.
/// Since #8201 a second marker ahead of the content is a document of its own, as in yq, and a blank
/// line ahead of the content no longer keeps the route under `--unwrapScalar=false`.
#[test]
fn shapes_that_keep_their_route_8178() -> Result<()> {
    // yq's answer since #8201, which reads the two documents.
    check(
        &["ea", "-N"],
        ".",
        &[A, "---\n---\nb: 2\n"],
        "a: 1\n\nb: 2\n",
    )?;
    check(
        &["ea", "-N"],
        "[.] | length",
        &[A, "---\n---\nb: 2\n"],
        "3\n",
    )?;
    // yq fails here too.
    let ran = run(&["ea", "-N"], ".", &[A, "# c\n...\n---\nb: 2\n"])?;
    assert_eq!((ran.out.as_str(), ran.code), ("", Some(1)), "{}", ran.err);
    // yq fails.
    check(&["ea", "-N"], ".", &[A, "  ---\nb: 2\n"], "a: 1\nb: 2\n")?;
    // yq prints `# c` and `!!merge <<: {m: 1}`.
    check(
        &["ea", "-N"],
        ".",
        &[A, "# c\n<<: {m: 1}\nb: 2\n"],
        "a: 1\n# c\nm: 1\nb: 2\n",
    )?;
    let wrap = &["ea", "-N", "--unwrapScalar=false"];
    // yq's answer, which since #8201 the first file's empty line gives.
    check(wrap, ".", &["# h\n", "\nb: 2\n"], "# h\n\nb: 2\n")?;
    // yq's answer since #8201, which reads the file with no header here too.
    check(wrap, ".", &[A, "\nb: 2\n"], "a: 1\nb: 2\n")?;
    // yq's answer since #8201, which reads the comment beside the marker.
    check(
        &["ea", "-N"],
        ".",
        &[A, "# c\n--- # d\nb: 2\n"],
        "a: 1\n# c\n# d\nb: 2\n",
    )?;
    // yq writes `--- | t` for the second document, which it cannot read back. Here the string `t`
    // would follow a mapping, so nothing is written (#8906).
    let contents = ["# h\na: 1\n", "  ---\n|\n  t\n"];
    let ran = run(&["ea", "-i", "-N"], ".b = 9", &contents)?;
    assert_eq!((ran.out.as_str(), ran.code), ("", Some(1)), "{}", ran.err);
    assert!(ran.err.contains("--unwrapScalar=false"), "{}", ran.err);
    assert_eq!(ran.after, contents);
    Ok(())
}

/// Shapes the no-header reading would mangle keep the header route, which gives yq's answer: a
/// first sequence item with a comment after its `- `, a root key named twice, and a lone `---`
/// document with a byte-order mark in a comment (#8154's route).
#[test]
fn shapes_the_no_header_reading_mangles_keep_their_route_8178() -> Result<()> {
    check(
        &["ea", "-N"],
        ".",
        &[A, "# h\n- # c\n  1\n"],
        "a: 1\n# h\n# c\n- 1\n",
    )?;
    check(
        &["ea", "-N"],
        ".",
        &[A, "# h\nb: 2\nb: 3\n"],
        "a: 1\n# h\nb: 2\nb: 3\n",
    )?;
    check(
        &["ea", "-N"],
        ".",
        &[A, "# h\nb: |\n&a b: 2\n"],
        "a: 1\n# h\nb: \"\"\n&a b: 2\n",
    )?;
    check(&["ea"], ".", &[A, "# c\u{feff}\n---\n"], "a: 1\n---\n\n")
}

/// A scalar that starts on its document's `---` line keeps its head comment out under
/// `--unwrapScalar=false`, as before, so no comment is printed twice. Since #8239 `--- |` / `# c`
/// is an empty block scalar and a comment, as in yq; known differences: yq prints the comment below
/// the scalar (`""` / `# c`), where it is left out here, and printed above it in a later file.
#[test]
fn a_scalar_on_its_marker_line_is_unchanged_8178() -> Result<()> {
    check(
        &["-N", "--unwrapScalar=false"],
        ".",
        &["\u{feff}--- |\n# c\n"],
        "\"\"\n",
    )?;
    check(
        &["ea", "-N", "--unwrapScalar=false"],
        ".",
        &[A, "--- |\n# c\n"],
        "a: 1\n# c\n\"\"\n",
    )?;
    // yq's answer: a later file's comment above such a scalar is the header's, which is printed.
    check(
        &["ea", "--unwrapScalar=false"],
        ".",
        &[A, "# c\n--- c\n"],
        "a: 1\n---\n# c\nc\n",
    )
}
