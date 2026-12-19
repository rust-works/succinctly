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

const C: &str = "<c>3</c>\n";

#[test]
fn eval_all_del_removes_only_the_null_document_at_the_end_8162() -> Result<()> {
    const Y: &[&str] = &["ea"];
    const ABC: &str = "<a>1</a>\n<b>2</b>\n<c>3</c>\n";
    for del in [
        "del(.)",
        "del((.))",
        "del(..)",
        "del(.,.)",
        "select(fi != 99) | del(.)",
    ] {
        expect(Y, del, &[A, B, C, ""], ABC)?;
    }
    for &last in NULLS {
        expect(Y, "del(.)", &[A, B, C, last], ABC)?;
    }
    expect(
        &["ea", "--xml-skip-proc-inst"],
        "del(.)",
        &[A, B, "<?xml version=\"1.0\"?>\n"],
        "<a>1</a>\n<b>2</b>\n",
    )?;
    expect(Y, "del(.)", &[A, "", B, ""], "<a>1</a>\n<b>2</b>\n")?;
    // A written entry is still the document yq removes.
    expect(
        Y,
        "(.x = 1) | del(.)",
        &[A, B, ""],
        "<a>1</a>\n<x>1</x>\n<b>2</b>\n<x>1</x>\n",
    )?;
    // yq cannot write three mappings as CSV; the list is not emptied first.
    let (dir, names) = write_files("xml", &[A, B, C, ""])?;
    let (out, err, code) = run(&dir, &["ea", "-o=csv"], "del(.)", &names, "")?;
    assert_eq!((out.as_str(), code), ("", Some(1)), "{err}");
    Ok(())
}

#[test]
fn exit_status_finds_no_match_in_a_null_document_8162() -> Result<()> {
    let rows: &[(&[&str], &str, &[&str], &str)] = &[
        (&["-e"], "select(fi==1)", &[A, ""], ""),
        (&["-e"], ".", &["", ""], ""),
        (&["-e"], "select(true)", &["", ""], ""),
        (&["ea", "-e"], "select(fi==1)", &[A, ""], ""),
        (&["-e", "-o=yaml"], ".", &["", ""], "\n---\n\n"),
        (&["-e", "-o=json"], "select(fi==1)", &[A, ""], "null\n"),
    ];
    for &(flags, filter, files, want) in rows {
        let (dir, names) = write_files("xml", files)?;
        let (out, err, code) = run(&dir, flags, filter, &names, "")?;
        assert_eq!(
            (out.as_str(), code),
            (want, Some(1)),
            "{flags:?} {filter} {files:?}: {err}"
        );
    }
    expect(&["-e"], ".", &["", A], A)
}

#[test]
fn a_wrapped_del_of_the_root_prints_no_null_document_8162() -> Result<()> {
    for flags in [&["-o=yaml"][..], &["-p=xml"]] {
        for filter in ["del((.))", "del(.|.)"] {
            expect(flags, filter, &["", ""], "")?;
        }
    }
    Ok(())
}

/// Rows where a run that only prints answers further from yq than before the `null` document was
/// read (limitations.md), one of each kind: these are not yq's.
#[test]
fn printing_runs_that_answer_further_from_yq_8162() -> Result<()> {
    const BC: &str = "<b><c>2</c></b>\n";
    // yq prints nothing and exits 0: its `from_xml` has no `null` text to parse.
    let (dir, names) = write_files("xml", &["", A])?;
    let (out, err, code) = run(&dir, &[], "from_xml", &names, "")?;
    assert_eq!((out.as_str(), code), ("", Some(1)), "{err}");
    assert!(
        err.contains("invalid XML: Encountered chardata [null] outside of XML node"),
        "{err}"
    );
    // #8728: `del(.a | parent)` now removes the first document as yq v4.53.3 does.
    expect(&["ea"], "del(.a | parent) | del(.)", &[A, BC], "")?;
    expect(
        &["ea"],
        "del(.a | parent)",
        &[A, BC],
        "<b>\n  <c>2</c>\n</b>\n",
    )?;
    // As yq: the text of `a` alone, since the `null` is an empty node (#2802).
    expect(&[], "to_string", &["", A], "a: &#34;1&#34;")?;
    // yq prints two empty lines.
    let (dir, names) = write_files("xml", &["", ""])?;
    let (out, err, code) = run(&dir, &["-o=csv"], ". head_comment=\"h\"", &names, "")?;
    assert_eq!((out.as_str(), code), ("", Some(1)), "{err}");
    Ok(())
}

