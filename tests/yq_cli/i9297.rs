//! #9297: a `del` that selects by node metadata after another write ran on the owned value, which
//! answers `style`, `line` and the comment readers with their defaults: `.z = 1 | del(.x[] |
//! select(style == ""))` emptied `x`, where yq keeps the quoted scalars. A write to other keys
//! leaves the nodes the `del` can reach as they were parsed, so it is now resolved on the
//! document. Every expected output was captured from yq v4.53.3 unless it says otherwise.

use anyhow::Result;
use tempfile::tempdir;

use crate::{run_yq_file, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];

/// (filter, stdin, stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (".z = 1 | del(.x[] | select(style == \"\"))", "x: {a: \"q\", b: 1, c: 2}\n", "{\"x\":{\"a\":\"q\"},\"z\":1}\n"),
    (".z += 1 | del(.x[] | select(style == \"\"))", "x: {a: \"q\", b: 1}\nz: 1\n", "{\"x\":{\"a\":\"q\"},\"z\":2}\n"),
    ("del(.z) | .n = \"s\" | del(.x[] | select(style == \"\"))", "x: {a: \"q\", b: 1}\nz: 1\n", "{\"x\":{\"a\":\"q\"},\"n\":\"s\"}\n"),
    (".version = 2 | del(.x[] | select(line_comment == \"rm\"))", "x:\n  a: 1\n  b: 2 # rm\n", "{\"x\":{\"a\":1},\"version\":2}\n"),
    (".z = 1 | del(.x[] | select(line == 2))", "x:\n  a: 1\n  b: 2\n", "{\"x\":{\"b\":2},\"z\":1}\n"),
    (".z = 1 | del((.x[], .l[]) | select(style == \"\"))", "x: [\"q\", 1]\nl: [2, \"s\"]\n", "{\"x\":[\"q\"],\"l\":[\"s\"],\"z\":1}\n"),
    (".z = 1 | del(.x | .. | select(style == \"\"))", "x: [\"q\", 1]\n", "{\"x\":[\"q\"],\"z\":1}\n"),
    (".z.k = 2 | del(.x[] | select(style == \"\")) | .z", "x: {a: \"q\", b: 1, c: 2}\n", "{\"k\":2}\n"),
    (".z = 1 | del(.x[] | select(tag == \"!!str\"))", "x: {a: 2001-12-14, b: s}\n", "{\"x\":{\"a\":\"2001-12-14\"},\"z\":1}\n"),
    ("(.z | parent | .x) += {\"c\": 4} | del(.x[] | select(style == \"\"))", "x: {a: 1, b: 2}\nz: 1\n", "{\"x\":{},\"z\":1}\n"),
    (".[] as $x | del(.[] | select(style == \"\"))", "x: {a: \"q\", b: 1, c: 2}\n", "{\"x\":{\"a\":\"q\",\"b\":1,\"c\":2}}\n"),
    ("\"double\" as $s | del(.x[] | select(style == $s))", "x: {a: \"q\", b: 1, c: 2}\n", "{\"x\":{\"b\":1,\"c\":2}}\n"),
    (".a style = \"double\" | .[] as $x | del(.[] | select(style == \"\"))", "a: x\nb: 1\n", "{\"a\":\"x\"}\n{\"a\":\"x\"}\n"),
    (".c |= map(select(style == \"double\"))", "c: [\"q\", 1, plain]\n", "{\"c\":[\"q\"]}\n"),
    (".c |= map(select(style == \"double\"))", "c: [\"q\"]\n", "{\"c\":[\"q\"]}\n"),
    (". |= map(select(style == \"double\"))", "[\"q\", 1]\n", "[\"q\"]\n"),
    (".x |= map(select(style == \"\"))", "x: {a: \"q\", b: 1, c: 2}\n", "{\"x\":[1,2]}\n"),
    (".x |= map(select(style == \"single\"))", "x: {a: \"q\", b: 1, c: 2}\n", "{\"x\":[]}\n"),
    (".c |= map(select(style == \"double\"))", "c: {}\n", "{\"c\":{}}\n"),
    (".[] |= filter(style == \"double\")", "a: [\"q\", 1]\nb: null\nc: 5\n", "{\"a\":[\"q\"],\"b\":[],\"c\":[]}\n"),
    (".c |= [.[] | select(style == \"double\")]", "c: [\"q\", 1, plain]\n", "{\"c\":[\"q\"]}\n"),
    ("with(.c; . |= map(select(style == \"double\")))", "c: [\"q\", 1, plain]\n", "{\"c\":[\"q\"]}\n"),
    (".c |= map(select(style == \"double\") | upcase)", "c: [\"q\", 1, plain]\n", "{\"c\":[\"Q\"]}\n"),
    (".c[0] style = \"double\" | .c |= map(select(style == \"double\"))", "c: [x, 1]\n", "{\"c\":[\"x\"]}\n"),
    (".[] |= map(select(style == \"double\"))", "a: [\"q\", 1]\nb: null\nc: 5\n", "{\"a\":[\"q\"],\"b\":[],\"c\":5}\n"),
    (".y |= map(select(style == \"double\"))", "c: [\"q\", 1, plain]\n", "{\"c\":[\"q\",1,\"plain\"],\"y\":[]}\n"),
    (".c |= map(select(tag == \"!!timestamp\"))", "c: [2001-12-14, \"2001-12-14\", 1]\n", "{\"c\":[\"2001-12-14\"]}\n"),
    (".c |= map(select(tag == \"!!str\"))", "c: [1, \"a\"]\n", "{\"c\":[\"a\"]}\n"),
    (".x |= map(select(style == \"double\"))", "a: &a [\"q\", 1]\nx: *a\n", "{\"a\":[\"q\",1],\"x\":[\"q\"]}\n"),
    ("(.c, .c) |= map(select(style == \"double\"))", "c: [\"q\", 1]\n", "{\"c\":[\"q\"]}\n"),
    (".a style = \"double\" | del(.[] | select(style == \"\"))", "a: x\nb: 1\n", "{\"a\":\"x\"}\n"),
    (".q = (\"\\\"z\\\"\" | from_yaml) | del(.[] | select(style == \"double\"))", "a: x\nb: 1\n", "{\"a\":\"x\",\"b\":1}\n"),
    (".x.z = 9 | del(.x[] | select(style == \"\"))", "x: {a: \"q\", b: 1, c: 2}\n", "{\"x\":{\"a\":\"q\"}}\n"),
    ("(.y[] | select(style == \"double\")) = \"Z\"", "x: {a: \"q\", b: 1, c: 2}\n", "{\"x\":{\"a\":\"q\",\"b\":1,\"c\":2},\"y\":[]}\n"),
    ("[(.[] | select(style == \"\")) = \"Z\"]", "a: \"x\"\nb: 'y'\n", "[{\"a\":\"x\",\"b\":\"y\"}]\n"),
    ("(select(style == \"double\") | .y[]) = \"Z\"", "x: {a: \"q\", b: 1, c: 2}\n", "{\"x\":{\"a\":\"q\",\"b\":1,\"c\":2}}\n"),
];

