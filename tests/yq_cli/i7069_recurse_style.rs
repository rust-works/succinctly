//! #7069: `... style = "x"`, the write behind the idiom `... style=""`, restyles the values as `..` does and the
//! mapping keys too. It was refused (`only supported with the comment slots`), and `(...)`, `(.a | ...)` and
//! `with(.a; ... style="")` left the keys as they were without a word. Each row is a live yq v4.53.3 capture.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

/// `(document, filter, yq's output)`.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    ("\"a\": \"x\"\n\"f\": {\"g\": 1}\n", "... style=\"\" | .a |= \"y\"", "a: y\nf:\n  g: 1\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": 1}\n", "... style=\"\" | .f.g += 1", "a: x\nf:\n  g: 2\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": 1}\n", "with(.f; ... style=\"\") | .f.g += 1", "\"a\": \"x\"\n\"f\":\n  g: 2\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style=\"\"", "a: x\nf:\n  g: h\n"),
    ("1: a\n\"2\": b\ntrue: c\n\"false\": d\n~: e\n\"a: b\": f\n\"yes\": g\n\"\": h\n", "... style=\"\"", "1: a\n\"2\": b\ntrue: c\n\"false\": d\n~: e\n'a: b': f\nyes: g\n\"\": h\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style=\"flow\"", "{a: x, f: {g: h}}\n"),
    ("1: a\n\"2\": b\ntrue: c\n\"false\": d\n~: e\n\"a: b\": f\n\"yes\": g\n\"\": h\n", "... style=\"flow\"", "{1: a, \"2\": b, true: c, \"false\": d, ~: e, 'a: b': f, yes: g, \"\": h}\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style=\"double\"", "\"a\": \"x\"\n\"f\":\n  \"g\": \"h\"\n"),
    ("1: a\n\"2\": b\ntrue: c\n\"false\": d\n~: e\n\"a: b\": f\n\"yes\": g\n\"\": h\n", "... style=\"double\"", "\"1\": \"a\"\n\"2\": \"b\"\n\"true\": \"c\"\n\"false\": \"d\"\n\"~\": \"e\"\n\"a: b\": \"f\"\n\"yes\": \"g\"\n\"\": \"h\"\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style=\"single\"", "'a': 'x'\n'f':\n  'g': 'h'\n"),
    ("1: a\n\"2\": b\ntrue: c\n\"false\": d\n~: e\n\"a: b\": f\n\"yes\": g\n\"\": h\n", "... style=\"single\"", "'1': 'a'\n'2': 'b'\n'true': 'c'\n'false': 'd'\n'~': 'e'\n'a: b': 'f'\n'yes': 'g'\n'': 'h'\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style=\"literal\"", "\"a\": |-\n  x\n\"f\":\n  \"g\": |-\n    h\n"),
    ("1: a\n\"2\": b\ntrue: c\n\"false\": d\n~: e\n\"a: b\": f\n\"yes\": g\n\"\": h\n", "... style=\"literal\"", "\"1\": |-\n  a\n\"2\": |-\n  b\n\"true\": |-\n  c\n\"false\": |-\n  d\n\"~\": |-\n  e\n\"a: b\": |-\n  f\n\"yes\": |-\n  g\n\"\": |-\n  h\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style=\"folded\"", "\"a\": >-\n  x\n\"f\":\n  \"g\": >-\n    h\n"),
    ("1: a\n\"2\": b\ntrue: c\n\"false\": d\n~: e\n\"a: b\": f\n\"yes\": g\n\"\": h\n", "... style=\"folded\"", "\"1\": >-\n  a\n\"2\": >-\n  b\n\"true\": >-\n  c\n\"false\": >-\n  d\n\"~\": >-\n  e\n\"a: b\": >-\n  f\n\"yes\": >-\n  g\n\"\": >-\n  h\n"),
    ("!!str a: 1\n!!str 1: 2\n!!int 3: 4\n!!int \"5\": 6\n!foo \"b\": 7\n!!float 8: 9\n&k \"z\": 10\n", "... style=\"\"", "a: 1\n\"1\": 2\n3: 4\n5: 6\n!foo b: 7\n!!float 8: 9\n&k z: 10\n"),
    ("!!str a: 1\n!!str 1: 2\n!!int 3: 4\n!!int \"5\": 6\n!foo \"b\": 7\n!!float 8: 9\n&k \"z\": 10\n", "... style=\"flow\"", "{a: 1, \"1\": 2, 3: 4, 5: 6, !foo b: 7, !!float 8: 9, &k z: 10}\n"),
    ("!!str a: 1\n!!str 1: 2\n!!int 3: 4\n!!int \"5\": 6\n!foo \"b\": 7\n!!float 8: 9\n&k \"z\": 10\n", "... style=\"double\"", "\"a\": \"1\"\n\"1\": \"2\"\n\"3\": \"4\"\n\"5\": \"6\"\n!foo \"b\": \"7\"\n!!float \"8\": \"9\"\n&k \"z\": \"10\"\n"),
    ("!!str a: 1\n!!str 1: 2\n!!int 3: 4\n!!int \"5\": 6\n!foo \"b\": 7\n!!float 8: 9\n&k \"z\": 10\n", "... style=\"single\"", "'a': '1'\n'1': '2'\n'3': '4'\n'5': '6'\n!foo 'b': '7'\n!!float '8': '9'\n&k 'z': '10'\n"),
    ("b: &k \"q\"\n*k : \"x\"\n", "... style=\"\"", "b: &k q\n*k : x\n"),
    ("\"a\": &x {\"k\": \"v\"}\n\"c\": *x\n", "... style=\"\"", "a: &x\n  k: v\nc: *x\n"),
    ("b: &k \"q\"\n*k : \"x\"\n", "... style=\"double\"", "\"b\": &k \"q\"\n*k : \"x\"\n"),
    ("\"a\": &x {\"k\": \"v\"}\n\"c\": *x\n", "... style=\"double\"", "\"a\": &x\n  \"k\": \"v\"\n\"c\": *x\n"),
    ("a: &a {\"q\": \"s\"}\nb: &b {z: 1}\nc: {<<: [*a, *b], \"k\": \"v\"}\nd: {<<: *a}\n", "... style=\"\"", "a: &a\n  q: s\nb: &b\n  z: 1\nc:\n  !!merge <<:\n    - *a\n    - *b\n  k: v\nd:\n  !!merge <<: *a\n"),
    ("a: &a {\"q\": \"s\"}\nb: &b {z: 1}\nc: {<<: [*a, *b], \"k\": \"v\"}\nd: {<<: *a}\n", "... style=\"flow\"", "{a: &a {q: s}, b: &b {z: 1}, c: {!!merge <<: [*a, *b], k: v}, d: {!!merge <<: *a}}\n"),
    ("a: &a {\"q\": \"s\"}\nb: &b {z: 1}\nc: {<<: [*a, *b], \"k\": \"v\"}\nd: {<<: *a}\n", "(.c | ...) style=\"\"", "a: &a {\"q\": \"s\"}\nb: &b {z: 1}\nc:\n  !!merge <<:\n    - *a\n    - *b\n  k: v\nd: {!!merge <<: *a}\n"),
    ("\"a\": &x {\"k\": \"v\"}\n\"c\": *x\n", "(.c | ...) style=\"\"", "\"a\": &x {\"k\": \"v\"}\n\"c\": *x\n"),
    ("\"kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk\": x\n", "... style=\"\"", "? kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk\n: x\n"),
    ("? \"a\\nb\"\n: x\n", "... style=\"\"", "? |-\n  a\n  b\n: x\n"),
    ("? \"a\\nb\"\n: x\n", "... style=\"double\"", "? \"a\\nb\"\n: \"x\"\n"),
    ("\"a\": 1\n\"a\": 2\n", "... style=\"double\"", "\"a\": 1\n\"a\": \"2\"\n"),
    ("\"1\": a\n1: \"b\"\n", "... style=\"double\"", "\"1\": a\n\"1\": \"b\"\n"),
    ("a: 1\n\"a\": 2\n", "... style=\"\"", "a: 1\na: 2\n"),
    ("\"a\": x # c\n# h\n\"b\": # d\n  \"c\": 1\n", "... style=\"\"", "a: x # c\n# h\nb: # d\n  c: 1\n"),
    ("\"a\": x\n---\n- \"b\": [{\"c\": \"d\"}]\n", "... style=\"\"", "a: x\n---\n- b:\n    - c: d\n"),
    ("\"a\": {}\n\"b\": []\n\"c\": |\n  l1\n  l2\n", "... style=\"\"", "a: {}\nb: []\nc: |\n  l1\n  l2\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", ".f | ... style=\"\"", "g: h\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style=\"\" | .f", "g: h\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "(...) style=\"\"", "a: x\nf:\n  g: h\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "(.f | ...) style=\"\"", "\"a\": \"x\"\n\"f\":\n  g: h\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "(.f, ...) style=\"\"", "a: x\nf:\n  g: h\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "with(.f; ... style=\"\")", "\"a\": \"x\"\n\"f\":\n  g: h\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", ".f |= (... style=\"\")", "\"a\": \"x\"\n\"f\":\n  g: h\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style |= \"\"", "a: x\nf:\n  g: h\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", ".f = {\"1\": \"3\"} | ... style=\"\"", "a: x\nf:\n  \"1\": \"3\"\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", ".z = {1: 2} | ... style=\"double\"", "\"a\": \"x\"\n\"f\":\n  \"g\": \"h\"\n\"z\":\n  \"1\": \"2\"\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style=\"double\" | .z = 1", "\"a\": \"x\"\n\"f\":\n  \"g\": \"h\"\nz: 1\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style=\"\" | .f = 1", "a: x\nf: 1\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style=\"double\" | del(.a)", "\"f\":\n  \"g\": \"h\"\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style=\"\" | ... comments=\"\"", "a: x\nf:\n  g: h\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style=\"double\" | ... style=\"\"", "a: x\nf:\n  g: h\n"),
    ("1: 5\n!!int 1: !foo x # c\n", "... style=\"\"", "1: 5\n1: !foo x # c\n"),
    ("1: 5\n!!int 1: !foo x # c\n", "... style=\"double\"", "1: 5\n\"1\": !foo \"x\" # c\n"),
    ("\"a\\Lb\": 7\n", "... style=\"double\"", "? \"a\\Lb\"\n: \"7\"\n"),
    ("a: &a {\"q\": {\"z\": \"s\"}}\nc: {<<: *a}\n", "(.a | ...) style=\"\"", "a: &a\n  q:\n    z: s\nc: {!!merge <<: *a}\n"),
    ("a: &a {1: 2}\nc: {<<: *a}\n", "(.a | ...) style=\"double\" | explode(.)", "a:\n  \"1\": \"2\"\nc: {\"1\": \"2\"}\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "(... | .) style=\"\"", "a: x\nf:\n  g: h\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "(.f | ... | .) style=\"\"", "\"a\": \"x\"\n\"f\":\n  g: h\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style=\"double\" | .z = 1 | .y = 2", "\"a\": \"x\"\n\"f\":\n  \"g\": \"h\"\nz: 1\ny: 2\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "\"\" as $s | ... style=$s | .f.g = 1", "a: x\nf:\n  g: 1\n"),
    ("\"a\": \"x\"\n\"f\": {\"g\": \"h\"}\n", "... style=\"\" | sort_keys(.) | select(.a) | .f", "g: h\n"),
];

