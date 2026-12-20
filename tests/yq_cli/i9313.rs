//! #9313: a metadata write that meets an alias node. yq's alias node takes no anchor, and a right
//! side that lands on one reads the alias's name, not the anchor's value.
//!
//! Every row is yq v4.53.3's answer.

use anyhow::Result;

use crate::run_yq_stdin;

const SCALAR: &str = "n: &z a\nm: *z\nk: c\n";
const MAP: &str = "n: &z {p: 1}\nm: *z\nk: c\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (*out, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn an_anchor_write_to_an_alias_is_dropped_9313() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".m anchor = \"q\"", SCALAR),
        (".m anchor = \"\"", SCALAR),
        (".m anchor = \"a b\"", SCALAR),
        (".m anchor |= .", SCALAR),
        (".m anchor |= \"q\"", SCALAR),
        ("(.m, .k) anchor = \"q\"", "n: &z a\nm: *z\nk: &q c\n"),
    ];
    check(SCALAR, rows)
}

#[test]
fn a_dropped_anchor_write_still_runs_its_right_side_9313() -> Result<()> {
    for filter in [".m anchor = error(\"x\")", ".m anchor |= error(\"x\")"] {
        let (stdout, code) = run_yq_stdin(filter, SCALAR, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}

#[test]
fn a_right_side_on_an_alias_reads_its_name_9313() -> Result<()> {
    let m_z = "n: &z a\nm: *z # z\nk: c\n";
    let k_z = "n: &z a\nm: *z\nk: c # z\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".m line_comment |= .", m_z),
        (".m line_comment |= (.)", m_z),
        (".m line_comment = .m", m_z),
        (".k line_comment = .m", k_z),
        (".k line_comment = (.m | .)", k_z),
        (".k line_comment = .n", "n: &z a\nm: *z\nk: c # a\n"),
        (".m head_comment |= .", "n: &z a\nm: *z\n# z\nk: c\n"),
        (".[] line_comment |= .", "n: &z a # a\nm: *z # z\nk: c # c\n"),
        ("select(true) | .m line_comment |= .", m_z),
        (".m as $x | .k line_comment = .m", k_z),
        (".k line_comment = .m?", k_z),
    ];
    check(SCALAR, rows)
}

#[test]
fn a_key_of_an_alias_member_reads_as_itself_9313() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("(.m | key) head_comment |= .", "n: &z a\n# m\nm: *z\nk: c\n"),
        ("(.m | key) foot_comment |= .", "n: &z a\nm: *z\n# m\n\nk: c\n"),
        ("(.[] | key) head_comment |= .", "# n\nn: &z a\n# m\nm: *z\n# k\nk: c\n"),
    ];
    check(SCALAR, rows)
}

/// The text is the key in these two slots as well; only where the line comment lands differs
/// from yq, which puts it after the next line.
#[test]
fn a_key_line_comment_of_an_alias_member_is_the_key_9313() -> Result<()> {
    for slot in ["line_comment", "comments"] {
        let filter = format!("(.m | key) {slot} |= .");
        let (stdout, code) = run_yq_stdin(&filter, SCALAR, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert!(stdout.contains("m: *z # m\n"), "{filter}: {stdout}");
    }
    Ok(())
}

#[test]
fn a_right_side_that_iterates_reads_each_alias_by_name_9313() -> Result<()> {
    let rows: &[(&str, &str)] = &[(".k line_comment = .l[]", "n: &z a\nl: [*z]\nk: c # z\n")];
    check("n: &z a\nl: [*z]\nk: c\n", rows)
}

#[test]
fn a_right_side_through_an_alias_reads_the_anchored_node_9313() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".m line_comment |= .p", "n: &z {p: 1}\nm: *z # 1\nk: c\n"),
        (".k line_comment = .m.p", "n: &z {p: 1}\nm: *z\nk: c # 1\n"),
        (".m line_comment |= .", "n: &z {p: 1}\nm: *z # z\nk: c\n"),
        (".k line_comment = .m", "n: &z {p: 1}\nm: *z\nk: c # z\n"),
    ];
    check(MAP, rows)
}

/// A head or foot text onto an alias of a mapping is refused, as `head_comment = "q"` there is
/// (#2796); yq writes it on the line after the alias.
#[test]
fn a_head_on_an_alias_of_a_mapping_is_refused_9313() -> Result<()> {
    for filter in [".m head_comment |= .", ".m head_comment = \"q\""] {
        let (stdout, code) = run_yq_stdin(filter, MAP, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}
