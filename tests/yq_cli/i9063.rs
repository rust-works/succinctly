//! #9063: yq's `@xml` is `to_xml(0)`, `@xmld`, `@yamld`, `@jsond`, `@propsd`, `@csvd` and `@tsvd`
//! are the `from_NAME` decoders, and `to_xml(N)` takes an indent. succinctly rejected them all.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "a: {b: {c: x, d: [1, 2]}}\n";

fn answers(input: &str, filter: &str, args: &[&str], expected: &str) -> Result<()> {
    let (stdout, code) = run_yq_stdin(filter, input, args)?;
    assert_eq!(
        (stdout.as_str(), code),
        (expected, 0),
        "{filter} on {input}"
    );
    Ok(())
}

#[test]
fn at_xml_and_to_xml_take_their_indent_9063() -> Result<()> {
    let compact = "<b><c>x</c><d>1</d><d>2</d></b>\n\n";
    answers(DOC, ".a | @xml", &[], compact)?;
    answers(DOC, ".a | to_xml(0)", &[], compact)?;
    answers(DOC, ".a | @xml", &["-I", "4"], compact)?;
    answers(
        DOC,
        "@xml",
        &[],
        "<a><b><c>x</c><d>1</d><d>2</d></b></a>\n\n",
    )?;
    answers(
        DOC,
        ".a | to_xml(1)",
        &[],
        "<b>\n <c>x</c>\n <d>1</d>\n <d>2</d>\n</b>\n\n",
    )?;
    let four = "<b>\n    <c>x</c>\n    <d>1</d>\n    <d>2</d>\n</b>\n\n";
    answers(DOC, ".a | to_xml(4)", &[], four)?;
    answers(DOC, ".a | toxml(4)", &[], four)?;
    // A bare `to_xml` is two spaces whatever `-I` says.
    let two = "<b>\n  <c>x</c>\n  <d>1</d>\n  <d>2</d>\n</b>\n\n";
    answers(DOC, ".a | to_xml", &["-I", "4"], two)?;
    answers(DOC, ".a | to_xml(02)", &[], two)?;
    answers(DOC, ".a.b.c | @xml", &[], "x\n")?;
    answers(DOC, ".a | @xml | length", &[], "32\n")?;
    answers(
        DOC,
        ".a |= @xml",
        &[],
        "a: |\n  <b><c>x</c><d>1</d><d>2</d></b>\n",
    )
}

#[test]
fn the_at_decoders_read_as_from_does_9063() -> Result<()> {
    let json: &[&str] = &["-o=json", "-I=0"];
    for (input, filter, expected) in [
        ("a: \"<b>x</b>\"\n", ".a | @xmld", "{\"b\":\"x\"}\n"),
        (
            "a: \"k: 1\\nj: [2]\"\n",
            ".a | @yamld",
            "{\"k\":1,\"j\":[2]}\n",
        ),
        ("a: \"{\\\"k\\\": 1}\"\n", ".a | @jsond", "{\"k\":1}\n"),
        ("a: \"k = 1\"\n", ".a | @propsd", "{\"k\":\"1\"}\n"),
        ("a: \"x,y\\n1,2\"\n", ".a | @csvd", "[{\"x\":1,\"y\":2}]\n"),
        (
            "a: \"x\\ty\\n1\\t2\"\n",
            ".a | @tsvd",
            "[{\"x\":1,\"y\":2}]\n",
        ),
        ("a: 5\n", ".a | @yamld", "5\n"),
    ] {
        answers(input, filter, json, expected)?;
    }
    for (input, filter) in [
        ("a: 5\n", ".a | @xmld"),
        ("a: [1]\n", ".a | @csvd"),
        ("a: \"\"\n", ".a | @yamld"),
        ("a: \"k: [1\"\n", ".a | @jsond"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn an_indent_that_is_no_literal_is_a_bad_expression_9063() -> Result<()> {
    for filter in [
        "to_xml( 2 )",
        "to_xml(-1)",
        "to_xml(.a)",
        ".a | to_xml (2)",
        "@xml \"x\"",
        "@XML",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert!(stdout.is_empty() && code != 0, "{filter}: {stderr}");
    }
    Ok(())
}
