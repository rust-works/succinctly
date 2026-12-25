//! #9078: yq writes any zero-argument operator with empty parentheses too (`length()`,
//! `to_json()`), and after most bare ones its parser allows no traversal: `length.b` is
//! `bad expression`. succinctly refused the first and answered nothing for the second. Every
//! expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "a: {b: {c: x}}\n";

fn answers(filter: &str, args: &[&str], expected: &str) -> Result<()> {
    let mut all = vec!["-o=json", "-I=0"];
    all.extend_from_slice(args);
    let (stdout, code) = run_yq_stdin(filter, DOC, &all)?;
    assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
    Ok(())
}

#[test]
fn empty_parentheses_on_a_zero_argument_operator_9078() -> Result<()> {
    answers(".a | length()", &[], "1\n")?;
    answers(".a | length( )", &[], "1\n")?;
    answers(".a | keys()", &[], "[\"b\"]\n")?;
    answers(".a | keys() | length", &[], "1\n")?;
    answers(
        ".a | to_entries()",
        &[],
        "[{\"key\":\"b\",\"value\":{\"c\":\"x\"}}]\n",
    )?;
    answers(".a | sort()", &[], "{\"b\":{\"c\":\"x\"}}\n")?;
    answers(".a | min() | type", &[], "\"!!map\"\n")?;
    answers(".a | length()()", &[], "1\n")?;
    answers(".a | parent().a | length", &[], "1\n")?;
    answers(".a | path()", &[], "[\"a\"]\n")?;
    answers(".a | path ()", &[], "[\"a\"]\n")?;
    answers(".a | length( # c\n)", &[], "1\n")?;
    answers("[true, false] | any()", &[], "true\n")?;
    answers("[true, false] | all()", &[], "false\n")?;
    answers("[[1], [2]] | flatten()", &[], "[1,2]\n")?;
    answers(".a.b.c | @json() | type", &[], "\"!!str\"\n")?;
    answers(".a | to_json() | length", &[], "30\n")?;
    answers(".a | to_json( ) | length", &[], "30\n")?;
    let (stdout, code) = run_yq_stdin(".a | to_xml()", DOC, &[])?;
    assert_eq!(
        (stdout.as_str(), code),
        ("<b>\n  <c>x</c>\n</b>\n\n", 0),
        "to_xml()"
    );
    let (stdout, code) = run_yq_stdin(".a | to_yaml()", DOC, &[])?;
    assert_eq!((stdout.as_str(), code), ("{b: {c: x}}\n\n", 0), "to_yaml()");
    Ok(())
}

#[test]
fn a_bare_operator_that_nothing_traverses_9078() -> Result<()> {
    for filter in [
        ".a | length.b",
        ".a | length .b",
        ".a | length[0]",
        ".a | length []",
        ".a | tag.b",
        ".a | key.b",
        ".a | document_index.b",
        ".a | to_xml.b",
        ".a | to_props.b",
        ".a | to_entries | from_entries.b",
        ".a | @json.b",
        ".a | env.b",
        "length.b = 1",
        "length()[0]",
        "tag()[]",
        "parent()[0]",
        ".a | to_json(0).b",
        ".a | to_json(0)[0]",
        ".a | to_yaml(2).b",
        ".a | to_xml(2).b",
        ".a | to_xml(2)[0]",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert!(stdout.is_empty() && code != 0, "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn a_traversal_yq_reads_is_still_read_9078() -> Result<()> {
    answers(".a | (length).b", &[], "")?;
    answers(".a | length | .b", &[], "")?;
    answers(".a | length as $n | $n", &[], "1\n")?;
    answers(".a | keys[0]", &[], "\"b\"\n")?;
    answers(".a | to_entries[0] | .key", &[], "\"b\"\n")?;
    answers(".a.b | parent.b.c", &[], "\"x\"\n")?;
    answers(".a | {\"length\": .b} | .length.c", &[], "\"x\"\n")?;
    // With jq's syntax enabled, the jq reading stands.
    answers(".a | keys | length | tostring.b?", &["--jq-extensions"], "")
}

/// A field or variable name that ends in an operator's name is not that operator.
#[test]
fn a_name_ending_in_an_operator_is_still_a_name_9078() -> Result<()> {
    let doc = "a?length: {b: 1}\na+keys: {b: 2}\nmy-key: {b: 3}\n";
    for (filter, expected) in [
        (".a?length.b", "1\n"),
        (".a+keys.b", "2\n"),
        (".my-key.b", "3\n"),
        (".[\"my-key\"] as $my-key | $my-key.b", "3\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
