//! #8605: yq writes a flow sequence in flow only while it has no elements to show or while none was
//! ever taken away: one that a `del` emptied and a write then gave a child is a block, as one that was
//! empty to begin with already was (#4849). `a: [x]` written `del(.a[0]) | .a[0] = 9` kept `[9]`.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "a: [x, y, z] # lc\nb: 1\n";

#[test]
fn a_flow_sequence_a_del_emptied_is_a_block_once_written_8605() -> Result<()> {
    for (filter, expected) in [
        (
            "del(.a[0], .a[1], .a[2]) | .a[0] = 9",
            "a:\n  - 9\nb: 1 # lc\n",
        ),
        (
            "del(.a[0], .a[1], .a[2]) | .a += [4]",
            "a:\n  - 4\nb: 1 # lc\n",
        ),
        (
            "del(.a[0], .a[1], .a[2]) | .a = [7]",
            "a:\n  - 7\nb: 1 # lc\n",
        ),
        ("del(.a[0], .a[1]) | .a[0] = 9", "a: [9] # lc\nb: 1\n"),
        (
            "del(.a[0], .a[0], .a[0]) | .a[0] = 9",
            "a:\n  - 9\nb: 1 # lc\n",
        ),
        ("del(.a[0], .a[1], .a[2])", "a: [] # lc\nb: 1\n"),
        (
            "del(.a[0], .a[1], .a[2]) | .a[0] = 9 | .a[1] = 8",
            "a:\n  - 9\n  - 8\nb: 1 # lc\n",
        ),
        (
            "del(.a[0]) | del(.a[0]) | del(.a[0]) | .a[0] = 9",
            "a:\n  - 9\nb: 1 # lc\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "`{filter}`");
    }
    Ok(())
}

/// A write before the `del`s that may have lengthened the sequence leaves it the flow sequence it
/// was: it never was empty when the later write came.
#[test]
fn a_write_before_the_dels_leaves_a_flow_sequence_flow_8605() -> Result<()> {
    for (doc, filter, expected) in [
        ("a: [x]\nb: 1\n", ".a[1] = 9 | del(.a[0])", "a: [9]\nb: 1\n"),
        (
            "a: [x, y]\nb: 1\n",
            ".a[2] = 9 | del(.a[0], .a[1])",
            "a: [9]\nb: 1\n",
        ),
        (
            "a: [x, y, z]\nb: 1\n",
            ".a[5] = 9 | del(.a[0], .a[1], .a[2])",
            "a: [null, null, 9]\nb: 1\n",
        ),
        (
            "m:\n  a: [x, y]\n",
            ".m.a[3] = 9 | del(.m.a[0], .m.a[1])",
            "m:\n  a: [null, 9]\n",
        ),
        (
            "a: [x, y, z]\nb: 1\n",
            "del(.a[0], .a[1]) | .a[0] = 9 | .a[3] = 1 | del(.a[0])",
            "a: [null, null, 1]\nb: 1\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "`{filter}`");
    }
    Ok(())
}
