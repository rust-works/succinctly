//! #5721: a NUL ends a JSON input (a lone NUL is the empty document), and an explicit `-p=json`
//! makes `-o auto` YAML. Expected output is yq v4.53.3's.
//!
//! Also here: the empty document has no file, so `filename` is empty over it; and a result that
//! is a document with no content of its own (a comment-only or empty one) is not followed by a
//! second line break.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_yq_files, run_yq_stdin, run_yq_stdin_bytes_with_stderr};

fn json_nul(input: &[u8], extra: &[&str]) -> Result<(String, i32)> {
    let mut args = vec!["-p=json", "-o=json", "-I0"];
    args.extend_from_slice(extra);
    let (out, _, code) = run_yq_stdin_bytes_with_stderr(".", input, &args)?;
    Ok((out, code))
}

#[test]
fn a_nul_ends_a_json_input() -> Result<()> {
    for (input, expected) in [
        (&b"\0"[..], "null\n"),
        (b"\0\n", "null\n"),
        (b" \0 ", "null\n"),
        (b"\0\0", "null\n"),
        (b"\0 1", "null\n"),
        (b"\0{\"a\":1}", "null\n"),
        (b"1\0", "1\n"),
        (b"1\0\n2", "1\n"),
        (b"{\"a\":1}\0", "{\"a\":1}\n"),
    ] {
        assert_eq!(
            json_nul(input, &[])?,
            (expected.to_string(), 0),
            "{input:?}"
        );
    }
    Ok(())
}

#[test]
fn a_lone_nul_is_the_empty_document_for_yaml_output() -> Result<()> {
    let (out, _, code) = run_yq_stdin_bytes_with_stderr(".", b"\0", &["-p=json"])?;
    assert_eq!((out.as_str(), code), ("\n", 0));
    Ok(())
}

#[test]
fn explicit_json_input_makes_output_auto_yaml() -> Result<()> {
    let (out, code) = run_yq_stdin(".", "{\"a\":1}", &["-p=json", "-o", "auto"])?;
    assert_eq!((out.as_str(), code), ("a: 1\n", 0));
    let (out, code) = run_yq_stdin(".", "{\"a\":1}", &["-p=json", "-o", "auto", "-I0"])?;
    assert_eq!((out.as_str(), code), ("a: 1\n", 0));
    Ok(())
}

/// A result that is a document with no content prints only the header it was written with, whose
/// own line break ends it. `select` and the other filters that keep the document as a result
/// wrote the terminator on top, a blank line yq never writes; `.` already did not.
#[test]
fn a_kept_document_with_no_content_gets_no_extra_blank_line() -> Result<()> {
    for filter in [
        ".",
        "select(true)",
        "select(. == null)",
        "(.)",
        "..",
        "select(true) | select(true)",
    ] {
        for (input, expected) in [
            ("", "\n"),
            ("\n", "\n"),
            ("# c\n", "# c\n"),
            ("# c\n\n", "# c\n\n"),
            ("---\n", "---\n"),
            ("# c\n---\na: 1\n", "# c\n---\na: 1\n"),
        ] {
            if filter == ".." && input.contains("a: 1") {
                continue; // `..` also yields the child, `1`
            }
            if filter == "select(. == null)" && input.contains("a: 1") {
                continue; // the document is a mapping, so nothing is kept
            }
            let (out, code) = run_yq_stdin(filter, input, &[])?;
            assert_eq!(
                (out.as_str(), code),
                (expected, 0),
                "{filter} over {input:?}"
            );
        }
    }
    Ok(())
}

/// The terminator still follows a result that is not such a document: another result of the same
/// document, and a later document's own empty `---`.
#[test]
fn a_header_only_document_does_not_drop_the_terminator_of_other_results() -> Result<()> {
    let (out, code) = run_yq_stdin("select(. == null), 1", "# c\n", &[])?;
    assert_eq!((out.as_str(), code), ("# c\n1\n", 0));
    let (out, code) = run_yq_stdin("select(. == null), 1", "", &[])?;
    assert_eq!((out.as_str(), code), ("\n1\n", 0));
    Ok(())
}

