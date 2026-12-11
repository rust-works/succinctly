//! #8726: a write through an alias reaches the anchor's node when a step names a mapping key by a
//! number (`.m[0][0]` over `{0: *a}`) or a sequence index by a string (`.s["0"].p`), as yq reads
//! both. Every row is a live yq v4.53.3 capture (`-o=json -I=0`).

use anyhow::Result;

use crate::run_yq_stdin;

const KEYED: &str = "x: &a [1, 2]\nm: {0: *a}\n";
const QUOTED: &str = "x: &a [1, 2]\nm: {\"0\": *a}\n";
const LIST: &str = "x: &a {p: 1}\ns: [*a]\n";
const MERGED: &str = "b: &b {0: 1, 1: 2}\nm: {<<: *b}\n";
const DEEP: &str = "b: &b {0: {q: 1}}\nm: {<<: *b}\n";

/// (document, filter, what both print).
const ROWS: &[(&str, &str, &str)] = &[
    (KEYED, r".m[0][0] = 9", r#"{"x":[9,2],"m":{"0":[9,2]}}"#),
    (KEYED, r".m[0][0] += 1", r#"{"x":[2,2],"m":{"0":[2,2]}}"#),
    (
        KEYED,
        r".m[0][0] |= . + 1",
        r#"{"x":[2,2],"m":{"0":[2,2]}}"#,
    ),
    (KEYED, r".m[0][] |= 9", r#"{"x":[9,9],"m":{"0":[9,9]}}"#),
    (KEYED, r"del(.m[0][0])", r#"{"x":[2],"m":{"0":[2]}}"#),
    (QUOTED, r".m[0][0] = 9", r#"{"x":[9,2],"m":{"0":[9,2]}}"#),
    (LIST, r#".s["0"].p = 9"#, r#"{"x":{"p":9},"s":[{"p":9}]}"#),
    (LIST, r".s.0.p = 9", r#"{"x":{"p":9},"s":[{"p":9}]}"#),
    (LIST, r#".s["-1"].p = 9"#, r#"{"x":{"p":9},"s":[{"p":9}]}"#),
    (LIST, r#".s["0x0"].p = 9"#, r#"{"x":{"p":9},"s":[{"p":9}]}"#),
    (LIST, r#".s["0"][] = 7"#, r#"{"x":{"p":7},"s":[{"p":7}]}"#),
    (LIST, r#"del(.s["0"].p)"#, r#"{"x":{},"s":[{}]}"#),
    (
        LIST,
        r#"setpath(["s", "0", "p"]; 9)"#,
        r#"{"x":{"p":9},"s":[{"p":9}]}"#,
    ),
    (
        MERGED,
        r".m[0] = 5",
        r#"{"b":{"0":5,"1":2},"m":{"0":5,"1":2}}"#,
    ),
    (
        MERGED,
        r".m[0] += 5",
        r#"{"b":{"0":6,"1":2},"m":{"0":6,"1":2}}"#,
    ),
    (
        MERGED,
        r"del(.m[0])",
        r#"{"b":{"0":1,"1":2},"m":{"0":1,"1":2}}"#,
    ),
    (
        MERGED,
        r"del(.m[0], .m[1])",
        r#"{"b":{"0":1,"1":2},"m":{"0":1,"1":2}}"#,
    ),
    (DEEP, r"del(.m[0].q)", r#"{"b":{"0":{}},"m":{"0":{}}}"#),
    (
        DEEP,
        r".m[0].q = 3",
        r#"{"b":{"0":{"q":3}},"m":{"0":{"q":3}}}"#,
    ),
];

#[test]
fn a_step_read_by_the_containers_kind_writes_the_anchor() -> Result<()> {
    for &(doc, filter, expected) in ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (expected, 0), "{filter} on {doc}");
    }
    Ok(())
}