/// A copy made before the `del` keeps its quoting and tags.
#[rustfmt::skip]
const YAML_ROWS: &[(&str, &str, &str)] = &[
    (".n = .x | del(.x[] | select(style == \"double\"))", "x: {a: !c 1, b: \"q\", c: 2}\n", "x: {a: !c 1, c: 2}\nn: {a: !c 1, b: \"q\", c: 2}\n"),
    (".n = .x | del(.x[] | select(document_index == 1))", "x: {a: !c 1, b: \"q\", c: 2}\n", "x: {a: !c 1, b: \"q\", c: 2}\nn: {a: !c 1, b: \"q\", c: 2}\n"),
    (".n = .x | del(.x.a, (.x[] | select(style == \"single\")))", "x: {a: !c 1, b: \"q\", c: 2}\n", "x: {b: \"q\", c: 2}\nn: {a: !c 1, b: \"q\", c: 2}\n"),
    (".n = .x | del(.x.a, .x.b)", "x: {a: !c 1, b: \"q\", c: 2}\n", "x: {c: 2}\nn: {a: !c 1, b: \"q\", c: 2}\n"),
    (".n = .x | del((.x.a, .x.b))", "x: {a: !c 1, b: \"q\", c: 2}\n", "x: {c: 2}\nn: {a: !c 1, b: \"q\", c: 2}\n"),
    (".[] as $x | del(.[] | select(style == \"\"))", "a: \"q\"\nb: 1\n", "a: \"q\"\na: \"q\"\n"),
    (".c |= map(select(style == \"double\"))", "c: [\"q\", 1, plain]\n", "c: [\"q\"]\n"),
    (".a style = \"double\" | del(.[] | select(style == \"\"))", "a: x\nb: 1\n", "a: \"x\"\n"),
    (".q = (\"\\\"z\\\"\" | from_yaml) | del(.[] | select(style == \"\"))", "a: x\nb: 1\n", "q: \"z\"\n"),
    (".a = (\"\\\"z\\\"\" | from_yaml)", "a: 'x'\n", "a: 'z'\n"),
    (".x.z = 9 | del(.x[] | select(style == \"\"))", "x: {a: \"q\", b: 1, c: 2}\n", "x: {a: \"q\"}\n"),
];

fn check(flags: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for (filter, input, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
        assert_eq!(
            (out.as_str(), code),
            (*want, 0),
            "{filter} {input:?}: {err}"
        );
    }
    Ok(())
}

#[test]
fn a_del_after_writes_to_other_keys_selects_on_the_document_9297() -> Result<()> {
    check(JSON, ROWS)?;
    check(&[], YAML_ROWS)?;
    for f in [
        "error(\"boom\") | del(.[] | select(style == \"\"))",
        "error(\"boom\") as $s | del(.[] | select(style == $s))",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(f, "a: x\n", JSON)?;
        assert_eq!((out.as_str(), code), ("", 1), "{f}: {err}");
    }
    Ok(())
}

#[test]
fn load_and_inplace_collect_del_match_yq_9297() -> Result<()> {
    let dir = tempdir()?;
    let (q, p) = (dir.path().join("quoted.yaml"), dir.path().join("in.yaml"));
    std::fs::write(&q, "a: \"q\"\nb: 1\n")?;
    std::fs::write(&p, "a: \"x\"\nb: 1\n")?;
    let f = format!(
        "load(\"{}\") | del(.[] | select(style == \"\"))",
        q.to_string_lossy().replace('\\', "/")
    );
    check(&["-n", "-o=json", "-I=0"], &[(&f, "", "{\"a\":\"q\"}\n")])?;
    check(&["-n"], &[(&f, "", "a: \"q\"\n")])?;
    assert_eq!(
        run_yq_file(
            "[del(.[] | select(style == \"\"))]",
            &p.to_string_lossy(),
            &["-i"]
        )?,
        (String::new(), 0)
    );
    assert_eq!(std::fs::read_to_string(&p)?, "- a: \"x\"\n");
    Ok(())
}
