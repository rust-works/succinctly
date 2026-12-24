//! #9110: `parent` after a write to a node that does not exist yet, behind a `select`. yq creates
//! the node before it asks the condition. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const MAP: &str = "a:\n  k: 1\nb: 2\n";
const LIST: &str = "l:\n  - k: 1\n  - k: 2\n    nope: {z: 1}\n  - k: 1\n    nope:\n";

#[test]
fn test_9110_parent_shows_a_write_to_a_missing_node() -> Result<()> {
    let nope = "k: 1\nnope:\n  x: 9\n";
    let both = "k: 1\nnope:\n  x: 9\nk: 1\nnope:\n  x: 9\n";
    for (doc, filter, want) in [
        (MAP, ".a.nope | select(true) | .x = 9 | parent", nope),
        (MAP, ".a.nope | select(. == null) | .x = 9 | parent", nope),
        (MAP, ".a.nope | select(null == .) | .x = 9 | parent", nope),
        (
            MAP,
            ".a.nope | select(length == 0 and type == \"!!null\") | .x = 9 | parent",
            nope,
        ),
        (
            MAP,
            ".a.nope | select(. == 1 or tag == \"!!null\") | .x = 9 | parent",
            nope,
        ),
        (
            MAP,
            ".a.nope | select(true) | setpath([\"x\"]; 9) | parent",
            nope,
        ),
        (MAP, ".a.nope | select(true) | .x += 9 | parent", nope),
        (
            MAP,
            ".a.nope | select(true) | . = 9 | parent",
            "k: 1\nnope: 9\n",
        ),
        (
            MAP,
            ".a.nope | select(true) | .x = 9 | parent | parent",
            "a:\n  k: 1\n  nope:\n    x: 9\nb: 2\n",
        ),
        (
            MAP,
            ".a.nope.m | select(true) | .x = 9 | parent",
            "m:\n  x: 9\n",
        ),
        (
            MAP,
            ".a.nope[0] | select(true) | .x = 9 | parent",
            "- x: 9\n",
        ),
        (
            MAP,
            ".a.nope[\"0\"] | select(true) | .x = 9 | parent",
            "\"0\":\n  x: 9\n",
        ),
        (MAP, ".a.nope | select(false) | .x = 9 | parent", ""),
        (
            "a: ~\n",
            ".a.nope | select(true) | .x = 9 | parent",
            "nope:\n  x: 9\n",
        ),
        (
            "s:\n  - 1 # c\n",
            ".s[3] | select(true) | .x = 9 | parent",
            "- 1 # c\n- null\n- null\n- x: 9\n",
        ),
        // A missing node and an existing one.
        (
            LIST,
            ".l[] | select(.k == 1) | .nope | .x = 9 | parent",
            both,
        ),
        (
            LIST,
            ".l[] | .nope | select(. == null) | .x = 9 | parent",
            both,
        ),
        // A field read by a condition on nodes that are mappings.
        (
            LIST,
            ".l[] | select(.nope == null and length != 5) | .nope | .x = 9 | parent",
            both,
        ),
        (MAP, "select(.b == 2) | .a.nope | .x = 9 | parent", nope),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter} over {doc:?}");
        assert_eq!(out, want, "{filter} over {doc:?}");
    }
    Ok(())
}

/// Conditions and documents the route leaves alone, so that `parent` lacks the `9` they write: a
/// write shown where yq has none, or in another place, would be worse than one that is not shown.
#[test]
fn test_9110_a_write_yq_does_not_make_is_not_shown() -> Result<()> {
    for (doc, filter) in [
        // yq prints nothing for these four: the condition does not hold on the created node.
        (MAP, ".a.nope | select(.q | not) | .x = 9 | parent"),
        (
            MAP,
            ".a.nope | select([.q] | length == 1) | .x = 9 | parent",
        ),
        (MAP, ".a.nope | select(. >= .q) | .x = 9 | parent"),
        (
            MAP,
            ".a.nope | select(.[\"q\"] == null and . == null) | .x = 9 | parent",
        ),
        // Errors in yq.
        (MAP, ".a.nope | select(.[0] == null) | .x = 9 | parent"),
        (MAP, ".a.nope[-1] | select(true) | .x = 9 | parent"),
        // yq shows these writes. The bracket makes the node a mapping, so the second is `1: 9`.
        (MAP, ".a.nope | select(.q == null) | .x = 9 | parent"),
        (
            MAP,
            ".a.nope | select(.[\"q\"] == null) | .[1] = 9 | parent",
        ),
        // A longer path: yq picks one of the two nodes that `.nope.z` would.
        (
            LIST,
            ".l[] | select(.nope[\"z\"] == null and .nope == null) | .nope | .x = 9 | parent",
        ),
        // Here yq shows the write and keeps the merge key, which our write would expand.
        (
            "a:\n  <<: {q: 1}\n  k: 1\n",
            ".a.nope | select(true) | .x = 9 | parent",
        ),
    ] {
        let (out, _) = run_yq_stdin(filter, doc, &[])?;
        assert!(!out.contains('9'), "{filter} over {doc:?}: {out:?}");
    }
    Ok(())
}
