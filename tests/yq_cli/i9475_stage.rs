//! #9475 follow-up: metadata writes embedded inside a stage (`select`, binding source,
//! collection, comma, binary operand, fold input, string interpolation) and self-modifying
//! `head_comment =` / `foot_comment =` / `comments =` right sides.
//! Every expected output is yq v4.53.3's answer, except the guarded rows that stay dropped
//! or the unsupported container-foot refusal (#2796).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "n: 5\ns: [4, 6]\nm: {p: 1, q: [2]}\n";
const BLOCK_DOC: &str = "n: 5\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\nz: 9\n";
const BLOCK_MAP: &str = "m:\n  p: 1\n  q: [2]\nn: 5\n";
const ALIAS_DOC: &str = "a: &a {p: 1}\nb: *a\nn: 5\ns: [4, 6]\n";

fn check(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter}");
    }
    Ok(())
}

#[rustfmt::skip]
const EMBEDDED_STAGE_YAML: &[(&str, &str)] = &[
    (r#"select(.n line_comment = (.s[0] = 9 | "c"))"#, "n: 5 # c\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"select(.n tag = (.s[0] = 9 | "!!str"))"#, "n: \"5\"\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"select(.n style = (.s[0] = 9 | "double"))"#, "n: \"5\"\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"select(.n head_comment = (.s[0] = 9 | "c"))"#, "n: 5\n# c\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"select(.n line_comment = (.s[0] = 9 | .m.p = 8 | "c"))"#, "n: 5 # c\ns: [9, 6]\nm: {p: 8, q: [2]}"),
    (r#"select(.n line_comment = (.s[0] = 9 | "c") | .s[0] == 9)"#, "n: 5 # c\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"select(.n line_comment = (.s[0] = 9 | "c") | .s[0] == 4)"#, ""),
    (r#"select(.n tag = (.s[0] = 9 | "!!str") | .n == "5")"#, "n: \"5\"\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"select(.n line_comment = (.s[0] = 9 | "c") | (.n | line_comment) == "c")"#, "n: 5 # c\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    ("select(.n line_comment = (.s[0] = 9))", "n: 5\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"(.n line_comment = (.s[0] = 9 | "c")) as $x | ."#, "n: 5 # c\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"(.n line_comment = (.s[0] = 9 | "c")) as $x | .s"#, "[9, 6]"),
    (r#"(.n line_comment = (.s[0] = 9 | "c")) as $x | $x"#, "n: 5 # c\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"(.n head_comment = (.s[0] = 9 | "c")) as $x | $x"#, "n: 5\n# c\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"(.n style = (.s[0] = 9 | "double")) as $x | .n + 1"#, "6"),
    (r#"(.n tag = (.s[0] = 9 | "!!str")) as $x | [$x.n, .n, .s[0]]"#, "- \"5\"\n- \"5\"\n- 9"),
    (r#"[.n line_comment = (.s[0] = 9 | "c")]"#, "- n: 5 # c\n  s: [9, 6]\n  m: {p: 1, q: [2]}"),
    (r#"[.n tag = (.s[0] = 9 | "!!str")]"#, "- n: \"5\"\n  s: [9, 6]\n  m: {p: 1, q: [2]}"),
    (r#"[.n, (.n line_comment = (.s[0] = 9 | "c") | .n)]"#, "- 5 # c\n- 5 # c"),
    (r#"{"k": (.n line_comment = (.s[0] = 9 | "c"))}"#, "k:\n  n: 5 # c\n  s: [9, 6]\n  m: {p: 1, q: [2]}"),
    (r#"{"k": (.n tag = (.s[0] = 9 | "!!str"))}"#, "k:\n  n: \"5\"\n  s: [9, 6]\n  m: {p: 1, q: [2]}"),
    (r#"{"a": .m, "b": (.n line_comment = (.s[0] = 9 | "c") | .n)}"#, "a: {p: 1, q: [2]}\nb: 5 # c"),
    (r#"(.n line_comment = (.s[0] = 9 | "c")), .s"#, "n: 5 # c\ns: [9, 6]\nm: {p: 1, q: [2]}\n[9, 6]"),
    (r#".s, (.n line_comment = (.s[0] = 9 | "c"))"#, "[9, 6]\nn: 5 # c\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"(.n line_comment = (.s[0] = 9 | "c")) // ."#, "n: 5 # c\ns: [9, 6]\nm: {p: 1, q: [2]}"),
    (r#"(.n line_comment = (.s[0] = 9 | "c") | false) // .s[0]"#, "9"),
    (r#"(.n line_comment = (.s[0] = 9 | "c") | true) and (.s[0] == 9)"#, "true"),
    (r#"(.n line_comment = (.s[0] = 9 | "c") | false) or (.s[0] == 9)"#, "true"),
    (r#"(.n line_comment = (.s[0] = 9 | "c") | .n) + .s[0]"#, "14"),
    (r#"(.n tag = (.s[0] = 9 | "!!str") | .n) + "x""#, "5x"),
    (r#".n + (.n tag = (.s[0] = 9 | "!!str") | .n)"#, "55"),
    (r#"(.n line_comment = (.s[0] = 9 | "c") | .s[]) as $x ireduce (0; . + $x)"#, "15"),
    (r#""\(.n line_comment = (.s[0] = 9 | .n) | .n)-\(.s[0])""#, "5-9"),
    (r#".m line_comment = (.n line_comment = (.s[0] = 9 | "c") | "d")"#, "n: 5 # c\ns: [9, 6]\nm: {p: 1, q: [2]} # d"),
];

#[rustfmt::skip]
const EMBEDDED_STAGE_JSON: &[(&str, &str)] = &[
    (r#"select(.n tag = (.s[0] = 9 | "!!str"))"#, r#"{"n":"5","s":[9,6],"m":{"p":1,"q":[2]}}"#),
    (r#"select(.n tag = (.s[0] = 9 | "!!str") | .n == "5")"#, r#"{"n":"5","s":[9,6],"m":{"p":1,"q":[2]}}"#),
    (r#"(.n tag = (.s[0] = 9 | "!!str")) as $x | [$x.n, .n, .s[0]]"#, r#"["5","5",9]"#),
    (r#"[.n tag = (.s[0] = 9 | "!!str")]"#, r#"[{"n":"5","s":[9,6],"m":{"p":1,"q":[2]}}]"#),
    (r#"{"k": (.n tag = (.s[0] = 9 | "!!str"))}"#, r#"{"k":{"n":"5","s":[9,6],"m":{"p":1,"q":[2]}}}"#),
    (r#"(.n tag = (.s[0] = 9 | "!!str") | .n) + "x""#, r#""5x""#),
    (r#".n + (.n tag = (.s[0] = 9 | "!!str") | .n)"#, r#""55""#),
    (r#"(.n line_comment = (.s[0] = 9 | "c")) // ."#, r#"{"n":5,"s":[9,6],"m":{"p":1,"q":[2]}}"#),
];

#[rustfmt::skip]
const SELF_MODIFYING_COMMENT_YAML: &[(&str, &str)] = &[
    (r#".m head_comment = (.m = 9 | "c")"#, "n: 5\ns:\n  - 4\n  - 6\nm: 9\n# c\nz: 9"),
    (r#".m foot_comment = (.m = 9 | "c")"#, "n: 5\ns:\n  - 4\n  - 6\nm: 9\n# c\n\nz: 9"),
    (r#".m comments = (.m = 9 | "c")"#, "n: 5\ns:\n  - 4\n  - 6\nm: 9 # c\n# c\n\n# c\nz: 9"),
    (r#".m head_comment = (.m = {"z": 2} | "c")"#, "n: 5\ns:\n  - 4\n  - 6\nm:\n  # c\n  z: 2\nz: 9"),
    (r#".n head_comment = (.n = 9 | "c")"#, "n: 9\n# c\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\nz: 9"),
    (r#".n foot_comment = (.n = 9 | "c")"#, "n: 9\n# c\n\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\nz: 9"),
    (r#".n comments = (.n = 9 | "c")"#, "n: 9 # c\n# c\n\n# c\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\nz: 9"),
    (r#".n head_comment = (.n = {"a": 1} | "c")"#, "n:\n  # c\n  a: 1\ns:\n  - 4\n  - 6\nm:\n  p: 1\n  q: [2]\nz: 9"),
    (r#".s[0] head_comment = (.s[0] = 9 | "c")"#, "n: 5\ns:\n  # c\n  - 9\n  - 6\nm:\n  p: 1\n  q: [2]\nz: 9"),
    (r#".s[0] foot_comment = (.s[0] = 9 | "c")"#, "n: 5\ns:\n  - 9\n  # c\n\n  - 6\nm:\n  p: 1\n  q: [2]\nz: 9"),
    (r#".s[0] comments = (.s[0] = 9 | "c")"#, "n: 5\ns:\n  # c\n  - 9 # c\n  # c\n\n  - 6\nm:\n  p: 1\n  q: [2]\nz: 9"),
    (r#".s[] head_comment = (.s[0] = 9 | "c")"#, "n: 5\ns:\n  # c\n  - 9\n  # c\n  - 6\nm:\n  p: 1\n  q: [2]\nz: 9"),
    (r#".s[-1] head_comment = (.s[-1] = 9 | "c")"#, "n: 5\ns:\n  - 4\n  # c\n  - 9\nm:\n  p: 1\n  q: [2]\nz: 9"),
    (r#". head_comment = (. = {"a": 1} | "c")"#, "# c\na: 1"),
    (r#". foot_comment = (. = {"a": 1} | "c")"#, "a: 1\n# c"),
    (r#". comments = (. = {"a": 1} | "c")"#, "# c\na: 1\n# c"),
    (r#". head_comment = (. = 9 | "c")"#, "9"),
    (".m head_comment = (.m = 9)", "n: 5\ns:\n  - 4\n  - 6\nm: 9\nz: 9"),
];

#[rustfmt::skip]
const GUARDED_EMBEDDED_JSON: &[(&str, &str)] = &[
    // Missing-key / list-padding targets do not lift out of embedded stages.
    (r#"select(.zz line_comment = (.s[0] = 9 | "c")) | .s"#, "[4,6]"),
    (r#"(.s[5] line_comment = (.s[0] = 9 | "c")) as $x | .s"#, "[4,6]"),
    // Earlier copy of the metadata target blocks lifting the metadata write past it.
    (r#"{"a": .n, "b": (.n line_comment = (.s[0] = 9 | "c") | .n), "s": .s}"#, r#"{"a":5,"b":5,"s":[4,6]}"#),
    // Two separate inner writes inside an embedded metadata right side stay guarded.
    (r#"select(.n line_comment = ((.s[0] = 9 | "a") + (.m.p = 8 | "b"))) | .s"#, "[4,6]"),
    // Metadata write inside `=` RHS, embedded `as` body, or behind navigation stays guarded.
    (r#".n = (.m line_comment = (.s[0] = 9 | "c") | .s[0]) | .s"#, "[4,6]"),
    (r#"select((1 as $x | .n line_comment = (.s[0] = 9 | "c"))) | .s"#, "[4,6]"),
    (r#"select(.m | .p line_comment = (.q[0] = 9 | "c")) | .m.q"#, "[2]"),
    (r#".m | [.p line_comment = (.q[0] = 9 | "c")] | .[0].q"#, "[2]"),
    // Self-modifying comment write cannot replace an ancestor or delete the target.
    (r#".m.p head_comment = (.m = 9 | "c") | .m.p"#, "1"),
    (r#".m head_comment = (del(.m) | "c") | .m.p"#, "1"),
];

#[test]
fn embedded_metadata_writes_keep_rhs_writes_and_effects() -> Result<()> {
    check(DOC, &[], EMBEDDED_STAGE_YAML)?;
    check(DOC, &["-o=json", "-I=0"], EMBEDDED_STAGE_JSON)?;
    check(
        BLOCK_MAP,
        &[],
        &[
            (
                r#".m | select(.p line_comment = (.q[0] = 9 | "c"))"#,
                "p: 1 # c\nq: [9]",
            ),
            (
                r#".m | (.p line_comment = (.q[0] = 9 | "c")) as $x | ."#,
                "p: 1 # c\nq: [9]",
            ),
        ],
    )?;
    check(
        ALIAS_DOC,
        &[],
        &[(
            r#"select(.n line_comment = (.a.p = 9 | "c"))"#,
            "a: &a {p: 9}\nb: *a\nn: 5 # c\ns: [4, 6]",
        )],
    )?;
    check(
        "n: 1\ns: [1]\n---\nn: 5\ns: [4, 6]\n",
        &["-o=json", "-I=0"],
        &[(
            r#"select(.n line_comment = (.s[0] = 9 | "c") | ((.n | line_comment) == "" or (.n | line_comment) == "c")) | di"#,
            "0\n1",
        )],
    )
}

#[test]
fn self_modifying_head_foot_comments_keep_rhs_writes() -> Result<()> {
    check(BLOCK_DOC, &[], SELF_MODIFYING_COMMENT_YAML)?;
    check(
        DOC,
        &["-o=json", "-I=0"],
        &[
            (
                r#".m head_comment = (.m = 9 | "c")"#,
                r#"{"n":5,"s":[4,6],"m":9}"#,
            ),
            (
                r#".n foot_comment = (.n = {"a": 1} | "c")"#,
                r#"{"n":{"a":1},"s":[4,6],"m":{"p":1,"q":[2]}}"#,
            ),
        ],
    )?;
    // Under YAML, lifting `.n = {"a": 1}` exposes the container target so `#2796` refuses
    // instead of silently dropping the write or misplacing the foot comment.
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(r#".n foot_comment = (.n = {"a": 1} | "c")"#, DOC, &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    assert!(stderr.contains("foot_comment = ..."), "{stderr}");
    Ok(())
}

#[test]
fn guarded_embedded_and_alias_metadata_writes_stay_dropped() -> Result<()> {
    check(DOC, &["-o=json", "-I=0"], GUARDED_EMBEDDED_JSON)?;
    check(
        ALIAS_DOC,
        &["-o=json", "-I=0"],
        &[
            (
                r#"{"x": .a, "y": (.b line_comment = (.n = 9 | "c") | .b), "n": .n}"#,
                r#"{"x":{"p":1},"y":{"p":1},"n":5}"#,
            ),
            (r#".a head_comment = (.a = 9 | "c") | .a.p"#, "1"),
            (r#"select(.b anchor = (.n = 9 | "q")) | .n"#, "5"),
        ],
    )
}