/// The empty document is not a file: `filename` is empty over it (yq prints an empty line), for
/// stdin, an empty file, several empty files and an empty or whitespace-only JSON file, while
/// `file_index` and `document_index` stay `0`. A file that holds a line break is a document of
/// its own, and is named.
#[test]
fn the_empty_document_has_no_filename_5721() -> Result<()> {
    let dir = TempDir::new()?;
    let empty = dir.path().join("empty.yaml");
    std::fs::write(&empty, "")?;
    let empty2 = dir.path().join("empty2.yaml");
    std::fs::write(&empty2, "")?;
    let newline = dir.path().join("newline.yaml");
    std::fs::write(&newline, "\n")?;
    let one = dir.path().join("one.yaml");
    std::fs::write(&one, "a: 1\n")?;
    let json = dir.path().join("empty.json");
    std::fs::write(&json, " \n")?;

    for args in [&[][..], &["--eval-all"][..]] {
        let (out, code) = run_yq_stdin("filename", "", args)?;
        assert_eq!((out.as_str(), code), ("\n", 0), "stdin {args:?}");
        let (out, code) = run_yq_stdin("[filename, file_index, document_index]", "", args)?;
        assert_eq!(
            (out.as_str(), code),
            ("- \"\"\n- 0\n- 0\n", 0),
            "stdin {args:?}"
        );

        let (out, _, code) = run_yq_files("filename", &[&empty], args)?;
        assert_eq!((out.as_str(), code), ("\n", 0), "empty file {args:?}");
        let (out, _, code) = run_yq_files("filename", &[&empty, &empty2], args)?;
        assert_eq!((out.as_str(), code), ("\n", 0), "two empty files {args:?}");
        let (out, _, code) = run_yq_files("[filename, file_index]", &[&empty], args)?;
        assert_eq!(
            (out.as_str(), code),
            ("- \"\"\n- 0\n", 0),
            "empty file {args:?}"
        );

        let (out, _, code) = run_yq_files("filename", &[&newline], args)?;
        assert_eq!(
            (out.as_str(), code),
            (format!("{}\n", newline.display()).as_str(), 0),
            "a file holding a line break is named {args:?}"
        );
        // An empty file among others reads no document; the others are named as before.
        let (out, _, code) = run_yq_files("filename", &[&empty, &one], args)?;
        assert_eq!(
            (out.as_str(), code),
            (format!("{}\n", one.display()).as_str(), 0),
            "empty beside a document {args:?}"
        );

        let mut json_args = vec!["-p=json"];
        json_args.extend_from_slice(args);
        let (out, _, code) = run_yq_files("filename", &[&json], &json_args)?;
        assert_eq!(
            (out.as_str(), code),
            ("\n", 0),
            "whitespace-only JSON file {args:?}"
        );
    }
    Ok(())
}

/// `-i` over an empty file evaluates against the empty document, which has no file name either.
#[test]
fn an_inplace_write_over_an_empty_file_sees_no_filename_5721() -> Result<()> {
    let dir = TempDir::new()?;
    let empty = dir.path().join("empty.yaml");
    std::fs::write(&empty, "")?;
    let (_, _, code) = run_yq_files(".a = filename", &[&empty], &["-i"])?;
    assert_eq!(code, 0);
    assert_eq!(std::fs::read_to_string(&empty)?, "a: \"\"\n");
    Ok(())
}

