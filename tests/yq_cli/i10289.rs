//! #10289: `parent(N)` takes digits with at most one `-`, written straight after the name, as
//! yq v4.53.3 does. Anything else is refused at parse time; `--jq-extensions` keeps the general
//! form. Expected values are captured from yq.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "a:\n  b:\n    c: 1\nn: 1\n";
const ARGS: &[&str] = &["-o=json", "-I=0"];
const BAD_EXPRESSION: &str = "bad expression, please check expression syntax";

#[test]
fn parent_takes_a_literal_as_yq_does_10289() -> Result<()> {
    for (parent, want) in [
        ("parent", "{\"c\":1}\n"),
        ("parent()", "{\"c\":1}\n"),
        ("parent( )", "{\"c\":1}\n"),
        ("parent ()", "{\"c\":1}\n"),
        ("parent (  )", "{\"c\":1}\n"),
        ("parent(0)", "1\n"),
        ("parent(1)", "{\"c\":1}\n"),
        ("parent(01)", "{\"c\":1}\n"),
        ("parent(2)", "{\"b\":{\"c\":1}}\n"),
        ("parent(007)", ""),
        ("parent(-0)", "1\n"),
        ("parent(-1)", "{\"a\":{\"b\":{\"c\":1}},\"n\":1}\n"),
        ("parent(-01)", "{\"a\":{\"b\":{\"c\":1}},\"n\":1}\n"),
        ("parent(-2)", "{\"b\":{\"c\":1}}\n"),
        ("parent(9223372036854775807)", ""),
        ("parent(-9223372036854775808)", "1\n"),
        ("parent(1).a", "null\n"),
    ] {
        let filter = format!(".a.b.c | {parent}");
        let (out, err, code) = run_yq_stdin_with_stderr(&filter, DOC, ARGS)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn parent_refuses_other_arguments_10289() -> Result<()> {
    // yq refuses all but the last five, which it reads as an operator on what precedes `parent`.
    for parent in [
        "parent (1)",
        "parent (-1)",
        "parent( 1)",
        "parent(1 )",
        "parent( -1)",
        "parent(1.5)",
        "parent(-1.5)",
        "parent(1e1)",
        "parent(0x1)",
        "parent(.n)",
        "parent((1))",
        "parent(1,2)",
        "parent(1;2)",
        "parent(1+1)",
        "parent(null)",
        r#"parent("1")"#,
        "parent(1#c\n)",
        "parent(-)",
        "parent(+1)",
        "parent( +1)",
        "parent(- 1)",
        "parent(--1)",
        "parent(2;)",
    ] {
        let filter = format!(".a.b.c | {parent}");
        let (out, err, code) = run_yq_stdin_with_stderr(&filter, DOC, ARGS)?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(err.contains(BAD_EXPRESSION), "{filter}: {err}");
    }
    Ok(())
}

#[test]
fn parent_refuses_a_literal_out_of_range_first_10289() -> Result<()> {
    for n in ["99999999999999999999", "-99999999999999999999"] {
        let filter = format!(".a | parent({n})");
        let (out, err, code) = run_yq_stdin_with_stderr(&filter, DOC, ARGS)?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        let want = format!("strconv.ParseInt: parsing \"{n}\": value out of range");
        assert!(err.contains(&want), "{filter}: {err}");
    }
    Ok(())
}

/// The write that used to empty the file is refused before anything is read.
#[test]
fn a_refused_parent_leaves_the_file_alone_10289() -> Result<()> {
    let text = "items:\n- a: 1\n";
    let mut file = NamedTempFile::new()?;
    file.write_all(text.as_bytes())?;
    let (_, _, code) = run_yq_files(
        ".items[] | select(false) | parent(1.5)",
        &[file.path()],
        &["-i"],
    )?;
    assert_eq!(code, 1);
    assert_eq!(std::fs::read_to_string(file.path())?, text);
    Ok(())
}

#[test]
fn jq_extensions_keep_the_general_parent_10289() -> Result<()> {
    for parent in ["parent (1)", "parent( 1 )", "parent(0+1)"] {
        let filter = format!(".a.b.c | {parent}");
        let (out, err, code) =
            run_yq_stdin_with_stderr(&filter, DOC, &["-o=json", "-I=0", "--jq-extensions"])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            ("{\"c\":1}\n", "", 0),
            "{filter}"
        );
    }
    Ok(())
}
