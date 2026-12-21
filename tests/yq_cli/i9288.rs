//! #9288, first row: a member merged through a mapping that itself merges stays a merged member
//! after the anchor it comes from is removed or replaced. Such a member is read through the `<<`
//! the mapping's value keeps, so it is not listed there, and it was dropped: a later write then added
//! an own key to that mapping and reached nothing else.
//!
//! Every `-o=json` row is yq v4.53.3's answer.

use anyhow::Result;

use crate::run_yq_stdin;

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn a_merge_of_a_merge_follows_a_removed_anchor_9288() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | .m.p = 9", r#"{"e":{"p":9,"q":2},"m":{"p":9,"q":2},"c":{"p":9,"q":2}}"#),
        ("del(.a) | .m.p += 1", r#"{"e":{"p":2,"q":2},"m":{"p":2,"q":2},"c":{"p":2,"q":2}}"#),
        ("del(.a) | .m.q |= . + 1", r#"{"e":{"p":1,"q":3},"m":{"p":1,"q":3},"c":{"p":1,"q":3}}"#),
        ("del(.a) | del(.m.p)", r#"{"e":{"q":2},"m":{"q":2},"c":{"q":2}}"#),
        ("del(.a) | .m[] = 9", r#"{"e":{"p":9,"q":9},"m":{"p":9,"q":9},"c":{"p":9,"q":9}}"#),
        ("del(.a) | del(.c) | .m.p = 9", r#"{"e":{"p":9,"q":2},"m":{"p":9,"q":2}}"#),
    ];
    check(
        "a: &x {p: 1, q: 2}\ne: &y {<<: *x}\nm: {<<: *y}\nc: *x\n",
        rows,
    )
}

#[test]
fn later_writes_and_earlier_edits_follow_too_9288() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(.a) | .m.p = 9 | .c.p = 4", r#"{"e":{"p":4,"q":2},"m":{"p":4,"q":2},"c":{"p":4,"q":2}}"#),
        (".a.p = 7 | del(.a) | .m.p += 1", r#"{"e":{"p":8,"q":2},"m":{"p":8,"q":2},"c":{"p":8,"q":2}}"#),
        // Assigning over the anchor edits it where it is, as it did before.
        (r#".a = {"p": 8} | .m.p = 9"#, r#"{"a":{"p":9},"e":{"p":9},"m":{"p":9},"c":{"p":9}}"#),
    ];
    check(
        "a: &x {p: 1, q: 2}\ne: &y {<<: *x}\nm: {<<: *y}\nc: *x\n",
        rows,
    )
}
