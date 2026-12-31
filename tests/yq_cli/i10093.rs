//! #10093: a node copied after a `tag =` or `style =` write in the same pipe takes the write with it.
//! Every output is captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

fn check(args: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter} over {doc:?}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn a_copy_takes_the_tag_and_style_written_before_it_10093() -> Result<()> {
    check(&[], &[
        ("r: 3\n", ".r tag = \"!!str\" | .copy = .r", "r: \"3\"\ncopy: \"3\"\n"),
        ("r: 3\n", ".r tag = \"!foo\" | .copy = .r", "r: !foo 3\ncopy: !foo 3\n"),
        ("r: 2020-01-01\n", ".r tag = \"!!str\" | .copy = .r", "r: \"2020-01-01\"\ncopy: \"2020-01-01\"\n"),
        ("r: 0x1F\n", ".r style = \"double\" | .copy = .r", "r: \"0x1F\"\ncopy: \"0x1F\"\n"),
        ("r: 3\n", ".r style = \"single\" | .copy = (.r)", "r: '3'\ncopy: '3'\n"),
        ("r: \"abc\"\n", ".r style = \"\" | .copy = .r", "r: abc\ncopy: abc\n"),
        ("r: 3\nc: x # k\n", ".r tag = \"!foo\" | .r style = \"double\" | .c = .r", "r: !foo \"3\"\nc: !foo \"3\" # k\n"),
        ("r: 3\n", ".r tag = \"!!float\" | .r tag = \"!!str\" | .c = .r", "r: \"3\"\nc: \"3\"\n"),
        ("r:\n  a: 3\n  b: 4\n", ".r.a tag = \"!!str\" | .r.b style = \"double\" | .c = .r", "r:\n  a: \"3\"\n  b: \"4\"\nc:\n  a: \"3\"\n  b: \"4\"\n"),
        ("r:\n  a: 3\n  b: 4\n", ".r style = \"flow\" | .c = .r", "r: {a: 3, b: 4}\nc: {a: 3, b: 4}\n"),
        ("r:\n  a: 3\n  b: 4\n", ".r tag = \"!foo\" | .r.a style = \"single\" | .c = .r.a", "r: !foo\n  a: '3'\n  b: 4\nc: '3'\n"),
        ("l:\n  - 1\n  - 2\n", ".l[] tag = \"!!str\" | .c = .l[1]", "l:\n  - \"1\"\n  - \"2\"\nc: \"2\"\n"),
        ("r: 3\nz: 1\n", ".r = 4 | .r tag = \"!!str\" | .z = 5 | .n.c = .r | .z += 1 | .z tag = \"!foo\"", "r: \"4\"\nz: !foo 6\nn:\n  c: \"4\"\n"),
        ("r:\n  a: 3\n", ".r.a tag = \"!foo\" | .c = .r | .r.a tag = \"!bar\"", "r:\n  a: !bar 3\nc:\n  a: !foo 3\n"),
        ("r: 3\n", ".r tag = \"!foo\" | .c = .r | .r = 4", "r: !foo 4\nc: !foo 3\n"),
        ("r: 3\n", ".r tag = \"!foo\" | .c = .r | .c tag = \"!bar\"", "r: !foo 3\nc: !bar 3\n"),
    ])?;
    check(&["-o=json", "-I=0"], &[
        ("r: 3\n", ".r tag = \"!!str\" | .c = .r", "{\"r\":\"3\",\"c\":\"3\"}\n"),
    ])
}

/// A mark is never put on a value written after it, at the source or at the copy, nor over a tag or
/// style the copy's path has of its own, or is given later.
#[test]
#[rustfmt::skip]
fn a_value_written_over_the_source_or_the_copy_takes_no_mark_10093() -> Result<()> {
    check(&[], &[
        ("r: 3\n", ".r tag = \"!foo\" | .r = .r", "r: !foo 3\n"),
        ("r: 3\n", ".r style = \"double\" | .c = .r | .c style = \"\"", "r: \"3\"\nc: 3\n"),
        ("r: 3\nz: 1\n", ".r.k tag = \"!!str\" | .z = .r.k", "r: 3\nz: 1\n"),
        ("r: 3\nz: 1\n", ".r.k style = \"double\" | .z = .r.k", "r: 3\nz: 1\n"),
        ("r: 3\nc: {k: 1}\n", ".r tag = \"!!int\" | .c = .r", "r: 3\nc: 3\n"),
        ("r: 3\nc: 1\nd: 5\n", ".r tag = \"!!str\" | .c = .r | .c = .d", "r: \"3\"\nc: 5\nd: 5\n"),
        ("r: 3\n", ".r tag = \"!!str\" | .c = .r | .c = 4", "r: \"3\"\nc: 4\n"),
        ("r: 3\n", ".r tag = \"!!str\" | .c = .r | del(.c) | .c = 4", "r: \"3\"\nc: 4\n"),
        ("r: 3\n", ".r tag = \"!!str\" | .r = 4 | .c = .r", "r: 4\nc: 4\n"),
        ("r: 3\nm:\n  k: 1\n", ".r tag = \"!!str\" | .m.k = .r | .m = {\"k\": 2}", "r: \"3\"\nm:\n  k: 2\n"),
        ("r: 3\nm:\n  k: 1\n", ".m tag = \"!foo\" | .m = {\"k\": 2} | .r = .m.k", "r: 2\nm: !foo\n  k: 2\n"),
        ("r: 3\nc: 1\n", ".c tag = \"!foo\" | .r tag = \"!bar\" | .c = .r", "r: !bar 3\nc: !foo 3\n"),
        ("r: 3\nc: 'x'\n", ".r style = \"double\" | .c = .r | .c style = \"single\"", "r: \"3\"\nc: '3'\n"),
    ])?;
    check(&["-o=json", "-I=0"], &[
        ("r: 3\n", ".r tag = \"!!str\" | .c = .r | .c tag = \"!!int\"", "{\"r\":\"3\",\"c\":3}\n"),
        ("r: 3\nz: 1\n", ".r tag = \"!!str\" | .c = .r | (.c, .z) tag = \"!!int\"", "{\"r\":\"3\",\"z\":1,\"c\":3}\n"),
        ("r: 3\nz: 1\n", ".r.k tag = \"!!str\" | .z = .r.k", "{\"r\":3,\"z\":1}\n"),
    ])
}
