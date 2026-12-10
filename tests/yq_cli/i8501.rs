//! A result that is an alias to a scalar prints the scalar unwrapped, as the anchor's own node does
//! (#8501). yq v4.53.3 prints `*x` there, which it cannot read back; the text below is what it
//! prints for the resolved node (`.y | explode(.)`) and for the node itself (`.x`).

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "x: &x !!str 1\nl: &l |\n  a\n  b\ny: *x\nz: *l\n";

#[test]
fn an_alias_result_prints_the_text_the_anchored_node_prints() -> Result<()> {
    for (alias, node, want) in [(".y", ".x", "1\n"), (".z", ".l", "a\nb\n\n")] {
        let (through_alias, code) = run_yq_stdin(alias, DOC, &[])?;
        assert_eq!((through_alias.as_str(), code), (want, 0), "{alias}");
        let (direct, code) = run_yq_stdin(node, DOC, &[])?;
        assert_eq!((direct.as_str(), code), (want, 0), "{node}");
    }
    Ok(())
}

#[test]
fn json_output_keeps_the_type() -> Result<()> {
    for (filter, want) in [(".y", "\"1\"\n"), (".z", "\"a\\nb\\n\"\n")] {
        let (out, code) = run_yq_stdin(filter, DOC, &["-o=json"])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}
