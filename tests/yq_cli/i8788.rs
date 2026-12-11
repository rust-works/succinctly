//! #8788: the foot of a later document's `null` root, which a write keeps below the new mapping,
//! has one blank line where the source had a run of them. Expectations from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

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
