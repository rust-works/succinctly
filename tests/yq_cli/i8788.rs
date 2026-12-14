//! #8788: later-document comment placement after writes (remainder of #8760).
//! Every expected output was captured live from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

fn check_cases(cases: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, want) in cases {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter} over {doc:?}");
        assert_eq!(out, want, "{filter} over {doc:?}");
    }
    Ok(())
}

#[test]
fn a_run_of_blank_lines_in_a_later_documents_foot_is_one_8788() -> Result<()> {
    for doc in [
        "a: 1\n---\nnull\n\n# f\n\n# g\n",
        "a: 1\n---\nnull\n\n\n# f\n\n# g\n",
    ] {
        let (out, code) = run_yq_stdin(".z = 1", doc, &[])?;
        assert_eq!(code, 0, "{doc:?}");
        assert_eq!(out, "a: 1\nz: 1\n---\nz: 1\n# f\n\n# g\n", "{doc:?}");
    }
    Ok(())
}

/// Row 2: a comment directly after `---` or `...` replaces the closing document's existing foot
/// comment, while a comment on an empty later `--- # m` line stays on that empty document.
#[test]
fn comments_across_later_markers_replace_foot_and_empty_marker_comments_stay_8788() -> Result<()> {
    check_cases(&[
        // `---` + `# g` replaces `# f` on doc 1.
        (
            "a: 1\n---\nnull\n# f\n---\n# g\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# g\n---\nz: 1\n",
        ),
        (
            "a: 1\n---\nnull\n# f\n---\n# g\n",
            ".",
            "a: 1\n---\nnull\n---\n\n",
        ),
        // `...` + `# g` replaces `# f` on doc 1; a blank line after `...` keeps `# f` and drops `# g`.
        (
            "a: 1\n---\nnull\n# f\n...\n# g\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# g\n",
        ),
        ("a: 1\n---\nnull\n# f\n...\n# g\n", ".", "a: 1\n---\nnull\n"),
        (
            "a: 1\n---\nnull\n# f\n...\n\n# g\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# f\n",
        ),
        (
            "a: 1\n---\nnull\n# f\n...\n# g\n\n# h\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# g\n",
        ),
        // Mapping root with `# f` before `---`/`...` also has `# f` replaced by `# g`.
        (
            "a: 1\n---\nb: 2\n# f\n---\n# g\n",
            ".",
            "a: 1\n---\nb: 2\n# g\n---\n\n",
        ),
        (
            "a: 1\n---\nb: 2\n# f\n---\n# g\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nb: 2\nz: 1\n# g\n---\nz: 1\n",
        ),
        (
            "a: 1\n# f\n---\n# g\n\nb: 2\n",
            ".",
            "a: 1\n# g\n---\nb: 2\n",
        ),
        ("a: 1\n# f\n...\n# g\n", ".", "a: 1\n# g\n"),
        ("a: 1\n# f\n...\n\n# g\n", ".", "a: 1\n# f\n"),
        ("a: 1\n...\n\n# g\n", ".", "a: 1\n"),
        // `...` followed by `---`: comments flush against `---` head the new document; blank-separated
        // after `...` reaches back onto the closed document; comments after `...\n---` stay on the new doc.
        (
            "a: 1\n---\nnull\n# f\n...\n# g\n---\nb: 2\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# f\n---\n# g\nb: 2\nz: 1\n",
        ),
        (
            "a: 1\n# f\n...\n# g\n---\n\nb: 2\n",
            ".z = 1",
            "a: 1\nz: 1\n# f\n---\n# g\nb: 2\nz: 1\n",
        ),
        (
            "a: 1\n...\n# g\n%YAML 1.1\n---\nb: 2\n",
            ".z = 1",
            "a: 1\nz: 1\n---\n# g\nb: 2\nz: 1\n",
        ),
        (
            "a: 1\n...\n# g\n--- # m\nb: 2\n",
            ".z = 1",
            "a: 1\nz: 1\n---\n# g\n# m\nb: 2\nz: 1\n",
        ),
        (
            "a: 1\n---\nnull\n# f\n...\n---\n# g\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# f\n---\nz: 1\n# g\n",
        ),
        (
            "a: 1\n# f\n...\n# g\n\n---\nb: 2\n",
            ".",
            "a: 1\n# g\n---\nb: 2\n",
        ),
        // Consecutive `...` markers: blank-separated `# g` reaches back onto doc 0; adjacent stays
        // for the document after `---`.
        (
            "a: 1\n...\n# g\n\n...\n---\nb: 2\n",
            ".",
            "a: 1\n# g\n---\nb: 2\n",
        ),
        (
            "a: 1\n...\n# g\n\n...\n---\nb: 2\n",
            ".z = 1",
            "a: 1\nz: 1\n# g\n---\nb: 2\nz: 1\n",
        ),
        (
            "a: 1\n...\n# g\n...\n---\nb: 2\n",
            ".",
            "a: 1\n---\n# g\nb: 2\n",
        ),
        (
            "a: 1\n...\n# g\n...\n---\nb: 2\n",
            ".z = 1",
            "a: 1\nz: 1\n---\n# g\nb: 2\nz: 1\n",
        ),
        (
            "a: 1\n---\nnull\n# f\n---\n# g\n\nb: 2\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# g\n---\nb: 2\nz: 1\n",
        ),
        // Empty later `--- # m` documents keep `# m` and following lines on their own foot.
        (
            "a: 1\n--- # m\n# c\n---\nb: 2\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# m\n# c\n---\nb: 2\nz: 1\n",
        ),
        (
            "a: 1\n--- # m\n# c\n---\nb: 2\n",
            ".",
            "a: 1\n---\n\n---\nb: 2\n",
        ),
        (
            "a: 1\n--- # m\n\n# c\n---\nb: 2\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# m\n\n# c\n---\nb: 2\nz: 1\n",
        ),
        (
            "a: 1\n---\nnull\n--- # m\n# b\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n---\nz: 1\n# m\n# b\n",
        ),
        (
            "a: 1\n---\nnull\n--- # m\n# b\n",
            ".",
            "a: 1\n---\nnull\n---\n\n",
        ),
    ])
}

