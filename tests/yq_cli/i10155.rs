//! #10155: inside `with` or `|=`, a `del` or a `=` over `.. | select(tag == "!!str")` read the tag of a
//! value, which is `!!str` for a date and for `!foo x`, and so deleted or overwrote nodes yq keeps.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const LIST: &str = "- {a: 1, d: 2020-01-01, s: k}\n- {a: 2, d: x, s: {t: z, u: 2021-01-01}}\n";
const COMMENTED: &str =
    "m: # top\n  d: 2020-01-01 # when\n  s: k # what\n  # above\n  l:\n    - v\n    - 2021-01-01\n    - w\nn: {d: 2022-01-01, s: q}\n";
const TAGGED: &str = "m:\n  a: !foo {x: !foo 1, y: b}\n  c: !foo z\nn: !foo {p: !foo q, r: s}\n";

/// (filter, stdin, yq's stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    ("with(.[]; del(.. | select(tag == \"!!str\")))", LIST, "- {a: 1, d: 2020-01-01}\n- {a: 2, s: {u: 2021-01-01}}\n"),
    ("with(.[]; del(.. | select(tag == \"!!timestamp\")))", LIST, "- {a: 1, s: k}\n- {a: 2, d: x, s: {t: z}}\n"),
    ("with(.[]; (.. | select(tag == \"!!str\")) = \"Z\")", LIST, "- {a: 1, d: 2020-01-01, s: Z}\n- {a: 2, d: Z, s: {t: Z, u: 2021-01-01}}\n"),
    (".[] |= ((.. | select(tag == \"!!timestamp\")) = \"Z\")", LIST, "- {a: 1, d: Z, s: k}\n- {a: 2, d: x, s: {t: z, u: Z}}\n"),
    (".[] |= del(.. | select(tag == \"!!str\"))", LIST, "- {a: 1, d: 2020-01-01}\n- {a: 2, s: {u: 2021-01-01}}\n"),
    ("with(.[]; del(.. | select(type == \"!!str\")))", LIST, "- {a: 1, d: 2020-01-01}\n- {a: 2, s: {u: 2021-01-01}}\n"),
    ("with(.; del(.. | select(\"!!str\" == tag)))", LIST, "- {a: 1, d: 2020-01-01}\n- {a: 2, s: {u: 2021-01-01}}\n"),
    ("with(.[]; del(.. | select(tag != \"!!map\") | select(tag == \"!!str\")))", LIST, "- {a: 1, d: 2020-01-01}\n- {a: 2, s: {u: 2021-01-01}}\n"),
    ("with(.[]; del(.. | select(tag == \"!!str\" or tag == \"!!timestamp\")))", LIST, "- {a: 1}\n- {a: 2, s: {}}\n"),
    ("[with(.[]; del(.. | select(tag == \"!!str\")))]", LIST, "- - {a: 1, d: 2020-01-01}\n  - {a: 2, s: {u: 2021-01-01}}\n"),
    (". | with(.[]; del(.. | select(tag == \"!!str\")))", LIST, "- {a: 1, d: 2020-01-01}\n- {a: 2, s: {u: 2021-01-01}}\n"),
    ("with(.[]; del(.. | select(tag == \"!!str\"))) | .[1].s", LIST, "{u: 2021-01-01}\n"),
    ("with(.m; del(.. | select(tag == \"!!str\")))", COMMENTED, "m: # top\n  d: 2020-01-01 # when\n  # above\n  l:\n    - 2021-01-01\nn: {d: 2022-01-01, s: q}\n"),
    ("with(.m; (.. | select(tag == \"!!str\")) = \"Z\")", COMMENTED, "m: # top\n  d: 2020-01-01 # when\n  s: Z # what\n  # above\n  l:\n    - Z\n    - 2021-01-01\n    - Z\nn: {d: 2022-01-01, s: q}\n"),
    ("with(.m; with(.l; del(.. | select(tag == \"!!timestamp\"))))", COMMENTED, "m: # top\n  d: 2020-01-01 # when\n  s: k # what\n  # above\n  l:\n    - v\n    - w\nn: {d: 2022-01-01, s: q}\n"),
    ("with((.m, .n); del(.. | select(tag == \"!!str\")))", COMMENTED, "m: # top\n  d: 2020-01-01 # when\n  # above\n  l:\n    - 2021-01-01\nn: {d: 2022-01-01}\n"),
    ("with(.m; (.. | select(tag == \"!!timestamp\")) = 5)", COMMENTED, "m: # top\n  d: 5 # when\n  s: k # what\n  # above\n  l:\n    - v\n    - 5\n    - w\nn: {d: 2022-01-01, s: q}\n"),
    ("with(.m; del(.. | select(tag == \"!foo\")))", TAGGED, "m: {}\nn: !foo {p: !foo q, r: s}\n"),
    ("with(.m; (.. | select(tag == \"!foo\")) = 7)", TAGGED, "m:\n  a: !foo 7\n  c: !foo 7\nn: !foo {p: !foo q, r: s}\n"),
    ("with(.m; (.. | select(tag == \"!!str\")) = \"Z\")", "m: {0x1F: k, 7: 2020-01-01}\nn: q\n", "m: {0x1F: Z, 7: 2020-01-01}\nn: q\n"),
    ("with(.c; del(.. | select(tag == \"!!str\")))", "a: !foo b\nc: {d: [e, !foo f]}\n", "a: !foo b\nc: {d: [!foo f]}\n"),
];

