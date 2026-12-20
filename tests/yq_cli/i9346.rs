//! #9346: in a metadata write, the first node the right side gives decides the text, and a mapping
//! or sequence gives none. A later result does not stand in for it; only an absent path is passed
//! over.
//!
//! Every row is yq v4.53.3's answer.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "l: [[1], q]\nm: {p: 1}\ns: x\nk: c\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, k) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(
            (stdout.lines().last(), code),
            (Some(*k), 0),
            "{filter}: {stdout}"
        );
    }
    Ok(())
}

#[test]
fn a_container_first_gives_no_text_9346() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".k line_comment = .l[]", "k: c"),
        (".k line_comment = (.l, \"q\")", "k: c"),
        (".k line_comment = (.m, \"q\")", "k: c"),
        (".k line_comment = ([], \"q\")", "k: c"),
        (".k line_comment = ([1], \"q\")", "k: c"),
        (".k line_comment = ({\"a\": 1}, \"q\")", "k: c"),
        (".k line_comment = (.zz, .l, \"q\")", "k: c"),
        (".k line_comment = (.l | .[])", "k: c"),
        (".k line_comment = (.l[0], .s)", "k: c"),
        (".k line_comment |= ([1], \"q\")", "k: c"),
        (".k anchor = (.l, \"q\")", "k: c"),
        (".k style = (.l, \"double\")", "k: c"),
        (".k tag = (.l, \"!x\")", "k: c"),
    ];
    check(DOC, rows)
}

#[test]
fn an_absent_path_is_passed_over_and_an_earlier_scalar_wins_9346() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".k line_comment = (.zz, \"q\")", "k: c # q"),
        (".k line_comment = (.m.zz, \"q\")", "k: c # q"),
        (".k line_comment = (.zz[], \"q\")", "k: c # q"),
        (".k line_comment = (\"q\", .l)", "k: c # q"),
        (".k line_comment = (.s, .l)", "k: c # x"),
        (".k line_comment = .m[]", "k: c # 1"),
        (".k line_comment |= (.zz, \"q\")", "k: c # q"),
        (".k line_comment = ({}, \"q\")", "k: c # {}"),
    ];
    check(DOC, rows)
}

/// A container built from the input may be no node at all in yq, so it is passed over.
#[test]
fn a_container_built_from_an_absent_path_is_passed_over_9346() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".k line_comment = ((.zz | {\"a\": .}), \"q\")", "k: c # q"),
        (".k line_comment = ({\"a\": .zz}, \"q\")", "k: c # q"),
        (".k line_comment = ((.zz | . + [1]), \"q\")", "k: c # q"),
    ];
    check(DOC, rows)
}

/// The case the alias reading of #9313 reached.
#[test]
fn a_container_first_among_aliases_gives_no_text_9346() -> Result<()> {
    check(
        "n: &z [[1]]\nl: [[*z], *z]\nk: c\n",
        &[(".k line_comment = .l[]", "k: c")],
    )
}
