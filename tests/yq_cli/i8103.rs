//! #8103: a write that selects nodes by node metadata, nested in `|=` or `with`, ran on the owned
//! value, which answers `style`, `line`, `column` and the comment readers with their defaults:
//! `.x |= del(.[] | select(style == ""))` emptied `x`, where yq keeps the quoted scalars. It is now
//! the flat write yq makes of it (`del(.x | .[] | ...)`), resolved on the document's cursor. Every
//! expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];

/// (filter, stdin, yq's `-o=json -I=0` stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (".x |= del(.[] | select(style == \"\"))", "x: {a: \"q\", b: 1, c: 2}\n", "{\"x\":{\"a\":\"q\"}}\n"),
    ("with(.x; del(.[] | select(style == \"\")))", "x: {a: \"q\", b: 1, c: 2}\n", "{\"x\":{\"a\":\"q\"}}\n"),
    (".x |= del(.[] | select(line == 1))", "x: {a: 1, b: \"q\"}\n", "{\"x\":{}}\n"),
    (".x |= del(.[] | select(column > 6))", "x: {a: 1, b: \"q\"}\n", "{\"x\":{}}\n"),
    (".[] |= del(.[] | select(style == \"\"))", "x: {a: 1}\nz: {b: 2, c: \"s\"}\n", "{\"x\":{},\"z\":{\"c\":\"s\"}}\n"),
    (".[] |= del(.[] | select(style == \"\"))", "- {a: 1, b: \"q\"}\n- {a: 2, b: \"r\"}\n", "[{\"b\":\"q\"},{\"b\":\"r\"}]\n"),
    ("(.x, .y) |= del(.[] | select(style == \"\"))", "x: [1, \"s\"]\ny: [2, \"t\"]\n", "{\"x\":[\"s\"],\"y\":[\"t\"]}\n"),
    (".x |= .a |= del(.[] | select(style == \"\"))", "x: {a: {b: 1, c: \"s\"}}\n", "{\"x\":{\"a\":{\"c\":\"s\"}}}\n"),
    (".x |= (.a |= (.[] | select(style == \"\")) = 9)", "x: {a: {b: 1, c: \"s\"}}\n", "{\"x\":{\"a\":{\"b\":9,\"c\":\"s\"}}}\n"),
    (".x |= del(.[] | select(style == \"\"))", "a: &a {p: 1, q: \"s\"}\nx: *a\n", "{\"a\":{\"q\":\"s\"},\"x\":{\"q\":\"s\"}}\n"),
    (".x |= del(.a, (.[] | select(style == \"double\")))", "x: {a: 1, b: \"q\"}\n", "{\"x\":{}}\n"),
    (". |= del(.[][] | select(style == \"\"))", "x: {a: 1, b: \"q\"}\n", "{\"x\":{\"b\":\"q\"}}\n"),
    (".x |= (.[] | select(style == \"\")) = 9", "x: {a: 1, b: \"q\"}\n", "{\"x\":{\"a\":9,\"b\":\"q\"}}\n"),
    (".x |= ((.[] | select(style == \"\")) = [1, 2])", "x: {a: 1, b: \"q\"}\n", "{\"x\":{\"a\":[1,2],\"b\":\"q\"}}\n"),
    (".x |= ((.[] | select(style == \"\")) = [])", "x: {a: 1, b: \"q\"}\n", "{\"x\":{\"a\":[],\"b\":\"q\"}}\n"),
    (".x |= ((.[] | select(style == \"double\")) |= \"z\")", "x: {a: 1, b: \"q\"}\n", "{\"x\":{\"a\":1,\"b\":\"z\"}}\n"),
    (".x |= ((.[] | select(style == \"\")) += 1)", "x: {a: 1, b: \"q\"}\n", "{\"x\":{\"a\":2,\"b\":\"q\"}}\n"),
    (".[] |= del(.[] | select(style == \"\"))", "x: {a: 1, b: \"q\"}\nz: null\n", "{\"x\":{\"b\":\"q\"},\"z\":[]}\n"),
    (".x |= del(.[] | select(style == \"\"))", "y: 1\n", "{\"y\":1,\"x\":[]}\n"),
    (".x |= del(.[] | select(style == \"\"))", "x: null\n", "{\"x\":[]}\n"),
    (".x.z |= del(.[] | select(style == \"\"))", "y: 1\n", "{\"y\":1,\"x\":{\"z\":[]}}\n"),
    (".[] |= del(.[] | select(style == \"\"))", "{}\n", "{}\n"),
    (".x |= del(.[] | select(style == \"\"))", "x: 5\n", "{\"x\":5}\n"),
    (".x |= del(.[] | select(tag == \"!!str\") | .)", "x: {a: true, b: true}\n", "{\"x\":{\"a\":true,\"b\":true}}\n"),
    (".x |= upcase", "x: a\n", "{\"x\":\"A\"}\n"),
    (".x[1:] |= del(.[] | select(. == 9))", "x: [1, 2, 3]\n", "{\"x\":[1,2,3]}\n"),
    (".x |= ((.[] | select(. == 1)) = .a)", "x: {a: 1, b: 2}\n", "{\"x\":{\"a\":1,\"b\":2}}\n"),
    (".x |= ((.q | select(line == 0)) = 1)", "x: {a: 1}\n", "{\"x\":{\"a\":1,\"q\":1}}\n"),
    (".[] |= del(.[0] | select(style != \"x\"))", "- \"a\"\n- {a: \"q\", b: 1}\n- ~\n- [1, \"2\"]\n", "[\"a\",{\"a\":\"q\",\"b\":1},[],[\"2\"]]\n"),
    (".y |= ((.c.d | select(alias == \"b\")) |= null)", "b: &b {k: 1}\ny: {a: 2}\n", "{\"b\":{\"k\":1},\"y\":{\"a\":2,\"c\":{\"d\":null}}}\n"),
    (".[][] |= del(.[]? | select(head_comment != \"\"))", "- [1, \"2\"]\n- ~\n", "[[1,\"2\"],[]]\n"),
    (".[] |= del(.[] | select(style == \"\"))", "x: {a: 1, b: \"q\"}\nz: null\nw: ~\n", "{\"x\":{\"b\":\"q\"},\"z\":[],\"w\":[]}\n"),
    ("(.x, .nope) |= del(.[] | select(style == \"\"))", "x: {a: 1}\ny: {a: 2}\n", "{\"x\":{},\"y\":{\"a\":2},\"nope\":[]}\n"),
    (".y |= ((.[] | select(style == \"\")) = 9)", "b: &b {k: 1}\ny: {m: *b, n: 2, o: \"s\"}\n", "{\"b\":{\"k\":1},\"y\":{\"m\":9,\"n\":9,\"o\":\"s\"}}\n"),
    ("(.x, .x) |= del(.[] | select(style == \"\"))", "x: {a: \"q\", b: 1}\n", "{\"x\":{\"a\":\"q\"}}\n"),
    ("(.x, .y) |= del(.[] | select(style == \"double\"))", "x: [\"q\", 1]\ny: [\"r\", 2]\n", "{\"x\":[1],\"y\":[2]}\n"),
];