/// Row 3: a blank line after `---` keeps the trailing comment on the new (last) document instead
/// of reaching back onto the closing document, while a comment directly after `---` reaches back
/// onto the closing document (including when the closing document is `null`).
#[test]
fn blank_separated_trailing_comment_stays_on_last_document_8788() -> Result<()> {
    check_cases(&[
        (
            "a: 1\n---\nb: 2\n---\n\n# h\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nb: 2\nz: 1\n---\nz: 1\n# h\n",
        ),
        (
            "a: 1\n---\nb: 2\n---\n\n# h\n",
            ".",
            "a: 1\n---\nb: 2\n---\n\n",
        ),
        (
            "a: 1\n---\nb: 2\n---\n# h\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nb: 2\nz: 1\n# h\n---\nz: 1\n",
        ),
        (
            "a: 1\n---\nb: 2\n---\n# h\n",
            ".",
            "a: 1\n---\nb: 2\n# h\n---\n\n",
        ),
        (
            "a: 1\n---\nb: 2\n---\n\n# h\n\n# i\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nb: 2\nz: 1\n---\nz: 1\n# h\n\n# i\n",
        ),
        (
            "a: 1\n---\nb: 2\n# f\n---\n\n# h\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nb: 2\nz: 1\n# f\n---\nz: 1\n# h\n",
        ),
        (
            "a: 1\n---\nb: 2\n---\n# g\n\n# h\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nb: 2\nz: 1\n# g\n---\nz: 1\n# h\n",
        ),
        ("null\n---\n# h\n", ".z = 1", "z: 1\n# h\n---\nz: 1\n"),
        ("null\n---\n# h\n", ".", "null\n---\n\n"),
        ("null\n---\n\n# h\n", ".z = 1", "z: 1\n---\nz: 1\n# h\n"),
        ("null\n---\n\n# h\n", ".", "null\n---\n\n"),
        (
            "a: 1\n---\nnull\n---\n# h\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# h\n---\nz: 1\n",
        ),
        (
            "a: 1\n---\nnull\n---\n# h\n",
            ".",
            "a: 1\n---\nnull\n---\n\n",
        ),
        ("a: 1\n---\n\n# g\n\nb: 2\n", ".", "a: 1\n---\n# g\nb: 2\n"),
    ])
}

