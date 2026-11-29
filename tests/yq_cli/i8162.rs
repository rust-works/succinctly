//! #8162: yq's XML decoder reads one document from every input, so an empty, blank or
//! comment-only XML file is a `null` document wherever it stands, with its own file name and
//! place on the command line. succinctly read no document from one among several files, and read
//! a single one as the empty document of a run that read none (`filename` was `""`). Every
//! expected output was captured from yq v4.53.3 unless a test says otherwise.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::TempDir;

/// Writes `contents` to `f0.{ext}`, `f1.{ext}`, ... in a directory of their own.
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

/// Runs `succinctly yq FLAGS FILTER NAMES` in `dir`, with `stdin` for a `-` name or no name.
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
    // A run that reads no stdin may have exited before the write.
    let _ = pipe.write_all(stdin.as_bytes());
    drop(pipe);
    let output = child.wait_with_output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code(),
    ))
}

/// The XML texts yq's decoder reads a `null` document from: nothing, blanks, comments, a
/// byte-order mark with or without either, and an end tag that closes nothing.
const NULLS: &[&str] = &[
    "",
    "   ",
    "\n",
    " \n\t\r\n",
    "<!--c-->\n",
    "<!--c-->\n<!--d-->",
    "\u{feff}",
    "\u{feff}\n",
    "\u{feff}<!--c-->",
    "</a>",
];

const A: &str = "<a>1</a>\n";
const B: &str = "<b>2</b>\n";

const E: &[&str] = &["-p=xml", "-o=json", "-I=0"];
const EA: &[&str] = &["ea", "-p=xml", "-o=json", "-I=0"];
const ROW: &str = "[fi, di, filename, .]";
const LIST: &str = "[[fi, di, filename, .]]";

/// Asserts the run printed `want` and exited 0.
fn expect(flags: &[&str], filter: &str, files: &[&str], want: &str) -> Result<()> {
    let (dir, names) = write_files("xml", files)?;
    let (out, err, code) = run(&dir, flags, filter, &names, "")?;
    assert_eq!(
        (out.as_str(), code),
        (want, Some(0)),
        "{flags:?} {filter} {files:?}: {err}"
    );
    Ok(())
}

#[test]
fn a_null_document_is_read_in_every_position_8162() -> Result<()> {
    for &null in NULLS {
        let n = |at: usize| format!("[{at},0,\"f{at}.xml\",null]");
        let a = |at: usize| format!("[{at},0,\"f{at}.xml\",{{\"a\":\"1\"}}]");
        let b = |at: usize| format!("[{at},0,\"f{at}.xml\",{{\"b\":\"2\"}}]");
        let layouts: [(Vec<&str>, Vec<String>); 5] = [
            (vec![null], vec![n(0)]),
            (vec![null, A], vec![n(0), a(1)]),
            (vec![A, null], vec![a(0), n(1)]),
            (vec![A, null, B], vec![a(0), n(1), b(2)]),
            (vec![null, null], vec![n(0), n(1)]),
        ];
        for (files, rows) in layouts {
            expect(E, ROW, &files, &format!("{}\n", rows.join("\n")))?;
            expect(EA, LIST, &files, &format!("[{}]\n", rows.join(",")))?;
        }
    }
    Ok(())
}

#[test]
fn a_null_document_prints_an_empty_line_8162() -> Result<()> {
    const Y: &[&str] = &["-p=xml"];
    const EAY: &[&str] = &["ea", "-p=xml"];
    for flags in [Y, EAY] {
        expect(flags, ".", &["", A], "\n---\na: \"1\"\n")?;
        expect(flags, ".", &[A, ""], "a: \"1\"\n---\n\n")?;
        expect(flags, ".", &["<!--c-->", ""], "\n---\n\n")?;
    }
    // Under `--eval-all` the owned route answers its own position (limitations.md).
    expect(Y, "line", &[""], "0\n")?;
    expect(Y, ".a = 1", &["", A], "a: 1\n---\na: 1\n")?;
    expect(Y, "[.]", &["", A], "-\n- a: \"1\"\n")?;
    expect(Y, "tag", &[A, ""], "!!map\n!!null\n")?;
    expect(Y, "length", &["", A], "0\n1\n")?;
    expect(
        &["ea", "-p=xml", "-o=json", "-I=0"],
        "[.] | length",
        &["", A, "<!--c-->"],
        "3\n",
    )
}

#[test]
fn each_output_format_prints_the_null_as_yq_does_8162() -> Result<()> {
    // An XML output writes nothing for it, a single one included.
    expect(&["-p=xml", "-o=xml"], ".", &[""], "")?;
    expect(&["-p=xml", "-o=xml"], ".", &["<!--c-->\n"], "")?;
    expect(&["-p=xml", "-o=xml"], ".", &["", A], "<a>1</a>\n")?;
    expect(&["-p=xml", "-o=xml"], ".", &[A, ""], "<a>1</a>\n")?;
    expect(&["-p=xml", "-o=shell"], ".", &["", A], "value=\na=1\n")?;
    expect(&["-p=xml", "-o=props"], ".", &["", A], "\na = 1\n")?;
    expect(
        &["-p=xml", "-N", "-o=json"],
        ".",
        &["", A],
        "null\n{\n  \"a\": \"1\"\n}\n",
    )
}

