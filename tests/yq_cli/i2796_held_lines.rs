//! #2796: a comment written to a value whose entry, or the next one, already has comment lines.
//! Every expected output was captured live from yq v4.53.3.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {doc:?}");
    }
    Ok(())
}

/// The lines around a mapping entry are its key's in yq, so a text written to the value stands
/// beside them.
#[test]
fn a_mapping_value_text_stands_beside_the_lines_of_the_keys_2796() -> Result<()> {
    check(&[
        (
            "a: 1\n# own\nb: 2\nc: 3\n",
            ".b head_comment = \"x\"",
            "a: 1\n# own\nb: 2\n# x\nc: 3\n",
        ),
        (
            "a: 1\n# own\nb: 2\nc: 3\n",
            ".b foot_comment = \"x\"",
            "a: 1\n# own\nb: 2\n# x\n\nc: 3\n",
        ),
        (
            "a: 1\n# own\nb: 2\nc: 3\n",
            ".b comments = \"x\"",
            "a: 1\n# own\nb: 2 # x\n# x\n\n# x\nc: 3\n",
        ),
        (
            "a: 1\n# own\nb: 2\n",
            ".b head_comment = \"x\"",
            "a: 1\n# own\nb: 2\n# x\n",
        ),
        (
            "a: 1\n# own\nb: 2\n",
            ".b comments = \"x\"",
            "a: 1\n# own\nb: 2 # x\n# x\n\n# x\n",
        ),
        (
            "a: 1\n# own\nb: 2\nc: 3\n",
            ".a foot_comment = \"x\"",
            "a: 1\n# x\n\n# own\nb: 2\nc: 3\n",
        ),
        (
            "r:\n  # h\n  a: 1\n  # f\n\n  b: 2\n  # g\n  c: 3\n",
            ".r.a head_comment = \"x\"",
            "r:\n  # h\n  a: 1\n  # f\n\n  # x\n  b: 2\n  # g\n  c: 3\n",
        ),
        (
            "r:\n  a: 1\n  b: 2\n  # f\n\n  # g\n  c: 3\n",
            ".r.a head_comment = \"x\"",
            "r:\n  a: 1\n  # x\n  b: 2\n  # f\n\n  # g\n  c: 3\n",
        ),
        (
            "r:\n  # h\n  a: 1\n  # g\n  b: 2\n",
            ".r[] foot_comment = \"x\"",
            "r:\n  # h\n  a: 1\n  # x\n\n  # g\n  b: 2\n  # x\n",
        ),
        (
            "r:\n  # h\n  a: 1\n  # g\n  b: 2\nz: 3\n",
            ".r.b comments |= \"n\" + .",
            "r:\n  # h\n  a: 1\n  # g\n  b: 2 # n2\n  # n2\n\n  # n2\nz: 3\n",
        ),
        (
            "- a: 1\n  # g\n  b: 2\n- 3\n",
            ".[0].b head_comment = \"x\\ny\"",
            "- a: 1\n  # g\n  b: 2\n  # x\n  # y\n- 3\n",
        ),
        (
            "# d\na: 1\n# g\nb: 2\n---\n# h\na: 3\n# i\nb: 4\n",
            ".b head_comment = \"x\"",
            "# d\na: 1\n# g\nb: 2\n# x\n---\n# h\na: 3\n# i\nb: 4\n# x\n",
        ),
    ])
}

/// A sequence item holds its lines itself: a head replaces the one it had and keeps its foot.
#[test]
fn a_sequence_item_head_replaces_the_one_it_had_2796() -> Result<()> {
    check(&[
        (
            "r:\n  # h\n  - a: 1\n    b: 2\n  # g\n  - a: 3\n",
            ".r[1] head_comment = \"x\"",
            "r:\n  # h\n  - a: 1\n    b: 2\n  # x\n  - a: 3\n",
        ),
        (
            "r:\n  # h\n  - 1\n  # f\n\n  # g\n  - 2\n",
            ".r[] head_comment = \"x\"",
            "r:\n  # x\n  - 1\n  # f\n\n  # x\n  - 2\n",
        ),
        (
            "# h\n- 1\n# g\n- 2\n",
            ".[0] head_comment = \"x\"",
            "# h\n# x\n- 1\n# g\n- 2\n",
        ),
        (
            "r:\n  # h\n  - - 1\n    # g\n    - 2\n  - 3\n",
            ".r[0][0] head_comment = \"x\"",
            "r:\n  # h\n  - # x\n    - 1\n    # g\n    - 2\n  - 3\n",
        ),
    ])
}