/// Row 4: setting `foot_comment`/`head_comment` on an entry of a container built from a scalar
/// root keeps both the entry's new comment and the document's existing foot comment, while
/// writing `. foot_comment = ...` replaces or clears the document's foot comment.
#[test]
fn entry_foot_comment_kept_alongside_document_foot_on_grown_root_8788() -> Result<()> {
    check_cases(&[
        (
            "a: 1\n---\nnull\n# f\n",
            r#".z = 1 | .z foot_comment = "q""#,
            "a: 1\nz: 1\n# q\n---\nz: 1\n# q\n# f\n",
        ),
        (
            "a: 1\n---\nnull\n# f\n",
            r#".z = 1 | . foot_comment = "q""#,
            "a: 1\nz: 1\n# q\n---\nz: 1\n# q\n",
        ),
        (
            "a: 1\n---\nnull\n# f\n",
            r#".z = 1 | . foot_comment = """#,
            "a: 1\nz: 1\n---\nz: 1\n",
        ),
        (
            "a: 1\n---\nnull\n# f\n",
            r#".z = 1 | .z head_comment = "q""#,
            "a: 1\nz: 1\n# q\n---\nz: 1\n# q\n# f\n",
        ),
        (
            "a: 1\n---\nnull\n# f\n",
            r#".z = 1 | .w = 2 | .z foot_comment = "q""#,
            "a: 1\nz: 1\n# q\n\nw: 2\n---\nz: 1\n# q\n\nw: 2\n# f\n",
        ),
        (
            "a: 1\n---\nnull\n# f\n",
            r#".z = 1 | .w = 2 | .z head_comment = "q""#,
            "a: 1\nz: 1\n# q\nw: 2\n---\nz: 1\n# q\nw: 2\n# f\n",
        ),
        (
            "a: 1\n---\nnull\n# f\n",
            r#".[0] = 1 | .[0] foot_comment = "q""#,
            "a: 1\n0: 1\n# q\n---\n- 1\n# q\n# f\n",
        ),
        (
            "null\n# f\n",
            r#".z = 1 | .z foot_comment = "q""#,
            "z: 1\n# q\n# f\n",
        ),
        (
            "a: 1\n---\n5\n# f\n",
            r#". = {"z": 1} | .z foot_comment = "q""#,
            "z: 1\n# q\n---\nz: 1\n# q\n# f\n",
        ),
        (
            "a: 1\n---\n5\n# f\n",
            r#". = {"z": 1} | . foot_comment = "q""#,
            "z: 1\n# q\n---\nz: 1\n# q\n",
        ),
        (
            "5\n# f\n",
            r#". = {"z": 1} | .z foot_comment = "q""#,
            "z: 1\n# q\n# f\n",
        ),
        (
            "a: 1\n---\n# c\n---\nb: 2\n",
            r#".z = 1 | .z foot_comment = "q""#,
            "a: 1\nz: 1\n# q\n---\nz: 1\n# q\n# c\n---\nb: 2\nz: 1\n# q\n",
        ),
        (
            "x: 1\n",
            r#".a.b = 1 | .a.b foot_comment = "q""#,
            "x: 1\na:\n  b: 1\n  # q\n",
        ),
    ])
}

