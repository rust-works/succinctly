//! #8783: a flow collection written below its key, with comment lines between, prints those lines
//! above it when it is the result. Expectations were captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

fn yq(filter: &str, doc: &str) -> Result<String> {
    let (out, code) = run_yq_stdin(filter, doc, &[])?;
    assert_eq!(code, 0, "{filter} over {doc:?}");
    Ok(out)
}

#[test]
fn a_flow_value_prints_the_comment_above_it_when_it_is_the_result_8783() -> Result<()> {
    assert_eq!(yq(".a", "a:\n  # h\n  [1]\nc: 1\n")?, "# h\n[1]\n");
    assert_eq!(yq(".a", "a:\n  # h\n  {b: 1}\n")?, "# h\n{b: 1}\n");
    Ok(())
}

#[test]
fn an_anchored_or_tagged_flow_value_keeps_its_comment_once_8783() -> Result<()> {
    // The comment above an anchored or tagged flow collection is not moved by this fix; `to_yaml`
    // still prints it once, above the anchor, as yq does.
    for doc in ["a:\n  # h\n  &x [1]\n", "a:\n  # h\n  !!seq [1]\n"] {
        let out = yq(".a | to_yaml", doc)?;
        assert_eq!(out.matches("# h").count(), 1, "{doc:?}: {out:?}");
    }
    Ok(())
}
