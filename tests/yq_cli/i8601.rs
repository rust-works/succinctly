//! #8601: a write onto a sequence that one `del` emptied made new elements, which carry no comment
//! in yq. The reconciliation kept the first removed element's comment on the first new one,
//! because its survivor prediction (none) did not match the result's length (one) and it fell back
//! to matching by position.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "a:\n  - 1 # c1\n  - 2 # c2\nb: 5\n";

#[test]
fn a_node_written_after_a_del_emptied_the_sequence_has_no_comment_8601() -> Result<()> {
    for (filter, expected) in [
        ("del(.a[0], .a[1]) | .a[0] = 9", "a:\n  - 9\nb: 5\n"),
        (
            "del(.a[0], .a[1]) | .a[1] = 9",
            "a:\n  - null\n  - 9\nb: 5\n",
        ),
        (
            "del(.a[0], .a[1]) | .a += [7, 8]",
            "a:\n  - 7\n  - 8\nb: 5\n",
        ),
        (
            "del(.a[0], .a[1]) | .a[0] = 9 | .a[1] = 8",
            "a:\n  - 9\n  - 8\nb: 5\n",
        ),
        ("del(.a[]) | .a[0] = 9", "a:\n  - 9\nb: 5\n"),
        ("del(.a[0], .a[1]) | .a = [5]", "a:\n  - 5\nb: 5\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "`{filter}`");
    }
    Ok(())
}
