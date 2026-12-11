//! #8720: a write that iterates a missing path and then `select`s raised `Cannot iterate over null`
//! on any document with an alias, since the walk that creates the missing steps was switched off
//! there.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "a: &q {k: 1}\nb: *q\nm: {x: 1}\n";

#[test]
fn a_select_over_a_missing_path_creates_it_beside_an_alias_8720() -> Result<()> {
    let created = "a: &q {k: 1}\nb: *q\nm: {x: 1}\ns: []\n";
    for (filter, expected) in [
        ("(.s[] | select(.n == \"b\") | .i) = 1", created),
        ("(.s[] | select(.n == \"b\") | .i) |= 1", created),
        ("(.s[] | select(true)).i = 1", created),
        (
            "(.s.t[] | select(true) | .i) |= 1",
            "a: &q {k: 1}\nb: *q\nm: {x: 1}\ns:\n  t: []\n",
        ),
        (
            "(.m.s[] | select(true) | .i) += 1",
            "a: &q {k: 1}\nb: *q\nm: {x: 1, s: []}\n",
        ),
        ("del(.s[] | select(true) | .i)", DOC),
    ] {
        let (output, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((output.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_step_created_through_an_alias_is_created_in_the_anchors_node_8720() -> Result<()> {
    let in_anchor = "a: &q {k: 1, s: []}\nb: *q\nm: {x: 1}\n";
    for (filter, expected) in [
        ("(.a.s[] | select(true) | .i) = 1", in_anchor),
        ("(.b.s[] | select(true) | .i) = 1", in_anchor),
        (
            "(.[] | .s[] | select(true) | .i) = 1",
            "a: &q {k: 1, s: []}\nb: *q\nm: {x: 1, s: []}\n",
        ),
    ] {
        let (output, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((output.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