/// The same, in YAML output.
#[rustfmt::skip]
const YAML_ROWS: &[(&str, &str, &str)] = &[
    (".x |= del(.[] | select(style == \"\"))", "x:\n  a: 1\n  b: \"q\" # c\ny: 2\n", "x:\n  b: \"q\" # c\ny: 2\n"),
    (".x |= del(.[] | select(line_comment == \"one\"))", "x:\n  a: 1 # one\n  b: 2\ny: 2\n", "x:\n  b: 2\ny: 2\n"),
    (".[] |= del(.[] | select(style == \"double\"))", "x: {}\nz: null\n", "x: {}\nz: []\n"),
];

fn check(flags: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for (filter, stdin, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, stdin, flags)?;
        assert_eq!(
            (code, out.as_str()),
            (0, *want),
            "{filter} over {stdin:?}: {err}"
        );
    }
    Ok(())
}

#[test]
fn a_metadata_write_inside_an_update_writes_what_yq_writes_8103() -> Result<()> {
    check(JSON, ROWS)?;
    check(&[], YAML_ROWS)
}

/// Rows the flat write is not used for, which run as written and still differ from yq (#8103).
#[rustfmt::skip]
const AS_WRITTEN: &[(&str, &str, &str)] = &[
    // A selected member of a merged mapping has no prefix on its `path`: the flat write added
    // `a: 9` at the document root. Since #5521, JSON omits the inline merge key, matching yq.
    (".y |= ((.a | select(style == \"\")) = 9)", "y:\n  <<: {a: 1}\n  b: \"t\"\n", "{\"y\":{\"b\":\"t\"}}\n"),
    // An update other than `del` on a document with an alias: yq answers `"n":"2z"`.
    (".y |= ((.[] | select(line > 0)) += \"z\")", "b: &b {k: 1}\ny: {m: *b, n: 2}\n", "{\"b\":{\"k\":1},\"y\":{\"m\":{\"k\":1},\"n\":2}}\n"),
    // One updated node inside another: the second run of `W` sees what the first left. yq
    // answers `{"l":[["s"]]}`.
    ("(.l, .l[]) |= del(.[] | select(style == \"\"))", "l:\n  - a: \"1\"\n    b: 2\n  - ~\n  - [\"s\", 1]\n", "{\"l\":[]}\n"),
    // A list visited twice has lost what the first visit deleted. yq answers `[1]` for these.
    ("(.x, .x) |= del(.[] | select(style == \"double\"))", "x: [\"q\", 1]\n", "{\"x\":[\"q\",1]}\n"),
    (".[] |= del(.[] | select(style == \"double\"))", "b: &b [\"q\", 1]\ny: *b\n", "{\"b\":[\"q\",1],\"y\":[\"q\",1]}\n"),
    ("(.a, .b) |= del(.p[] | select(style == \"double\"))", "a: {p: &s [\"q\", 1]}\nb: {p: *s}\n", "{\"a\":{\"p\":[\"q\",1]},\"b\":{\"p\":[\"q\",1]}}\n"),
];

