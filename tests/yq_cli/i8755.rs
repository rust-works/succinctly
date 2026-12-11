//! #8755: deleting the last entry of a document, a value left empty, keeps the comment lines
//! after it as the document's foot, as yq does; a last entry with a value takes them with it.

use crate::run_yq_stdin;

fn yq(filter: &str, doc: &str) -> anyhow::Result<String> {
    let (out, code) = run_yq_stdin(filter, doc, &[])?;
    assert_eq!(code, 0, "{out}");
    Ok(out)
}

#[test]
fn a_deleted_empty_last_value_leaves_its_comment_as_the_foot_8755() -> anyhow::Result<()> {
    assert_eq!(yq("del(.b)", "a: 1\nb:\n# h\n")?, "a: 1\n# h\n");
    assert_eq!(yq("del(.b)", "a: 1\nb:\n# h\n# i\n")?, "a: 1\n# h\n# i\n");
    Ok(())
}

#[test]
fn the_comment_follows_a_deletion_of_the_entrys_parent_or_a_nested_entry_8755() -> anyhow::Result<()>
{
    assert_eq!(yq("del(.a.q)", "a:\n  q:\n  # h\n")?, "a: {}\n# h\n");
    assert_eq!(yq("del(.a)", "x: 1\na:\n  q:\n  # h\n")?, "x: 1\n# h\n");
    assert_eq!(
        yq("del(.a[1])", "a:\n  - 1\n  -\n  # h\n")?,
        "a:\n  - 1\n# h\n"
    );
    Ok(())
}

#[test]
fn a_block_after_a_blank_line_stays_below_the_entrys_lines_8755() -> anyhow::Result<()> {
    assert_eq!(
        yq("del(.b)", "a: 1\nb:\n# h\n\n# j\n")?,
        "a: 1\n# h\n\n# j\n"
    );
    Ok(())
}

#[test]
fn a_value_that_has_text_takes_its_comment_with_it_8755() -> anyhow::Result<()> {
    assert_eq!(yq("del(.b)", "a: 1\nb: 2\n# h\n")?, "a: 1\n");
    assert_eq!(yq("del(.b)", "a: 1\nb: null\n# h\n")?, "a: 1\n");
    Ok(())
}

#[test]
fn an_entry_that_stays_keeps_its_comment_8755() -> anyhow::Result<()> {
    assert_eq!(yq("del(.a)", "a: 1\nb:\n# h\n")?, "b:\n# h\n");
    assert_eq!(yq(".b = 1", "a: 1\nb:\n# h\n")?, "a: 1\nb: 1\n# h\n");
    Ok(())
}

#[test]
fn an_anchored_or_tagged_empty_value_takes_its_comment_with_it_8755() -> anyhow::Result<()> {
    assert_eq!(yq("del(.b)", "a: 1\nb: &x\n# h\n")?, "a: 1\n");
    assert_eq!(yq("del(.b)", "a: 1\nb: !!null\n# h\n")?, "a: 1\n");
    Ok(())
}

#[test]
fn a_nested_entry_below_a_document_foot_drops_its_comment_8755() -> anyhow::Result<()> {
    assert_eq!(
        yq("del(.a.c)", "a:\n  b: 1\n  c:\n  # h\n# i\n")?,
        "a:\n  b: 1\n# i\n"
    );
    assert_eq!(yq("del(.a)", "k: 1\na:\n  c:\n  # h\n# i\n")?, "k: 1\n");
    Ok(())
}
