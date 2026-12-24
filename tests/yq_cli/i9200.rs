//! #9200: `[.c]` over an alias holds the alias node itself, and a step into it continues at its
//! anchor, which is a node of the document. So yq separates `[.c] | .[0][0]` over two documents
//! with `---` and answers the real `document_index`, where `[.c] | .[0]` and a node with no alias
//! belong to the new array, which has no document. Every answer was captured from yq v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin};

const ALIASED: &str = "a: &x [1, 2]\nc: *x\n---\na: &y [3]\nc: *y\n";
const PLAIN: &str = "a: [1, 2]\nc: [1, 2]\n---\na: [3]\nc: [3]\n";
const MAPPINGS: &str = "m: &x {k: {p: 1}, l: [7]}\nr: *x\n---\nm: &y {k: {p: 2}, l: [8]}\nr: *y\n";

fn check(input: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!((stdout.as_str(), code), (*expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_read_through_a_collected_alias_keeps_the_anchors_document_9200() -> Result<()> {
    check(
        ALIASED,
        &[],
        &[
            ("[.c] | .[0][0]", "1\n---\n3\n"),
            ("[.c] | .[0] | .[0]", "1\n---\n3\n"),
            ("[.c] | (.[0] | .[0])", "1\n---\n3\n"),
            ("[.c] | .[0][0] | document_index", "0\n---\n1\n"),
            ("[.c] | (.[0][0] | document_index)", "0\n---\n1\n"),
            (".c as $v | [$v] | .[0][0]", "1\n---\n3\n"),
            (".c as $v | [$v] | .[0][0] | document_index", "0\n---\n1\n"),
            ("[.c] | .[0][]", "1\n2\n---\n3\n"),
            ("[.c] | .[][] | document_index", "0\n0\n---\n1\n"),
            (
                "[.c, .a] | .[][0] | document_index",
                "0\n0\n---\n1\n---\n0\n",
            ),
            ("[.[]] | .[1][0]", "1\n---\n3\n"),
            ("[.] | .[0].c[0]", "1\n---\n3\n"),
            ("[.c] | .[0][9]", "null\n---\nnull\n"),
            ("[.c] | .[0][0] | length", "1\n---\n1\n"),
            ("([.c] | .[0][0]), .a[0]", "1\n1\n---\n3\n3\n"),
        ],
    )?;
    check(
        MAPPINGS,
        &[],
        &[
            ("[.r] | .[0].k", "{p: 1}\n---\n{p: 2}\n"),
            ("[.r] | .[0].k.p | document_index", "0\n---\n1\n"),
        ],
    )?;
    check(
        ALIASED,
        &["-o=json", "-I=0"],
        &[
            ("[.c] | .[0][0] | document_index", "0\n1\n"),
            ("[[.c] | .[0][0] | document_index]", "[0]\n[1]\n"),
        ],
    )
}

#[test]
fn a_node_of_the_new_array_still_has_no_document_9200() -> Result<()> {
    check(
        ALIASED,
        &[],
        &[
            ("[.c] | .[0] | document_index", "0\n0\n"),
            ("[.a] | .[0][0]", "1\n3\n"),
            ("[.a] | .[0][0] | document_index", "0\n0\n"),
            ("[.c[0]] | .[0]", "1\n3\n"),
            ("[.c, .a] | .[1][0] | document_index", "0\n0\n"),
            ("[.c] | (.[0] | length)", "0\n0\n"),
            ("[.c] | .[0][0] | \"x\"", "x\nx\n"),
            ("{\"k\": .c} | .k[0] | document_index", "0\n---\n1\n"),
        ],
    )?;
    check(
        PLAIN,
        &[],
        &[
            ("[.c] | .[0][0]", "1\n3\n"),
            ("[.c] | .[0][0] | document_index", "0\n0\n"),
            ("([.c] | .[0][0]), .a[0]", "1\n1\n3\n---\n3\n"),
        ],
    )
}

#[test]
fn several_files_separate_by_the_anchors_document_9200() -> Result<()> {
    let mut one = NamedTempFile::new()?;
    one.write_all(b"a: &z [5]\nc: *z\n")?;
    let mut two = NamedTempFile::new()?;
    two.write_all(ALIASED.as_bytes())?;
    let mut plain = NamedTempFile::new()?;
    plain.write_all(b"a: [5]\nc: [6]\n")?;
    for (files, expected) in [
        ([one.path(), two.path()], "5\n---\n1\n---\n3\n"),
        ([two.path(), plain.path()], "1\n---\n3\n---\n6\n"),
        ([plain.path(), one.path()], "6\n---\n5\n"),
    ] {
        let (stdout, stderr, code) = run_yq_files("[.c] | .[0][0]", &files, &[])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{stderr}");
    }
    Ok(())
}

/// `--split-exp` names each file from the result's own document.
#[test]
fn split_exp_reads_the_anchors_document_9200() -> Result<()> {
    for (input, names) in [
        (ALIASED, ["r0_0.yml", "r1_1.yml"]),
        (PLAIN, ["r0_0.yml", "r1_0.yml"]),
    ] {
        let dir = tempfile::tempdir()?;
        let name = format!(
            "\"{}/r\" + $index + \"_\" + document_index",
            dir.path().display()
        );
        let (_, code) = run_yq_stdin("[.c] | .[0][0]", input, &["--split-exp", &name])?;
        assert_eq!(code, 0);
        let mut written: Vec<String> = std::fs::read_dir(dir.path())?
            .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
            .collect::<Result<_>>()?;
        written.sort();
        assert_eq!(written, names);
    }
    Ok(())
}

/// `-i` over several files keeps the separators, so the first file reads back.
#[test]
fn inplace_over_several_files_keeps_the_separators_9200() -> Result<()> {
    let plain = "c: [1, 2]\n---\nc: [3]\n";
    let aliased = "c: &x [1, 2]\nd: *x\n---\nc: [3]\n";
    for doc in [plain, aliased] {
        let dir = tempfile::tempdir()?;
        let (first, second) = (dir.path().join("a.yaml"), dir.path().join("b.yaml"));
        std::fs::write(&first, doc)?;
        std::fs::write(&second, doc)?;
        let paths = [first.as_path(), second.as_path()];
        let (_, stderr, code) = run_yq_files("[.c] | .[0][0]", &paths, &["-i"])?;
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(
            std::fs::read_to_string(&first)?,
            "1\n---\n3\n---\n1\n---\n3\n",
            "{doc:?}"
        );
    }
    Ok(())
}
