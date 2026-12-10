//! #8629: three header differences left after #7240.
//!
//! - `-o=props` over a `reverse`, `unique` or `unique_by` of the document's own sequence keeps the
//!   header, as it does for `sort` and as the YAML output of the same filters does: yq reorders
//!   the sequence in place, so the comments above it stay.
//! - `[9] + .` over a mapping root prints the sequence with no header: the mapping is one more
//!   item of it, and the `---` and the comments above the document stay with the document.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const SEQ: &str = "---\n# c\n- 2\n- 1\n";
const MAP: &str = "---\n# c\nb: 2\na: 1\n";

fn assert_rows(doc: &str, flags: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!((out.as_str(), code), (*expected, 0), "`{filter}`");
    }
    Ok(())
}

#[test]
fn props_output_keeps_the_header_of_a_reordered_sequence_8629() -> Result<()> {
    assert_rows(
        SEQ,
        &["-o=props"],
        &[
            ("reverse", "# c\n0 = 1\n1 = 2\n"),
            ("unique", "# c\n0 = 2\n1 = 1\n"),
            ("unique_by(.)", "# c\n0 = 2\n1 = 1\n"),
            ("sort", "# c\n0 = 1\n1 = 2\n"),
            ("sort_by(.)", "# c\n0 = 1\n1 = 2\n"),
        ],
    )?;
    // Without the marker, the comment above the sequence is the same header.
    assert_rows(
        "# c\n- 2\n- 1\n",
        &["-o=props"],
        &[("reverse", "# c\n0 = 1\n1 = 2\n")],
    )
}

/// A reorder of a node inside the document has no header to keep.
#[test]
fn props_output_of_a_reordered_inner_sequence_has_no_header_8629() -> Result<()> {
    assert_rows(
        "---\n# c\na:\n  - 2\n  - 1\n",
        &["-o=props"],
        &[(".a | reverse", "0 = 1\n1 = 2\n")],
    )
}

#[test]
fn a_mapping_appended_to_a_sequence_leaves_the_header_behind_8629() -> Result<()> {
    assert_rows(MAP, &[], &[("[9] + .", "- 9\n- b: 2\n  a: 1\n")])?;
    assert_rows(
        MAP,
        &["-o=props"],
        &[("[9] + .", "0 = 9\n1.b = 2\n1.a = 1\n")],
    )?;
    // The comments inside the mapping stay with their nodes.
    assert_rows(
        "---\n# c\nb: 2 # lc\n# hd\na: 1\n",
        &[],
        &[("[9] + .", "- 9\n- b: 2 # lc\n  # hd\n  a: 1\n")],
    )?;
    assert_rows(
        "# c\nb: 2\na: 1\n",
        &[],
        &[("[9] + .", "- 9\n- b: 2\n  a: 1\n")],
    )
}

/// A mapping nested in the document is appended with its own comments inside it and none above it
/// (the head comment `# hb` above `b` is the key's, which the copy does not bring).
#[test]
fn a_nested_mapping_appended_to_a_sequence_keeps_its_inner_comments_8629() -> Result<()> {
    let doc = "a:\n  - 1\n# hb\nb:\n  # inner\n  x: 2 # lc\n  y: 3\n";
    assert_rows(
        doc,
        &[],
        &[
            (".a + .b", "- 1\n- # inner\n  x: 2 # lc\n  y: 3\n"),
            ("[9] + .b", "- 9\n- # inner\n  x: 2 # lc\n  y: 3\n"),
        ],
    )
}

