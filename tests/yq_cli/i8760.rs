//! #8760: a write that turned the scalar root of a document after the first, or an empty
//! document, into a collection dropped the comment lines below it. Every expected output was
//! captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

#[test]
fn a_write_keeps_the_foot_of_a_later_scalar_root_8760() -> Result<()> {
    for (doc, filter, want) in [
        (
            "a: 1\n---\nnull\n# f\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# f\n",
        ),
        (
            "a: 1\n---\nnull\n# f\n\n# g\n---\nb: 1\n",
            ".z = 1",
            "a: 1\nz: 1\n---\nz: 1\n# f\n\n# g\n---\nb: 1\nz: 1\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{doc:?}");
        assert_eq!(out, want, "{filter} over {doc:?}");
    }
    Ok(())
}

#[test]
fn a_write_keeps_the_comment_of_an_empty_later_document_8760() -> Result<()> {
    let (out, code) = run_yq_stdin(".a = 1", "a: 1\n---\n# c\n---\nb: 2\n", &[])?;
    assert_eq!(code, 0);
    assert_eq!(out, "a: 1\n---\na: 1\n# c\n---\nb: 2\na: 1\n");
    Ok(())
}

#[test]
fn a_neighbouring_documents_lines_are_not_taken_8760() -> Result<()> {
    let (out, code) = run_yq_stdin(".z = 1", "a: 1\n---\nnull\n--- # m\n# b\n", &[])?;
    assert_eq!(code, 0);
    assert!(out.starts_with("a: 1\nz: 1\n---\nz: 1\n---\n"), "{out:?}");
    assert!(!out.contains("# b\n---"), "{out:?}");
    Ok(())
}