/// Under `-0` the NUL replaces the line break a header-only result ends in (`# c<NUL>`, a lone
/// NUL over the empty document), as in yq v4.53.3: a comment-only, `---`-only or empty document
/// through every filter that keeps it, on the streaming routes and under `-P`.
#[test]
fn a_nul_replaces_the_line_break_of_a_header_only_result_5721() -> Result<()> {
    for (input, expected) in [
        ("", "\0"),
        ("\n", "\0"),
        ("# c\n", "# c\0"),
        ("# c\n# d\n", "# c\n# d\0"),
        ("# c\n\n", "# c\n\0"),
        ("---\n", "---\0"),
        ("---\n# c\n", "---\n# c\0"),
        ("# c\n---\n", "# c\n---\0"),
        ("# c\n---\n# d\n", "# c\n---\n# d\0"),
        ("# c\n---\na: 1\n", "# c\n---\na: 1\0"),
    ] {
        for filter in [".", "select(true)", "select(. == null)", "(.)", ".."] {
            if filter == ".." && input.contains("a: 1") {
                continue; // `..` also yields the child
            }
            if filter == "select(. == null)" && input.contains("a: 1") {
                continue; // the document is a mapping, so nothing is kept
            }
            let (out, code) = run_yq_stdin(filter, input, &["-0"])?;
            assert_eq!(
                (out.as_str(), code),
                (expected, 0),
                "-0 {filter} over {input:?}"
            );
        }
        let (out, code) = run_yq_stdin(".", input, &["-0", "-P"])?;
        assert_eq!((out.as_str(), code), (expected, 0), "-0 -P over {input:?}");
    }
    Ok(())
}

/// Another result of the same document still gets its NUL after the header-only one, which lost
/// its break: `# c<NUL>1<NUL>`.
#[test]
fn a_nul_still_follows_the_other_results_of_a_header_only_document_5721() -> Result<()> {
    let (out, code) = run_yq_stdin("select(. == null), 1", "# c\n", &["-0"])?;
    assert_eq!((out.as_str(), code), ("# c\x001\x00", 0));
    Ok(())
}

/// With `--colors` a comment line is one colored span that holds its own break, so under `-0`
/// the NUL follows the span; a `---` has no break inside its span and loses it, as plain output
/// does.
#[test]
fn a_nul_after_a_colored_header_only_result_5721() -> Result<()> {
    for (input, expected) in [
        ("# c\n", "\u{1b}[90m# c\n\u{1b}[0m\0"),
        ("---\n", "---\0"),
        ("", "\0"),
        ("---\n# c\n", "---\n\u{1b}[90m# c\n\u{1b}[0m\0"),
    ] {
        for (filter, extra) in [
            (".", &["-0", "-C"][..]),
            ("select(true)", &["-0", "-C"][..]),
            (".", &["-0", "-C", "-P"][..]),
        ] {
            let (out, code) = run_yq_stdin(filter, input, extra)?;
            assert_eq!(
                (out.as_str(), code),
                (expected, 0),
                "{filter} {extra:?} over {input:?}"
            );
        }
    }
    Ok(())
}

