//! #6101: yq's `to_string` double-quotes non-string results and preserves source flow text and
//! non-`!!str` marks across constructions, chained write pipes, and `as` bindings (yq v4.53.3).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

#[rustfmt::skip]
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    // Issue #6101 repros
    ("a:\n  an: apple\n  b: 2\nc: 1\n", ".a |= to_string", &[], "a: \"an: apple\\nb: 2\"\nc: 1\n"),
    ("a: {k: [1, {z: 2}]}\n", ".a |= to_string", &[], "a: \"{k: [1, {z: 2}]}\"\n"),
    ("a: {}\nb: []\n", "(.a, .b) |= to_string", &[], "a: \"{}\"\nb: \"[]\"\n"),
    ("a: ~\nb: null\nc:\n", "(.a, .b, .c) |= to_string", &[], "a: \"~\"\nb: \"null\"\nc: \"\"\n"),
    ("a: {k: 1}\nb: 2\nc: ~\n", "[.a, .b, .c] | map(to_string)", &[], "- \"{k: 1}\"\n- \"2\"\n- \"~\"\n"),
    // Constructions piped into to_string (Field, Index, Iterate; dedup; non-!!str; aliases; nested; MetaAssign)
    ("a: {k: 1}\nb: [1, 2]\n", "[.a, .b] | [.[0] | to_string, .[1] | to_string]", &[], "- \"{k: 1}\"\n- \"[1, 2]\"\n"),
    ("a:\n  - {m: 1}\n", "[.a] | map(.[0] | to_string)", &[], "- \"{m: 1}\"\n"),
    ("a:\n  - {m: 1}\n", "[.a] | map(.[] | to_string)", &[], "- \"{m: 1}\"\n"),
    ("a:\n  k: {m: 1}\n", "{\"x\": .a} | .x.k | to_string", &[], "{m: 1}\n"),
    ("a:\n  k: {m: 1}\n", "[([.a] | map(.k | to_string)), .a] | map(to_string)", &[], "- \"- \\\"{m: 1}\\\"\"\n- \"k: {m: 1}\"\n"),
    ("a: 2020-01-01\nb: !foo old\nc: \"hi\"\n", "[.a, .b, .c] | map(to_string)", &[], "- \"2020-01-01\"\n- \"old\"\n- hi\n"),
    ("a:\n  k: 1\n", "[.a] | to_string", &[], "- k: 1\n"),
    ("a: {k: 1}\n", ".a | length | to_string", &[], "1\n"),
    ("a: {k: 1}\n", "[.a | . style = \"\"] | map(to_string)", &[], "- \"k: 1\"\n"),
    ("a: !foo old\n", "[.a | . tag = \"!!str\"] | map(to_string)", &[], "- old\n"),
    // Chained/nested write pipes & variable bindings
    ("a: {k: 1}\nb: 1\nc: 2\n", ".b = 9 | .c = (.a | to_string)", &[], "a: {k: 1}\nb: 9\nc: \"{k: 1}\"\n"),
    ("a: {k: 1}\nb: {m: 2}\nc: {n: 3}\n", "(.x = 1 | .y = (.a | to_string)) | .z = (.b | to_string)", &[], "a: {k: 1}\nb: {m: 2}\nc: {n: 3}\nx: 1\ny: \"{k: 1}\"\nz: \"{m: 2}\"\n"),
    ("a:\n  k: {m: [1, 2]}\nb: 1\n", ".a as $x | .b = ($x.k | to_string)", &[], "a:\n  k: {m: [1, 2]}\nb: \"{m: [1, 2]}\"\n"),
    ("a: 2020-01-01\nb: 1\n", ".a as $x | .b = ($x | to_string)", &[], "a: 2020-01-01\nb: \"2020-01-01\"\n"),
    ("a: {k: 1}\nb: {m: 2}\nc: 1\n", ".a as $x | .b as $x | .c = ($x | to_string)", &[], "a: {k: 1}\nb: {m: 2}\nc: \"{m: 2}\"\n"),
    ("a: {k: 1}\nb: 1\n", ".a as $x | .b = ($x | length | to_string)", &[], "a: {k: 1}\nb: \"1\"\n"),
    ("a:\n  k: 1\nb: 1\n", ".a as $x | .b = $x", &[], "a:\n  k: 1\nb:\n  k: 1\n"),
    ("n: 1\nb: 2\n", ".n as $x | .b = ($x | to_string)", &[], "n: 1\nb: \"1\"\n"),
    // Quoted non-!!str targets, style getter, and metadata writes
    ("a: !!int '1'\n", ".a |= to_string", &[], "a: \"1\"\n"),
    ("a: !!str '1'\n", ".a |= to_string", &[], "a: !!str '1'\n"),
    ("a: !foo '1'\n", ".a |= to_string", &[], "a: !foo \"1\"\n"),
    ("a: !foo '1'\nb: hi\n", ".a = (.b | to_string)", &[], "a: !foo hi\nb: hi\n"),
    ("a: !foo 'old'\n", ".a |= to_string", &[], "a: !foo 'old'\n"),
    ("a: {k: 1}\n", "(.a |= to_string) | .a | style", &[], "double\n"),
    ("a: !!int '1'\n", "(.a |= to_string) | .a | style", &[], "double\n"),
    ("a: !foo '1'\n", "(.a |= to_string) | .a | style", &[], "double\n"),
    ("a: !!str 1\nb: 2\n", "(.a = (.b | to_string)) | .a | style", &[], "tagged\n"),
    ("2020-01-01\n", "(. |= to_string) | style", &[], "double\n"),
    ("a:\n  k: 1\nb: 1\n", ".b style=\"double\" | .b = (.a | to_string)", &[], "a:\n  k: 1\nb: \"k: 1\"\n"),
    ("a:\n  k: 1\nb: 1\n", ".a as $x | .b style=\"double\" | .b = ($x | to_string)", &[], "a:\n  k: 1\nb: \"k: 1\"\n"),
];

#[test]
fn yq_to_string_double_quotes_and_preserves_flow_text_6101() -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, flags, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter} {flags:?} over {doc:?}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
