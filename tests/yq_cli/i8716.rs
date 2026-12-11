//! #8716: `head_comment` of a value written below its key or dash reads the comment lines between
//! them, as yq does.

use crate::run_yq_stdin;

fn head(filter: &str, doc: &str) -> anyhow::Result<String> {
    let (out, code) = run_yq_stdin(filter, doc, &[])?;
    assert_eq!(code, 0, "{out}");
    Ok(out)
}

#[test]
fn a_scalar_below_its_key_reads_the_lines_above_it_8716() -> anyhow::Result<()> {
    assert_eq!(head(".a | head_comment", "a:\n  # h\n  x\n")?, "h\n");
    assert_eq!(head(".a | head_comment", "a: # lc\n  # h\n  x\n")?, "h\n");
    Ok(())
}

#[test]
fn a_flow_collection_below_its_key_reads_them_and_keeps_the_blank_line_8716() -> anyhow::Result<()>
{
    assert_eq!(head(".a | head_comment", "a:\n  # h\n  [1]\n")?, "h\n");
    assert_eq!(
        head(".a | head_comment", "a:\n  # h\n\n  # g\n  {b: 1}\n")?,
        "h\n\ng\n"
    );
    Ok(())
}

#[test]
fn an_anchored_value_and_an_alias_read_theirs_8716() -> anyhow::Result<()> {
    let doc = "a: &x\n  # h\n  1\nb:\n  # i\n  *x\n";
    assert_eq!(head(".a | head_comment", doc)?, "h\n");
    assert_eq!(head(".b | head_comment", doc)?, "i\n");
    Ok(())
}

#[test]
fn a_flow_collection_below_a_dash_reads_the_dash_comment_first_8716() -> anyhow::Result<()> {
    assert_eq!(
        head(".[0] | head_comment", "- # d\n  # h\n  [1]\n")?,
        "d\nh\n"
    );
    Ok(())
}

#[test]
fn a_value_beside_its_key_has_no_head_comment_8716() -> anyhow::Result<()> {
    assert_eq!(head(".a | head_comment", "a: x\n")?, "\n");
    assert_eq!(head(".b | head_comment", "a:\n  # h\n  x\nb: y\n")?, "\n");
    Ok(())
}

#[test]
fn a_value_that_is_only_a_tag_or_an_anchor_has_no_head_comment_8716() -> anyhow::Result<()> {
    assert_eq!(head(".a | head_comment", "a:\n  # h\n  !!str\n")?, "\n");
    assert_eq!(head(".a | head_comment", "a:\n  # h\n  &x\nb: 1\n")?, "\n");
    assert_eq!(head(".[0] | head_comment", "-\n  # h\n  !!null\n")?, "\n");
    assert_eq!(
        head(".a | head_comment", "a:\n  # h\n  !!str \"\"\n")?,
        "h\n"
    );
    Ok(())
}