/// Rows that still run as written, and match yq there: an updated node that is selected itself, is a
/// scalar or is listed twice, a document with an alias, a condition on more than the tag, a write
/// after an earlier stage, and a document where the value has the right tags.
#[rustfmt::skip]
const AS_WRITTEN: &[(&str, &str, &str)] = &[
    ("with(.m; del(.. | select(tag != \"!!str\")))", COMMENTED, "n: {d: 2022-01-01, s: q}\n"),
    ("with(.m; del(.. | select(tag == \"!!str\")))", "m: {a: 1, s: k}\n", "m: {a: 1}\n"),
    ("with(.a; del(.. | select(tag == \"!!str\")))", "a: k\nb: {c: q}\n", "b: {c: q}\n"),
    ("with(.a; (.. | select(tag == \"!!str\")) = \"Z\")", "a: k\nd: 2020-01-01\n", "a: Z\nd: 2020-01-01\n"),
    ("with(.z; del(.. | select(tag == \"!!str\")))", "x: &x {s: v}\ny: *x\nz: {p: q, i: 1}\n", "x: &x {s: v}\ny: *x\nz: {i: 1}\n"),
    ("with((.m, .m); del(.. | select(tag == \"!!str\")))", "m: {s: k, i: 1}\nd: 2020-01-01\n", "m: {i: 1}\nd: 2020-01-01\n"),
    ("with(.m; del(.. | select(tag == \"!!str\" and . == \"k\")))", "m: {s: k, i: 1}\nd: 2020-01-01\n", "m: {i: 1}\nd: 2020-01-01\n"),
    (".m.d = \"2020-01-01\" | with(.m; del(.. | select(tag == \"!!str\")))", "m: {s: k}\n", "m: {}\n"),
];

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (filter, stdin, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, stdin, &[])?;
        assert_eq!(
            (code, out.as_str()),
            (0, *want),
            "{filter} over {stdin:?}: {err}"
        );
    }
    Ok(())
}

#[test]
fn a_recursive_tag_select_in_an_update_reads_the_tags_of_the_document_10155() -> Result<()> {
    check(ROWS)
}

#[test]
fn a_recursive_tag_select_that_may_answer_the_updated_node_runs_as_written_10155() -> Result<()> {
    check(AS_WRITTEN)
}
