//! #8907: yq decodes one document at a time, so when a later document does not parse the ones
//! before it are already printed. `succinctly yq` parsed the whole input first and printed
//! nothing. Rows are captured from yq v4.53.3.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_stdin_with_stderr;

fn check(filter: &str, input: &str, args: &[&str], want: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
    assert_eq!(stdout, want, "{filter} {args:?} {input:?}: {stderr}");
    assert_eq!(code, 1, "{filter} {args:?} {input:?}: {stderr}");
    assert_eq!(
        stderr.matches("Error:").count(),
        1,
        "{filter} {args:?} {input:?}: {stderr}"
    );
    Ok(())
}

#[test]
fn earlier_documents_are_printed_before_the_parse_error() -> Result<()> {
    for (input, want) in [
        ("a: 1\n---\nb: - x\n", "a: 1\n"),
        ("a: 1\n---\nb: 2\n---\nc: \"x\n", "a: 1\n---\nb: 2\n"),
        ("a: 1\n---\n}\n", "a: 1\n"),
        ("a: 1\n---\n[1,\n", "a: 1\n"),
        ("a: 1\n---\n*nope\n", "a: 1\n"),
        ("a: 1\n---\n- \"x\n", "a: 1\n"),
        ("a: 1\n---\nb: c: d\n", "a: 1\n"),
        ("a: 1\n...\nb: - x\n", "a: 1\n"),
        ("a: 1\n...\n---\n&q \"x\n", "a: 1\n"),
        ("a: |\n  t\n---\nb: - x\n", "a: |\n  t\n"),
        // Two values on one line: yq scans both, so the document above is finished.
        ("a: 1\n---\n\"x\" y\n", "a: 1\n"),
        ("a: 1\n---\n[,]\n", "a: 1\n"),
        ("a: 1\n...\n# c\n---\nb: - x\n", "a: 1\n"),
        ("# head\na: 1\n---\nb: - x\n", "# head\na: 1\n"),
        // A bad directive is raised by yq's parser, so the document above is printed.
        ("a: 1\n...\n%YAML 1.2\n---\nb: 2\n", "a: 1\n"),
        ("a: 1\n...\n%YAML 1.1\n%YAML 1.1\n---\nb: 2\n", "a: 1\n"),
        (
            "a: 1\n...\n%TAG !e! tag:a,2000:\n%TAG !e! tag:b,2000:\n---\nb: 2\n",
            "a: 1\n",
        ),
        (
            "a: 1\n---\nb: 2\n...\n%YAML 1.2\n---\nc: 3\n",
            "a: 1\n---\nb: 2\n",
        ),
    ] {
        check(".", input, &[], want)?;
    }
    Ok(())
}

/// yq reads two tokens past a marker before it ends the document above it.
#[test]
fn a_document_that_fails_at_its_first_token_takes_the_one_before_it() -> Result<()> {
    for bad in [
        "\"x\n",
        "'x\n",
        "@x\n",
        "`x\n",
        "\t@\n",
        "&q \"x\n",
        "!t \"x\n",
        "[ \"x\n",
        "{ \"x\n",
        "\"x\\q\"\n",
        "|x\n",
        "foo\nbar: 1\n",
        "# c\n\"x\n",
        "[@x\n",
        "&a @x\n",
        "!t \"x\\q\"\n",
        "[\n\"x\n",
        "&a\n\"x\n",
        "'x' @\n",
    ] {
        check(".", &format!("a: 1\n---\n{bad}"), &[], "")?;
        check(".", &format!("a: 1\n---\nc: 2\n---\n{bad}"), &[], "a: 1\n")?;
    }
    check(".", "a: 1\n--- b: - x\n", &[], "")?;
    check(".", "a: 1\n--- \"x\n", &[], "")?;
    check(".", "a: 1\n...\n---\n\"x\n", &[], "")?;
    check(".", "a: 1\n---\n---\n\"x\n", &[], "")?;
    // Two tokens scan before the failing one here.
    for bad in [
        "- a\n b: 1\n",
        "&a foo\nbar: 1\n",
        "[[[[ \"x\n",
        "&a [ \"x\n",
    ] {
        check(".", &format!("a: 1\n---\n{bad}"), &[], "a: 1\n")?;
    }
    Ok(())
}

