//! #10206: yq's JSON decoder reads an integer with leading zeros as its value, so YAML output has
//! no zeros to keep. Expected values are captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &str = r#"{"a":007,"b":[-007,00,-00,-0,0,008,"007"]}"#;
const PRINTED: &str = "a: 7\nb:\n  - -7\n  - 0\n  - 0\n  - 0\n  - 0\n  - 8\n  - \"007\"\n";

#[test]
fn json_input_integers_drop_leading_zeros_10206() -> Result<()> {
    for (input, args, filter, want) in [
        (JSON, &["-p=json", "-o=yaml"][..], ".", PRINTED),
        (JSON, &["-p=json", "-o=yaml", "-P"], ".", PRINTED),
        (JSON, &["-p=json", "-o=yaml"], ".a", "7\n"),
        (JSON, &["-p=json", "-o=yaml"], ".b[0]", "-7\n"),
        (JSON, &["-p=json", "-o=yaml"], ".a | to_yaml", "7\n\n"),
        ("007", &["-p=json", "-o=yaml"], ".", "7\n"),
        (
            r#"{"a":007}"#,
            &["-p=json", "-o=json", "-I=0"],
            ".",
            "{\"a\":7}\n",
        ),
        (r#"{"a":007}"#, &["-p=json", "-o=props"], ".", "a = 7\n"),
        (
            "[009223372036854775807,009223372036854775808]",
            &["-p=json", "-o=yaml"],
            ".",
            "- 9223372036854775807\n- 9223372036854775807\n",
        ),
        (
            "a: 007\nb: [-007, 00, -0]\n",
            &[],
            ".",
            "a: 007\nb: [-007, 00, -0]\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(code, 0, "{filter} {args:?} on {input:?}: {out:?}");
        assert_eq!(out, want, "{filter} {args:?} on {input:?}");
    }
    Ok(())
}