/// `--eval-all` over an input with no document in it reads one null document, and prints it as yq
/// v4.53.3 does: as nothing (`[.]` is `-`, `{"a": .}` is `a:`), with a comment-only file's
/// comments and a lone `---`, where it printed `null` (`- null`, `a: null`). yq evaluates a list of
/// one document as it evaluates that document alone, and every row here is also the plain mode's.
#[test]
fn eval_all_over_an_empty_input_prints_the_empty_node_5721() -> Result<()> {
    const FILTERS: [&str; 8] = [
        "select(true)",
        "[.]",
        "{\"a\": .}",
        ". as $x | $x",
        "select(. == null)",
        "[.] | .[0]",
        "select(true) | tag",
        "[.] | length",
    ];
    // What yq prints for each filter, given what the document itself prints (`.`).
    let expected = |own: &str, null_text: &str| {
        let bare = if null_text.is_empty() {
            String::new()
        } else {
            format!(" {null_text}")
        };
        [
            own.to_string(),
            format!("-{bare}\n"),
            format!("a:{bare}\n"),
            own.to_string(),
            own.to_string(),
            own.to_string(),
            "!!null\n".to_string(),
            "1\n".to_string(),
        ]
    };
    let dir = TempDir::new()?;
    let file = |name: &str, text: &str| -> Result<std::path::PathBuf> {
        let path = dir.path().join(name);
        std::fs::write(&path, text)?;
        Ok(path)
    };
    let empty = file("empty.yaml", "")?;
    let empty2 = file("empty2.yaml", "")?;
    let comment = file("comment.yaml", "# c\n")?;
    let dash = file("dash.yaml", "---\n")?;
    let blank = file("blank.yaml", "\n\n")?;
    let null_with_comment = file("null.yaml", "# c\nnull\n")?;
    let json = file("ws.json", " \n")?;
    let xml = file("empty.xml", "")?;

    for (i, filter) in FILTERS.iter().enumerate() {
        for args in [&["--eval-all"][..], &["-n", "--eval-all"][..], &["-n"][..]] {
            let (out, code) = run_yq_stdin(filter, "", args)?;
            assert_eq!(
                (out.as_str(), code),
                (expected("\n", "")[i].as_str(), 0),
                "stdin {args:?} {filter}"
            );
        }
        for (name, files, extra, own, null_text) in [
            ("empty file", vec![&empty], &[][..], "\n", ""),
            ("two empty files", vec![&empty, &empty2], &[][..], "\n", ""),
            ("comment-only file", vec![&comment], &[][..], "# c\n", ""),
            ("lone ---", vec![&dash], &[][..], "---\n", ""),
            ("blank lines", vec![&blank], &[][..], "\n\n", ""),
            (
                "null under a comment",
                vec![&null_with_comment],
                &[][..],
                "# c\nnull\n",
                "null",
            ),
            (
                "whitespace-only JSON",
                vec![&json],
                &["-p=json", "-o=yaml"][..],
                "\n",
                "",
            ),
            (
                "empty XML",
                vec![&xml],
                &["-p=xml", "-o=yaml"][..],
                "\n",
                "",
            ),
        ] {
            let paths: Vec<&std::path::Path> = files.iter().map(|p| p.as_path()).collect();
            let mut args = vec!["--eval-all"];
            args.extend_from_slice(extra);
            let (out, _, code) = run_yq_files(filter, &paths, &args)?;
            let want = &expected(own, null_text)[i];
            assert_eq!((out.as_str(), code), (want.as_str(), 0), "{name} {filter}");
            let (plain, _, code) = run_yq_files(filter, &paths, extra)?;
            assert_eq!(
                (plain.as_str(), code),
                (want.as_str(), 0),
                "{name} {filter} (plain)"
            );
        }
    }
    // Two results of the one document are not separated by a `---`.
    let (out, _, code) = run_yq_files(".a, filename", &[empty.as_path()], &["--eval-all"])?;
    assert_eq!((out.as_str(), code), ("null\n\n", 0));
    Ok(())
}

/// The filter runs once over an empty input under `--eval-all`: the run that prints the empty node
/// does not evaluate the list first, so a `debug` (a `--jq-extensions` builtin) in it reports once,
/// and the run prints what it prints without `--eval-all`.
#[test]
fn eval_all_over_an_empty_input_runs_the_filter_once_5721() -> Result<()> {
    for args in [&["--jq-extensions"][..], &["--jq-extensions", "-n"][..]] {
        let (plain, _, _) = run_yq_stdin_bytes_with_stderr("[.] | debug", b"", args)?;
        let mut eval_all = args.to_vec();
        eval_all.push("--eval-all");
        let (out, err, code) = run_yq_stdin_bytes_with_stderr("[.] | debug", b"", &eval_all)?;
        assert_eq!((out.as_str(), code), (plain.as_str(), 0), "{args:?}");
        assert_eq!(err.matches("DEBUG").count(), 1, "{args:?}: {err}");
    }
    // An error ends the run as before, printing nothing.
    let (out, err, code) =
        run_yq_stdin_bytes_with_stderr(".a, error(\"x\")", b"", &["--eval-all"])?;
    assert_eq!((out.as_str(), code), ("", 1), "{err}");
    assert!(err.contains('x'), "{err}");
    Ok(())
}
