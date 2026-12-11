//! #8751: a first document that is only a tag, or an anchor and a tag, with no text for its value,
//! holds the comments below it as its foot, as yq reads them. Every expectation was captured from
//! yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

fn yq(filter: &str, doc: &str) -> Result<String> {
    let (out, code) = run_yq_stdin(filter, doc, &[])?;
    assert_eq!(code, 0, "{filter} over {doc:?}");
    Ok(out)
}

#[test]
fn a_tag_only_document_prints_no_comment_and_reads_it_as_its_foot_8751() -> Result<()> {
    for doc in [
        "!foo\n# c\n",
        "!!str\n# c\n",
        "!!int\n# c\n",
        "&a !!str\n# c\n",
    ] {
        assert_eq!(yq(".", doc)?, "\n", "{doc:?}");
        assert_eq!(yq(". | foot_comment", doc)?, "c\n", "{doc:?}");
        assert_eq!(yq(". | head_comment", doc)?, "\n", "{doc:?}");
    }
    Ok(())
}

#[test]
fn the_blank_lines_between_the_foot_blocks_stay_8751() -> Result<()> {
    assert_eq!(yq(". | foot_comment", "!!str\n# c\n\n# d\n")?, "c\n\nd\n");
    Ok(())
}

#[test]
fn a_tagged_scalar_with_text_reads_its_foot_as_before_8751() -> Result<()> {
    assert_eq!(yq(". | foot_comment", "!!str x\n# c\n")?, "c\n");
    assert_eq!(yq(". | foot_comment", "!!str \"\"\n# c\n")?, "c\n");
    assert_eq!(yq(".", "!!str x\n# c\n")?, "x\n");
    Ok(())
}
