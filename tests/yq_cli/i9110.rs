//! #9110: #9102's route for `parent` after a write, with a `select` in the navigation. The
//! positions it picks are found before the write, so a write that changes what `select` reads
//! still shows in `parent`. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const SEQ: &str = "a:\n  - x: 1 # one\n  - x: 2\n  - x: 1\nb: 3\n";

#[test]
fn test_9110_parent_after_a_write_behind_select_shows_every_write() -> Result<()> {
    for (filter, want) in [
        (
            ".a[] | select(.x == 1) | .x = 9 | parent",
            "- x: 9 # one\n- x: 2\n- x: 9\n- x: 9 # one\n- x: 2\n- x: 9\n",
        ),
        (
            ".a[] | select(.x == 2) | .x = 9 | parent | parent",
            "a:\n  - x: 1 # one\n  - x: 9\n  - x: 1\nb: 3\n",
        ),
        (
            ".a[] | select(.x == 1) | select(key > 0) | .x = 9 | parent",
            "- x: 1 # one\n- x: 2\n- x: 9\n",
        ),
        (
            ".a | select(length == 3) | .[0].x = 9 | parent",
            "a:\n  - x: 9 # one\n  - x: 2\n  - x: 1\nb: 3\n",
        ),
        (
            ".a[] | select(.x == 1, .x > 0) | del(.x) | parent | key",
            "a\na\na\n",
        ),
        (".a[] | select(.x == 7) | .x = 9 | parent", ""),
    ] {
        let (out, code) = run_yq_stdin(filter, SEQ, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    // `setpath` reaches one node or is refused, as in yq (#9096).
    let filter = ".a[] | setpath([\"q\"]; 1) | parent";
    let (out, code) = run_yq_stdin(filter, SEQ, &[])?;
    assert_eq!((out.as_str(), code), ("", 1), "{filter}");
    let filter = ".a[] | select(.x == 2) | setpath([\"q\"]; 1) | parent";
    let (out, code) = run_yq_stdin(filter, SEQ, &[])?;
    assert_eq!(code, 0, "{filter}");
    assert_eq!(out, "- x: 1 # one\n- x: 2\n  q: 1\n- x: 1\n", "{filter}");
    // With no `select`, a node that does not exist yet is written by its own navigation.
    for (doc, filter, want) in [
        (
            "a:\n  k: {x: 1}\n",
            ".a.nope | setpath([\"q\"]; 1) | parent",
            "k: {x: 1}\nnope:\n  q: 1\n",
        ),
        (
            "a:\n  k: {x: 1}\n",
            ".a[5] | setpath([\"q\"]; 1) | parent",
            "k: {x: 1}\n5:\n  q: 1\n",
        ),
        (
            "a:\n  - x: 1\n",
            ".a[5] | setpath([\"q\"]; 1) | parent",
            "- x: 1\n- null\n- null\n- null\n- null\n- q: 1\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    let doc = "\"p q\":\n  y: 1\nq:\n  y: 1\nz:\n  y: 2\n";
    let (out, code) = run_yq_stdin(".[] | select(.y == 1) | .y = 9 | parent", doc, &[])?;
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "\"p q\":\n  y: 9\nq:\n  y: 9\nz:\n  y: 2\n\"p q\":\n  y: 9\nq:\n  y: 9\nz:\n  y: 2\n"
    );
    // `path` reports the key `0x1F` as 31: a navigation by that index must not add a key `31`.
    for doc in ["0x1F:\n  y: 1\n", "01:\n  y: 1\n"] {
        let (out, code) = run_yq_stdin(".[] | select(.y == 1) | .y = 9 | parent", doc, &[])?;
        assert_eq!(code, 0, "{doc:?}");
        assert!(
            !out.contains("31:") && !out.contains("\n1:"),
            "{doc:?}: {out:?}"
        );
    }
    Ok(())
}
