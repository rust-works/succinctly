//! #8127: under `--eval-all` yq sets the leading comments of the first file aside as a header and
//! makes a document of them; every later file goes to its YAML decoder as it is, which reads no
//! document from one that holds only comments or blank lines. A first file that starts with a
//! byte-order mark is read the same way, and so is a CSV or TSV file with no record. succinctly
//! read each of them as a `null` document. Every expected output was captured from yq v4.53.3
//! unless a test says otherwise.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::TempDir;

/// Writes `contents` to `f0.yaml`, `f1.yaml`, ... (or `.{ext}`) in a directory of their own.
fn write_files(ext: &str, contents: &[&str]) -> Result<(TempDir, Vec<String>)> {
    let dir = TempDir::new()?;
    let mut names = Vec::new();
    for (i, text) in contents.iter().enumerate() {
        let name = format!("f{i}.{ext}");
        std::fs::write(dir.path().join(&name), text)?;
        names.push(name);
    }
    Ok((dir, names))
}

/// Runs `succinctly yq FLAGS FILTER NAMES` in `dir`, with `stdin` for a `-` name.
fn run(
    dir: &TempDir,
    flags: &[&str],
    filter: &str,
    names: &[String],
    stdin: &str,
) -> Result<(String, String, Option<i32>)> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(flags)
        .arg(filter)
        .args(names)
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdin.take().expect("stdin is piped");
    // A run that reads no `-` may have exited before the write.
    let _ = pipe.write_all(stdin.as_bytes());
    drop(pipe);
    let output = child.wait_with_output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code(),
    ))
}

/// Each document's `[file_index, document_index, value]` over the whole list.
const LIST: &str = "[[fi, di, .]]";
const JSON: &[&str] = &["ea", "-o=json", "-I=0"];

const A: &str = "a: 1\n";
const B: &str = "b: 2\n";
const C: &str = "# c\n";
const BOM_C: &str = "\u{feff}# c\n";

