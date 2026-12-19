//! #8103: a write that selects nodes by node metadata, nested in `|=` or `with`, ran on the owned
//! value, which answers `style`, `line`, `column` and the comment readers with their defaults:
//! `.x |= del(.[] | select(style == ""))` emptied `x`, where yq keeps the quoted scalar. It is now
//! the flat write yq makes of it (`del(.x | .[] | ...)`), resolved on the document's cursor. Every
//! expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
const YAML: &[&str] = &[];

/// (flags, filter, stdin, yq's stdout).
const ROWS: &[(&[&str], &str, &str, &str)] = &[
    (
        JSON,
        ".x |= del(.[] | select(style == \"\"))",
        "x: {a: \"q\", b: 1, c: 2}\n",
        "{\"x\":{\"a\":\"q\"}}\n",
    ),
    (
        JSON,
        "with(.x; del(.[] | select(style == \"\")))",
        "x: {a: \"q\", b: 1, c: 2}\n",
        "{\"x\":{\"a\":\"q\"}}\n",
    ),
    (
        JSON,
        ".x |= del(.[] | select(line == 1))",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{}}\n",
    ),
    (
        JSON,
        ".x |= del(.[] | select(column > 6))",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{}}\n",
    ),
    (
        YAML,
        ".x |= del(.[] | select(style == \"\"))",
        "x:\n  a: 1\n  b: \"q\" # c\ny: 2\n",
        "x:\n  b: \"q\" # c\ny: 2\n",
    ),
    (
        YAML,
        ".x |= del(.[] | select(line_comment == \"one\"))",
        "x:\n  a: 1 # one\n  b: 2\ny: 2\n",
        "x:\n  b: 2\ny: 2\n",
    ),
    (
        JSON,
        ".[] |= del(.[] | select(style == \"\"))",
        "x: {a: 1}\nz: {b: 2, c: \"s\"}\n",
        "{\"x\":{},\"z\":{\"c\":\"s\"}}\n",
    ),
    (
        JSON,
        ".[] |= del(.[] | select(style == \"\"))",
        "- {a: 1, b: \"q\"}\n- {a: 2, b: \"r\"}\n",
        "[{\"b\":\"q\"},{\"b\":\"r\"}]\n",
    ),
    (
        JSON,
        "(.x, .y) |= del(.[] | select(style == \"\"))",
        "x: [1, \"s\"]\ny: [2, \"t\"]\n",
        "{\"x\":[\"s\"],\"y\":[\"t\"]}\n",
    ),
    (
        JSON,
        ".x |= .a |= del(.[] | select(style == \"\"))",
        "x: {a: {b: 1, c: \"s\"}}\n",
        "{\"x\":{\"a\":{\"c\":\"s\"}}}\n",
    ),
    (
        JSON,
        ".x |= (.a |= (.[] | select(style == \"\")) = 9)",
        "x: {a: {b: 1, c: \"s\"}}\n",
        "{\"x\":{\"a\":{\"b\":9,\"c\":\"s\"}}}\n",
    ),
    (
        JSON,
        ".x |= del(.[] | select(style == \"\"))",
        "a: &a {p: 1, q: \"s\"}\nx: *a\n",
        "{\"a\":{\"q\":\"s\"},\"x\":{\"q\":\"s\"}}\n",
    ),
    (
        JSON,
        ".x |= del(.a, (.[] | select(style == \"double\")))",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{}}\n",
    ),
    (
        JSON,
        ". |= del(.[][] | select(style == \"\"))",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{\"b\":\"q\"}}\n",
    ),
    (
        JSON,
        ".x |= (.[] | select(style == \"\")) = 9",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{\"a\":9,\"b\":\"q\"}}\n",
    ),
    (
        JSON,
        ".x |= ((.[] | select(style == \"\")) = [1, 2])",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{\"a\":[1,2],\"b\":\"q\"}}\n",
    ),
    (
        JSON,
        ".x |= ((.[] | select(style == \"\")) = [])",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{\"a\":[],\"b\":\"q\"}}\n",
    ),
    (
        JSON,
        ".x |= ((.[] | select(style == \"double\")) |= \"z\")",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{\"a\":1,\"b\":\"z\"}}\n",
    ),
    (
        JSON,
        ".x |= ((.[] | select(style == \"\")) += 1)",
        "x: {a: 1, b: \"q\"}\n",
        "{\"x\":{\"a\":2,\"b\":\"q\"}}\n",
    ),
    (
        JSON,
        ".[] |= del(.[] | select(style == \"\"))",
        "x: {a: 1, b: \"q\"}\nz: null\n",
        "{\"x\":{\"b\":\"q\"},\"z\":[]}\n",
    ),
    (
        YAML,
        ".[] |= del(.[] | select(style == \"double\"))",
        "x: {}\nz: null\n",
        "x: {}\nz: []\n",
    ),
    (
        JSON,
        ".x |= del(.[] | select(style == \"\"))",
        "y: 1\n",
        "{\"y\":1,\"x\":[]}\n",
    ),
    (
        JSON,
        ".x |= del(.[] | select(style == \"\"))",
        "x: null\n",
        "{\"x\":[]}\n",
    ),
    (
        JSON,
        ".x.z |= del(.[] | select(style == \"\"))",
        "y: 1\n",
        "{\"y\":1,\"x\":{\"z\":[]}}\n",
    ),
    (
        JSON,
        ".[] |= del(.[] | select(style == \"\"))",
        "{}\n",
        "{}\n",
    ),
    (
        JSON,
        ".x |= del(.[] | select(style == \"\"))",
        "x: 5\n",
        "{\"x\":5}\n",
    ),
    (
        JSON,
        ".x |= del(.[] | select(tag == \"!!str\") | .)",
        "x: {a: true, b: true}\n",
        "{\"x\":{\"a\":true,\"b\":true}}\n",
    ),
    (JSON, ".x |= upcase", "x: a\n", "{\"x\":\"A\"}\n"),
    (
        JSON,
        ".x[1:] |= del(.[] | select(. == 9))",
        "x: [1, 2, 3]\n",
        "{\"x\":[1,2,3]}\n",
    ),
    (
        JSON,
        ".x |= ((.[] | select(. == 1)) = .a)",
        "x: {a: 1, b: 2}\n",
        "{\"x\":{\"a\":1,\"b\":2}}\n",
    ),
];

#[test]
fn a_metadata_write_inside_an_update_writes_what_yq_writes_8103() -> Result<()> {
    for (flags, filter, stdin, want) in ROWS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, stdin, flags)?;
        assert_eq!(
            (code, out.as_str()),
            (0, *want),
            "{filter} over {stdin:?}: {err}"
        );
    }
    Ok(())
}
