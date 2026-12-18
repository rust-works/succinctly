//! #9134, #9169: yq decodes `-p=json` input with a JSON decoder, which has no comments, anchors,
//! aliases, tags, document markers or directives. `succinctly yq` read them as the YAML they are.
//! Every row was captured from yq v4.53.3 as `yq -p=json -o=json -I=0 .`.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const ARGS: &[&str] = &["-p=json", "-o=json", "-I=0"];

/// Each input fails, after printing the values in front of what is refused.
fn check_refused(rows: &[(&str, &str)]) -> Result<()> {
    for (input, printed) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", input, ARGS)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*printed, 1),
            "{input:?}: {stderr}"
        );
        assert!(stderr.contains("YAML parse error"), "{input:?}: {stderr}");
    }
    Ok(())
}

#[test]
fn a_comment_in_json_is_refused_9169() -> Result<()> {
    check_refused(&[
        ("{\"a\":1 # c\n}", ""),
        ("{\"a\": # c\n1}", ""),
        ("{# c\n\"a\":1}", ""),
        ("{\"a\":1,\n# c\n\"b\":2}", ""),
        ("[1 # c\n]", ""),
        ("[# c\n1]", ""),
        ("[1,\n# c\n2]", ""),
        ("[[1]# c\n]", ""),
        ("{\"a\":[1 # c\n]}", ""),
        ("# c\n1", ""),
        ("# c\n[1]", ""),
        ("# c", ""),
        ("[1] # c", "[1]\n"),
        ("[1] # ]", "[1]\n"),
        ("{\"a\":1}# c\n", "{\"a\":1}\n"),
    ])
}

#[test]
fn an_anchor_alias_or_tag_on_an_array_item_is_refused_9134() -> Result<()> {
    check_refused(&[
        ("[&x 1,*x]", ""),
        ("[&x [1]]", ""),
        ("[&x {\"a\":1}]", ""),
        ("[1,\n&x \n2]", ""),
        ("[*x]", ""),
        ("[!!str 2]", ""),
        ("[! 1]", ""),
        ("{\"a\":[!!int \"7\"]}", ""),
        ("{\"a\":[!secret \"pw\"]}", ""),
    ])
}

#[test]
fn a_document_marker_or_directive_is_refused_9134() -> Result<()> {
    check_refused(&[
        ("--- {\"a\":1}", ""),
        ("---\n1", ""),
        ("---", ""),
        ("...", ""),
        ("%YAML 1.2\n---\n{\"a\":1}", ""),
        ("{\"a\":1}\n---\n{\"b\":2}", "{\"a\":1}\n"),
    ])
}

/// JSON's whitespace is ASCII.
#[test]
fn a_unicode_line_break_after_an_array_item_is_refused_9134() -> Result<()> {
    check_refused(&[
        ("[1\u{85}]", ""),
        ("[1\u{2028},2]", ""),
        ("{\"a\":[1\u{2029}]}", ""),
    ])
}

/// Inside a string they are text, and values in a row are still a stream.
#[test]
fn json_that_looks_like_yaml_is_still_read_9134() -> Result<()> {
    for (input, expected) in [
        ("[\"a # b\"]", "[\"a # b\"]\n"),
        (
            "{\"a # b\":\"c & d * e ! f\"}",
            "{\"a # b\":\"c & d * e ! f\"}\n",
        ),
        (
            "[\"--- x\",\"%y\",\"\u{85}\",\"\u{2028}\"]",
            "[\"--- x\",\"%y\",\"\u{85}\",\"\\u2028\"]\n",
        ),
        ("{\"a\":1}\n\n{\"b\":2}\n", "{\"a\":1}\n{\"b\":2}\n"),
        (" [1 ,\r\n\t2 ] \n", "[1,2]\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", input, ARGS)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{input:?}"
        );
    }
    Ok(())
}
