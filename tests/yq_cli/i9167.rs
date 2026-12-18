//! #9167: yq decodes `-p=json` input with a JSON decoder, which takes a tab on a line after the
//! document as the space it is. `succinctly yq` printed the document and then failed with the YAML
//! tab-indentation error. Every row was captured from yq v4.53.3 as `yq -p=json -o=json -I=0 .`.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const ARGS: &[&str] = &["-p=json", "-o=json", "-I=0"];

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (input, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", input, ARGS)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{input:?}"
        );
    }
    Ok(())
}

#[test]
fn a_tab_line_after_a_json_value_is_whitespace_9167() -> Result<()> {
    check(&[
        ("{\"a\":1}\n\t", "{\"a\":1}\n"),
        ("{\"a\":1}\n\n\t", "{\"a\":1}\n"),
        ("\"x\"\n\t", "\"x\"\n"),
        ("{\"a\":1}\n \t ", "{\"a\":1}\n"),
        ("{\"a\":1}\r\n\t\r", "{\"a\":1}\n"),
        ("[1]\n\t\n", "[1]\n"),
        ("1\n\t", "1\n"),
    ])
}

#[test]
fn a_tab_inside_or_beside_json_values_keeps_working_9167() -> Result<()> {
    check(&[
        ("{\"a\":1}\t", "{\"a\":1}\n"),
        ("\t{\"a\":1}", "{\"a\":1}\n"),
        ("{\"a\":\t1}", "{\"a\":1}\n"),
        ("{\"a\":1}\n\t{\"b\":2}", "{\"a\":1}\n{\"b\":2}\n"),
        ("{\"a\":1}\n{\"b\":2}\n\t", "{\"a\":1}\n{\"b\":2}\n"),
    ])
}

/// What is not whitespace after the value is still the error it was.
#[test]
fn content_after_a_json_value_is_still_refused_9167() -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", "{\"a\":1}\n\tx", ARGS)?;
    assert_eq!(stdout, "{\"a\":1}\n");
    assert_ne!(code, 0, "{stderr}");
    Ok(())
}
