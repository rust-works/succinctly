//! #10279: a metadata assignment with no target before it (`tag = "x"`, `.a | style = "x"`) is
//! refused while the filter is parsed, as in yq. It was refused when it ran, so behind a stage that
//! answers nothing it exited 0 and `-i` emptied the file. Every refusal and output was captured live
//! from yq v4.53.3, but for the `def`, which only `--jq-extensions` has.

use std::io::Write;

use crate::{run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;
use tempfile::NamedTempFile;

const DOC: &str = "a: 1\nb: x\nc: [1, 2]\n";

/// The filters yq refuses, with the operator its message names.
const REFUSED: &[(&str, &str)] = &[
    (r#".z[] | tag="x""#, "|"),
    (r#".z[] | tag |= "x""#, "|"),
    (".z[] | tag = .b", "|"),
    (r#".z[] | type = "x""#, "|"),
    (r#".z[] | style = "flow""#, "|"),
    (r#".z[] | anchor = "x""#, "|"),
    (r#".z[] | alias = "x""#, "|"),
    (r#".z[] | line_comment = "x""#, "|"),
    (r#".z[] | headComment |= "x""#, "|"),
    (r#".z[] | footcomment = "x""#, "|"),
    (r#".z[] | comments = "x""#, "|"),
    (r#".z[] | "y" + tag = "x""#, "|"),
    (r#".z[] | (.b | tag = "x")"#, "|"),
    (r#".z[] | select(tag = "x")"#, "|"),
    (r#".z[] as $x | tag = "x""#, "|"),
    (r#".a tag = "x" | tag = "y""#, "|"),
    (r#"del(.z[] | tag = "x")"#, "|"),
    (r#".z[], tag = "x""#, ","),
    (r#"{"a": tag = "x"}"#, ":"),
    (r#"with(.z[]; tag = "x")"#, ";"),
    (r#"with(.a; style = "double")"#, ";"),
    (r#".a = tag = "x""#, "="),
    (r#".z[] |= (tag = "x")"#, "|="),
    (r#".a and tag = "x""#, "and"),
    (r#".a + tag = "x""#, "+"),
    // Nothing stands before the operator, which is the one left short: the keyword as written.
    (r#"tag = "x""#, "tag"),
    (r#"lineComment |= "x""#, "lineComment"),
    (r#"type = "x" | .a"#, "type"),
    (r#"select(style = "x")"#, "style"),
    (r#"[alias = "x"]"#, "alias"),
    (r#"comments="x""#, "comments="),
    (r#"comments  |= "x""#, "comments  |="),
];

#[test]
fn a_metadata_assignment_without_a_target_is_refused_10279() -> Result<()> {
    for &(filter, op) in REFUSED {
        let want = format!("Error: '{op}' expects 2 args but there is 1\n");
        for args in [&[] as &[&str], &["--jq-extensions"]] {
            let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, args)?;
            assert_eq!(
                (out.as_str(), err.as_str(), code),
                ("", want.as_str(), 1),
                "{filter} {args:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn an_in_place_run_leaves_the_file_10279() -> Result<()> {
    for filter in [
        r#".z[] | tag="x""#,
        r#".z[] | style |= "flow""#,
        r#"select(.a == 2) | comments = "x""#,
    ] {
        let mut file = NamedTempFile::new()?;
        file.write_all(DOC.as_bytes())?;
        let path = file.path().to_str().expect("a UTF-8 path");
        let (out, code) = run_yq_file(filter, path, &["-i"])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
        assert_eq!(std::fs::read_to_string(path)?, DOC, "{filter}");
    }
    Ok(())
}

/// The other refusals of an operator left one argument short print yq's line too; any other parse
/// error keeps its position.
#[test]
fn only_an_operator_left_short_prints_yqs_line_10279() -> Result<()> {
    for (filter, want) in [
        (".a | -.b", "Error: '|' expects 2 args but there is 1\n"),
        (".a, first", "Error: ',' expects 2 args but there is 1\n"),
    ] {
        let (_, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((err.as_str(), code), (want, 1), "{filter}");
    }
    let (_, err, code) = run_yq_stdin_with_stderr(".a | (", DOC, &[])?;
    assert_eq!(code, 1, "{err}");
    assert!(
        err.starts_with("Error: parse error: parse error at position "),
        "{err}"
    );
    Ok(())
}

/// What yq reads as something else: an assignment with its target, a comparison, a field, and an
/// assignment to a getter that is an ordinary term.
#[test]
fn a_keyword_that_is_no_dangling_assignment_is_accepted_10279() -> Result<()> {
    let cases = [
        (r#".a tag = "x""#, "a: !<x> 1\nb: x\nc: [1, 2]\n"),
        (
            r#"with(.a; . style = "double")"#,
            "a: \"1\"\nb: x\nc: [1, 2]\n",
        ),
        (r#".a | tag == "!!int""#, "true\n"),
        (r#".a | tag=="x""#, "false\n"),
        (r#".a | type() = "x""#, "1\n"),
        (r#".a | (type) = "x""#, "1\n"),
        (r#"(.a | tag) = "x""#, DOC),
        (r#".tag = "x""#, "a: 1\nb: x\nc: [1, 2]\ntag: x\n"),
    ];
    for (filter, want) in cases {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

/// A name the program defines is a call, as it was: yq has no `def`.
#[test]
fn a_defined_name_is_still_a_target_10279() -> Result<()> {
    let (out, code) = run_yq_stdin("def tag: .a; tag = 5", DOC, &["--jq-extensions"])?;
    assert_eq!((out.as_str(), code), ("a: 5\nb: x\nc: [1, 2]\n", 0));
    Ok(())
}
