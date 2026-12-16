//! #5836: `succinctly jq`'s `@yaml` (not a jq builtin) shares yq's encoder, so a string with a line
//! break is a block scalar there too.

use anyhow::Result;

use crate::run_jq_stdin;

#[test]
fn jq_mode_yaml_writes_a_string_with_a_line_break_as_a_block_scalar_5836() -> Result<()> {
    for (input, want) in [
        (r#""a\nb""#, "|-\n  a\n  b\n\n"),
        (r#"["a\nb"]"#, "- |-\n  a\n  b\n\n"),
    ] {
        let (out, code) = run_jq_stdin("@yaml", input, &["-r"])?;
        assert_eq!((out.as_str(), code), (want, 0), "{input}");
    }
    Ok(())
}
