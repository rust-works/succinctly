//! #10097: a core tag given to a string had no effect outside YAML output: yq's JSON types the
//! scalar by its tag, and its TOML prints the text bare.
//! Every expected output was captured live from yq v4.53.3.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

/// `(arguments, document, filter, stdout)`.
#[rustfmt::skip]
const CASES: &[(&[&str], &str, &str, &str)] = &[
    (&["-o=json", "-I=0"], "a: \"1\"\n", r#".a tag = "!!int""#, "{\"a\":1}\n"),
    (&["-o=json", "-I=0"], "a: '0x1F'\nb: \"1_000\"\nc: \"0o17\"\nd: \"-0\"\ne: |-\n  7\n", r#".. tag = "!!int""#, "{\"a\":31,\"b\":1000,\"c\":15,\"d\":0,\"e\":7}\n"),
    (&["-o=json", "-I=0"], "a: \"1\"\nb: \"1.50\"\nc: \"1e3\"\nd: \"-0\"\ne: \"010\"\n", r#".. tag = "!!float""#, "{\"a\":1.0,\"b\":1.50,\"c\":1e3,\"d\":-0.0,\"e\":10.0}\n"),
    (&["-o=json", "-I=0"], "a: \"true\"\nb: \"yes\"\nc: \"1\"\nd: zz\n", r#".. tag = "!!bool""#, "{\"a\":true,\"b\":true,\"c\":false,\"d\":false}\n"),
    (&["-o=json", "-I=0"], "a: \"1\"\nb: zz\nc: \"\"\n", r#".. tag = "!!null""#, "{\"a\":null,\"b\":null,\"c\":null}\n"),
    (&["-o=json", "-I=0"], "a: 1\nb: true\nc: 1.5\n", r#".a tag = "!!float""#, "{\"a\":1.0,\"b\":true,\"c\":1.5}\n"),
    (&["-o=json", "-I=0"], "a: 1\nb: true\nc: 1.5\n", r#".. tag = "!!bool""#, "{\"a\":false,\"b\":true,\"c\":false}\n"),
    (&["-o=json", "-I=0"], "a: !!float 5\n", r#".a tag = "!!int""#, "{\"a\":5}\n"),
    (&["-o=json", "-I=0"], "a: {b: \"1\"}\n", r#".a tag = "!!int""#, "{\"a\":{\"b\":\"1\"}}\n"),
    (&["-o=json", "-I=0"], "[\"1\", \"2\"]\n", r#".[] tag = "!!int""#, "[1,2]\n"),
    (&["-o=json", "-I=0"], "\"1\"\n", r#". tag = "!!int""#, "1\n"),
    (&["-o=json", "-I=0"], "a: &x \"1\"\nb: *x\n", r#".a tag = "!!int""#, "{\"a\":1,\"b\":1}\n"),
    (&["-o=json", "-I=0"], "a: \"1\"\nb: x\n", r#".a tag = "!!int" | .b = 2"#, "{\"a\":1,\"b\":2}\n"),
    (&["-o=json", "-I=0"], "a: \"1\"\nb: x\n", r#".a tag = "!!int" | .a = .b"#, "{\"a\":\"x\",\"b\":\"x\"}\n"),
    (&["-o=json", "-I=0"], "a: \"1\"\nb: x\n", r#".a tag = "!!int" | .a = "2""#, "{\"a\":\"2\",\"b\":\"x\"}\n"),
    (&["-o=json", "-I=0"], "a: \"1\"\n", r#".a = "7" | .a tag = "!!int""#, "{\"a\":7}\n"),
    (&["-o=json", "-I=0"], "a: \"1\"\n", r#".a tag = "!!int" | .c = .a"#, "{\"a\":1,\"c\":1}\n"),
    (&["-o=json", "-I=0"], "a: \"1\"\n", r#".a tag = "!!int" | .a style = "double""#, "{\"a\":1}\n"),
    (&["-o=json", "-I=0"], "a: 1\n", r#".a tag = "!!str" | .a tag = "!!int""#, "{\"a\":1}\n"),
    (&["-o=json", "-I=0"], "a: \"1\"\n", r#".a tag = "!!int" | .a tag = "!!float""#, "{\"a\":1.0}\n"),
    (&["-o=json", "-I=0"], "a: \"zz\"\n", r#".a tag = "!!int" | .a tag = "!!str""#, "{\"a\":\"zz\"}\n"),
    (&["-o=json", "-I=0"], "a: \"zz\"\n", r#".a tag = "!!int" | del(.a)"#, "{}\n"),
    (&["-o=json", "-I=0"], "a: \"1\"\n", r#".a tag = "!!int" | to_yaml"#, "\"a: \\\"1\\\"\\n\"\n"),
    (&["-o=json", "-I=0"], "a: \"zz\"\n", r#".a tag = "!!int" | to_yaml"#, "\"a: !!int \\\"zz\\\"\\n\"\n"),
    (&["-o=json", "-I=0", "-P"], "a: \"1\"\n", r#".a tag = "!!int""#, "{\"a\":1}\n"),
    (&["-o=json", "-I=0"], "a: \"1\"\n", r#".a tag = "!!timestamp""#, "{\"a\":\"1\"}\n"),
    (&["-o=toml"], "a: \"1\"\nb: \"0x1F\"\nc: \"1.50\"\nd: \"true\"\n", r#".. tag = "!!int""#, "a = 1\nb = 0x1F\nc = 1.50\nd = true\n"),
    (&["-o=toml"], "a: \"1\"\nb: \"x\"\n", r#".a tag = "!!float""#, "a = 1\nb = \"x\"\n"),
    (&["-o=toml"], "a: \"1\"\nb: \"x\"\n", r#".a tag = "!!bool""#, "a = 1\nb = \"x\"\n"),
    (&["-o=toml"], "a: \"zz\"\nb: 1\n", r#".a tag = "!!null""#, "b = 1\n"),
    (&["-o=toml"], "t:\n  a: [\"1\", \"2\"]\n", r#".t.a[] tag = "!!int""#, "[t]\na = [1, 2]\n"),
    (&["-o=toml"], "a: \"1\"\nb: \"x\"\n", r#".a tag = "!!int" | .a = .b"#, "a = \"x\"\nb = \"x\"\n"),
    (&[], "a: \"1\"\nb: \"zz\"\n", r#".. tag = "!!int""#, "!!int\na: \"1\"\nb: !!int \"zz\"\n"),
    (&["-o=json", "-I=0"], "x: &x {p: \"1\", q: \"1\"}\nb: *x\n", r#".b.p tag = "!!int" | .b.p = "ok""#, "{\"x\":{\"p\":\"ok\",\"q\":\"1\"},\"b\":{\"p\":\"ok\",\"q\":\"1\"}}\n"),
    (&["-o=json", "-I=0"], "x: &x {p: \"1\", q: \"1\"}\nb: *x\n", r#".b.p tag = "!!int" | .x.p = "ok""#, "{\"x\":{\"p\":\"ok\",\"q\":\"1\"},\"b\":{\"p\":\"ok\",\"q\":\"1\"}}\n"),
    (&["-o=json", "-I=0"], "x: &x {p: \"1\", q: \"1\"}\nb: *x\n", r#".x.p tag = "!!int" | .b.p = "ok""#, "{\"x\":{\"p\":\"ok\",\"q\":\"1\"},\"b\":{\"p\":\"ok\",\"q\":\"1\"}}\n"),
    (&["-o=json", "-I=0"], "x: &x {p: \"1\", q: \"1\"}\nb: *x\n", r#".x.p tag = "!!int" | .b.p tag = "!!str""#, "{\"x\":{\"p\":\"1\",\"q\":\"1\"},\"b\":{\"p\":\"1\",\"q\":\"1\"}}\n"),
    (&["-o=json", "-I=0"], "x: &x {p: \"1\", q: \"1\"}\nb: *x\n", r#".x.p tag = "!!int" | .x.p line_comment = "c""#, "{\"x\":{\"p\":1,\"q\":\"1\"},\"b\":{\"p\":1,\"q\":\"1\"}}\n"),
    (&["-o=json", "-I=0", "-r"], "\"1\"\n", r#". tag = "!!int""#, "1\n"),
    (&["-o=json", "-I=0", "-r"], "\"1\"\n", r#". tag = "!!float""#, "1\n"),
    (&["-o=json", "-I=0", "-r"], "\"1\"\n", r#". tag = "!!bool""#, "1\n"),
    (&["-o=json", "-I=0", "-r"], "\"1\"\n", r#". tag = "!!null""#, "1\n"),
    (&["-o=json", "-I=0", "-r"], "\"0x1F\"\n", r#". tag = "!!int""#, "0x1F\n"),
    (&["-o=json", "-I=0", "-r"], "\"0x1F\"\n", r#". tag = "!!float""#, "0x1F\n"),
    (&["-o=json", "-I=0", "-r"], "\"0x1F\"\n", r#". tag = "!!bool""#, "0x1F\n"),
    (&["-o=json", "-I=0", "-r"], "\"0x1F\"\n", r#". tag = "!!null""#, "0x1F\n"),
    (&["-o=json", "-I=0", "-r"], "zz\n", r#". tag = "!!int""#, "zz\n"),
    (&["-o=json", "-I=0", "-r"], "zz\n", r#". tag = "!!float""#, "zz\n"),
    (&["-o=json", "-I=0", "-r"], "zz\n", r#". tag = "!!bool""#, "zz\n"),
    (&["-o=json", "-I=0", "-r"], "zz\n", r#". tag = "!!null""#, "zz\n"),
    (&["-o=json", "-I=0", "-r"], "a: \"0x1F\"\n", r#".a | . tag = "!!int""#, "0x1F\n"),
    (&["-o=json", "-I=0", "-r"], "a: zz\n", r#".a | . tag = "!!bool""#, "zz\n"),
    (&["-o=json", "-I=0", "-r"], "[\"0x1F\", \"zz\"]\n", r#".[] | . tag = "!!int""#, "0x1F\nzz\n"),
    (&["-o=json", "-I=0", "-r"], "a: \"0x1F\"\n", r#".a tag = "!!int""#, "{\"a\":31}\n"),
    (&["-o=json", "-I=0", "-r=false"], "\"0x1F\"\n", r#". tag = "!!int""#, "31\n"),
    (&["-o=json", "-I=0"], "a: \"0x1F\"\n", r#".a | . tag = "!!int""#, "31\n"),
];

/// `(document, filter, MarshalJSON wraps, failure)` under `-o json`.
#[rustfmt::skip]
const REFUSED: &[(&str, &str, usize, &str)] = &[
    ("a: \"zz\"\n", r#".a tag = "!!int""#, 2, "strconv.ParseInt: parsing \"zz\": invalid syntax"),
    ("a: \"1.5\"\n", r#".a tag = "!!int""#, 2, "strconv.ParseInt: parsing \"1.5\": invalid syntax"),
    ("a: 1.5\n", r#".a tag = "!!int""#, 2, "strconv.ParseInt: parsing \"1.5\": invalid syntax"),
    ("a: \"99999999999999999999\"\n", r#".a tag = "!!int""#, 2, "strconv.ParseInt: parsing \"99999999999999999999\": value out of range"),
    ("a: \"0x1F\"\n", r#".a tag = "!!float""#, 2, "strconv.ParseFloat: parsing \"0x1F\": invalid syntax"),
    ("a: \"inf\"\n", r#".a tag = "!!float""#, 2, "json: unsupported value: +Inf"),
    ("\"zz\"\n", r#". tag = "!!int""#, 1, "strconv.ParseInt: parsing \"zz\": invalid syntax"),
    ("a: [{b: \"zz\"}]\n", r#".a[0].b tag = "!!int""#, 4, "strconv.ParseInt: parsing \"zz\": invalid syntax"),
];

#[test]
fn a_core_tag_types_the_scalar_outside_yaml_10097() -> Result<()> {
    let mut wrong = Vec::new();
    for (args, doc, filter, want) in CASES {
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
fn json_refuses_a_text_the_tag_cannot_read_10097() -> Result<()> {
    const WRAP: &str = "json: error calling MarshalJSON for type *yqlib.CandidateNode: ";
    let mut wrong = Vec::new();
    for (doc, filter, wraps, failure) in REFUSED {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        let want = format!("Error: {}{failure}", WRAP.repeat(*wraps));
        if (stdout.as_str(), stderr.trim_end(), code) != ("", want.as_str(), 1) {
            wrong.push(format!(
                "{doc:?} {filter}: {stdout:?} {stderr:?} {code}, want {want:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
