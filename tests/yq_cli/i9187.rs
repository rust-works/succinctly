//! #9187: after a `del` removes a sequence element, a later write that fans out (`.d[] |= f`,
//! `.d[].t |= f`, `sort_keys(.d[])`, `sort_keys(..)`) leaves each survivor its own tag, anchor,
//! quotes and comment. Such a write is no static target, so the write analysis gave up on the whole
//! pipe, `del` included, and the reconcile fell back to positional lockstep: every survivor printed
//! the presentation of the slot it moved into. The static `sort_keys(.d[0])` was right. Every row
//! was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (input, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

#[test]
fn a_fanned_out_write_after_a_del_keeps_each_survivors_tag_9187() -> Result<()> {
    let tagged = "d: [{t: !foo a}, {t: b}]\n";
    check(&[
        (tagged, "del(.d[0]) | sort_keys(..)", "d: [{t: b}]\n"),
        (tagged, "del(.d[0]) | sort_keys(.d[])", "d: [{t: b}]\n"),
        (tagged, "del(.d[0]) | .d[] |= sort_keys(.)", "d: [{t: b}]\n"),
        (tagged, "del(.d[0]) | .d[].t |= . + \"q\"", "d: [{t: bq}]\n"),
        (tagged, "del(.d[0]) | sort_keys(.d[0])", "d: [{t: b}]\n"),
        ("d: [!foo a, b]\n", "del(.d[0]) | sort_keys(..)", "d: [b]\n"),
        (
            "d: [{t: !!null z1}, {t: null}]\n",
            "del(.d[0]) | sort_keys(..)",
            "d: [{t: null}]\n",
        ),
    ])
}

#[test]
fn a_fanned_out_write_after_a_del_keeps_each_survivors_anchor_and_comment_9187() -> Result<()> {
    check(&[
        (
            "d:\n- t: &x a # one\n- t: b # two\n",
            "del(.d[0]) | sort_keys(..)",
            "d:\n  - t: b # two\n",
        ),
        (
            "d:\n- t: &x a # one\n  u: !foo 1\n- t: b # two\n  u: q # u2\n- t: c\n",
            "del(.d[1]) | .d[] |= .",
            "d:\n  - t: &x a # one\n    u: !foo 1\n  - t: c\n",
        ),
    ])
}

#[test]
fn a_fanned_out_write_after_a_del_of_a_key_keeps_each_survivors_presentation_9187() -> Result<()> {
    check(&[(
        "m:\n  a: 1 # ma\n  b: !bar 2 # mb\n  c: 3 # mc\n",
        "del(.m.a) | .m[] |= . + 1",
        "m:\n  b: !bar 3 # mb\n  c: 4 # mc\n",
    )])
}
