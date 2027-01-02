//! #10236: a `tag =` on a string that has no style of its own kept it quoted in YAML output: yq quotes
//! `"1"` from a properties, JSON, INI, XML or TOML input, or written as a literal, only while it is
//! tagged `!!str`. A scalar quoted in YAML keeps its quotes.
//! Every expected output was captured live from yq v4.53.3.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

/// `(arguments, document, filter, stdout)`.
type Case = (
    &'static [&'static str],
    &'static str,
    &'static str,
    &'static str,
);

#[rustfmt::skip]
const INPUTS: &[Case] = &[
    (&["-p=props"], "a = 1\nb = true\nc = 1.50\nd = 0x1F\ne = ~\nf = zz\ng = 2027-01-01\n", r#".[] tag = "!!int""#, "a: 1\nb: !!int true\nc: !!int 1.50\nd: 0x1F\ne: !!int ~\nf: !!int zz\ng: !!int 2027-01-01\n"),
    (&["-p=props"], "a = 1\nb = true\nc = 1.50\nd = 0x1F\ne = ~\nf = zz\ng = 2027-01-01\n", r#".[] tag = "!!bool""#, "a: !!bool 1\nb: true\nc: !!bool 1.50\nd: !!bool 0x1F\ne: !!bool ~\nf: !!bool zz\ng: !!bool 2027-01-01\n"),
    (&["-p=props"], "a = 1\nb = true\nc = 1.50\nd = 0x1F\ne = ~\nf = zz\ng = 2027-01-01\n", r#".[] tag = "!!float""#, "a: !!float 1\nb: !!float true\nc: 1.50\nd: !!float 0x1F\ne: !!float ~\nf: !!float zz\ng: !!float 2027-01-01\n"),
    (&["-p=props"], "a = 1\nb = true\nc = 1.50\nd = 0x1F\ne = ~\nf = zz\ng = 2027-01-01\n", r#".[] tag = "!!null""#, "a: !!null 1\nb: !!null true\nc: !!null 1.50\nd: !!null 0x1F\ne: ~\nf: !!null zz\ng: !!null 2027-01-01\n"),
    (&["-p=props"], "a = 1\nb = true\nc = 1.50\nd = 0x1F\ne = ~\nf = zz\ng = 2027-01-01\n", r#".[] tag = "!!timestamp""#, "a: !!timestamp 1\nb: !!timestamp true\nc: !!timestamp 1.50\nd: !!timestamp 0x1F\ne: !!timestamp ~\nf: !!timestamp zz\ng: 2027-01-01\n"),
    (&["-p=props"], "a = 1\nb = true\nc = 1.50\nd = 0x1F\ne = ~\nf = zz\ng = 2027-01-01\n", r#".[] tag = "!foo""#, "a: !foo 1\nb: !foo true\nc: !foo 1.50\nd: !foo 0x1F\ne: !foo ~\nf: !foo zz\ng: !foo 2027-01-01\n"),
    (&["-p=props"], "a = 1\nb = true\nc = 1.50\nd = 0x1F\ne = ~\nf = zz\ng = 2027-01-01\n", r#".[] tag = """#, "a: 1\nb: true\nc: 1.50\nd: 0x1F\ne: ~\nf: zz\ng: 2027-01-01\n"),
    (&["-p=props"], "a = 1\nb = true\nc = 1.50\nd = 0x1F\ne = ~\nf = zz\ng = 2027-01-01\n", r#".[] tag = "!!str""#, "a: \"1\"\nb: \"true\"\nc: \"1.50\"\nd: \"0x1F\"\ne: \"~\"\nf: zz\ng: \"2027-01-01\"\n"),
    (&["-p=json", "-o=yaml"], "{\"a\":\"1\",\"b\":\"true\",\"c\":\"1.50\",\"d\":\"1e3\",\"e\":\"Null\",\"f\":\"zz\",\"g\":[{\"k\":\"0x1F\"}]}", r#"(.. | select(kind == "scalar")) tag = "!!int""#, "a: 1\nb: !!int true\nc: !!int 1.50\nd: !!int 1e3\ne: !!int Null\nf: !!int zz\ng:\n  - k: 0x1F\n"),
    (&["-p=json", "-o=yaml"], "{\"a\":\"1\",\"b\":\"true\",\"c\":\"1.50\",\"d\":\"1e3\",\"e\":\"Null\",\"f\":\"zz\",\"g\":[{\"k\":\"0x1F\"}]}", r#"(.. | select(kind == "scalar")) tag = "!!bool""#, "a: !!bool 1\nb: true\nc: !!bool 1.50\nd: !!bool 1e3\ne: !!bool Null\nf: !!bool zz\ng:\n  - k: !!bool 0x1F\n"),
    (&["-p=json", "-o=yaml"], "{\"a\":\"1\",\"b\":\"true\",\"c\":\"1.50\",\"d\":\"1e3\",\"e\":\"Null\",\"f\":\"zz\",\"g\":[{\"k\":\"0x1F\"}]}", r#"(.. | select(kind == "scalar")) tag = "!!float""#, "a: !!float 1\nb: !!float true\nc: 1.50\nd: 1e3\ne: !!float Null\nf: !!float zz\ng:\n  - k: !!float 0x1F\n"),
    (&["-p=json", "-o=yaml"], "{\"a\":\"1\",\"b\":\"true\",\"c\":\"1.50\",\"d\":\"1e3\",\"e\":\"Null\",\"f\":\"zz\",\"g\":[{\"k\":\"0x1F\"}]}", r#"(.. | select(kind == "scalar")) tag = """#, "a: 1\nb: true\nc: 1.50\nd: 1e3\ne: Null\nf: zz\ng:\n  - k: 0x1F\n"),
    (&["-p=json", "-o=yaml"], "{\"a\":\"1\",\"b\":\"true\",\"c\":\"1.50\",\"d\":\"1e3\",\"e\":\"Null\",\"f\":\"zz\",\"g\":[{\"k\":\"0x1F\"}]}", r#"(.. | select(kind == "scalar")) tag = "!foo""#, "a: !foo 1\nb: !foo true\nc: !foo 1.50\nd: !foo 1e3\ne: !foo Null\nf: !foo zz\ng:\n  - k: !foo 0x1F\n"),
    (&["-p=json", "-o=yaml"], "{\"a\":\"1\",\"b\":\"true\",\"c\":\"1.50\",\"d\":\"1e3\",\"e\":\"Null\",\"f\":\"zz\",\"g\":[{\"k\":\"0x1F\"}]}", r#"(.. | select(kind == "scalar")) tag = "!!str""#, "a: \"1\"\nb: \"true\"\nc: \"1.50\"\nd: \"1e3\"\ne: \"Null\"\nf: zz\ng:\n  - k: \"0x1F\"\n"),
    (&["-p=toml"], "a = \"1\"\nb = \"True\"\nc = \"1_000\"\nd = \"2027-01-01\"\nl = [\"1\", \"x\"]\nn = 1\n[t]\nk = \"2\"\n", r#"(.. | select(kind == "scalar")) tag = "!!int""#, "a: 1\nb: !!int True\nc: 1_000\nd: !!int 2027-01-01\nl:\n  - 1\n  - !!int x\nn: 1\nt:\n  k: 2\n"),
    (&["-p=toml"], "a = \"1\"\nb = \"True\"\nc = \"1_000\"\nd = \"2027-01-01\"\nl = [\"1\", \"x\"]\nn = 1\n[t]\nk = \"2\"\n", r#"(.. | select(kind == "scalar")) tag = "!!bool""#, "a: !!bool 1\nb: True\nc: !!bool 1_000\nd: !!bool 2027-01-01\nl:\n  - !!bool 1\n  - !!bool x\nn: !!bool 1\nt:\n  k: !!bool 2\n"),
    (&["-p=toml"], "a = \"1\"\nb = \"True\"\nc = \"1_000\"\nd = \"2027-01-01\"\nl = [\"1\", \"x\"]\nn = 1\n[t]\nk = \"2\"\n", r#"(.. | select(kind == "scalar")) tag = """#, "a: 1\nb: True\nc: 1_000\nd: 2027-01-01\nl:\n  - 1\n  - x\nn: 1\nt:\n  k: 2\n"),
    (&["-p=toml"], "a = \"1\"\nb = \"True\"\nc = \"1_000\"\nd = \"2027-01-01\"\nl = [\"1\", \"x\"]\nn = 1\n[t]\nk = \"2\"\n", r#"(.. | select(kind == "scalar")) tag = "!foo""#, "a: !foo 1\nb: !foo True\nc: !foo 1_000\nd: !foo 2027-01-01\nl:\n  - !foo 1\n  - !foo x\nn: !foo 1\nt:\n  k: !foo 2\n"),
    (&["-p=xml"], "<r><a>1</a><b>true</b><c>x: y</c></r>", r#".r[] tag = "!!int""#, "r:\n  a: 1\n  b: !!int true\n  c: !!int 'x: y'\n"),
    (&["-p=xml"], "<r><a>1</a><b>true</b></r>", r#".r[] tag = """#, "r:\n  a: 1\n  b: true\n"),
    (&["-p=ini"], "a=1\n[s]\nb=2\nc=yes\n", r#"(.a, .s[]) tag = "!!int""#, "a: 1\ns:\n  b: 2\n  c: !!int yes\n"),
    (&["-p=props"], "a = 1\n", r#".a tag = "!!int" | .a line_comment = "c""#, "a: 1 # c\n"),
    (&["-p=props"], "a = 1\n", r#".a style = "double" | .a tag = "!!int""#, "a: \"1\"\n"),
    (&["-p=props"], "a = 1\n", r#".a = "7" | .a tag = "!!int""#, "a: 7\n"),
    (&["-p=json", "-o=yaml"], "{\"a\":\"1\"}", r#".a style = "double" | .a tag = "!!int""#, "a: \"1\"\n"),
    (&["-p=json", "-o=yaml"], "{\"a\":\"1\"}", r#".a tag = "!!int" | .a style = "double""#, "a: \"1\"\n"),
    (&["-p=json", "-o=yaml"], "{\"a\":\"1\"}", r#".a tag = "!!int" | .a tag = "!!str""#, "a: \"1\"\n"),
];

#[rustfmt::skip]
const YAML: &[Case] = &[
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".a = "1" | .a tag = "!!int""#, "a: 1\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".a |= "1" | .a tag = "!!int""#, "a: 1\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".a = "true" | .a tag = """#, "a: true\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".a = "1" | .a tag = "!!bool""#, "a: !!bool 1\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".a = "0x1F" | .a tag = "!!int""#, "a: 0x1F\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".a = "1" | .a tag = "!!str" | .a tag = "!!int""#, "a: 1\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".a = "1" | .a tag = "!!int" | .a style = "tagged""#, "a: !!int 1\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".a = "1" | .a tag = "!!int" | .a anchor = "k""#, "a: &k 1\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".a = "1" | .a tag = "!!int" | .a style = "single""#, "a: '1'\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#"(.a, .n) = "1" | (.a, .n) tag = "!!int""#, "a: 1\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\nn: 1\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".l[2] = "5" | .l[] tag = "!!int""#, "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", !!int {k: \"4\"}, 5]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".b tag = "!!int""#, "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".[] tag = "!!int""#, "a: !!int x\nb: \"1\"\nc: '2'\nl: !!int [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".b = "7" | .b tag = "!!int""#, "a: x\nb: \"7\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".a = "1" | (.. | select(kind == "scalar")) tag = "!!int""#, "a: 1\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".a = .b | .a tag = "!!int""#, "a: \"1\"\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".a = .l[0] | .a tag = "!!int""#, "a: \"3\"\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".b as $x | .a = $x | .a tag = "!!int""#, "a: \"1\"\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "a: x\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n", r#".a = "1" | .a tag = "!!int" | .a = "2""#, "a: \"2\"\nb: \"1\"\nc: '2'\nl: [\"3\", {k: \"4\"}]\n"),
    (&[], "x: &x {p: \"1\", q: z}\ny: *x\n", r#".x.q = "2" | .x[] tag = "!!int""#, "x: &x {p: \"1\", q: 2}\ny: *x\n"),
    (&[], "a: |-\n  1\nb: !foo \"3\"\n", r#".z = "9" | .[] tag = "!!bool""#, "a: !!bool |-\n  1\nb: !!bool \"3\"\nz: !!bool 9\n"),
];

fn check(cases: &[Case]) -> Result<()> {
    let mut wrong = Vec::new();
    for (args, doc, filter, want) in cases {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        if (stdout.as_str(), stderr.as_str(), code) != (*want, "", 0) {
            wrong.push(format!(
                "{args:?} {doc:?} {filter}: {stdout:?} {stderr:?} {code}, want {want:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn a_tag_retypes_a_string_of_an_input_without_styles_10236() -> Result<()> {
    check(INPUTS)
}

#[test]
fn a_tag_retypes_a_literal_and_not_a_quoted_yaml_scalar_10236() -> Result<()> {
    check(YAML)
}