#[test]
fn nothing_is_printed_when_the_first_document_fails() -> Result<()> {
    for input in [
        "b: - x\n",
        "---\nb: - x\n",
        "# c\n---\n\"x\n",
        "a: \"p\n---\n",
    ] {
        check(".", input, &[], "")?;
    }
    Ok(())
}

#[test]
fn every_printing_route_answers_the_same_documents() -> Result<()> {
    let input = "a: 1\n---\nb: - x\n";
    for (filter, args, want) in [
        (".a", &[][..], "1\n"),
        (".", &["-o=json", "-I=0"], "{\"a\":1}\n"),
        ("{\"v\": .a}", &[], "v: 1\n"),
        (".a + 1", &[], "2\n"),
        (".a", &["--doc", "0"], "1\n"),
    ] {
        check(filter, input, args, want)?;
    }
    let empty = "a: 1\n---\n---\nb: - x\n";
    check(".", empty, &["-o=json", "-I=0"], "{\"a\":1}\nnull\n")
}

/// An error on an earlier document is the only one yq reports, and `-e` finding no match gives
/// way to the parse error.
#[test]
fn one_complaint_ends_the_run() -> Result<()> {
    let input = "a: 1\n---\nb: - x\n";
    for (filter, args, says) in [
        (".a | error(\"boom\")", &[][..], "boom"),
        (".a | error(\"boom\")", &["-e"], "boom"),
        ("select(.a == 2)", &["-e"], "parse error"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("", 1),
            "{filter} {args:?}: {stderr}"
        );
        assert_eq!(
            stderr.matches("Error:").count(),
            1,
            "{filter} {args:?}: {stderr}"
        );
        assert!(stderr.contains(says), "{filter} {args:?}: {stderr}");
    }
    Ok(())
}

/// A control character is refused before any document is read, as yq's reader does.
#[test]
fn a_control_character_prints_nothing() -> Result<()> {
    check(".", "a: 1\n---\nb: 2\n---\nd: \u{1}\n", &[], "")
}

fn run_files(args: &[&str]) -> Result<(String, String, Option<i32>, String)> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("g.yaml"), "g: 1\n")?;
    std::fs::write(dir.path().join("m.yaml"), "a: 1\n---\nb: - x\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .current_dir(dir.path())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code(),
        std::fs::read_to_string(dir.path().join("m.yaml"))?,
    ))
}

#[test]
fn a_later_file_is_not_read_and_the_error_names_the_failing_one() -> Result<()> {
    for filter in [".", "{\"v\": .}"] {
        let (stdout, stderr, code, _) = run_files(&[filter, "g.yaml", "m.yaml", "g.yaml"])?;
        assert_eq!(code, Some(1), "{stderr}");
        assert_eq!(stdout.matches("g: 1").count(), 1, "{stdout}");
        assert!(stdout.contains("a: 1"), "{stdout}");
        assert!(stderr.contains("m.yaml") || filter != ".", "{stderr}");
    }
    Ok(())
}

#[test]
fn inplace_and_eval_all_still_answer_nothing() -> Result<()> {
    for args in [
        &["-i", ".a = 2", "m.yaml"][..],
        &["ea", ".", "m.yaml"],
        &["ea", "{\"v\": .}", "m.yaml"],
    ] {
        let (stdout, stderr, code, file) = run_files(args)?;
        assert_eq!((stdout.as_str(), code), ("", Some(1)), "{args:?}: {stderr}");
        assert_eq!(file, "a: 1\n---\nb: - x\n", "{args:?}");
    }
    Ok(())
}