#[test]
fn dots_style_restyles_values_and_keys_7069() -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, want) in ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        if (out.as_str(), code) != (*want, 0) {
            wrong.push(format!(
                "{filter} over {doc:?}: exit {code}\n got {out:?}\nwant {want:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// `(document, filter, what the error says)`: what this cannot write as yq does yet.
#[rustfmt::skip]
const REFUSED: &[(&str, &str, &str)] = &[
    ("a: x\n", r#"... style="tagged""#, "the style `tagged`"),
    ("a: x\n", r#"... style="bogus""#, "unknown style bogus"),
    ("a: x\n", "... style |= .", "not a literal"),
    ("? [1]\n: x\n", r#"... style="""#, "a list or a mapping as a key"),
    ("&k 1: x\nb: *k\n", r#"... style="double""#, "an anchor on a key"),
    ("\"a\\tb\": x\n", r#"... style="single""#, "the style `single`"),
    ("? \"a\\nb\"\n: x\n", r#"... style="literal""#, "a block scalar style"),
    ("a: &a {q: 1}\nd: {<<: *a}\n", r#"... style="double""#, "a `<<` merge key"),
    ("a: x\n", r#"((.a | key), ...) style="double""#, "only supported with the comment slots"),
    ("\"a\\Lb\": 7\n", r#"... style="flow""#, "a Unicode line break"),
    ("\"a\\Nb\": 7\n", r#"... style="""#, "a Unicode line break"),
    ("\"a\\Nb\": 7\n", r#"... style="single""#, "a Unicode line break"),
    ("f: {1: x}\n", r#"... style="double" | .f = {1: 2}"#, "a later stage"),
    ("f: {1: x}\n", r#"... style="double" | .f |= {1: 2}"#, "a later stage"),
    ("f: {g: x}\n", r#"... style="double" | .f = null | .f.g = 2"#, "a later stage"),
    ("a: 1\n", r#"... style="double" | del(.a) | .a = 2"#, "a later stage"),
    ("- a: 1\n", r#"... style="double" | del(.[0])"#, "a later stage"),
    ("a: 1\n", r#""double" as $s | ... style=$s | .a = [1]"#, "a later stage"),
];

/// Nothing is printed beside the error.
#[test]
fn dots_style_refuses_what_it_cannot_write_7069() -> Result<()> {
    for (doc, filter, needle) in REFUSED {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(err.contains(needle), "{filter} over {doc:?}: {err}");
    }
    Ok(())
}