#[test]
fn a_declaration_or_directive_is_a_mapping_not_a_null_8162() -> Result<()> {
    expect(
        E,
        ".",
        &["<?xml version=\"1.0\"?>\n", "<!DOCTYPE d>\n", "<!--c-->x"],
        "{\"+p_xml\":\"version=\\\"1.0\\\"\"}\n{\"+directive\":\"DOCTYPE d\"}\n\"x\"\n",
    )?;
    // Skipped, the declaration leaves a document with nothing in it.
    expect(
        &["-p=xml", "-o=json", "-I=0", "--xml-skip-proc-inst"],
        ROW,
        &[A, "<?xml version=\"1.0\"?>\n"],
        "[0,0,\"f0.xml\",{\"a\":\"1\"}]\n[1,0,\"f1.xml\",null]\n",
    )
}

#[test]
fn stdin_reads_a_null_document_in_its_place_8162() -> Result<()> {
    let (dir, names) = write_files("xml", &[A])?;
    let file = names[0].clone();
    let dash = "-".to_string();
    let rows: &[(Vec<String>, &str)] = &[
        (vec![], "[0,0,\"-\",null]\n"),
        (vec![dash.clone()], "[0,0,\"-\",null]\n"),
        (
            vec![dash.clone(), dash.clone()],
            "[0,0,\"-\",null]\n[1,0,\"-\",null]\n",
        ),
        (
            vec![file.clone(), dash.clone()],
            "[0,0,\"f0.xml\",{\"a\":\"1\"}]\n[1,0,\"-\",null]\n",
        ),
        (
            vec![dash, file],
            "[0,0,\"-\",null]\n[1,0,\"f0.xml\",{\"a\":\"1\"}]\n",
        ),
    ];
    for (names, want) in rows {
        let (out, err, code) = run(&dir, E, ROW, names, "")?;
        assert_eq!((out.as_str(), code), (*want, Some(0)), "{names:?}: {err}");
    }
    Ok(())
}

#[test]
fn null_input_still_has_no_file_8162() -> Result<()> {
    let (dir, _) = write_files("xml", &[])?;
    let (out, err, code) = run(&dir, &["-n", "-p=xml", "-o=json", "-I=0"], ROW, &[], "")?;
    assert_eq!(
        (out.as_str(), code),
        ("[0,0,\"\",null]\n", Some(0)),
        "{err}"
    );
    Ok(())
}

/// Runs `-i` and returns what each file holds afterwards.
fn inplace(flags: &[&str], filter: &str, files: &[&str]) -> Result<Vec<String>> {
    let (dir, names) = write_files("xml", files)?;
    let (_, err, code) = run(&dir, flags, filter, &names, "")?;
    assert_eq!(code, Some(0), "{flags:?} {filter} {files:?}: {err}");
    names
        .iter()
        .map(|name| Ok(std::fs::read_to_string(dir.path().join(name))?))
        .collect()
}

#[test]
fn inplace_over_one_empty_file_writes_it_as_yq_does_8162() -> Result<()> {
    const I: &[&str] = &["-i", "-p=xml"];
    for null in ["", "  \n", "<!--c-->\n"] {
        assert_eq!(inplace(I, ".", &[null])?, ["\n"], "{null:?}");
        assert_eq!(inplace(I, "del(.)", &[null])?, [""], "{null:?}");
        assert_eq!(inplace(I, "filename", &[null])?, ["f0.xml\n"], "{null:?}");
    }
    // yq keeps a comment-only file's comment above the write (limitations.md).
    for null in ["", "  \n"] {
        assert_eq!(inplace(I, ".a = 1", &[null])?, ["a: 1\n"], "{null:?}");
    }
    Ok(())
}

#[test]
fn eval_all_inplace_writes_every_result_to_an_empty_first_file_8162() -> Result<()> {
    const I: &[&str] = &["ea", "-i", "-p=xml"];
    for null in ["", "  \n"] {
        assert_eq!(
            inplace(I, ".a = 1", &[null, A])?,
            ["a: 1\n---\na: 1\n", A],
            "{null:?}"
        );
    }
    for null in ["", "  \n", "<!--c-->\n"] {
        assert_eq!(inplace(I, ". = 1", &[null])?, ["1\n"], "{null:?}");
        assert_eq!(inplace(I, "del(.)", &[null])?, [""], "{null:?}");
    }
    // By extension the file is written back as XML.
    assert_eq!(inplace(&["ea", "-i"], ".", &["", A])?, ["<a>1</a>\n", A]);
    Ok(())
}

#[test]
fn inplace_over_several_files_leaves_an_empty_one_as_it_was_8162() -> Result<()> {
    // Not yq's bytes for the non-empty file, or for an empty first one (recorded in
    // limitations.md): yq writes every result into the first file and leaves the others alone,
    // where without `ea` succinctly writes each file its own results, so an empty one is passed
    // over.
    const I: &[&str] = &["-i", "-p=xml"];
    for null in ["", "<!--c-->\n"] {
        assert_eq!(
            inplace(I, ".a = 1", &[A, null])?,
            ["a: 1\n", null],
            "{null:?}"
        );
        assert_eq!(
            inplace(I, ".a = 1", &[null, A])?,
            [null, "a: 1\n"],
            "{null:?}"
        );
    }
    Ok(())
}

#[test]
fn other_formats_keep_their_own_empty_input_8162() -> Result<()> {
    // yq's TOML decoder reads no document from an empty or comment-only file, and its YAML decoder
    // none from an empty one: neither takes the XML rule.
    for (ext, text) in [("toml", "a = 1\n"), ("yaml", "a: 1\n")] {
        let (dir, names) = write_files(ext, &[text, ""])?;
        let (out, err, code) = run(&dir, &["-o=json", "-I=0"], "[fi, .]", &names, "")?;
        assert_eq!(
            (out.as_str(), code),
            ("[0,{\"a\":1}]\n", Some(0)),
            "{ext}: {err}"
        );
    }
    Ok(())
}
