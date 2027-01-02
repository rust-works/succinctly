//! #10284: `flatten(N)` takes bare digits written straight after the name, as yq v4.53.3's lexer
//! reads it. Any other argument is `bad expression` at parse time; `--jq-extensions` keeps jq's
//! general form. Expected values are captured from yq.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "[[1,[2,[3]]]]\n";
const BAD_EXPRESSION: &str = "bad expression, please check expression syntax";

#[test]
fn flatten_takes_bare_digits_as_yq_does_10284() -> Result<()> {
    for (filter, want) in [
        ("flatten", "[1,2,3]\n"),
        ("flatten()", "[1,2,3]\n"),
        ("flatten ()", "[1,2,3]\n"),
        ("flatten( )", "[1,2,3]\n"),
        ("flatten#c", "[1,2,3]\n"),
        ("flatten(0)", "[[1,[2,[3]]]]\n"),
        ("flatten(00)", "[[1,[2,[3]]]]\n"),
        ("flatten(01)", "[1,[2,[3]]]\n"),
        ("flatten(010)", "[1,2,3]\n"),
        ("flatten(1)", "[1,[2,[3]]]\n"),
        ("flatten(1)[0]", "1\n"),
        ("flatten(1).[0]", "1\n"),
        ("flatten(9223372036854775807)", "[1,2,3]\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn flatten_refuses_what_yq_refuses_10284() -> Result<()> {
    for filter in [
        "flatten(.n)",
        "flatten(1+1)",
        "flatten( 1 )",
        "flatten( 1)",
        "flatten(1 )",
        "flatten (1)",
        "flatten #c\n(1)",
        "flatten(1#c\n)",
        "flatten((1))",
        "flatten(-1)",
        "flatten(1.5)",
        "flatten(1e3)",
        "flatten(0x1)",
        "flatten(null)",
        r#"flatten("a")"#,
        "flatten(1;2)",
        "flatten(1,2)",
        ".[] | select(false) | flatten(.n)",
        r#"eval("flatten( 1 )")"#,
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(err.contains(BAD_EXPRESSION), "{filter}: {err}");
    }
    let filter = "flatten(9223372036854775808)";
    let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
    assert_eq!((out.as_str(), code), ("", 1), "{err}");
    assert!(
        err.contains(r#"strconv.ParseInt: parsing "9223372036854775808": value out of range"#),
        "{err}"
    );
    Ok(())
}

#[test]
fn refused_flatten_leaves_the_file_alone_10284() -> Result<()> {
    let text = "items: [1]\nn: 1\n";
    let mut file = NamedTempFile::new()?;
    file.write_all(text.as_bytes())?;
    let filter = ".items[] | select(false) | flatten(.n)";
    let (_, err, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
    assert_eq!(code, 1, "{err}");
    assert!(err.contains(BAD_EXPRESSION), "{err}");
    assert_eq!(std::fs::read_to_string(file.path())?, text);
    Ok(())
}

#[test]
fn jq_extensions_keeps_the_general_flatten_argument_10284() -> Result<()> {
    for filter in [
        "flatten( 1 )",
        "flatten (1)",
        "flatten((1))",
        "flatten(0+1)",
        "1 as $n | flatten($n)",
    ] {
        let args = ["--jq-extensions", "-o=json", "-I=0"];
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &args)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            ("[1,[2,[3]]]\n", "", 0),
            "{filter}"
        );
    }
    Ok(())
}
