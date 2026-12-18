//! #9062: yq's `@json` is `to_json(0)`, so it escapes as yq's encoder does: DEL is written raw,
//! U+2028 and U+2029 are escaped, and backspace and form feed are `\u0008` and `\u000c`.
//! succinctly rendered an array or object with jq's escapes instead. Every expected output was
//! captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = r#"a: "x\x7Fy\Lz\P<&>\x01\b\f\t\N"
m: {"k\x7F\L": 1}
"#;

/// `.a` as yq's JSON encoder writes it.
const A: &str = "\"x\u{7f}y\\u2028z\\u2029<&>\\u0001\\u0008\\u000c\\t\u{85}\"";

fn answers(filter: &str, expected: &str) -> Result<()> {
    let (stdout, code) = run_yq_stdin(filter, DOC, &[])?;
    assert_eq!((stdout, code), (format!("{expected}\n"), 0), "{filter}");
    Ok(())
}

#[test]
fn at_json_of_a_collection_uses_yqs_escapes_9062() -> Result<()> {
    answers("[.a] | @json", &format!("[{A}]"))?;
    answers("{\"x\": .a} | @json", &format!("{{\"x\":{A}}}"))?;
    answers(
        "with_entries(select(.key == \"a\")) | @json",
        &format!("{{\"a\":{A}}}"),
    )?;
    answers(".m | @json", "{\"k\u{7f}\\u2028\":1}")?;
    answers(".b = ([.a] | @json) | .b", &format!("[{A}]"))?;
    answers("[.a] | @json | length", "45")?;
    answers(
        "@json",
        &format!("{{\"a\":{A},\"m\":{{\"k\u{7f}\\u2028\":1}}}}"),
    )
}

#[test]
fn at_json_of_a_string_agrees_with_to_json_9062() -> Result<()> {
    answers(".a | @json", A)?;
    answers(".a | to_json(0)", A)
}