/// Lines an earlier write left are treated as the document's are, and a head leaves a foot that
/// another target of the same assignment left on the next entry.
#[test]
fn a_text_stands_beside_one_an_earlier_write_left_2796() -> Result<()> {
    check(&[
        (
            "r:\n  a: 1\n  b: 2\n  c: 3\n",
            ".r.a comments = \"x\" | .r.b comments = \"y\"",
            "r:\n  a: 1 # x\n  # x\n\n  # x\n  b: 2 # y\n  # y\n\n  # y\n  c: 3\n",
        ),
        (
            "a: 1\nb: 2\nc: 3\n",
            ".c foot_comment = \"x\" | .b head_comment = \"y\"",
            "a: 1\nb: 2\n# y\nc: 3\n# x\n",
        ),
        (
            "a: 1\nb: 2\nc: 3\n",
            "(.b, .a) comments = \"x\"",
            "a: 1 # x\n# x\n\n# x\nb: 2 # x\n# x\n\n# x\nc: 3\n",
        ),
        (
            "r:\n  a: 1\n  b: 2\n  c: 3\n",
            ".r.a foot_comment = \"x\" | .r.a head_comment = \"y\"",
            "r:\n  a: 1\n  # x\n\n  # y\n  b: 2\n  c: 3\n",
        ),
        (
            "- 1\n- 2\n",
            ".[1] head_comment = \"x\" | .[1] head_comment = \"y\"",
            "- 1\n# y\n- 2\n",
        ),
        (
            "r:\n  a: 1\n  b: 2\n",
            ".r head_comment = \"x\" | .r.a head_comment = \"y\"",
            "r:\n  # x\n  a: 1\n  # y\n  b: 2\n",
        ),
    ])
}

/// Refused: a text yq discards, lines of the node's own the text would have to be merged with, and
/// lines yq gives to another node.
#[test]
fn a_text_beside_lines_it_cannot_be_placed_by_is_refused_2796() -> Result<()> {
    for (doc, filter, why) in [
        (
            "a: 1\n# g\nb: 2\nc: 3\n",
            ".a head_comment = \"x\"",
            "the next entry already has head",
        ),
        (
            "a: 1\n# g\nb: 2\nc: 3\n",
            ".a comments = \"x\"",
            "the next entry already has head",
        ),
        (
            "r:\n  a: 1\n  # f\n\n  b: 2\n",
            ".r.a foot_comment = \"x\"",
            "the node already has foot",
        ),
        (
            "r:\n  a: 1\n  b: 2\n  # f\nz: 1\n",
            ".r.b head_comment = \"x\"",
            "the node already has foot",
        ),
        (
            "- 1 # l\n# f\n\n# g\n- 2\n- 3\n",
            ".[1] head_comment = \"x\"",
            "the document's first entry",
        ),
        (
            "r:\n  a: 0\n  # h\n  b:\n    # v\n    2\n  c: 3\n",
            ".r.b head_comment = \"x\"",
            "between its key and its value",
        ),
        (
            "r:\n  # c\n  -\n  # d\n  - 2\n",
            ".r[1] head_comment = \"x\"",
            "null",
        ),
        (
            "r:\n  # c\n  -\n  # d\n  - 2\n",
            ".r[0] head_comment = \"x\"",
            "null",
        ),
        (
            "r:\n  # c\n  - ~\n  # d\n  - 2\n",
            ".r[1] head_comment = \"x\"",
            "null",
        ),
        (
            "a: 1\n# f\n\nb: 2\n# g\nc: 3\n",
            ".b foot_comment = \"x\"",
            "the document's first entry",
        ),
        (
            "r:\n  # h\n  - 1\n  - 2\n",
            ".r[0] foot_comment = \"x\"",
            "sequence item",
        ),
        (
            "r:\n  # h\n  - 1\n  - 2\n",
            ".r[0] comments = \"x\"",
            "sequence item",
        ),
    ] {
        let (out, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter} over {doc:?}");
        assert!(
            stderr.contains("not yet supported here") && stderr.contains(why),
            "{filter} over {doc:?}: {stderr}"
        );
    }
    Ok(())
}
