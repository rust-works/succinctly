//! #8199: empty-LHS assignments in read-only contexts (`--eval-all` `[...]` and `as`),
//! empty-iterating `select(tag/key/path/line/as)` under `--eval-all`, `..` / `[] | ..`, and
//! `#9361` unexpanded `<<: *list` merges. Every row is verified against yq v4.53.3.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const B2: &str = "b: 2\n";
const B2Z: &str = "b: 2\nzz: []\n";
const BS: &str = "b: 2\n---\nb: 3\n";
const ZE: &str = "b: 2\nzz: []\n---\nb: 3\nzz: []\n";
const ZN: &str = "b: 2\nzz: null\n---\nb: 3\nzz: null\n";
const H1: &str = "zz: [1]\nb: 2\n";
const H2: &str = "b: 2\n---\nzz: [1]\nb: 3\n";
const H2O: &str = "b: 2\nzz: []\n---\nzz: [3]\nb: 3\n";
const HEA: &str = "zz: [1]\nb: 2\n---\nb: 3\n";
const HZ1: &str = "zz: 1\nb: 2\n---\nb: 3\n";
const HD2: &str = "b: 2\n---\nzz: 1\n";
const MS: &str = "a: &a {zz: 1}\nb: &b [*a]\nm: {<<: *b}\n";
const ML: &str = "a: &a {zz: [1]}\nb: &b [*a]\nm: {<<: *b}\n";
const EB: &str = "Error: b";
const EX: &str = "Error: x";
const IDX: &str = "Cannot index array with string";
const T: bool = true;
const F: bool = false;

