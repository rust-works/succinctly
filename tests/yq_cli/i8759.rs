//! #8759: a double-quoted scalar's `\'` escape is read as `'`, as yq's reader (go-yaml) does.
//! Every expectation is yq v4.53.3's own output.

use crate::run_yq_stdin;

#[test]
fn reads_the_escape_in_a_value_and_a_key_8759() -> anyhow::Result<()> {
    for (input, expected) in [
        (r#"a: "x\'y""#, r#"{"a":"x'y"}"#),
        (r#""k\'y": 1"#, r#"{"k'y":1}"#),
        (r#"["x\'y", {"k\'": "v"}]"#, r#"["x'y",{"k'":"v"}]"#),
    ] {
        let (out, code) = run_yq_stdin(".", input, &["-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (expected, 0), "{input}");
    }
    Ok(())
}

#[test]
fn yaml_output_spells_the_quote_bare_8759() -> anyhow::Result<()> {
    for filter in [".", ".b = 1"] {
        let (out, code) = run_yq_stdin(filter, r#"a: "x\'y""#, &[])?;
        let expected = if filter == "." {
            "a: \"x'y\"\n"
        } else {
            "a: \"x'y\"\nb: 1\n"
        };
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn json_input_still_refuses_it_8759() -> anyhow::Result<()> {
    let (out, code) = run_yq_stdin(".", r#"{"a":"x\'y"}"#, &["-p=json", "-o=json"])?;
    assert_ne!(code, 0, "{out}");
    Ok(())
}
