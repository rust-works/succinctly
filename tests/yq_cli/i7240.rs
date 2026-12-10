//! #7240: the comments after the first document's `---` are part of the header yq sets aside and prints back in front
//! of the document, whatever a filter does to the root's first node. They were held as that node's head comment, so a
//! write that removed or replaced the node dropped them, a flow root dropped them, and a filter that moved the node
//! carried them into the document. Each row is a live yq v4.53.3 capture.

use anyhow::Result;

use crate::run_yq_stdin;

/// (document, extra arguments, filter, yq's output).
type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

const ROWS: &[Row] = &[
    ("---\n# c\na: 1\n", &[], "del(.a)", "---\n# c\n{}\n"),
    ("---\n# c\na: 1\n", &[], ". = {}", "---\n# c\n{}\n"),
    ("---\n# c\na: 1\nb: 2\n", &[], "del(.a)", "---\n# c\nb: 2\n"),
    ("---\n# c\n- 1\n", &[], "del(.[0])", "---\n# c\n[]\n"),
    ("---\n# c\n{a: 1}\n", &[], ".a = 3", "---\n# c\n{a: 3}\n"),
    ("---\n# c\n[1]\n", &["-P"], ".", "---\n# c\n- 1\n"),
    (
        "---\n# c\na: 1\n",
        &[],
        "to_entries",
        "---\n# c\n- key: a\n  value: 1\n",
    ),
    (
        "---\n# c\nb: 2\na: 1\n",
        &[],
        "sort_keys(.)",
        "---\n# c\na: 1\nb: 2\n",
    ),
    ("---\n# c\na: 1\n", &[], "{\"x\": .}", "x:\n  a: 1\n"),
    ("---\n# c\na: 1\n", &[], "[.]", "- a: 1\n"),
    (
        "---\n  # ind\nk: v\n",
        &[],
        ".k = 1",
        "---\n  # ind\nk: 1\n",
    ),
    (
        "\t# tab\n---\n\t# tab\n\t\n\n# h2\n- 1\n",
        &[],
        "to_entries",
        "\t# tab\n---\n\t# tab\n# \t\n\n# h2\n- key: 0\n  value: 1\n",
    ),
    (
        "# a\n---\n# c\n\n# d\nk: v\n",
        &[],
        ".k = 1",
        "# a\n---\n# c\n\n# d\nk: 1\n",
    ),
    ("---\n# c\n\nk: v\n", &[], "del(.k)", "---\n# c\n\n{}\n"),
    ("---\n# c\na: 1\n", &["-N"], ".a = 2", "# c\na: 2\n"),
    (
        "---\n# c\na: 1\n",
        &[],
        "(.a | key) head_comment=\"z\"",
        "---\n# c\n# z\na: 1\n",
    ),
    (
        "---\n# c\na: 1\n",
        &[],
        ". head_comment=\"n\"",
        "# n\na: 1\n",
    ),
    ("---\n# c\na: 1\n", &[], ". head_comment=\"\"", "a: 1\n"),
    ("---\n# c\na: 1\n", &[], "... comments=\"\"", "a: 1\n"),
    ("---\n# c\na: 1\n", &[], "head_comment", "c\n"),
    (
        "---\n# c\na: 1\n",
        &[],
        ".b = 2 | .a | key | head_comment",
        "\n",
    ),
    (
        "---\n# c\na:\n  # in\n  x: 1\n",
        &[],
        "to_entries",
        "---\n# c\n- key: a\n  value:\n    # in\n    x: 1\n",
    ),
    (
        "---\n# c\na: 1\n---\n# e\nb: 2\n",
        &[],
        "del(.a)",
        "---\n# c\n{}\n---\n# e\nb: 2\n",
    ),
];

#[test]
fn the_comments_after_the_first_marker_stay_in_the_header_7240() -> Result<()> {
    for &(document, args, filter, expected) in ROWS {
        let (output, code) = run_yq_stdin(filter, document, args)?;
        assert_eq!(
            (output.as_str(), code),
            (expected, 0),
            "{document:?} {args:?} {filter:?}"
        );
    }
    Ok(())
}

/// The routes that rebuild the root keep the header too: a `*` takes it from the side that has one, and a `sort`,
/// `reverse` or `unique` of the document's own sequence reorders it in place.
const REBUILT_ROOT_ROWS: &[Row] = &[
    ("---\n# c\nb: 2\n", &[], "{} * .", "---\n# c\nb: 2\n"),
    (
        "---\n# c\nb: 2\n",
        &[],
        "{\"z\": 1} * .",
        "---\n# c\nz: 1\nb: 2\n",
    ),
    ("---\n# c\nb: 2\n", &[], "{} *n .", "---\n# c\nb: 2\n"),
    (
        "---\n# c\n- 2\n- 1\n",
        &["-P"],
        "reverse",
        "---\n# c\n- 1\n- 2\n",
    ),
    (
        "---\n# c\n- 2\n- 1\n",
        &["-P"],
        "sort",
        "---\n# c\n- 1\n- 2\n",
    ),
    (
        "---\n# c\n- 2\n- 1\n",
        &["-P"],
        "unique",
        "---\n# c\n- 2\n- 1\n",
    ),
    (
        "# h\n- 2\n- 1\n",
        &["-P"],
        ". | sort_by(.)",
        "# h\n- 1\n- 2\n",
    ),
    (
        "---\n# c\n- 2\n- 1\n",
        &["-o=props"],
        "sort",
        "# c\n0 = 1\n1 = 2\n",
    ),
];

#[test]
fn a_rebuilt_root_keeps_the_header_7240() -> Result<()> {
    for &(document, args, filter, expected) in REBUILT_ROOT_ROWS {
        let (output, code) = run_yq_stdin(filter, document, args)?;
        assert_eq!(
            (output.as_str(), code),
            (expected, 0),
            "{document:?} {args:?} {filter:?}"
        );
    }
    Ok(())
}

/// A header that no preamble prints (content on the marker's own line) leaves its comments with the nodes, so a write
/// does not lose them.
#[test]
fn a_header_ending_on_a_bare_marker_with_no_content_keeps_its_comment_7240() -> Result<()> {
    let (output, code) = run_yq_stdin(".z = 1", "---\n# d\n--- ", &[])?;
    assert_eq!((output.as_str(), code), ("# d\nz: 1\n", 0));
    Ok(())
}
