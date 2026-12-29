//! #5053: a pipe of filters that each keep the document's node in yq (an entries operator, a
//! reorder, a `flatten`, a `sort_keys`, a `select`, a write below the root) keeps the comments
//! above and below the document, as does each branch of a comma.
//!
//! Every expected output was captured live from pinned `yq` v4.53.3, except the last test's.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, flags, filter, expected output)`.
type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

const MAP: &str = "# h\n\na: 1\nb: 2\n\n# F1\n# F2\n";
const SEQ: &str = "# h\n- 3\n- 1\n\n# F\n";

#[rustfmt::skip]
const KEPT: &[Row] = &[
    (MAP, &[], ".z = 1 | with_entries(.)", "# h\n\na: 1\nb: 2\nz: 1\n# F1\n# F2\n"),
    (MAP, &[], "with_entries(.) | .z = 1", "# h\n\na: 1\nb: 2\nz: 1\n# F1\n# F2\n"),
    (MAP, &[], "with_entries(.) | with_entries(.)", "# h\n\na: 1\nb: 2\n# F1\n# F2\n"),
    (MAP, &[], ".a |= 5 | to_entries", "# h\n\n- key: a\n  value: 5\n- key: b\n  value: 2\n# F1\n# F2\n"),
    (MAP, &[], ".a += 5 | to_entries | from_entries", "# h\n\na: 6\nb: 2\n# F1\n# F2\n"),
    (MAP, &[], "del(.a) | with_entries(.)", "# h\n\nb: 2\n# F1\n# F2\n"),
    (MAP, &[], "del(.a, .b) | with_entries(.)", "# h\n\n{}\n# F1\n# F2\n"),
    (MAP, &[], "with_entries(.) | del(.a)", "# h\n\nb: 2\n# F1\n# F2\n"),
    (MAP, &[], "with_entries(.) | sort_keys(.)", "# h\n\na: 1\nb: 2\n# F1\n# F2\n"),
    (MAP, &[], "sort_keys(.) | with_entries(.)", "# h\n\na: 1\nb: 2\n# F1\n# F2\n"),
    (MAP, &[], "to_entries | reverse | reverse", "# h\n\n- key: a\n  value: 1\n- key: b\n  value: 2\n# F1\n# F2\n"),
    (MAP, &[], "to_entries | sort_by(.key) | reverse", "# h\n\n- key: b\n  value: 2\n- key: a\n  value: 1\n# F1\n# F2\n"),
    (MAP, &[], "to_entries | .[0].value = 3 | from_entries", "# h\n\na: 3\nb: 2\n# F1\n# F2\n"),
    (MAP, &[], "to_entries | (.[] | select(.key == \"a\") | .value) = 3", "# h\n\n- key: a\n  value: 3\n- key: b\n  value: 2\n# F1\n# F2\n"),
    (MAP, &[], "to_entries | unique", "# h\n\n- key: a\n  value: 1\n- key: b\n  value: 2\n# F1\n# F2\n"),
    (MAP, &[], "to_entries | flatten", "# h\n\n- key: a\n  value: 1\n- key: b\n  value: 2\n# F1\n# F2\n"),
    (MAP, &[], "to_entries | to_entries", "# h\n\n- key: 0\n  value:\n    key: a\n    value: 1\n- key: 1\n  value:\n    key: b\n    value: 2\n# F1\n# F2\n"),
    (MAP, &[], "select(.a == 1) | with_entries(.)", "# h\n\na: 1\nb: 2\n# F1\n# F2\n"),
    (MAP, &[], "(.z = 1) | (to_entries | reverse)", "# h\n\n- key: z\n  value: 1\n- key: b\n  value: 2\n- key: a\n  value: 1\n# F1\n# F2\n"),
    (SEQ, &[], "reverse | reverse", "# h\n- 3\n- 1\n# F\n"),
    (SEQ, &[], ". | reverse", "# h\n- 1\n- 3\n# F\n"),
    (SEQ, &[], "reverse | .", "# h\n- 1\n- 3\n# F\n"),
    (SEQ, &[], "(. | reverse)", "# h\n- 1\n- 3\n# F\n"),
    (SEQ, &[], "sort | reverse", "# h\n- 3\n- 1\n# F\n"),
    (SEQ, &[], "sort_by(.) | unique", "# h\n- 1\n- 3\n# F\n"),
    (SEQ, &[], "select(length == 2) | reverse", "# h\n- 1\n- 3\n# F\n"),
    (SEQ, &[], "reverse | select(length == 2)", "# h\n- 1\n- 3\n# F\n"),
    (SEQ, &[], ".[0] = 9 | reverse", "# h\n- 1\n- 9\n# F\n"),
    (SEQ, &[], "reverse | .[0] = 9", "# h\n- 9\n- 3\n# F\n"),
    (SEQ, &[], "del(.[0]) | reverse", "# h\n- 1\n# F\n"),
    (SEQ, &[], "reverse | del(.[0])", "# h\n- 3\n# F\n"),
    (SEQ, &[], "flatten | reverse", "# h\n- 1\n- 3\n# F\n"),
    (SEQ, &[], "reverse | flatten", "# h\n- 1\n- 3\n# F\n"),
    (SEQ, &[], "flatten | flatten", "# h\n- 3\n- 1\n# F\n"),
    (SEQ, &[], "reverse | to_entries", "# h\n- key: 0\n  value: 1\n- key: 1\n  value: 3\n# F\n"),
    (SEQ, &[], ".[] |= . + 1 | reverse", "# h\n- 2\n- 4\n# F\n"),
    (SEQ, &[], "reverse, 1", "# h\n- 1\n- 3\n# F\n1\n"),
    (SEQ, &[], "1, reverse", "1\n# h\n- 1\n- 3\n# F\n"),
    (SEQ, &[], "reverse, reverse", "# h\n- 1\n- 3\n# F\n# h\n- 1\n- 3\n# F\n"),
    (SEQ, &[], "reverse, .", "# h\n- 1\n- 3\n# F\n# h\n- 3\n- 1\n# F\n"),
    (SEQ, &[], "., reverse", "# h\n- 3\n- 1\n# F\n# h\n- 1\n- 3\n# F\n"),
    (SEQ, &[], "(reverse | reverse), 1", "# h\n- 3\n- 1\n# F\n1\n"),
    ("---\n# h\na: 1\nb: 2\n\n# F\n", &[], ".z = 1 | with_entries(.)", "---\n# h\na: 1\nb: 2\nz: 1\n# F\n"),
    ("---\n# h\na: 1\nb: 2\n\n# F\n", &[], "to_entries | unique", "---\n# h\n- key: a\n  value: 1\n- key: b\n  value: 2\n# F\n"),
    ("# c\n---\n- 3\n- 1\n\n# F\n", &[], "reverse | reverse", "# c\n---\n- 3\n- 1\n# F\n"),
    ("# c\n---\n- 3\n- 1\n\n# F\n", &[], "reverse, reverse", "# c\n---\n- 1\n- 3\n# F\n# c\n---\n- 1\n- 3\n# F\n"),
    ("# c\n---\n- 3\n- 1\n\n# F\n", &[], "flatten", "# c\n---\n- 3\n- 1\n# F\n"),
    ("- 3\n- 1\n\n# F1\n---\n- 4\n- 2\n\n# F2\n", &[], "reverse | reverse", "- 3\n- 1\n# F1\n- 4\n- 2\n# F2\n"),
    ("- 3\n- 1\n\n# F1\n---\n- 4\n- 2\n\n# F2\n", &[], ". | reverse", "- 1\n- 3\n# F1\n- 2\n- 4\n# F2\n"),
    ("# h1\na: 1\nb: 2\n\n# F1\n---\n# h2\na: 3\nb: 4\n\n# F2\n", &[], ".z = 1 | with_entries(.)", "# h1\na: 1\nb: 2\nz: 1\n# F1\n# h2\na: 3\nb: 4\nz: 1\n# F2\n"),
    ("# h\n[]\n# F\n", &[], "reverse | reverse", "# h\n[]\n# F\n"),
    ("# h\n{}\n# F\n", &[], ".z = 1 | to_entries", "# h\n- key: z\n  value: 1\n# F\n"),
    (MAP, &["-P"], ".z = 1 | with_entries(.)", "# h\n\na: 1\nb: 2\nz: 1\n# F1\n# F2\n"),
    (SEQ, &["-P"], "reverse | reverse", "# h\n- 3\n- 1\n# F\n"),
    (SEQ, &["-I4"], "reverse | reverse", "# h\n- 3\n- 1\n# F\n"),
    (MAP, &["-o=json", "-I=0"], ".z = 1 | with_entries(.)", "{\"a\":1,\"b\":2,\"z\":1}\n"),
    (SEQ, &["-o=json", "-I=0"], "reverse | reverse", "[3,1]\n"),
];

