//! #7069: `(... | select(f)) style = "x"` restyles selected mapping keys and values, and
//! `with(PATH; map(...))` writes element metadata in place while keeping unselected elements and
//! mapping shape. Every row is a live yq v4.53.3 capture.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

#[rustfmt::skip]
const DOC: &str = "a:\n  b: thing\n  c: 1\n\"d\": \"quoted\"\n1: two\ntrue: false\n";
#[rustfmt::skip]
const DM: &str = "a: &a {\"q\": \"s\"}\nb: &b {z: 1}\nc:\n  <<: [*a, *b]\n  \"k\": \"v\"\nd: {<<: *a}\n";
const DI: &str = "items:\n  - a: hi\n    n: 1\n  - a: bye\n    n: 2\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (DOC, r#"(... | select(tag == "!!str")) style = "double""#, "\"a\":\n  \"b\": \"thing\"\n  \"c\": 1\n\"d\": \"quoted\"\n1: \"two\"\ntrue: false\n"),
    (DOC, r#"(... | select(is_key)) style = "double""#, "\"a\":\n  \"b\": thing\n  \"c\": 1\n\"d\": \"quoted\"\n\"1\": two\n\"true\": false\n"),
    (DOC, r#"(... | select(is_key | not)) style = "double""#, "a:\n  b: \"thing\"\n  c: \"1\"\n\"d\": \"quoted\"\n1: \"two\"\ntrue: \"false\"\n"),
    (DOC, r#"(... | select(style == "double")) style = """#, "a:\n  b: thing\n  c: 1\nd: quoted\n1: two\ntrue: false\n"),
    ("a: 1\nb: x\n", r#"((... | select(is_key)), (... | select(tag == "!!str"))) style = "double""#, "\"a\": 1\n\"b\": \"x\"\n"),
    ("a: 1\n", r#"(..., (... | select(is_key))) style = "double""#, "\"a\": \"1\"\n"),
    ("a: 1\n", r#".b = "hi" | (... | select(tag == "!!str")) style = "double""#, "\"a\": 1\n\"b\": \"hi\"\n"),
    ("a: 1\nb: \"x\"\n", r#"(... | select(is_key)) style = "double" | (... | select(style == "double")) style = "single""#, "'a': 1\n'b': 'x'\n"),
    ("a: 1\n", r#"(... | select(false)) style = "tagged""#, "a: 1\n"),
    ("a: 1\n", r#"select(false) | (... | select(. == "a")) style = "double""#, ""),
    (DM, r#"(... | select(tag == "!!str")) style = "double""#, "\"a\": &a {\"q\": \"s\"}\n\"b\": &b {\"z\": 1}\n\"c\":\n  !!merge <<: [*a, *b]\n  \"k\": \"v\"\n\"d\": {!!merge <<: *a}\n"),
    (DM, r#"(... | select(tag == "!!str")) style = """#, "a: &a {q: s}\nb: &b {z: 1}\nc:\n  !!merge <<: [*a, *b]\n  k: v\nd: {!!merge <<: *a}\n"),
    (DM, r#"(... | select(kind == "seq")) style = """#, "a: &a {\"q\": \"s\"}\nb: &b {z: 1}\nc:\n  !!merge <<:\n    - *a\n    - *b\n  \"k\": \"v\"\nd: {!!merge <<: *a}\n"),
    ("a: &a {x: {k: 1}}\nb: *a\n", r#"(.b.x | ... | select(is_key)) style = "double""#, "a: &a {x: {\"k\": 1}}\nb: *a\n"),
    ("0x10: 1\n1_000: 2\n+5: 3\n0o10: 4\n", r#"(... | select(is_key)) style = "double""#, "\"0x10\": 1\n\"1_000\": 2\n\"+5\": 3\n\"0o10\": 4\n"),
    ("0x10: 1\n1_000: 2\n", r#"(... | select(line == 1)) style = "double""#, "\"0x10\": \"1\"\n1_000: 2\n"),
    (DI, r#"with(.items; map(. | .a style = "double"))"#, "items:\n  - a: \"hi\"\n    n: 1\n  - a: \"bye\"\n    n: 2\n"),
    (DI, r#"with(.items; map(select(.n > 1) | .a = "z" | .a style = "double"))"#, "items:\n  - a: hi\n    n: 1\n  - a: \"z\"\n    n: 2\n"),
    (DI, r#"with(.items; map(.a style = "double" | .a = 123))"#, "items:\n  - a: 123\n    n: 1\n  - a: 123\n    n: 2\n"),
    (DI, r#"with(.items; map(.a style = "double" | (.a | style)))"#, "items:\n  - a: \"hi\"\n    n: 1\n  - a: \"bye\"\n    n: 2\n"),
    ("m:\n  # hx\n  x: {a: hi, n: 1}\n  # hy\n  y: {a: bye, n: 2}\n", r#"with(.m; map(. line_comment = "c"))"#, "m:\n  # hx\n  x: {a: hi, n: 1} # c\n  # hy\n  y: {a: bye, n: 2} # c\n"),
    ("other: 1\n", r#"with(.missing; map(.a style = "double"))"#, "other: 1\nmissing: []\n"),
    ("g:\n  - [{a: 1}, {a: 2}]\n", r#"with(.g; map(map(select(.a == 2) | .a style = "double")))"#, "g:\n  - [{a: 1}, {a: \"2\"}]\n"),
];

#[rustfmt::skip]
const REFUSED: &[(&str, &str, &str)] = &[
    ("a: 1\n", r#"(... | select(is_key)) style = "tagged""#, "the style `tagged`"),
    ("a: 1\n", r#"(... | select(false)) style = "bogus""#, "unknown style bogus"),
    ("a: 1\n", "(... | select(is_key)) style |= .", "not a literal"),
    ("a: &a {q: 1}\nd: {<<: *a}\n", r#"(... | select(is_key)) style = "double""#, "a `<<` merge key"),
    ("f: {1: x}\n", r#"(... | select(is_key)) style = "double" | .f = {1: 2}"#, "a later stage"),
    ("a: 1\n", r#".b = 2 | (... | select(line == 1)) style = "double""#, "cursor is not available"),
    ("0x10: 1\n16: 2\n", r#"(... | select(line == 1)) style = "double""#, "ambiguous integer key"),
    ("a: 1\n", r#"select(false) | (... | select(. == "a")) style = error("boom")"#, "boom"),
    ("\"a\": 1\n", r#"(... | select(style == "double" and error("boom"))) style = """#, "boom"),
    (DI, r#"with(.items; map(.a style = "bogus"))"#, "unknown style bogus"),
    (DI, r#"with(.items; map(select(false) | .a style = "double" | error("boom")))"#, "boom"),
    (DI, r#"with(.items; map(del(.) | .a style = "double"))"#, "only supported as a pipe stage"),
    ("m:\n  ? [1]\n  : hi\n", r#"with(.m; map(. line_comment = "c"))"#, "only supported as a pipe stage"),
    ("a:\n  - b:\n      - x: 1\n  - {}\n", r#"with(.a[].b; map(.x style = "double"))"#, "only supported as a pipe stage"),
    ("base: &b null\nitems: *b\n", r#"with(.items; map(.a style = "double"))"#, "only supported as a pipe stage"),
];

#[test]
fn recurse_select_style_and_with_map_7069() -> Result<()> {
    for &(doc, filter, want) in ROWS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}: {err}");
    }
    let f = r#"with(.a; map(. tag = "!!str"))"#;
    let jw = ("{\"a\":[\"1\",\"2\"]}\n".into(), 0);
    assert_eq!(run_yq_stdin(f, "a: [1, 2]\n", &["-o=json", "-I0"])?, jw);
    for &(doc, filter, needle) in REFUSED {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(err.contains(needle), "{filter}: {err}");
    }
    Ok(())
}
