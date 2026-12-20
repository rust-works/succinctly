//! #9371: an update body that replaced or merged into a mapping holding `<<: *x` wrote the
//! merged members' new values to the anchor `x`: `.m |= (.e *= {"p": 5})` changed `x.p`. yq
//! writes them on the mapping itself, as the same write without the body does. Every expected
//! output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "x: &x {p: 1}\nm: {n: 3, e: {<<: *x, q: 1}}\nz: *x\n";
const LIST: &str =
    "x: &x {p: 1}\ny: &y {p: 2, r: [1]}\nm: {n: 3, e: {<<: [*x, *y], q: 1}}\nz: *x\n";

/// (document, filter, stdout). The reads at the end keep the rows clear of the order of
/// `.m.e`'s keys, which is not yq's.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (DOC, r#"(.m |= (.e *= {"p": 5})) | [.x.p, .m.e.p, .z.p]"#, "[1,5,1]\n"),
    (DOC, r#"(.m |= (.e += {"p": 5})) | [.x.p, .m.e.p, .z.p]"#, "[1,5,1]\n"),
    (DOC, r#"(with(.m; .e *= {"p": 5})) | [.x.p, .m.e.p, .z.p]"#, "[1,5,1]\n"),
    (DOC, r#"(.m |= .e *= {"p": 5}) | [.x.p, .m.e.p, .z.p]"#, "[1,5,1]\n"),
    (DOC, r#"(.m |= (.e = {"p": 5})) | [.x.p, .m.e.p, .z.p]"#, "[1,5,1]\n"),
    (DOC, r#"(.m |= (.e = .e * {"p": 5})) | [.x.p, .m.e.p, .z.p]"#, "[1,5,1]\n"),
    (DOC, r#"(.m |= (.e |= . * {"p": 5})) | [.x.p, .m.e.p, .z.p]"#, "[1,5,1]\n"),
    (DOC, r#"(.m |= (.e |= (. *= {"p": 5}))) | [.x.p, .m.e.p, .z.p]"#, "[1,5,1]\n"),
    (DOC, r#"(.m |= (.n = 4 | .e *= {"p": 5})) | [.x.p, .m.e.p, .z.p]"#, "[1,5,1]\n"),
    (DOC, r#"(.m |= (.e *= {"p": 5} | .n = 9)) | [.x.p, .m.e.p, .z.p]"#, "[1,5,1]\n"),
    (DOC, r#"(.m |= (.e = {"p": 5} | .e.p = 6)) | [.x.p, .m.e.p, .z.p]"#, "[1,6,1]\n"),
    (DOC, r#"(.m |= (select(.n == 3) | .e *= {"p": 5})) | [.x.p, .m.e.p, .z.p]"#, "[1,5,1]\n"),
    (DOC, r#"(.m |= (.e *=? {"p": 5})) | [.x.p, .m.e.p, .z.p]"#, "[1,1,1]\n"),
    (DOC, "(.m |= (.e.p = 5)) | [.x.p, .m.e.p, .z.p]", "[5,5,5]\n"),
    (DOC, "(.m |= (.e |= (.p = 8))) | [.x.p, .m.e.p, .z.p]", "[8,8,8]\n"),
    (LIST, r#"(.m |= (.e += {"p": 5})) | [.x.p, .y.p, .m.e.p, .z.p]"#, "[1,2,5,1]\n"),
    (LIST, r#"(.m |= (.n = 4 | .e *=? {"p": 5} | .e.p = 6)) | [.x.p, .y.p, .m.e.p, .z.p]"#, "[1,6,6,1]\n"),
];

#[test]
fn an_update_body_leaves_the_anchor_behind_a_merge_key_alone_9371() -> Result<()> {
    for (doc, filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
