//! #10136: a metadata write whose right side reads a comment, style or anchor gets the one the document
//! has, where it read an empty text and deleted the old one. Every expected output is what yq v4.53.3 prints.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const FLAT: &str = "a: 1 # one\nb: 2\nc: \"q\" # cc\nd: &x 5\n";

const NESTED: &str =
    "# h\nm: # mc\n  x: 1 # mx\n  l: [1, 2] # fl\n# above n\nn:\n  - p # pp\n  - 's'\n1: z # int\n";

fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter}: {err}");
    }
    Ok(())
}

#[test]
fn test_assign_reads_a_nodes_metadata_10136() -> Result<()> {
    check(
        FLAT,
        &[
            (
                ".a line_comment = (.a | line_comment)",
                "a: 1 # one\nb: 2\nc: \"q\" # cc\nd: &x 5\n",
            ),
            (
                ".b line_comment = (.a | line_comment)",
                "a: 1 # one\nb: 2 # one\nc: \"q\" # cc\nd: &x 5\n",
            ),
            (
                ".b line_comment = (.b | line_comment)",
                "a: 1 # one\nb: 2\nc: \"q\" # cc\nd: &x 5\n",
            ),
            (
                ".[] line_comment = (.a | line_comment)",
                "a: 1 # one\nb: 2 # one\nc: \"q\" # one\nd: &x 5 # one\n",
            ),
            (
                ".b line_comment = ((.a | line_comment) + \" \" + (.c | style))",
                "a: 1 # one\nb: 2 # one double\nc: \"q\" # cc\nd: &x 5\n",
            ),
            (
                ".b line_comment = (.a | line_comment | upcase)",
                "a: 1 # one\nb: 2 # ONE\nc: \"q\" # cc\nd: &x 5\n",
            ),
            (
                ".b line_comment = (.a | (line_comment | upcase) + \"!\")",
                "a: 1 # one\nb: 2 # ONE!\nc: \"q\" # cc\nd: &x 5\n",
            ),
            (
                ".b style = (.c | style)",
                "a: 1 # one\nb: \"2\"\nc: \"q\" # cc\nd: &x 5\n",
            ),
            (
                ".b anchor = (.a | line_comment)",
                "a: 1 # one\nb: &one 2\nc: \"q\" # cc\nd: &x 5\n",
            ),
            (
                ".b anchor = (.d | anchor + \"y\")",
                "a: 1 # one\nb: &xy 2\nc: \"q\" # cc\nd: &x 5\n",
            ),
            (
                ".zz line_comment = (.a | line_comment)",
                "a: 1 # one\nb: 2\nc: \"q\" # cc\nd: &x 5\nzz: null # one\n",
            ),
            (
                "select(.a == 1) | .b line_comment = (.a | line_comment)",
                "a: 1 # one\nb: 2 # one\nc: \"q\" # cc\nd: &x 5\n",
            ),
            (
                ".b line_comment = (.a | line_comment) | .b = 9",
                "a: 1 # one\nb: 9 # one\nc: \"q\" # cc\nd: &x 5\n",
            ),
        ],
    )
}

#[test]
fn test_update_reads_its_targets_metadata_10136() -> Result<()> {
    check(
        FLAT,
        &[
            (
                ".a line_comment |= line_comment + \"!\"",
                "a: 1 # one!\nb: 2\nc: \"q\" # cc\nd: &x 5\n",
            ),
            (
                ".[] line_comment |= line_comment",
                "a: 1 # one\nb: 2\nc: \"q\" # cc\nd: &x 5\n",
            ),
            (
                "(.a, .c) line_comment |= \"x\" + line_comment",
                "a: 1 # xone\nb: 2\nc: \"q\" # xcc\nd: &x 5\n",
            ),
            (
                ".[] line_comment |= style + anchor",
                "a: 1\nb: 2\nc: \"q\" # double\nd: &x 5 # x\n",
            ),
            (
                ".c style |= style",
                "a: 1 # one\nb: 2\nc: \"q\" # cc\nd: &x 5\n",
            ),
            (
                ".d anchor |= anchor + \"y\"",
                "a: 1 # one\nb: 2\nc: \"q\" # cc\nd: &xy 5\n",
            ),
            (
                "(.[] | select(. == 5)) line_comment |= \"n\" + line_comment",
                "a: 1 # one\nb: 2\nc: \"q\" # cc\nd: &x 5 # n\n",
            ),
            (
                ".zz line_comment |= line_comment",
                "a: 1 # one\nb: 2\nc: \"q\" # cc\nd: &x 5\nzz: null\n",
            ),
        ],
    )
}

/// Flow style, items counted from the end, a key that is no string, and containers with no comment of
/// their own.
#[test]
fn test_nested_nodes_metadata_10136() -> Result<()> {
    let single = NESTED.replace("'s'", "'s' # single");
    let copied = NESTED.replace("# mx", "# pp");
    check(
        NESTED,
        &[
            (".. line_comment |= line_comment", NESTED),
            (".[] line_comment |= line_comment", NESTED),
            (".m.l style |= style", NESTED),
            (".n[] style |= style", NESTED),
            (".n[-1] line_comment |= style", single.as_str()),
            (
                ".m.x line_comment = (.n[0] | line_comment)",
                copied.as_str(),
            ),
        ],
    )
}

#[test]
fn test_each_document_reads_its_own_10136() -> Result<()> {
    check(
        "a: 1 # x\n---\na: 2 # y\n",
        &[(
            ".a line_comment |= line_comment + \"!\"",
            "a: 1 # x!\n---\na: 2 # y!\n",
        )],
    )?;
    check(
        "a: 1 # x\n---\na: 2 # y\nb: 3\n",
        &[(
            ".b line_comment = (.a | line_comment)",
            "a: 1 # x\nb: null # x\n---\na: 2 # y\nb: 3 # y\n",
        )],
    )
}

/// The text read names no style, and JSON output has no comment to write.
#[test]
fn test_unknown_style_and_json_output_10136() -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(".b style = (.a | line_comment)", FLAT, &[])?;
    assert_eq!((out.as_str(), code), ("", 1), "{err}");
    assert!(err.contains("unknown style one"), "{err}");
    let filter = ".a line_comment |= line_comment + \"!\"";
    let (out, code) = run_yq_stdin(filter, FLAT, &["-o", "json", "-I0"])?;
    assert_eq!((out.trim(), code), (r#"{"a":1,"b":2,"c":"q","d":5}"#, 0));
    Ok(())
}