/// Row 5: a later document opened with a tag or node on its `---` line (`--- !!null`, `--- !!int 5`,
/// `--- &a null`, `--- # c\n!!null`) keeps its trailing comment on its own document.
#[test]
fn tagged_or_inline_marker_document_owns_its_foot_comment_8788() -> Result<()> {
    check_cases(&[
        (
            "a: 1\n--- !!null\n# f\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# f\n",
        ),
        ("a: 1\n--- !!null\n# f\n", ".", "a: 1\n---\n\n"),
        (
            "a: 1\n--- !!null\n# f\n---\nb: 2\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# f\n---\nb: 2\nz: 1\n",
        ),
        (
            "a: 1\n--- !!null\n# f\n---\nb: 2\n",
            ".",
            "a: 1\n---\n\n---\nb: 2\n",
        ),
        (
            "a: 1\n--- !!null\n\n# f\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# f\n",
        ),
        (
            "a: 1\n--- !!null\n# f\n---\n# g\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# g\n---\nz: 1\n",
        ),
        (
            "a: 1\n--- !!null\n# f\n---\n\n# g\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# f\n---\nz: 1\n# g\n",
        ),
        (
            "a: 1\n--- !!null null\n# f\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# f\n",
        ),
        ("a: 1\n--- !!null null\n# f\n", ".", "a: 1\n---\nnull\n"),
        ("a: 1\n--- !!int 5\n# f\n", ".", "a: 1\n---\n5\n"),
        (
            "a: 1\n--- !!int 5\n# f\n",
            r#". = {"z": 1}"#,
            "z: 1\n---\nz: 1\n# f\n",
        ),
        ("a: 1\n--- !!str \"\"\n# f\n", ".", "a: 1\n---\n\n"),
        (
            "a: 1\n--- !!str \"\"\n# f\n",
            ".z = 1",
            "a: 1\nz: 1\n---\n\n",
        ),
        (
            "a: 1\n--- &a null\n# f\n",
            ".z = 1",
            "a: 1\nz: 1\n---\n&a\nz: 1\n# f\n",
        ),
        (
            "a: 1\n--- null\n# f\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# f\n",
        ),
        (
            "a: 1\n--- # c\n!!null\n# f\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# f\n",
        ),
        ("a: 1\n--- # c\n!!null\n# f\n", ".", "a: 1\n---\n\n"),
        (
            "a: 1\n--- # c\n!!null\n# f\n---\nb: 2\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# c\n# f\n---\nb: 2\nz: 1\n",
        ),
        (
            "a: 1\n--- # c\n!!null\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# c\n",
        ),
        (
            "a: 1\n---\n# c\n!!null\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# c\n",
        ),
        (
            "null\n--- !!null\n# f\n",
            ".z = 1",
            "z: 1\n---\nz: 1\n# f\n",
        ),
    ])
}

/// Regression guard: a later `--- # m` line that takes an early return in `record_marker_comment`
/// (blank line before content or `\r`-terminated comment line, where `#8201` still drops `# m`)
/// must still disarm `document_boundary_fallback_bp` so `# b` never reaches back to clobber `# f`
/// on the previous document (#8788).
///
/// Live yq v4.53.3 keeps `# f` on doc 1 in the first two cases and leaves doc 1 empty in the third
/// (also printing `# m` on doc 2, which stays a known `#8201` gap).
#[test]
fn marker_comment_early_return_does_not_clobber_previous_doc_foot_8788() -> Result<()> {
    for (doc, want) in [
        (
            "a: 1\n---\nnull\n# f\n--- # m\n# b\n\nc: 2\n",
            "a: 1\nz: 1\n---\nz: 1\n# f\n---\n# b\n\nc: 2\nz: 1\n",
        ),
        (
            "a: 1\n---\nnull\n# f\n--- # m\r\n# b\r\n",
            "a: 1\nz: 1\n---\nz: 1\n# f\n---\nz: 1\n# b\n",
        ),
        (
            "a: 1\n---\nnull\n--- # m\n# b\r\n",
            "a: 1\nz: 1\n---\nz: 1\n---\nz: 1\n# b\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(".z = 1", doc, &[])?;
        assert_eq!(code, 0, "{doc:?}");
        assert_eq!(out, want, "{doc:?}");
    }
    Ok(())
}