/// (files, the list yq reads from them).
const LISTS: &[(&[&str], &str)] = &[
    // A later file with only comments or blank lines is no document.
    (&[A, C], r#"[[0,0,{"a":1}]]"#),
    (&[A, "# c"], r#"[[0,0,{"a":1}]]"#),
    (&[A, "  # c\n\n# d\n"], r#"[[0,0,{"a":1}]]"#),
    (&[A, "\n"], r#"[[0,0,{"a":1}]]"#),
    (&[A, "   \n"], r#"[[0,0,{"a":1}]]"#),
    (&[A, "\r\n\r\n"], r#"[[0,0,{"a":1}]]"#),
    (&[A, ""], r#"[[0,0,{"a":1}]]"#),
    (&[A, BOM_C], r#"[[0,0,{"a":1}]]"#),
    (&[A, "\u{feff}\u{feff}# c\n"], r#"[[0,0,{"a":1}]]"#),
    (&[A, "\u{feff}\n"], r#"[[0,0,{"a":1}]]"#),
    (&[A, "# c\n\t# d\n"], r#"[[0,0,{"a":1}]]"#),
    (&[A, "# c\u{2028}# d\n"], r#"[[0,0,{"a":1}]]"#),
    // A marker or a written null is a document, and stays one.
    (&[A, "---\n"], r#"[[0,0,{"a":1}],[1,0,null]]"#),
    (&[A, "# c\n---\n"], r#"[[0,0,{"a":1}],[1,0,null]]"#),
    (&[A, "---\n# c\n"], r#"[[0,0,{"a":1}],[1,0,null]]"#),
    (&[A, "--- # c\n"], r#"[[0,0,{"a":1}],[1,0,null]]"#),
    (&[A, "~\n"], r#"[[0,0,{"a":1}],[1,0,null]]"#),
    (&[A, "null\n"], r#"[[0,0,{"a":1}],[1,0,null]]"#),
    (&[A, "# c\n~\n"], r#"[[0,0,{"a":1}],[1,0,null]]"#),
    // Text after a Unicode line break is content, so the file keeps its document. yq reads
    // `{"b":2}` there; succinctly's parser reads the break as part of the comment, as before.
    (&[A, "# c\u{2028}b: 2\n"], r#"[[0,0,{"a":1}],[1,0,null]]"#),
    // The files after a skipped one keep their place on the command line.
    (&[A, C, B], r#"[[0,0,{"a":1}],[2,0,{"b":2}]]"#),
    (&[A, C, C, B], r#"[[0,0,{"a":1}],[3,0,{"b":2}]]"#),
    (&["", C, A], r#"[[2,0,{"a":1}]]"#),
    // The first file's header is a document.
    (&[C, A], r#"[[0,0,null],[1,0,{"a":1}]]"#),
    (&["\n", A], r#"[[0,0,null],[1,0,{"a":1}]]"#),
    // A byte-order mark leaves the first file no header, so it is read like a later one.
    (&[BOM_C, A], r#"[[1,0,{"a":1}]]"#),
    // A run that read no document at all evaluates once against an empty one.
    (&["", C], "[[0,0,null]]"),
    (&[C, C], "[[0,0,null]]"),
    (&[BOM_C], "[[0,0,null]]"),
    (&[BOM_C, C], "[[0,0,null]]"),
];

#[test]
fn eval_all_reads_no_document_where_yq_reads_none_8127() -> Result<()> {
    for (contents, want) in LISTS {
        let (dir, names) = write_files("yaml", contents)?;
        let (out, err, code) = run(&dir, JSON, LIST, &names, "")?;
        assert_eq!(
            (out, code),
            (format!("{want}\n"), Some(0)),
            "{contents:?}: {err}"
        );
    }
    Ok(())
}

/// (files, filter, yq's stdout) for answers that depend on the list.
const ANSWERS: &[(&[&str], &str, &str)] = &[
    (&[A, C], "[.] | length", "1\n"),
    (&[A, C], "fi", "0\n"),
    (&[A, C], "filename", "f0.yaml\n"),
    (&[A, C], ".", "a: 1\n"),
    (&[A, C], ".z = 1", "a: 1\nz: 1\n"),
    (&[A, C], "select(fi == 1)", ""),
    (&[A, C], "del(.)", ""),
    (&[A, C], "del(..)", ""),
    (&[A, C, B], "fi", "0\n2\n"),
    (&[A, C, B], "del(.)", "a: 1\n"),
    (&[A, B, C], "del(.)", "a: 1\n"),
    // The empty document of a run that read none has no file to name.
    (&["", C], "filename", "\n"),
    (&["", C], ".a = 1", "a: 1\n"),
    // A merge takes no comment from a `null` document.
    (&[C, A], ". as $x ireduce ({}; . * $x)", "a: 1\n"),
    (&["\n", C], ". as $x ireduce ({}; . * $x)", "{}\n"),
    (&["---\n", A], ". as $x ireduce ({}; . * $x)", "a: 1\n"),
    (&["---\n", C, A], ". as $x ireduce ({}; . * $x)", "a: 1\n"),
    (
        &["# h\nh: 1\n", C],
        ". as $x ireduce ({}; . * $x)",
        "# h\nh: 1\n",
    ),
];

#[test]
fn eval_all_answers_over_the_list_yq_reads_8127() -> Result<()> {
    for (contents, filter, want) in ANSWERS {
        let (dir, names) = write_files("yaml", contents)?;
        let (out, err, code) = run(&dir, &["ea"], filter, &names, "")?;
        assert_eq!(
            (out.as_str(), code),
            (*want, Some(0)),
            "{contents:?} {filter:?}: {err}"
        );
    }
    Ok(())
}

/// `ea -i` writes what the one evaluation gives to the first file: no `null` for a file yq reads
/// nothing from, and the other files untouched.
#[test]
fn eval_all_inplace_writes_no_document_for_a_comment_only_file_8127() -> Result<()> {
    for (contents, filter, want) in [
        (&[A, C, B][..], "del(.)", "a: 1\n"),
        (&[A, C, B], ".", "a: 1\n---\nb: 2\n"),
        (&[A, C], "del(.)", ""),
        (&[A, C], ".b = 2", "a: 1\nb: 2\n"),
    ] {
        let (dir, names) = write_files("yaml", contents)?;
        let (out, err, code) = run(&dir, &["ea", "-i"], filter, &names, "")?;
        assert_eq!((out.as_str(), code), ("", Some(0)), "{filter}: {err}");
        for (at, name) in names.iter().enumerate() {
            let want = if at == 0 { want } else { contents[at] };
            assert_eq!(
                std::fs::read_to_string(dir.path().join(name))?,
                want,
                "{contents:?} {filter:?}: {name}"
            );
        }
    }
    Ok(())
}

/// stdin named by `-` is read like a file in its place.
#[test]
fn eval_all_reads_stdin_in_its_place_8127() -> Result<()> {
    for (contents, order, stdin, want) in [
        (&[A][..], &["f0", "-"][..], C, r#"[[0,0,{"a":1}]]"#),
        (&[A], &["-", "f0"], C, r#"[[0,0,null],[1,0,{"a":1}]]"#),
        (
            &[A, B],
            &["f0", "-", "f1"],
            C,
            r#"[[0,0,{"a":1}],[2,0,{"b":2}]]"#,
        ),
        (&[""], &["f0", "-"], C, "[[0,0,null]]"),
        (&[""], &["f0", "-"], "", "[[0,0,null]]"),
        (&[C], &["f0", "-"], "---\n", "[[0,0,null],[1,0,null]]"),
    ] {
        let (dir, _) = write_files("yaml", contents)?;
        let names: Vec<String> = order
            .iter()
            .map(|name| match *name {
                "-" => String::from("-"),
                file => PathBuf::from(file)
                    .with_extension("yaml")
                    .display()
                    .to_string(),
            })
            .collect();
        let (out, err, code) = run(&dir, JSON, LIST, &names, stdin)?;
        assert_eq!(
            (out, code),
            (format!("{want}\n"), Some(0)),
            "{order:?} {stdin:?}: {err}"
        );
    }
    // stdin with no file argument.
    let (dir, names) = write_files("yaml", &[])?;
    let (out, err, code) = run(&dir, JSON, LIST, &names, BOM_C)?;
    assert_eq!((out.as_str(), code), ("[[0,0,null]]\n", Some(0)), "{err}");
    Ok(())
}

/// A CSV or TSV file with no record is no document, wherever it stands; a header alone is one.
#[test]
fn eval_all_reads_no_document_from_a_csv_file_with_no_record_8127() -> Result<()> {
    for ext in ["csv", "tsv"] {
        for (contents, want) in [
            (&["a\n1\n", ""][..], r#"[[0,0,[{"a":1}]]]"#),
            (&["a\n1\n", "\n\n"], r#"[[0,0,[{"a":1}]]]"#),
            (&["", "a\n1\n"], r#"[[1,0,[{"a":1}]]]"#),
            (&["a\n1\n", "b\n"], r#"[[0,0,[{"a":1}]],[1,0,[]]]"#),
        ] {
            let (dir, names) = write_files(ext, contents)?;
            let (out, err, code) = run(&dir, JSON, LIST, &names, "")?;
            assert_eq!(
                (out, code),
                (format!("{want}\n"), Some(0)),
                "{ext} {contents:?}: {err}"
            );
        }
    }
    Ok(())
}

/// The record-less rule is CSV's and TSV's own: a later INI, base64 or URI file that is empty, and
/// a later properties file of only comments, keep the document their decoder gives.
#[test]
fn eval_all_keeps_a_later_document_of_the_other_decoded_formats_8127() -> Result<()> {
    for (ext, contents, want) in [
        ("ini", ["a=1\n", ""], r#"[[0,0,{"a":"1"}],[1,0,{}]]"#),
        ("base64", ["aGk=", ""], r#"[[0,0,"hi"],[1,0,""]]"#),
        ("uri", ["a%20b", ""], r#"[[0,0,"a b"],[1,0,""]]"#),
        (
            "properties",
            ["a = 1\n", "# c\n"],
            r#"[[0,0,{"a":"1"}],[1,0,{}]]"#,
        ),
    ] {
        let (dir, names) = write_files(ext, &contents)?;
        let (out, err, code) = run(&dir, JSON, LIST, &names, "")?;
        assert_eq!(
            (out, code),
            (format!("{want}\n"), Some(0)),
            "{ext} {contents:?}: {err}"
        );
    }
    Ok(())
}

/// An empty properties or TOML file is no document: when the first file is one, the run looks at
/// the others to tell whether it read any document at all.
#[test]
fn eval_all_reads_no_document_from_an_empty_first_props_or_toml_file_8127() -> Result<()> {
    for ext in ["properties", "toml"] {
        let one = if ext == "toml" { "1" } else { "\"1\"" };
        for (contents, want) in [
            (["", "a = 1\n"], format!(r#"[[1,0,{{"a":{one}}}]]"#)),
            (["", ""], String::from("[[0,0,null]]")),
        ] {
            let (dir, names) = write_files(ext, &contents)?;
            let (out, err, code) = run(&dir, JSON, LIST, &names, "")?;
            assert_eq!(
                (out, code),
                (format!("{want}\n"), Some(0)),
                "{ext} {contents:?}: {err}"
            );
        }
    }
    Ok(())
}

/// Under `--header-preprocess=false` yq makes a document of every file that holds a byte, and
/// without `--eval-all` every file has its header set aside: both keep the `null` document.
#[test]
fn a_comment_only_file_stays_a_document_where_yq_reads_one_8127() -> Result<()> {
    for (flags, filter, contents, want) in [
        (
            &["--header-preprocess=false", "ea", "-o=json", "-I=0"][..],
            LIST,
            &[A, C][..],
            "[[0,0,{\"a\":1}],[1,0,null]]\n",
        ),
        (
            &["--header-preprocess=false", "ea", "-o=json", "-I=0"],
            LIST,
            &[C, A],
            "[[0,0,null],[1,0,{\"a\":1}]]\n",
        ),
        (
            &["-o=json", "-I=0"],
            "[fi, di, .]",
            &[A, C, B],
            "[0,0,{\"a\":1}]\n[1,0,null]\n[2,0,{\"b\":2}]\n",
        ),
    ] {
        let (dir, names) = write_files("yaml", contents)?;
        let (out, err, code) = run(&dir, flags, filter, &names, "")?;
        assert_eq!(
            (out.as_str(), code),
            (want, Some(0)),
            "{flags:?} {contents:?}: {err}"
        );
    }
    Ok(())
}

/// A known difference (#8154): under `-N`, `--eval-all` prints no line for a later file's `---`
/// document.
/// yq v4.53.3 prints `a: 1` and a blank line here. The `null` this run used to read from the blank
/// file printed that line by accident; the same run without that file never did.
#[test]
fn eval_all_prints_no_line_for_a_later_marker_document_under_no_doc_8127() -> Result<()> {
    for contents in [&[A, "\n", "---\n"][..], &[A, "---\n"]] {
        let (dir, names) = write_files("yaml", contents)?;
        let (out, err, code) = run(&dir, &["ea", "-N"], ".", &names, "")?;
        assert_eq!(
            (out.as_str(), code),
            ("a: 1\n", Some(0)),
            "{contents:?}: {err}"
        );
    }
    Ok(())
}
