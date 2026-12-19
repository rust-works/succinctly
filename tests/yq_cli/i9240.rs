//! #9240: comments `to_entries` keeps as a whole query were dropped once the list was reordered,
//! sliced, wrapped in a construction or read from below the root. The replay allowed a reorder only
//! between `to_entries` and `from_entries`, and a construction could not read entries at all.
//! Every row is captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, filter, output)`.
const ROWS: &[(&str, &str, &str)] = &[
    (
        "b: 2 # two\na: !foo 1\n",
        "to_entries | from_entries | sort_by(.)",
        "a: !foo 1\nb: 2 # two\n",
    ),
    (
        "w:\n  x: 2 # two\n  y: !foo 1\n",
        "to_entries | .[0].value | sort_by(.x)",
        "x: 2 # two\ny: !foo 1\n",
    ),
    (
        "b: 0 # c0\n# h\nc: 5 # c1\n",
        "to_entries | reverse",
        "- key: c\n  # h\n  value: 5 # c1\n- key: b\n  value: 0 # c0\n",
    ),
    (
        "b: 0 # c0\n# h\nc: 5 # c1\n",
        "to_entries | sort_by(.key)",
        "- key: b\n  value: 0 # c0\n- key: c\n  # h\n  value: 5 # c1\n",
    ),
    (
        "b: 0 # c0\n# h\nc: 5 # c1\n",
        "to_entries | .[1:]",
        "- key: c\n  # h\n  value: 5 # c1\n",
    ),
    (
        "b: 0 # c0\n# h\nc: 5 # c1\n",
        "to_entries | del(.[0])",
        "- key: c\n  # h\n  value: 5 # c1\n",
    ),
    (
        "b: 0 # c0\n# h\nc: 5 # c1\n",
        "[to_entries]",
        "- - key: b\n    value: 0 # c0\n  - key: c\n    # h\n    value: 5 # c1\n",
    ),
    (
        "b: 0 # c0\n# h\nc: 5 # c1\n",
        "{\"k\": to_entries}",
        "k:\n  - key: b\n    value: 0 # c0\n  - key: c\n    # h\n    value: 5 # c1\n",
    ),
    (
        "b: 0 # c0\n# h\nc: 5 # c1\n",
        "{\"k\": to_entries | .[1:]}",
        "k:\n  - key: c\n    # h\n    value: 5 # c1\n",
    ),
    (
        "b: 0 # c0\n# h\nc: 5 # c1\n",
        "[to_entries | reverse]",
        "- - key: c\n    # h\n    value: 5 # c1\n  - key: b\n    value: 0 # c0\n",
    ),
    (
        "# top\nx: a # t\ny: b\n",
        "to_entries | reverse",
        "# top\n- key: y\n  value: b\n- key: x\n  value: a # t\n",
    ),
    (
        "# top\nx: a # t\ny: b\n",
        "{\"k\": to_entries}",
        "k:\n  - key: x\n    value: a # t\n  - key: y\n    value: b\n",
    ),
    (
        "a: \"q\" # qa\n# hb\nb: 's'\nc: ~ # nc\nd: True\n",
        "to_entries | reverse",
        "- key: d\n  value: True\n- key: c\n  value: ~ # nc\n- key: b\n  # hb\n  value: 's'\n- key: a\n  value: \"q\" # qa\n",
    ),
    (
        "a: \"q\" # qa\n# hb\nb: 's'\nc: ~ # nc\nd: True\n",
        "[to_entries]",
        "- - key: a\n    value: \"q\" # qa\n  - key: b\n    # hb\n    value: 's'\n  - key: c\n    value: ~ # nc\n  - key: d\n    value: True\n",
    ),
    (
        "# top\n---\nx: a # t\ny: b\n",
        "to_entries | reverse",
        "# top\n---\n- key: y\n  value: b\n- key: x\n  value: a # t\n",
    ),
    (
        "# top\n---\nx: a # t\ny: b\n",
        "to_entries | sort_by(.key)",
        "# top\n---\n- key: x\n  value: a # t\n- key: y\n  value: b\n",
    ),
    (
        "# top\n---\nx: a # t\ny: b\n",
        "to_entries | del(.[0])",
        "# top\n---\n- key: y\n  value: b\n",
    ),
    (
        "# top\n---\nx: a # t\ny: b\n",
        "to_entries | .[0:]",
        "- key: x\n  value: a # t\n- key: y\n  value: b\n",
    ),
    (
        "# top\n---\nx: a # t\ny: b\n",
        "to_entries | reverse | from_entries",
        "# top\n---\ny: b\nx: a # t\n",
    ),
    (
        "w:\n  b: 1 # one\n  # h\n  a: 2\n",
        "[.w | to_entries]",
        "- - key: b\n    value: 1 # one\n  - key: a\n    # h\n    value: 2\n",
    ),
    (
        "w:\n  b: 1 # one\n  # h\n  a: 2\n",
        "{\"k\": .w | to_entries}",
        "k:\n  - key: b\n    value: 1 # one\n  - key: a\n    # h\n    value: 2\n",
    ),
    (
        "w:\n  b: 1 # one\n  # h\n  a: 2\n",
        ".w | to_entries | reverse",
        "- key: a\n  # h\n  value: 2\n- key: b\n  value: 1 # one\n",
    ),
];

#[test]
fn test_reordered_and_wrapped_entries_keep_their_comments_9240() -> Result<()> {
    for (doc, filter, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{doc:?} {filter}");
    }
    Ok(())
}
