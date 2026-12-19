//! #8103: a write that selects nodes by node metadata, nested in `|=` or `with`, ran on the owned
//! value, which answers `style`, `line`, `column` and the comment readers with their defaults:
//! `.x |= del(.[] | select(style == ""))` emptied `x`, where yq keeps the quoted scalars. It is now
//! the flat write yq makes of it (`del(.x | .[] | ...)`), resolved on the document's cursor. Every
//! expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];

/// (filter, stdin, yq's `-o=json -I=0` stdout).
const ROWS: &[(&str, &str, &str)] = &[
    (
        ".x |= del(.[] | select(style == \"\"))",
        "x: {a: \"q\", b: 1, c: 2}\n",
        "{\"x\":{\"a\":\"q\"}}\n",
    ),
    (
        "with(.x; del(.[] | select(style == \"\")))",
        "x: {a: \"q\", b: 1, c: 2}\n",
        "{\"x\":{\"a\":\"q\"}}\n",
    ),
    (
        ".x |= del(.[] | select(line == 1))",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{}}\n",
    ),
    (
        ".x |= del(.[] | select(column > 6))",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{}}\n",
    ),
    (
        ".[] |= del(.[] | select(style == \"\"))",
        "x: {a: 1}\nz: {b: 2, c: \"s\"}\n",
        "{\"x\":{},\"z\":{\"c\":\"s\"}}\n",
    ),
    (
        ".[] |= del(.[] | select(style == \"\"))",
        "- {a: 1, b: \"q\"}\n- {a: 2, b: \"r\"}\n",
        "[{\"b\":\"q\"},{\"b\":\"r\"}]\n",
    ),
    (
        "(.x, .y) |= del(.[] | select(style == \"\"))",
        "x: [1, \"s\"]\ny: [2, \"t\"]\n",
        "{\"x\":[\"s\"],\"y\":[\"t\"]}\n",
    ),
    (
        ".x |= .a |= del(.[] | select(style == \"\"))",
        "x: {a: {b: 1, c: \"s\"}}\n",
        "{\"x\":{\"a\":{\"c\":\"s\"}}}\n",
    ),
    (
        ".x |= (.a |= (.[] | select(style == \"\")) = 9)",
        "x: {a: {b: 1, c: \"s\"}}\n",
        "{\"x\":{\"a\":{\"b\":9,\"c\":\"s\"}}}\n",
    ),
    (
        ".x |= del(.[] | select(style == \"\"))",
        "a: &a {p: 1, q: \"s\"}\nx: *a\n",
        "{\"a\":{\"q\":\"s\"},\"x\":{\"q\":\"s\"}}\n",
    ),
    (
        ".x |= del(.a, (.[] | select(style == \"double\")))",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{}}\n",
    ),
    (
        ". |= del(.[][] | select(style == \"\"))",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{\"b\":\"q\"}}\n",
    ),
    (
        ".x |= (.[] | select(style == \"\")) = 9",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{\"a\":9,\"b\":\"q\"}}\n",
    ),
    (
        ".x |= ((.[] | select(style == \"\")) = [1, 2])",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{\"a\":[1,2],\"b\":\"q\"}}\n",
    ),
    (
        ".x |= ((.[] | select(style == \"\")) = [])",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{\"a\":[],\"b\":\"q\"}}\n",
    ),
    (
        ".x |= ((.[] | select(style == \"double\")) |= \"z\")",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{\"a\":1,\"b\":\"z\"}}\n",
    ),
    (
        ".x |= ((.[] | select(style == \"\")) += 1)",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{\"a\":2,\"b\":\"q\"}}\n",
    ),
    (
        ".[] |= del(.[] | select(style == \"\"))",
        "x: {a: 1, b: \"q\"}\nz: null\n",
        "{\"x\":{\"b\":\"q\"},\"z\":[]}\n",
    ),
    (
        ".x |= del(.[] | select(style == \"\"))",
        "y: 1\n",
        "{\"y\":1,\"x\":[]}\n",
    ),
    (
        ".x |= del(.[] | select(style == \"\"))",
        "x: null\n",
        "{\"x\":[]}\n",
    ),
    (
        ".x.z |= del(.[] | select(style == \"\"))",
        "y: 1\n",
        "{\"y\":1,\"x\":{\"z\":[]}}\n",
    ),
    (".[] |= del(.[] | select(style == \"\"))", "{}\n", "{}\n"),
    (
        ".x |= del(.[] | select(style == \"\"))",
        "x: 5\n",
        "{\"x\":5}\n",
    ),
    (
        ".x |= del(.[] | select(tag == \"!!str\") | .)",
        "x: {a: true, b: true}\n",
        "{\"x\":{\"a\":true,\"b\":true}}\n",
    ),
    (".x |= upcase", "x: a\n", "{\"x\":\"A\"}\n"),
    (
        ".x[1:] |= del(.[] | select(. == 9))",
        "x: [1, 2, 3]\n",
        "{\"x\":[1,2,3]}\n",
    ),
    (
        ".x |= ((.[] | select(. == 1)) = .a)",
        "x: {a: 1, b: 2}\n",
        "{\"x\":{\"a\":1,\"b\":2}}\n",
    ),
    (
        ".x |= ((.q | select(line == 0)) = 1)",
        "x: {a: 1}\n",
        "{\"x\":{\"a\":1,\"q\":1}}\n",
    ),
    (
        ".[] |= del(.[0] | select(style != \"x\"))",
        "- \"a\"\n- {a: \"q\", b: 1}\n- ~\n- [1, \"2\"]\n",
        "[\"a\",{\"a\":\"q\",\"b\":1},[],[\"2\"]]\n",
    ),
    (
        ".y |= ((.c.d | select(alias == \"b\")) |= null)",
        "b: &b {k: 1}\ny: {a: 2}\n",
        "{\"b\":{\"k\":1},\"y\":{\"a\":2,\"c\":{\"d\":null}}}\n",
    ),
    (
        ".[][] |= del(.[]? | select(head_comment != \"\"))",
        "- [1, \"2\"]\n- ~\n",
        "[[1,\"2\"],[]]\n",
    ),
    (
        ".[] |= del(.[] | select(style == \"\"))",
        "x: {a: 1, b: \"q\"}\nz: null\nw: ~\n",
        "{\"x\":{\"b\":\"q\"},\"z\":[],\"w\":[]}\n",
    ),
    (
        "(.x, .nope) |= del(.[] | select(style == \"\"))",
        "x: {a: 1}\ny: {a: 2}\n",
        "{\"x\":{},\"y\":{\"a\":2},\"nope\":[]}\n",
    ),
    (
        ".y |= ((.[] | select(style == \"\")) = 9)",
        "b: &b {k: 1}\ny: {m: *b, n: 2, o: \"s\"}\n",
        "{\"b\":{\"k\":1},\"y\":{\"m\":9,\"n\":9,\"o\":\"s\"}}\n",
    ),
    (
        "(.x, .x) |= del(.[] | select(style == \"\"))",
        "x: {a: \"q\", b: 1}\n",
        "{\"x\":{\"a\":\"q\"}}\n",
    ),
];

/// The same, in YAML output.
const YAML_ROWS: &[(&str, &str, &str)] = &[
    (
        ".x |= del(.[] | select(style == \"\"))",
        "x:\n  a: 1\n  b: \"q\" # c\ny: 2\n",
        "x:\n  b: \"q\" # c\ny: 2\n",
    ),
    (
        ".x |= del(.[] | select(line_comment == \"one\"))",
        "x:\n  a: 1 # one\n  b: 2\ny: 2\n",
        "x:\n  b: 2\ny: 2\n",
    ),
    (
        ".[] |= del(.[] | select(style == \"double\"))",
        "x: {}\nz: null\n",
        "x: {}\nz: []\n",
    ),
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
const AS_WRITTEN: &[(&str, &str, &str)] = &[
    // A selected member of a merged mapping has no prefix on its `path`: the flat write added
    // `a: 9` at the document root. yq writes through the merge.
    (
        ".y |= ((.a | select(style == \"\")) = 9)",
        "y:\n  <<: {a: 1}\n  b: \"t\"\n",
        "{\"y\":{\"a\":9,\"b\":\"t\"}}\n",
    ),
    // An update other than `del` on a document with an alias: yq answers `"n":"2z"`.
    (
        ".y |= ((.[] | select(line > 0)) += \"z\")",
        "b: &b {k: 1}\ny: {m: *b, n: 2}\n",
        "{\"b\":{\"k\":1},\"y\":{\"m\":{\"k\":1},\"n\":2}}\n",
    ),
    // One updated node inside another: the second run of `W` sees what the first left. yq
    // answers `{"l":[["s"]]}`.
    (
        "(.l, .l[]) |= del(.[] | select(style == \"\"))",
        "l:\n  - a: \"1\"\n    b: 2\n  - ~\n  - [\"s\", 1]\n",
        "{\"l\":[]}\n",
    ),
];

#[test]
fn a_nested_write_the_cursor_would_run_differently_stays_as_written_8103() -> Result<()> {
    check(JSON, AS_WRITTEN)
}