#[test]
fn a_nested_write_the_cursor_would_run_differently_stays_as_written_8103() -> Result<()> {
    check(JSON, AS_WRITTEN)
}

/// (filter, stdin, yq's stdout): a plain timestamp is `!!timestamp` to yq, and the owned value
/// answered `!!str` for it, so a `tag` selection deleted or overwrote it.
#[rustfmt::skip]
const TIMESTAMPS: &[(&str, &str, &str)] = &[
    ("del(.x[] | select(tag == \"!!str\"))", "x: {a: 2001-12-14, b: s, c: 1}\n", "{\"x\":{\"a\":\"2001-12-14\",\"c\":1}}\n"),
    ("del(.x[] | select(tag != \"!!timestamp\"))", "x: {a: 2001-12-14, b: s, c: 1}\n", "{\"x\":{\"a\":\"2001-12-14\"}}\n"),
    ("del(.x[] | select(tag == \"!!timestamp\"))", "x: {a: 2001-12-14, b: s, c: \"2001-12-14\"}\n", "{\"x\":{\"b\":\"s\",\"c\":\"2001-12-14\"}}\n"),
    ("(.x[] | select(tag == \"!!str\")) = \"Z\"", "x: {a: 2001-12-14, b: s, c: 1}\n", "{\"x\":{\"a\":\"2001-12-14\",\"b\":\"Z\",\"c\":1}}\n"),
    (".x |= del(.[] | select(tag == \"!!str\"))", "x: {a: 2001-12-14, b: s}\n", "{\"x\":{\"a\":\"2001-12-14\"}}\n"),
    ("with(.x; del(.[] | select(type == \"!!str\")))", "x: [2001-12-14, s, 2001-12-14t21:59:43Z]\n", "{\"x\":[\"2001-12-14\",\"2001-12-14t21:59:43Z\"]}\n"),
    ("del(.. | select(tag == \"!!str\"))", "x:\n  a: 2001-12-14\n  b: s\ny: [t, 2002-01-01]\n", "{\"x\":{\"a\":\"2001-12-14\"},\"y\":[\"2002-01-01\"]}\n"),
    ("del(.x[] | select(tag == \"!!str\" or tag == \"!!int\"))", "x: [2001-12-14, s, 1, true]\n", "{\"x\":[\"2001-12-14\",true]}\n"),
    ("[del(.x[] | select(tag == \"!!str\"))]", "x: [2001-12-14, s]\n", "[{\"x\":[\"2001-12-14\"]}]\n"),
    (".x[] |= del(.[] | select(tag == \"!!str\"))", "x: {p: [2001-12-14, s], q: null}\n", "{\"x\":{\"p\":[\"2001-12-14\"],\"q\":[]}}\n"),
    ("(.zz[] | select(tag == \"!!str\")) = 1", "x: [2001-12-14]\n", "{\"x\":[\"2001-12-14\"],\"zz\":[]}\n"),
    ("(.x, (.x[] | select(tag == \"!!timestamp\"))) |= null", "x: {a: 2001-12-14, b: s}\ny: 1\n", "{\"x\":null,\"y\":1}\n"),
];

#[test]
fn a_tag_selection_keeps_the_timestamps_yq_keeps_8103() -> Result<()> {
    check(JSON, TIMESTAMPS)
}

/// A path through a `null`, which yq turns into `[]`, a document with an alias and an update of a
/// node and its contents still run as written. yq answers `"p":["2001-12-14"]`,
/// `"a":"2001-12-14"` and `"a":"2001-12-14"`.
#[rustfmt::skip]
const TIMESTAMPS_AS_WRITTEN: &[(&str, &str, &str)] = &[
    ("del(.x[] | .[] | select(tag == \"!!str\"))", "x: {p: [2001-12-14, s], q: null}\n", "{\"x\":{\"p\":[],\"q\":[]}}\n"),
    ("del(.x[] | select(tag == \"!!str\"))", "x: {a: 2001-12-14, b: s}\ny: &y 1\nz: *y\n", "{\"x\":{},\"y\":1,\"z\":1}\n"),
    ("(.. | select(tag != \"!!timestamp\")) |= {\"v\": .}", "x: {a: 2001-12-14, b: s}\ny: 1\n", "{\"v\":{\"x\":{\"v\":{\"a\":{\"v\":\"2001-12-14\"},\"b\":{\"v\":\"s\"}}},\"y\":{\"v\":1}}}\n"),
];

#[test]
fn a_tag_selection_the_paths_cannot_write_stays_as_written_8103() -> Result<()> {
    check(JSON, TIMESTAMPS_AS_WRITTEN)
}
