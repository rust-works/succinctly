//! #9475 follow-up: bare-write right sides, iterating / negative-index / missing-key /
//! list-padding targets, and metadata writes behind a navigation or inside `map` / `|=`.
//! Every expected output is yq v4.53.3's answer, except the guarded rows that stay dropped.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "n: 5\ns: [4, 6]\nm: {p: 1, q: [2]}\n";
const BLOCK_SEQ: &str = "s:\n  - 4\n  - 6\nn: 5\n";
const BLOCK_MAP: &str = "m:\n  p: 1\n  q: [2]\n";
const BLOCK_ITEMS: &str = "a:\n  - p: 1\n    q: [2]\n  - p: 3\n    q: [4]\n";
const ALIASED_MAP: &str = "x: &x 1\nm:\n  p: 1\n  q: [2]\n  r: *x\n";

fn check(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter}");
    }
    Ok(())
}

#[rustfmt::skip]
const BARE_WRITE_YAML: &[(&str, &str)] = &[
    (".n line_comment = (.s[0] = 9)", "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (".n head_comment = (.s[0] = 9)", "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (".n foot_comment = (.s[0] = 9)", "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (".n comments = (.s[0] = 9)", "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (".n tag = (.s[0] = 9)", "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (".n style = (.s[0] = 9)", "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (".n anchor = (.s[0] = 9)", "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (".n line_comment = (.n = 9)", "n: 9\ns: [4, 6]\nm: {p: 1, q: [2]}"),
    (".n line_comment = (del(.s[0]))", "n: 5\ns: [6]\nm: {p: 1, q: [2]}"),
    (".n line_comment = (.s[0] += 1)", "n: 5\ns: [5, 6]\nm: {p: 1, q: [2]}"),
    (".n line_comment = (.s[0] = 9 | .s[1] = 8)", "n: 5\ns: [9, 8]\nm: {p: 1, q: [2]}"),
    (".n line_comment = (.s | .[0] = 9)", "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (".n line_comment = (.s[0] | . = 9)", "n: 5 # 9\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (".n line_comment = (.s | del(.[0]) | .[0])", "n: 5 # 6\ns: [6]\nm: {p: 1, q: [2]}"),
    (".n line_comment = (.zz = 9)", "n: 5\ns: [4, 6]\nm: {p: 1, q: [2]}"),
];

#[rustfmt::skip]
const NON_FIXED_BLOCK_SEQ_YAML: &[(&str, &str)] = &[
    (r#".s[] line_comment = (.s[0] = 9 | "c")"#, "s:\n  - 9 # c\n  - 6 # c\nn: 5"),
    (".s[] line_comment = (.n += 1 | .n)", "s:\n  - 4 # 6\n  - 6 # 6\nn: 6"),
    (r#".s[-1] line_comment = (.s[0] = 9 | "c")"#, "s:\n  - 9\n  - 6 # c\nn: 5"),
    (r#".s[-1] line_comment = (.s[-1] = 9 | "c")"#, "s:\n  - 4\n  - 9 # c\nn: 5"),
    (r#".s[5] line_comment = (.s[0] = 9 | "c")"#, "s:\n  - 9\n  - 6\n  - null\n  - null\n  - null\n  - null # c\nn: 5"),
    (".s[5] line_comment = (.s[0] = 9 | .s[0])", "s:\n  - 9\n  - 6\n  - null\n  - null\n  - null\n  - null # 9\nn: 5"),
];

#[rustfmt::skip]
const MISSING_KEY_YAML: &[(&str, &str)] = &[
    (r#".zz line_comment = (.s[0] = 9 | "c")"#, "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}\nzz: null # c"),
    (r#".zz tag = (.s[0] = 9 | "!!str")"#, "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}\nzz: \"null\""),
    (r#".zz style = (.s[0] = 9 | "double")"#, "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}\nzz: \"null\""),
    (r#".zz anchor = (.s[0] = 9 | "a")"#, "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}\nzz: &a null"),
    (".zz line_comment = (.s[0] = 9)", "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}\nzz: null"),
    (".zz line_comment = (.s[0] = 9 | .s[0])", "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}\nzz: null # 9"),
    (r#".zz line_comment = (del(.s[0]) | "c")"#, "n: 5\ns: [6]\nm: {p: 1, q: [2]}\nzz: null # c"),
];

#[rustfmt::skip]
const NAV_AND_MAP_YAML: &[(&str, &str)] = &[
    (r#".m | .p line_comment = (.q[0] = 9 | "c")"#, "p: 1 # c\nq: [9]"),
    (r#".m | .p tag = (.q[0] = 9 | "!!str")"#, "p: \"1\"\nq: [9]"),
    (r#".m | .p style = (.q[0] = 9 | "double")"#, "p: \"1\"\nq: [9]"),
    (".m | .p line_comment = (.q[0] = 9)", "p: 1\nq: [9]"),
    (".m | .p as $v | .p line_comment = (.q[0] = 9 | $v)", "p: 1 # 1\nq: [9]"),
    (r#".m | .q[0] = 5 | .p line_comment = (.q[0] += 1 | "c")"#, "p: 1 # c\nq: [6]"),
];

#[rustfmt::skip]
const ITEMS_YAML: &[(&str, &str)] = &[
    (r#".a | .[] | .p line_comment = (.q[0] = 9 | "c")"#, "p: 1 # c\nq: [9]\np: 3 # c\nq: [9]"),
    (r#".a | map(.p line_comment = (.q[0] = 9 | "c"))"#, "- p: 1 # c\n  q: [9]\n- p: 3 # c\n  q: [9]"),
    (r#".a |= map(.p line_comment = (.q[0] = 9 | "c"))"#, "a:\n  - p: 1 # c\n    q: [9]\n  - p: 3 # c\n    q: [9]"),
    (".a |= map(.p line_comment = (.q[0] += 1 | .q[0]))", "a:\n  - p: 1 # 3\n    q: [3]\n  - p: 3 # 3\n    q: [5]"),
    (r#".a |= map(.p tag = (.q[0] = 9 | "!!str"))"#, "a:\n  - p: \"1\"\n    q: [9]\n  - p: \"3\"\n    q: [9]"),
    (r#"with(.a; map(.p line_comment = (.q[0] = 9 | "c")))"#, "a:\n  - p: 1 # c\n    q: [9]\n  - p: 3 # c\n    q: [9]"),
];

#[rustfmt::skip]
const GUARDED_STILL_DROPPED_JSON: &[(&str, &str)] = &[
    (r#".s[] line_comment = (.s[3] = 1 | "c") | .s"#, "[4,6]"),
    (r#".s[-1] line_comment = (.s[3] = 1 | "c") | .s"#, "[4,6]"),
    (r#".s[-2] line_comment = (del(.s[1]) | "c") | .s"#, "[4,6]"),
    (r#".s[5] line_comment = (.s[-1] = 0 | "c") | .s[1]"#, "6"),
    (".zz line_comment = (.s[0] = 9 | (keys | length)) | .s", "[4,6]"),
    (".zz line_comment = (.s[0] = 9 | .zz) | .s", "[4,6]"),
    (".s[5] line_comment = (.s[0] = 9 | .s) | .s[0]", "4"),
    (r#".zz line_comment = (.m.p = length | "c") | .m.p"#, "1"),
    (r#".zz line_comment = (.n = keys | "c") | .n"#, "5"),
    (r#".zz line_comment = (.n = . | "c") | .n"#, "5"),
    (r#".s[5] line_comment = (.n = (.s | length) | "c") | .n"#, "5"),
    (r#".zz line_comment = (.m |= (.p = (parent | length)) | "c") | .m.p"#, "1"),
    (".n line_comment = (.s[0] | del(.)) | .s", "[4,6]"),
    (".n line_comment = (.m.p | del(.)) | .m", r#"{"p":1,"q":[2]}"#),
    (r#".zz[] line_comment = (.s[0] = 9 | "c") | .s"#, "[4,6]"),
    (r#".n[] line_comment = (.s[0] = 9 | "c") | .s"#, "[4,6]"),
    (r#".n.zz line_comment = (.s[0] = 9 | "c") | .s"#, "[4,6]"),
    (r#".m | .p line_comment = (.zz = 9 | "c") | .q"#, "[2]"),
    (r#".m | .p line_comment = (.q[0] = 9 | "c") | parent | .m.q"#, "[2]"),
    ("select(.n as $v | .n line_comment = (.s[0] = 9 | $v)) | .s", "[4,6]"),
    (r#"(.n | key) = (.s[0] = 9 | "k") | .s"#, "[4,6]"),
    (r#".m | (.p | key) = (.q[0] = 9 | "k") | .q"#, "[2]"),
];

#[test]
fn bare_write_rhs_keeps_its_writes_and_clears_slot() -> Result<()> {
    check(DOC, &[], BARE_WRITE_YAML)?;
    check(
        "n: 5 # old\ns: [4, 6]\n",
        &[],
        &[(".n line_comment = (.s[0] = 9)", "n: 5\ns: [9, 6]")],
    )?;
    check(
        "n: !!str 5\ns: [4, 6]\n",
        &[],
        &[(".n tag = (.s[0] = 9)", "n: 5\ns: [9, 6]")],
    )?;
    check(
        "n: \"hi\"\ns: [4, 6]\n",
        &[],
        &[(".n style = (.s[0] = 9)", "n: hi\ns: [9, 6]")],
    )
}

#[test]
fn non_fixed_targets_keep_safe_rhs_writes() -> Result<()> {
    check(BLOCK_SEQ, &[], NON_FIXED_BLOCK_SEQ_YAML)?;
    check(DOC, &[], MISSING_KEY_YAML)?;
    check(
        DOC,
        &["-o=json", "-I=0"],
        &[
            (
                r#".s[] tag = (.s[0] = 9 | "!!str")"#,
                r#"{"n":5,"s":["9","6"],"m":{"p":1,"q":[2]}}"#,
            ),
            (
                r#".m[] line_comment = (.m.p = 9 | "c")"#,
                r#"{"n":5,"s":[4,6],"m":{"p":9,"q":[2]}}"#,
            ),
            (
                r#".zz.ww line_comment = (.s[0] = 9 | "c")"#,
                r#"{"n":5,"s":[9,6],"m":{"p":1,"q":[2]},"zz":{"ww":null}}"#,
            ),
            (
                r#".zz tag = (.s[0] = 9 | "!!str")"#,
                r#"{"n":5,"s":[9,6],"m":{"p":1,"q":[2]},"zz":"null"}"#,
            ),
        ],
    )
}

#[test]
fn behind_nav_map_and_update_keep_rhs_writes() -> Result<()> {
    check(BLOCK_MAP, &[], NAV_AND_MAP_YAML)?;
    check(BLOCK_ITEMS, &[], ITEMS_YAML)?;
    check(
        DOC,
        &["-o=json", "-I=0"],
        &[
            (
                r#".m | .p tag = (.q[0] = 9 | "!!str")"#,
                r#"{"p":"1","q":[9]}"#,
            ),
            (
                r#".m |= (.p line_comment = (.q[0] = 9 | "c"))"#,
                r#"{"n":5,"s":[4,6],"m":{"p":1,"q":[9]}}"#,
            ),
        ],
    )?;
    check(
        ALIASED_MAP,
        &[],
        &[
            (
                r#".m |= (.p line_comment = (.q[0] = 9 | "c"))"#,
                "x: &x 1\nm:\n  p: 1 # c\n  q: [9]\n  r: *x",
            ),
            (
                r#".m |= (.p tag = (.q[0] = 9 | "!!str"))"#,
                "x: &x 1\nm:\n  p: \"1\"\n  q: [9]\n  r: *x",
            ),
        ],
    )
}

#[test]
fn guarded_non_fixed_and_non_root_shapes_stay_dropped() -> Result<()> {
    check(DOC, &["-o=json", "-I=0"], GUARDED_STILL_DROPPED_JSON)
}
