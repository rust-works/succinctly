//! #10061: `PATH |= (select(C) | f)` tests the tag of the node. The body ran over a value, which has
//! none, so `C` answered `!!str` for `!foo x` and `!!binary aGk=`. Every row was captured from yq
//! v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// (input, filter, yq's output).
const SELECTED: &[(&str, &str, &str)] = &[
    // The two forms of the issue.
    (
        "a: !!binary aGk=\nd: e # c\nf: \"q\"\n",
        ".. |= (select(tag == \"!!str\") | upcase)",
        "a: !!binary aGk=\nd: E # c\nf: \"Q\"\n",
    ),
    (
        "a: !foo b\nc: d\n",
        ".[] |= (select(tag == \"!foo\") | upcase)",
        "a: !foo B\nc: d\n",
    ),
    // Conditions: `type`, `!=`, a literal first, a wildcard, `and`, `or`, `not`, two `select`s.
    (
        "a: !foo b\nc: d\n",
        ".[] |= (select(type == \"!foo\") | upcase)",
        "a: !foo B\nc: d\n",
    ),
    (
        "a: !foo b\nc: d\n",
        ".[] |= (select(tag != \"!foo\") | upcase)",
        "a: !foo b\nc: D\n",
    ),
    (
        "a: !foo b\nc: d\n",
        ".[] |= (select(\"!foo\" == tag) | . + \"x\")",
        "a: !foo bx\nc: d\n",
    ),
    (
        "a: !foo b\nc: d\n",
        ".[] |= (select(tag == \"!f*\") | upcase)",
        "a: !foo B\nc: d\n",
    ),
    (
        "a: !foo b\nc: d\n",
        ".[] |= (select(tag == \"!foo\" or tag == \"!!int\") | upcase)",
        "a: !foo B\nc: d\n",
    ),
    (
        "a: !foo b\nc: d\n",
        ".[] |= (select(tag != \"!foo\" and tag != \"!!int\") | length)",
        "a: !foo b\nc: 1\n",
    ),
    (
        "a: !foo b\nc: d\n",
        ".[] |= (select(tag == \"!foo\" | not) | upcase)",
        "a: !foo b\nc: D\n",
    ),
    (
        "a: !foo b\nc: d\n",
        ".[] |= (select(tag != \"!!int\") | select(tag != \"!!str\") | upcase)",
        "a: !foo B\nc: d\n",
    ),
    (
        "a: !foo b\nc: d\n",
        ".[] |= (select(tag == \"!none\") | upcase)",
        "a: !foo b\nc: d\n",
    ),
    // The tag of a key below the node; a node without the key is not selected.
    (
        "a: {k: !foo b, v: 1}\nc: {k: d, v: 2}\ne: {v: 3}\n",
        ".[] |= (select(.k | tag == \"!foo\") | .v = 9)",
        "a: {k: !foo b, v: 9}\nc: {k: d, v: 2}\ne: {v: 3}\n",
    ),
    (
        "a: {k: !foo b, v: 1}\nc: {k: d, v: 2}\ne: {v: 3}\n",
        ".[] |= (select(.k | tag != \"!foo\") | .v += 1)",
        "a: {k: !foo b, v: 1}\nc: {k: d, v: 3}\ne: {v: 3}\n",
    ),
    // Paths: the root, a key, a comma, `..`, items.
    ("!foo b\n", ". |= (select(tag == \"!foo\") | upcase)", "B\n"),
    (
        "a: !foo b\nc: d\n",
        ".a |= (select(tag == \"!!str\") | upcase)",
        "a: !foo b\nc: d\n",
    ),
    (
        "a: !foo b\nc: d\n",
        "(.a, .c) |= (select(tag == \"!foo\") | upcase)",
        "a: !foo B\nc: d\n",
    ),
    (
        "- !foo b\n- c\n",
        ".[] |= (select(tag == \"!foo\") | upcase)",
        "- !foo B\n- c\n",
    ),
    (
        "- !foo b\n- c\n",
        ".[-1] |= (select(tag == \"!!str\") | upcase)",
        "- !foo b\n- C\n",
    ),
    (
        "m: {l: [!foo b, c]}\nn: c\n",
        ".. |= (select(tag == \"!!str\") | upcase)",
        "m: {l: [!foo b, C]}\nn: C\n",
    ),
    // Bodies that write below the node, a pipe, and `with`.
    (
        "x: !bar {d: 2, k: [3, 1]} # c\ny: {d: 5}\nz: !baz [q, r]\n",
        ".[] |= (select(tag == \"!bar\") | .d = 1)",
        "x: !bar {d: 1, k: [3, 1]} # c\ny: {d: 5}\nz: !baz [q, r]\n",
    ),
    (
        "x: !bar {d: 2, k: [3, 1]} # c\ny: {d: 5}\nz: !baz [q, r]\n",
        ".[] |= (select(tag == \"!bar\") | .d |= . + 1)",
        "x: !bar {d: 3, k: [3, 1]} # c\ny: {d: 5}\nz: !baz [q, r]\n",
    ),
    (
        "x: !bar {d: 2, k: [3, 1]} # c\ny: {d: 5}\nz: !baz [q, r]\n",
        ".[] |= (select(tag == \"!bar\") | del(.k[0]))",
        "x: !bar {d: 2, k: [1]} # c\ny: {d: 5}\nz: !baz [q, r]\n",
    ),
    (
        "x: !bar {d: 2, k: [3, 1]} # c\ny: {d: 5}\nz: !baz [q, r]\n",
        ".[] |= (select(tag == \"!baz\") | join(\",\"))",
        "x: !bar {d: 2, k: [3, 1]} # c\ny: {d: 5}\nz: !baz q,r\n",
    ),
    (
        "a: !foo b\nc: d\n",
        ".[] |= (select(tag == \"!foo\") | sub(\"b\"; \"q\") | . // \"z\")",
        "a: !foo q\nc: d\n",
    ),
    (
        "x: !bar {d: 2, k: [3, 1]} # c\ny: {d: 5}\nz: !baz [q, r]\n",
        "with(.[]; select(tag == \"!bar\") | .d = 1)",
        "x: !bar {d: 1, k: [3, 1]} # c\ny: {d: 5}\nz: !baz [q, r]\n",
    ),
    (
        "a: !foo b\nc: d\n",
        "with(.[]; select(tag == \"!foo\") | . = \"n\")",
        "a: !foo n\nc: d\n",
    ),
    (
        "a: !foo b\nc: d\ne: !foo g\n",
        "with(.[]; select(tag != \"!!int\") | select(tag != \"!foo\") | . += \"x\")",
        "a: !foo b\nc: dx\ne: !foo g\n",
    ),
    // A plain timestamp is no `!!str`.
    (
        "a: 2024-01-01\nc: d\n",
        ".[] |= (select(tag == \"!!timestamp\") | . = \"t\")",
        "a: t\nc: d\n",
    ),
];

