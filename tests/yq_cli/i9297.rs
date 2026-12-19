//! #9297: a `del` that selects by node metadata after another write ran on the owned value, which
//! answers `style`, `line` and the comment readers with their defaults: `.z = 1 | del(.x[] |
//! select(style == ""))` emptied `x`, where yq keeps the quoted scalars. A write to other keys
//! leaves the nodes the `del` can reach as they were parsed, so it is now resolved on the
//! document. Every expected output was captured from yq v4.53.3 unless it says otherwise.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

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
];

/// A copy made before the `del` keeps its quoting and tags.
#[rustfmt::skip]
const YAML_ROWS: &[(&str, &str, &str)] = &[
    (".n = .x | del(.x[] | select(style == \"double\"))", "x: {a: !c 1, b: \"q\", c: 2}\n", "x: {a: !c 1, c: 2}\nn: {a: !c 1, b: \"q\", c: 2}\n"),
    (".n = .x | del(.x[] | select(document_index == 1))", "x: {a: !c 1, b: \"q\", c: 2}\n", "x: {a: !c 1, b: \"q\", c: 2}\nn: {a: !c 1, b: \"q\", c: 2}\n"),
    (".n = .x | del(.x.a, (.x[] | select(style == \"single\")))", "x: {a: !c 1, b: \"q\", c: 2}\n", "x: {b: \"q\", c: 2}\nn: {a: !c 1, b: \"q\", c: 2}\n"),
];

/// Where the write reaches the key the `del` starts at, it runs as written and deletes too much:
/// yq answers `{"x":{"a":"q"}}`.
#[rustfmt::skip]
const AS_WRITTEN: &[(&str, &str, &str)] = &[
    (".x.z = 9 | del(.x[] | select(style == \"\"))", "x: {a: \"q\", b: 1, c: 2}\n", "{\"x\":{}}\n"),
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
    check(&[], YAML_ROWS)
}

#[test]
fn a_del_after_a_write_to_its_own_key_stays_as_written_9297() -> Result<()> {
    check(JSON, AS_WRITTEN)
}
