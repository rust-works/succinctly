//! #9348: a line comment written to the key of an alias member stays on the alias line.
//!
//! This is a recorded divergence (ADR-0018 rule 4(b), docs/compliance/yq/limitations.md): yq
//! v4.53.3 holds the text for a later line, and discards it when nothing follows or the next entry
//! has a line comment of its own. Each row's comment is yq's answer, captured live.

use anyhow::Result;

use crate::run_yq_stdin;

const SET: &str = r#"(.m | key) line_comment = "q""#;

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(filter, doc, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {doc:?}");
    }
    Ok(())
}

#[test]
fn a_written_key_line_comment_of_an_alias_member_is_not_discarded_9348() -> Result<()> {
    assert_rows(&[
        // yq: `n: &z a` / `m: *z`, the text is gone.
        (SET, "n: &z a\nm: *z\n", "n: &z a\nm: *z # q\n"),
        // yq: `k: c # old`, the text is gone.
        (
            SET,
            "n: &z a\nm: *z\nk: c # old\n",
            "n: &z a\nm: *z # q\nk: c # old\n",
        ),
    ])
}

#[test]
fn a_written_key_line_comment_of_an_alias_member_does_not_move_9348() -> Result<()> {
    assert_rows(&[
        // yq: `m: *z` / `k: c # q`.
        (SET, "n: &z a\nm: *z\nk: c\n", "n: &z a\nm: *z # q\nk: c\n"),
        // yq: `k: # q` above `j: c`.
        (
            SET,
            "n: &z a\nm: *z\nk:\n  j: c\n",
            "n: &z a\nm: *z # q\nk:\n  j: c\n",
        ),
        // yq: `k: d # q`.
        (
            r#"(.s[0].m | key) line_comment = "q""#,
            "n: &z a\ns:\n  - m: *z\n  - c\nk: d\n",
            "n: &z a\ns:\n  - m: *z # q\n  - c\nk: d\n",
        ),
        // yq: `# q` above and below `m: *z`, then `k: c # q`.
        (
            r#"(.m | key) comments = "q""#,
            "n: &z a\nm: *z\nk: c\n",
            "n: &z a\n# q\nm: *z # q\n# q\n\nk: c\n",
        ),
        // yq: `m: *z` / `k: c # k`.
        (
            "((.m | key), (.k | key)) line_comment |= .",
            "n: &z a\nm: *z\nk: c\n",
            "n: &z a\nm: *z # m\nk: c # k\n",
        ),
    ])
}
