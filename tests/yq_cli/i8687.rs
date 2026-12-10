//! Inside a flow collection a `:` ends an anchor or alias name whatever follows it (#8687).
//! Output is from yq v4.53.3.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const JSON: &[&str] = &["-o=json", "-I=0"];

#[test]
fn an_alias_directly_before_a_colon_is_a_flow_key_8687() -> Result<()> {
    for (flow, want) in [
        ("{*x:2}", r#"{"1":2}"#),
        ("[*x:2]", r#"[{"1":2}]"#),
        ("[1, *x:2]", r#"[1,{"1":2}]"#),
        ("{k: [*x:2]}", r#"{"k":[{"1":2}]}"#),
        ("{*x:}", r#"{"1":null}"#),
        ("{*x:, y: 2}", r#"{"1":null,"y":2}"#),
        ("[*x:y:z]", r#"[{"1":"y:z"}]"#),
        ("{*x:\"q\"}", r#"{"1":"q"}"#),
    ] {
        let input = format!("x: &x 1\na: {flow}\n");
        let (out, code) = run_yq_stdin(".a", &input, JSON)?;
        assert_eq!((out.trim_end(), code), (want, 0), "{flow}");
    }
    Ok(())
}

#[test]
fn a_block_alias_before_a_glued_colon_is_still_refused_8687() -> Result<()> {
    let (_, err, code) = run_yq_stdin_with_stderr(".a", "x: &x 1\na: *x:2\n", JSON)?;
    assert_eq!(code, 1);
    assert!(err.contains("x:2"), "{err}");
    Ok(())
}

#[test]
fn a_name_that_starts_with_or_doubles_the_colon_is_still_refused_8687() -> Result<()> {
    for flow in ["[*:2]", "[*x::2]", "{k: *x:2}"] {
        let input = format!("x: &x 1\na: {flow}\n");
        let (_, _, code) = run_yq_stdin_with_stderr(".a", &input, JSON)?;
        assert_eq!(code, 1, "{flow}");
    }
    Ok(())
}