/// `(input, filter, output)` under `--eval-all`; `$R` -> `(.b | key | error(.))`, `$E` -> `error("x")`.
const EA_OK: &[(&str, &str, &str)] = &[
    (B2, "[(.zz[] | select(. == 1)) = $R] | .[0]", B2),
    (BS, "[(.zz[] | select(. == 1)) = $R]", "- b: 2\n- b: 3\n"),
    (BS, "((.zz[] | select(. == 1)) = $R) as $x | $x", BS),
    (B2, r#"[(.zz[] | select(tag == "!!int")) = $R] | .[0]"#, B2),
    (B2, "[(.zz | .. | select(. == 1)) = $E] | .[0]", B2),
    (B2, "[(.zz | select(true)) = $E]", "- b: 2\n"),
    (B2, "[(.zz[] | select(. == 1)) |= $R] | .[0]", B2),
    (B2Z, "[(.zz[] | select(. == 1)) = $R] | .[0]", B2Z),
    (BS, r#"(.zz[] | select(tag == "!!int")) = $R"#, ZE),
    (BS, r#"(.zz[] | select(key == "x")) = $R"#, ZE),
    (BS, r#"(.zz[] | select(path == ["zz", 0])) = $R"#, ZE),
    (BS, "(.zz[] | select(line == 1)) = $R", ZE),
    (BS, "(.zz[] | . as $v | select($v == 1)) = $R", ZE),
    (BS, "(.zz[] | . as $v | select($v == 1)) = $E", ZE),
    (BS, r#"(.zz[] | select(error("s"))) = $R"#, ZE),
    (BS, "(.zz | .. | select(. == 1)) = $R", ZN),
    (BS, "(.zz[] | .. | select(. == 1)) = $R", ZE),
];

/// `(input, filter, output)` without `--eval-all`.
const PLAIN_OK: &[(&str, &str, &str)] = &[
    (B2, "((.zz[] | select(. == 1)) = $R) as $x | $x", B2),
    (B2, "((.zz | .. | select(. == 1)) = $E) as $x | $x", B2),
    (BS, "(.zz | .. | select(. == 1)) = $E", ZN),
    ("zz: 3\n", "(.zz | .. | select(. == 1)) = $E", "zz: 3\n"),
    (B2, "(.zz[] | .. | select(. == 1)) = .b", B2Z),
    (B2, "(.zz[] | .. | select(. == 1)) = $E", B2Z),
    (B2, "(.zz[] | ..) = 5", B2Z),
    (B2, "(.zz[] | ..) = $E", B2Z),
    (B2, "(.zz[] | ..) |= 5", B2Z),
    (B2, r#"(.zz[] | .. | select(tag == "!!int")) = 5"#, B2Z),
    (H2, "(.zz[] | .. | select(. == 1)) = .b", H2O),
];

/// `(ea, input, filter, stderr_substring)`: matching targets, left errors, and `#9361` merges fail.
const ERR_ROWS: &[(bool, &str, &str, &str)] = &[
    (T, H1, "[(.zz[] | select(. == 1)) = $R] | .[0]", EB),
    (T, H2, "((.zz[] | select(. == 1)) = $R) as $x | $x", EB),
    (T, HEA, r#"(.zz[] | select(tag == "!!int")) = $R"#, EB),
    (T, HZ1, "(.zz | .. | select(. == 1)) = $R", EB),
    (T, "r: [1]\n", "[(.r.x[] | select(. == 1)) = $E]", IDX),
    (T, B2, "[((.zz | select(false)) // .b) = $E]", EX),
    (T, HD2, "(.zz | .. | select(. == 1)) = $E", EX),
    (T, ML, "[(.m.zz[] | select(. == 1)) = $R] | .[0]", EB),
    (F, ML, "((.m.zz[] | select(. == 1)) = $R) as $v | $v", EB),
    (T, MS, "[(.m.zz | .. | select(. == 1)) = $E] | .[0]", EX),
    (F, MS, "((.m.zz | .. | select(. == 1)) = $E) as $v | $v", EX),
    (T, ML, r#"(.m.zz[] | select(tag == "!!int")) = $R"#, EB),
    (T, MS, "(.m.zz | .. | select(. == 1)) = $R", EB),
    (F, MS, "(.m.zz | .. | select(. == 1)) = $E", EX),
];

fn expand(f: &str) -> String {
    f.replace("$R", "(.b | key | error(.))")
        .replace("$E", r#"error("x")"#)
}

#[test]
fn empty_lhs_readonly_iter_and_descent_match_yq_8199() -> Result<()> {
    for (args, rows) in [(&["--eval-all"][..], EA_OK), (&[][..], PLAIN_OK)] {
        for (input, filter, output) in rows {
            let f = expand(filter);
            let (out, err, code) = run_yq_stdin_with_stderr(&f, input, args)?;
            assert_eq!((out.as_str(), err.as_str(), code), (*output, "", 0), "{f}");
        }
    }
    for (ea, input, filter, want) in ERR_ROWS {
        let f = expand(filter);
        let args: &[&str] = if *ea { &["--eval-all"] } else { &[] };
        let (out, err, code) = run_yq_stdin_with_stderr(&f, input, args)?;
        assert_eq!((out.as_str(), code), ("", 1), "{f}");
        assert!(err.contains(want), "{f}: stderr={err:?}, want {want:?}");
    }
    Ok(())
}

/// `succinctly jq` keeps jq 1.7.1's eager RHS evaluation inside collects, `as`, and `..`.
#[test]
fn jq_keeps_eager_rhs_in_collect_as_and_descent_8199() -> Result<()> {
    for f in [
        r#"[(.zz[]? | select(. == 1)) = error("x")]"#,
        r#"((.zz[]? | select(. == 1)) = error("x")) as $x | $x"#,
        r#"(.zz | .. | select(. == 1)) = error("x")"#,
    ] {
        let (o, e, c) = run_jq_stdin_with_stderr(f, "{\"b\":2}\n", &["-c"])?;
        assert_eq!(
            (o.as_str(), e.trim_end(), c),
            ("", "jq: error (at <stdin>:1): x", 5)
        );
    }
    Ok(())
}
