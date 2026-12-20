//! #9334: an update body (`|=`) that writes and then gives nothing dropped the writes before the
//! stage that gave nothing. yq changes the node as each stage runs, so those writes stay.
//!
//! Every row is yq v4.53.3's answer.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "m: {n: 3}\nl: [{q: 1}, {q: 2}]\nk: 1\n";
const UNCHANGED: &str = r#"{"m":{"n":3},"l":[{"q":1},{"q":2}],"k":1}"#;

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn writes_before_an_empty_stage_stay_9334() -> Result<()> {
    let n4 = r#"{"m":{"n":4},"l":[{"q":1},{"q":2}],"k":1}"#;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".m |= (.n = 4 | select(false))", n4),
        (".m |= (.n = 4 | select(.n == 3) | .o = 1)", n4),
        (".m |= (.n += 1 | select(false))", n4),
        (".m |= (.n |= . + 1 | select(false))", n4),
        (".m.n |= (. += 1 | select(false))", n4),
        (". |= (.m.n = 4 | select(false))", n4),
        (".m |= (.n = 4 | {\"a\": .n} | select(false))", n4),
        (".m |= (del(.n) | select(.n == 3))", r#"{"m":{},"l":[{"q":1},{"q":2}],"k":1}"#),
        (".k |= (. = 5 | select(false))", r#"{"m":{"n":3},"l":[{"q":1},{"q":2}],"k":5}"#),
        (".l[] |= (.q += 1 | select(.q == 2) | .z = 1)", r#"{"m":{"n":3},"l":[{"q":2,"z":1},{"q":3}],"k":1}"#),
        ("(.m, .m) |= (.n += 1 | select(.n == 4) | .o = 1)", r#"{"m":{"n":5,"o":1},"l":[{"q":1},{"q":2}],"k":1}"#),
        (".zz |= (.n = 4 | select(false))", r#"{"m":{"n":3},"l":[{"q":1},{"q":2}],"k":1,"zz":{"n":4}}"#),
        (".m |= (.n = 4 | select(false)) | .k = .m.n", r#"{"m":{"n":4},"l":[{"q":1},{"q":2}],"k":4}"#),
    ];
    check(rows)
}

#[test]
fn a_body_that_gives_nothing_before_any_write_leaves_the_target_9334() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".m |= select(false)", UNCHANGED),
        (".m |= (select(false) | .n = 4)", UNCHANGED),
        (".m += (.n = 4 | select(false))", UNCHANGED),
    ];
    check(rows)
}

#[test]
fn a_kept_write_reads_its_position_in_the_document_9334() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".m |= (.n |= key | select(false))", r#"{"m":{"n":"n"},"l":[{"q":1},{"q":2}],"k":1}"#),
        (".m |= (.n = key | select(false))", r#"{"m":{"n":"m"},"l":[{"q":1},{"q":2}],"k":1}"#),
        (".m |= (.n = 4 | select(key == \"x\") | .o = 1)", r#"{"m":{"n":4},"l":[{"q":1},{"q":2}],"k":1}"#),
    ];
    check(rows)
}

#[test]
fn every_way_a_body_writes_stays_9334() -> Result<()> {
    let n4 = r#"{"m":{"n":4},"l":[{"q":1},{"q":2}],"k":1}"#;
    let both = r#"{"m":{"n":4,"w":5},"l":[{"q":1},{"q":2}],"k":1}"#;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".m |= (setpath([\"n\"]; 4) | select(false))", n4),
        (". |= (.m | .n = 4 | select(false))", n4),
        (".m |= ((.n = 4, .w = 5) | select(false))", both),
        (".m |= ((.n = 4 | select(false)), (.w = 5 | select(false)))", both),
        (".m |= (.n as $v | .w = $v | select(false))", r#"{"m":{"n":3,"w":3},"l":[{"q":1},{"q":2}],"k":1}"#),
        (".l[] |= (.q |= . + 10 | select(false))", r#"{"m":{"n":3},"l":[{"q":11},{"q":12}],"k":1}"#),
    ];
    check(rows)
}

/// The second run must stop at the `select` the first one stopped at, a missing key included; `with`
/// reads its body the same way.
#[test]
fn a_select_that_gives_nothing_stops_the_body_9334() -> Result<()> {
    const ITEMS: &str = "l: [{n: 1, q: true}, {n: 2, q: false}, {n: 3}]\n";
    let only_false = r#"{"l":[{"n":9,"q":true},{"n":9,"q":false,"k":1},{"n":9}]}"#;
    let none = r#"{"l":[{"n":9,"q":true},{"n":9,"q":false},{"n":9}]}"#;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".q | not", only_false),
        (".q | . == null", none),
        (".q | length == 0", none),
        (".q | tag == \"!!null\"", none),
        (".q.r | not", none),
        (".q == null", r#"{"l":[{"n":9,"q":true},{"n":9,"q":false},{"n":9,"k":1}]}"#),
    ];
    for (condition, out) in rows {
        for filter in [
            format!(".l[] |= (.n = 9 | select({condition}) | .k = 1)"),
            format!("with(.l[]; .n = 9 | select({condition}) | .k = 1)"),
        ] {
            let (stdout, code) = run_yq_stdin(&filter, ITEMS, &["-o=json", "-I=0"])?;
            assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter}");
        }
    }
    Ok(())
}