/// Over non-empty files too, a `del()` after a write removes the last document alone, as in yq.
#[test]
fn eval_all_del_after_a_write_removes_the_last_document_8162() -> Result<()> {
    expect(
        &["ea"],
        "(.x = 1) | del(.)",
        &[A, "<b><c>2</c></b>\n"],
        "<a>1</a>\n<x>1</x>\n",
    )
}

/// Runs a writing command and returns its exit status and what each file holds afterwards.
fn writes(flags: &[&str], filter: &str, files: &[&str]) -> Result<(Option<i32>, Vec<String>)> {
    let (dir, names) = write_files("xml", files)?;
    let (_, _, code) = run(&dir, flags, filter, &names, "")?;
    let after = names
        .iter()
        .map(|name| Ok(std::fs::read_to_string(dir.path().join(name))?))
        .collect::<Result<Vec<_>>>()?;
    Ok((code, after))
}

/// A run that writes files reads an empty XML one as it did before (limitations.md): these rows
/// are not yq's, and are what `succinctly yq` wrote before #8162.
#[test]
fn inplace_runs_write_what_they_wrote_before_8162() -> Result<()> {
    const COMMENT: &str = "<!-- note: keep: this -->\n";
    // yq writes `a`, `b` and `c` back; the `null` is not a document here, so `c` goes too.
    assert_eq!(
        writes(&["ea", "-i"], "del(.)", &[A, B, C, ""])?,
        (
            Some(0),
            vec![
                "<a>1</a>\n<b>2</b>\n".into(),
                B.into(),
                C.into(),
                String::new()
            ]
        )
    );
    // yq writes the comment above `<a>1</a>`; the file is refused here and kept.
    for files in [&[COMMENT][..], &[COMMENT, A]] {
        let (code, after) = writes(&["ea", "-i"], ".a = 1", files)?;
        assert_eq!(code, Some(1), "{files:?}");
        assert_eq!(after, files, "{files:?}");
    }
    assert_eq!(
        writes(&["ea", "-i"], ".a = 1", &["", A])?,
        (Some(1), vec![String::new(), A.into()])
    );
    // yq writes both results into the first file, as `-i` without `ea` does here (#9042). An empty
    // XML file is still read as no document under `-i`, so only the other file's result is written.
    assert_eq!(
        writes(&["-i"], ".a = 1", &["", A])?,
        (Some(0), vec!["<a>1</a>\n".into(), A.into()])
    );
    assert_eq!(
        writes(&["-i"], ".a = 1", &[A, COMMENT])?,
        (Some(0), vec![A.into(), COMMENT.into()])
    );
    Ok(())
}

#[test]
fn split_exp_writes_no_file_over_an_empty_input_8162() -> Result<()> {
    // yq names the file after the input and keeps the comment; the input is left alone here.
    let (code, after) = writes(&["--split-exp", "filename"], ".a = 1", &["<!-- c -->\n"])?;
    assert_eq!((code, after), (Some(0), vec!["<!-- c -->\n".to_string()]));
    Ok(())
}

#[test]
fn doc_selects_the_same_documents_with_and_without_inplace_8162() -> Result<()> {
    const WANT: &str = "<b>2</b>\n<x>1</x>\n";
    expect(&["--doc", "1"], ".x = 1", &[A, "", B], WANT)?;
    // Under `-i` the results go to the first file, which holds no document 1 and so keeps its
    // bytes (#8172, #9042).
    let (code, after) = writes(&["--doc", "1", "-i"], ".x = 1", &[A, "", B])?;
    assert_eq!(
        (code, after),
        (Some(0), vec![A.into(), String::new(), B.into()])
    );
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
