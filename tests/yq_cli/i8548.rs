//! #8548: a `del` through an alias reaches the anchor's node, and yq keeps each surviving element's
//! own comment there. The evaluator redirected the write onto the anchor, but the reconcile still
//! looked for the `del` at the alias's path, found nothing at the anchor, and matched elements by
//! position: later elements took the comments of the slots they moved into.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "base: &b\n  p:\n    - [1] # p0\n    - [2] # p1\n    - [3] # p2\nother: *b\n";

#[test]
fn a_del_through_an_alias_keeps_the_anchors_comments_8548() -> Result<()> {
    for (filter, expected) in [
        (
            "del(.other.p[0][0:])",
            "base: &b\n  p:\n    - [2] # p1\n    - [3] # p2\nother: *b\n",
        ),
        (
            "del(.other.p[1][0:]) | .other.p[1][0] = 9",
            "base: &b\n  p:\n    - [1] # p0\n    - [9] # p2\nother: *b\n",
        ),
        (
            "del(.other.p[0])",
            "base: &b\n  p:\n    - [2] # p1\n    - [3] # p2\nother: *b\n",
        ),
        (
            "del(.other.p[1]) | .other.p[1][0] = 9",
            "base: &b\n  p:\n    - [1] # p0\n    - [9] # p2\nother: *b\n",
        ),
        (
            "del(.other.p[0], .other.p[0])",
            "base: &b\n  p:\n    - [3] # p2\nother: *b\n",
        ),
        (
            "del(.other.p[0][0]) | .other.p[1][0] = 9",
            "base: &b\n  p:\n    - [] # p0\n    - [9] # p1\n    - [3] # p2\nother: *b\n",
        ),
        (
            "del(.other.p[2]) | .other.p[0][0] = 9",
            "base: &b\n  p:\n    - [9] # p0\n    - [2] # p1\nother: *b\n",
        ),
        (
            "del(.other)",
            "base: &b\n  p:\n    - [1] # p0\n    - [2] # p1\n    - [3] # p2\n",
        ),
        (
            "del(.other.p[0]) | .other.p[0][0] = 9",
            "base: &b\n  p:\n    - [9] # p1\n    - [3] # p2\nother: *b\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "`{filter}`");
    }
    Ok(())
}
