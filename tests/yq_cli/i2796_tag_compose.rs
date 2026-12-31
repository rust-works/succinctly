//! #2796: a `tag =` write followed by a second one, or by a value, on the same node. Every output is
//! captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

fn check(args: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter} over {doc:?}");
    }
    Ok(())
}

/// A node has one tag: the last one written counts, whatever the ones before it were.
#[test]
#[rustfmt::skip]
fn the_last_tag_written_to_a_node_counts_2796() -> Result<()> {
    check(&[], &[
        ("a: 1\n", ".a tag = \"!!float\" | .a tag = \"!!str\"", "a: \"1\"\n"),
        ("a: 1\n", ".a tag = \"!!str\" | .a tag = \"!!int\"", "a: 1\n"),
        ("a: 1\n", ".a tag = \"!!str\" | .a tag = \"!foo\"", "a: !foo 1\n"),
        ("a: 1\n", ".a tag = \"!foo\" | .a tag = \"\"", "a: 1\n"),
        ("a: 1\n", ".a tag |= \"!!float\" | .a tag |= \"!!str\"", "a: \"1\"\n"),
        ("a: true\n", ".a tag = \"!!int\" | .a tag = \"!foo\" | .a tag = \"!!str\"", "a: \"true\"\n"),
        ("a: 1\n", ".a tag = \"!!str\" | .a style = \"\" | .a tag = \"!!int\"", "a: 1\n"),
        ("a: !foo 1\n", ".a tag = \"\" | .a tag = \"!!int\"", "a: !!int 1\n"),
        ("a: [1]\n", ".a tag = \"!foo\" | .a tag = \"!!seq\"", "a: [1]\n"),
        ("l:\n  - 1\n  - 2\n", ".l[] tag = \"!!float\" | .l[1] tag = \"!!str\"", "l:\n  - !!float 1\n  - \"2\"\n"),
        ("a: &x 1\nb: *x\n", ".a tag = \"!!float\" | .a tag = \"!!str\"", "a: &x \"1\"\nb: *x\n"),
    ])
}

/// JSON and `-P` type a scalar by its text once it is tagged, so there the earlier tag still matters to a
/// quoted scalar.
#[test]
#[rustfmt::skip]
fn two_tags_type_a_scalar_outside_plain_yaml_2796() -> Result<()> {
    check(&["-o=json", "-I=0"], &[
        ("a: \"1\"\n", ".a tag = \"!foo\" | .a tag = \"!!int\"", "{\"a\":1}\n"),
        ("a: \"1\"\n", ".a tag = \"!!float\" | .a tag = \"!foo\"", "{\"a\":1}\n"),
        ("a: \"1\"\n", ".a tag = \"!!bool\" | .a tag = \"\"", "{\"a\":1}\n"),
        ("a: \"true\"\n", ".a tag = \"!!int\" | .a tag = \"!!bool\"", "{\"a\":true}\n"),
        ("a: !!float 1\n", ".a tag = \"!!str\" | .a tag = \"!!int\"", "{\"a\":1}\n"),
        ("a: 1\n", ".a tag = \"!!str\" | .a tag = \"!!seq\"", "{\"a\":\"1\"}\n"),
        ("a:\n", ".a tag = \"!!str\" | .a tag = \"\"", "{\"a\":\"\"}\n"),
        ("a: 1\n", ".a tag = \"!!float\" | .a tag = \"!!str\"", "{\"a\":\"1\"}\n"),
    ])?;
    check(&["-P"], &[
        ("a: \"1\"\n", ".a tag = \"!foo\" | .a tag = \"!!int\"", "a: 1\n"),
    ])
}

/// A literal written to a node brings its own tag, so the tag written before it is gone.
#[test]
#[rustfmt::skip]
fn a_literal_written_after_a_tag_replaces_it_2796() -> Result<()> {
    check(&[], &[
        ("a: 1\n", ".a tag = \"!!str\" | .a = 2", "a: 2\n"),
        ("a: 1\n", ".a tag = \"!!str\" | .a |= 2", "a: 2\n"),
        ("a: 1 # c\n", ".a tag = \"!!float\" | .a = \"2\"", "a: \"2\" # c\n"),
        ("a: 1\n", ".a tag = \"!!int\" | .a = \"x\"", "a: x\n"),
        ("a: 1\n", ".a tag = \"!!str\" | .a = [3]", "a:\n  - 3\n"),
        ("a: 1\n", ".a tag = \"!!float\" | .a = {\"k\": null}", "a:\n  k: null\n"),
        ("a: x\n", ".a tag = \"!!binary\" | .a = null", "a: null\n"),
        ("1\n", ". tag = \"!!float\" | . = 2", "2\n"),
        ("l: [1, 2]\n", ".l[] tag = \"!!str\" | .l[0] = 5", "l: [5, \"2\"]\n"),
        ("a: 1\n", ".a tag = \"!foo\" | .a tag = \"!!str\" | .a = 2", "a: 2\n"),
        ("a: 1\nb: 1\n", ".a tag = \"!!str\" | .b = 7 | .a = 2 | .b tag = \"!!float\"", "a: 2\nb: !!float 7\n"),
        ("a: 1\n", ".a tag = \"!!float\" | .a = 2 | .a tag = \"!!str\" | .a = 3", "a: 3\n"),
        ("a: 1\n", ".a tag = \"!!str\" | .a = 2 | .a tag = \"!!float\"", "a: !!float 2\n"),
        ("a: 1\nb: 5\n", ".a tag = \"!!str\" | 2 as $v | .a = $v | .b line_comment = \"n\"", "a: 2\nb: 5 # n\n"),
        ("a: !foo 1\n", ".a tag = \"!!str\" | .a = 2", "a: 2\n"),
        ("a: !foo 1\n", ".a tag = \"!!float\" | .a = [3]", "a:\n  - 3\n"),
        ("a: !!str 1\n", ".a tag = \"!!float\" | .a = true", "a: true\n"),
        ("a: &x 1\nb: *x\n", ".a tag = \"!!str\" | .a = 2", "a: &x 2\nb: *x\n"),
        ("a: &x 1\nb: *x\n", ".b tag = \"!!str\" | .b = 2", "a: &x 1\nb: 2\n"),
    ])?;
    check(&["-o=json", "-I=0"], &[
        ("a: 1\n", ".a tag = \"!!str\" | .a = 2", "{\"a\":2}\n"),
        ("a: 1\n", ".a tag = \"!!str\" | .a = 2 | .a tag = \"!foo\"", "{\"a\":2}\n"),
    ])
}

/// An application's tag, a tag the literal has anyway, a write to another node and a tag written
/// after the value stay.
#[test]
#[rustfmt::skip]
fn a_tag_no_literal_replaces_stays_2796() -> Result<()> {
    check(&[], &[
        ("a: 1\n", ".a tag = \"!foo\" | .a = 2", "a: !foo 2\n"),
        ("a: 1\n", ".a tag = \"!!str\" | .a = \"2\"", "a: \"2\"\n"),
        ("a: 1\n", ".a tag = \"!!str\" | .b = 2", "a: \"1\"\nb: 2\n"),
        ("a: 1\n", ".a = 2 | .a tag = \"!!str\"", "a: \"2\"\n"),
        ("a: !foo 1\n", ".a tag = \"!!str\" | .a = \"x\"", "a: !!str x\n"),
    ])
}