/// Results that are new nodes in yq, or a part of the document.
#[rustfmt::skip]
const DROPPED: &[Row] = &[
    (MAP, &[], ".z = 1 | to_entries | .[0]", "key: a\nvalue: 1\n"),
    (MAP, &[], "with_entries(.) | .a", "1\n"),
    (MAP, &[], "with_entries(.) | keys", "- a\n- b\n"),
    (MAP, &[], ".z = 1 | .b", "2\n"),
    (MAP, &[], "with_entries(.) | length", "2\n"),
    (SEQ, &[], "reverse | reverse | .[0]", "3\n"),
    (SEQ, &[], "reverse | map(.)", "- 1\n- 3\n"),
    (SEQ, &[], "reverse | reverse | length", "2\n"),
    (SEQ, &[], "reverse | reverse | .[]", "3\n1\n"),
    (SEQ, &[], "reverse | .[1:]", "- 3\n"),
    (SEQ, &[], "reverse | . = [1] | length", "1\n"),
    (SEQ, &[], "reverse | reverse | group_by(.)", "- - 3\n- - 1\n"),
];

fn check(rows: &[Row]) -> Result<()> {
    for &(doc, flags, filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{doc:?} {flags:?} {filter}"
        );
    }
    Ok(())
}

#[test]
fn a_pipe_that_keeps_the_document_node_keeps_its_comments_5053() -> Result<()> {
    check(KEPT)
}

#[test]
fn a_new_node_after_a_pipe_does_not_take_the_comments_5053() -> Result<()> {
    check(DROPPED)
}

/// yq prints `- *x` above `- &x 3` here, which it cannot read back. The alias is written as its
/// value (#1687), and the document's comments stay, as in yq.
#[test]
fn a_reordered_sequence_with_an_alias_keeps_the_document_comments_5053() -> Result<()> {
    let (stdout, code) = run_yq_stdin("reverse", "# h\n- &x 3\n- 1\n- *x\n\n# F\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("# h\n- 3\n- 1\n- 3\n# F\n", 0));
    Ok(())
}