/// (input, filter, yq's output) where the body is not the write on the selected nodes.
const AS_WRITTEN: &[(&str, &str, &str)] = &[
    // A body that answers without a node writes to every node, selected or not.
    (
        "a: !foo b\nc: d\n",
        ".[] |= (select(tag == \"!foo\") | \"r\")",
        "a: !foo r\nc: r\n",
    ),
    // A missing or null node on the way is created.
    (
        "a: !foo b\nc: d\n",
        ".z |= (select(tag == \"!foo\") | upcase)",
        "a: !foo b\nc: d\nz: null\n",
    ),
    (
        "a: !foo b\nc: ~\n",
        ".c.x |= (select(tag == \"!foo\") | upcase)",
        "a: !foo b\nc:\n  x: null\n",
    ),
    (
        "a: !foo b\nc: ~\n",
        ".c[] |= (select(tag == \"!foo\") | upcase)",
        "a: !foo b\nc: []\n",
    ),
    (
        "a: !foo b\nc: d\n",
        ".[0] |= (select(tag == \"!foo\") | upcase)",
        "a: !foo b\nc: d\n0: null\n",
    ),
    // A node named twice is selected again after the first write.
    (
        "a: !foo b\nc: d\n",
        "(.c, .c) |= (select(tag == \"!!str\") | length)",
        "a: !foo b\nc: 1\n",
    ),
    // A key that a path spells otherwise.
    (
        "0x1F: !foo d\nb: c\n",
        ".[] |= (select(tag != \"!bar\") | upcase)",
        "0x1F: !foo D\nb: C\n",
    ),
];

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (input, filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

#[test]
fn a_select_in_an_update_body_tests_the_tag_of_the_node_10061() -> Result<()> {
    check(SELECTED)
}

#[test]
fn a_body_that_is_no_write_on_the_selected_nodes_runs_as_written_10061() -> Result<()> {
    check(AS_WRITTEN)
}
