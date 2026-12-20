//! #9330: a write whose target is a wildcard followed by `select` was evaluated on values, where a
//! plain timestamp is `!!str`: `(.x.* | select(tag == "!!str")) = "n"` overwrote a timestamp yq
//! leaves alone and `del()` removed it. A `select` on `style`, `line` or `kind` there was refused.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "x: {a: 2020-01-01, b: \"q\", c: s}\n";

/// (filter, stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    ("del(.x.* | select(tag == \"!!str\"))", "{\"x\":{\"a\":\"2020-01-01\"}}\n"),
    ("(.x.* | select(tag == \"!!str\")) = \"n\"", "{\"x\":{\"a\":\"2020-01-01\",\"b\":\"n\",\"c\":\"n\"}}\n"),
    ("del(.x.* | select(tag == \"!!timestamp\"))", "{\"x\":{\"b\":\"q\",\"c\":\"s\"}}\n"),
    ("(.x.* | select(tag == \"!!timestamp\")) |= \"n\"", "{\"x\":{\"a\":\"n\",\"b\":\"q\",\"c\":\"s\"}}\n"),
    ("del(.x.* | select(style == \"\"))", "{\"x\":{\"b\":\"q\"}}\n"),
    ("(.x.* | select(style == \"double\")) = \"n\"", "{\"x\":{\"a\":\"2020-01-01\",\"b\":\"n\",\"c\":\"s\"}}\n"),
    ("del(.x.a* | select(line == 1))", "{\"x\":{\"b\":\"q\",\"c\":\"s\"}}\n"),
    ("(.x | .* | select(style == \"\")) = \"n\"", "{\"x\":{\"a\":\"n\",\"b\":\"q\",\"c\":\"n\"}}\n"),
    ("del(.*.a | select(kind == \"scalar\"))", "{\"x\":{\"b\":\"q\",\"c\":\"s\"}}\n"),
];

/// Targets yq writes by creating a key, over merge keys or under a key a path cannot name, which\n/// paths cannot express: refused.
#[rustfmt::skip]
const REFUSED: &[(&str, &str)] = &[
    (DOC, "(.x.zz* | select(style == \"\")) = \"n\""),
    (DOC, "(.*.zz | select(kind == \"scalar\")) = \"n\""),
    ("x: {<<: {m: 2020-01-01}, b: s}\n", "del(.x.* | select(style == \"\"))"),
    ("x: {~: n, b: s}\n", "(.x.* | select(style == \"\")) = \"W\""),
];

/// A key a path cannot name (`~`, `True`, `0x1F`, `-0`, a collection): a `tag` selection runs as it
/// did before, on values, which writes what yq writes here.
#[rustfmt::skip]
const UNNAMEABLE: &[(&str, &str, &str)] = &[
    ("x: {~: n, b: s}\nd: 2020-01-01\n", "(.x.* | select(tag == \"!!str\")) = \"W\"", "{\"x\":{\"~\":\"W\",\"b\":\"W\"},\"d\":\"2020-01-01\"}\n"),
    ("x: {~: n, b: s}\nd: 2020-01-01\n", "del(.x.* | select(tag == \"!!str\"))", "{\"x\":{},\"d\":\"2020-01-01\"}\n"),
    ("x: {True: n, b: s}\nd: 2020-01-01\n", "(.x.* | select(tag == \"!!str\")) = \"W\"", "{\"x\":{\"True\":\"W\",\"b\":\"W\"},\"d\":\"2020-01-01\"}\n"),
    ("x: {0x1F: n, b: s}\nd: 2020-01-01\n", "(.x.* | select(tag == \"!!str\")) = \"W\"", "{\"x\":{\"0x1F\":\"W\",\"b\":\"W\"},\"d\":\"2020-01-01\"}\n"),
    ("x: {-0: n, b: s}\nd: 2020-01-01\n", "(.x.* | select(tag == \"!!str\")) = \"W\"", "{\"x\":{\"-0\":\"W\",\"b\":\"W\"},\"d\":\"2020-01-01\"}\n"),
    ("x:\n  ? [p]\n  : n\n  b: s\nd: 2020-01-01\n", "(.x.* | select(tag == \"!!str\")) = \"W\"", "{\"x\":{\"\":\"W\",\"b\":\"W\"},\"d\":\"2020-01-01\"}\n"),
    ("x: {80: n, b: s}\nd: 2020-01-01\n", "(.x.* | select(style == \"\")) = \"W\"", "{\"x\":{\"80\":\"W\",\"b\":\"W\"},\"d\":\"2020-01-01\"}\n"),
];

#[test]
fn a_wildcard_write_keeps_the_keys_a_path_cannot_name_9330() -> Result<()> {
    for (input, filter, expected) in UNNAMEABLE {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter} on {input}: {stderr}"
        );
    }
    Ok(())
}

#[test]
fn a_wildcard_write_selects_by_the_nodes_metadata_9330() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}

#[test]
fn a_wildcard_write_that_paths_cannot_express_is_refused_9330() -> Result<()> {
    for (input, filter) in REFUSED {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(
            stderr.contains("must navigate and filter only"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
