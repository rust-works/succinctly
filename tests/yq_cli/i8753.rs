//! #8753: a write that turned the scalar root of a document after the first into a collection
//! dropped the comments around that root. Every expected output was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

#[test]
fn a_write_keeps_the_comments_of_a_later_scalar_root_8753() -> Result<()> {
    for (doc, filter, want) in [
        (
            "a: 1\n---\n# c\nnull\n---\nb: 2\n",
            ".z = 1",
            "a: 1\nz: 1\n---\n# c\nz: 1\n---\nb: 2\nz: 1\n",
        ),
        (
            "a: 1\n---\n# c\n~\n",
            ".z = 1",
            "a: 1\nz: 1\n---\n# c\nz: 1\n",
        ),
        (
            "a: 1\n---\n# c\nnull\n",
            ".[0] = 1",
            "a: 1\n0: 1\n---\n# c\n- 1\n",
        ),
        (
            "a: 1\n---\n# c\n5\n",
            ". = {\"z\": 1}",
            "z: 1\n---\n# c\nz: 1\n",
        ),
        (
            // The foot is carried too (#8760).
            "a: 1\n---\n# c\nnull\n# f\n",
            ".z = 1",
            "a: 1\nz: 1\n---\n# c\nz: 1\n# f\n",
        ),
        (
            "a: 1\n---\n# c\nnull # l\n",
            ".z = 1",
            "a: 1\nz: 1\n---\n# c\nz: 1\n",
        ),
        (
            "a: 1\n---\n# c\n# d\nnull\n",
            ". = [1]",
            "- 1\n---\n# c\n# d\n- 1\n",
        ),
        ("a: 1\n---\n# c\nnull\n", ". = {}", "{}\n---\n# c\n{}\n"),
        (
            "a: 1\n---\n# c\n&x null\n",
            ".z = 1",
            "a: 1\nz: 1\n---\n# c\n&x\nz: 1\n",
        ),
        (
            "# c\nnull\n---\n# d\nnull\n",
            ".z = 1",
            "# c\nz: 1\n---\n# d\nz: 1\n",
        ),
        // A scalar result prints none of them.
        ("a: 1\n---\n# c\n5\n", ". = 7", "7\n---\n7\n"),
    ] {
        let got = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(got, (want.to_string(), 0), "{filter} over {doc:?}");
    }
    Ok(())
}

/// A later document takes no comment from a neighbour; all three outputs match yq v4.53.3
/// (the third was updated in #8788 when `--- # m` on an empty later document began keeping
/// `# m` and `# b` on that document).
#[test]
fn an_empty_later_document_takes_no_neighbours_comment_8753() -> Result<()> {
    for (doc, want) in [
        ("a: 1\n\n# p\n\n---\n# q\n", "a: 1\nz: 1\n# q\n---\nz: 1\n"),
        (
            "a: 1\r\n---\r\n---\r\n\r\n# c\r\n's'\r\n",
            "a: 1\nz: 1\n---\nz: 1\n---\ns\n",
        ),
        (
            "a: 1\n---\nnull\n--- # m\n# b\n",
            "a: 1\nz: 1\n---\nz: 1\n---\nz: 1\n# m\n# b\n",
        ),
    ] {
        let got = run_yq_stdin(".z = 1", doc, &[])?;
        assert_eq!(got, (want.to_string(), 0), "{doc:?}");
    }
    Ok(())
}
