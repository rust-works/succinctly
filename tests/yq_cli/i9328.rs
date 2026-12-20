//! #9328: `with(T; select(C) | body)` ran the body by the first result of `C`, and ran the stages
//! after an absent key in `C` on `null`. yq runs the body once if any result is true, and gives the
//! stages after an absent key nothing, as the same `select` in a `|=` body does here (#6130).
//!
//! Every row is yq v4.53.3's answer.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];

fn check(flags: &[&str], doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

#[test]
fn any_true_result_of_a_condition_selects_9328() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.a; select(.l[] == 2) | .n += 1)", r#"{"a":{"p":1,"l":[1,2],"n":1},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select(.l[] == 1) | .n += 1)", r#"{"a":{"p":1,"l":[1,2],"n":1},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select(.l[] > 0) | .n += 1)", r#"{"a":{"p":1,"l":[1,2],"n":1},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select(.l[] == 9) | .n += 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select(.l[] == 2) | del(.p))", r#"{"a":{"l":[1,2]},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select(.l[] == 2) | .n = 1 | .m = 2)", r#"{"a":{"p":1,"l":[1,2],"n":1,"m":2},"b":{"q":1},"c":{"q":1}}"#),
    ];
    check(JSON, "a: {p: 1, l: [1, 2]}\nb: &b {q: 1}\nc: *b\n", rows)?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#"with(.s[]; select(.t[] == "y") | .hit = true)"#, r#"{"s":[{"n":1,"t":["x","y"],"hit":true},{"n":2,"t":["y"],"hit":true},{"n":3,"t":[]},{"n":4}]}"#),
        (r#"with(.s[]; select(.t[] == "x") | .n += 10)"#, r#"{"s":[{"n":11,"t":["x","y"]},{"n":2,"t":["y"]},{"n":3,"t":[]},{"n":4}]}"#),
        (r#"with(.s[]; select(.t[] == "x" or .n == 3) | .n += 10)"#, r#"{"s":[{"n":11,"t":["x","y"]},{"n":2,"t":["y"]},{"n":13,"t":[]},{"n":4}]}"#),
    ];
    check(
        JSON,
        "s: [{n: 1, t: [x, y]}, {n: 2, t: [y]}, {n: 3, t: []}, {n: 4}]\n",
        rows,
    )?;
    Ok(())
}

#[test]
fn a_condition_on_an_absent_key_selects_nothing_9328() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.a; select(.zz | not) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select(.zz.y | not) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select(.zz | . == null) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select((.zz | not) == true) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select([.zz] | length == 1) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select(.zz | length == 0) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1}}"#),
        (r#"with(.a; select(.zz | tag == "!!null") | .n = 1)"#, r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; .p = 2 | select(.zz | not) | .n = 1)", r#"{"a":{"p":2,"l":[1,2]},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select(.p == 1) | select(.zz | not) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.zz; select(.y | not) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1},"zz":null}"#),
        ("with(.c; select(.zz | not) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; (select(.zz | not) | .n = 1), .m = 2)", r#"{"a":{"p":1,"l":[1,2],"m":2},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select(.zz as $x | $x | not) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1}}"#),
    ];
    check(JSON, "a: {p: 1, l: [1, 2]}\nb: &b {q: 1}\nc: *b\n", rows)?;
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.s[]; select(.t | not) | .hit = true)", r#"{"s":[{"n":1,"t":["x","y"]},{"n":2,"t":["y"]},{"n":3,"t":[]},{"n":4}]}"#),
    ];
    check(
        JSON,
        "s: [{n: 1, t: [x, y]}, {n: 2, t: [y]}, {n: 3, t: []}, {n: 4}]\n",
        rows,
    )?;
    Ok(())
}

#[test]
fn a_condition_that_passes_still_writes_9328() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("with(.a; select(.zz == null) | .n = 1)", r#"{"a":{"p":1,"l":[1,2],"n":1},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select((.zz | not) or .p == 1) | .n = 1)", r#"{"a":{"p":1,"l":[1,2],"n":1},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select((.zz // 1) == 1) | .n = 1)", r#"{"a":{"p":1,"l":[1,2],"n":1},"b":{"q":1},"c":{"q":1}}"#),
        (r#"with(.a; select(has("zz") | not) | .n = 1)"#, r#"{"a":{"p":1,"l":[1,2],"n":1},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select(.zz + 1 == 1) | .n = 1)", r#"{"a":{"p":1,"l":[1,2],"n":1},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.zz; select(. | not) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1},"zz":{"n":1}}"#),
        ("with(.zz; select(. == null) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1},"zz":{"n":1}}"#),
        ("with(.c; select(.q == 1) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1,"n":1},"c":{"q":1,"n":1}}"#),
        ("with(.c; select(.q | . == 1) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1,"n":1},"c":{"q":1,"n":1}}"#),
        (r#"with(.a; select(key == "a") | .n = 1)"#, r#"{"a":{"p":1,"l":[1,2],"n":1},"b":{"q":1},"c":{"q":1}}"#),
        ("with(.a; select(.p == 1 | not) | .n = 1)", r#"{"a":{"p":1,"l":[1,2]},"b":{"q":1},"c":{"q":1}}"#),
    ];
    check(JSON, "a: {p: 1, l: [1, 2]}\nb: &b {q: 1}\nc: *b\n", rows)?;
    Ok(())
}

/// The write after a `select` whose condition pipes still runs on the alias: its slice is empty.
#[test]
fn a_piped_condition_leaves_the_write_on_the_alias_9328() -> Result<()> {
    let doc = "x: &s [1, 2, 3]\na: *s\nk: 1\n";
    for filter in [
        "with(.a; select(true) | .[1:][-1] = 9)",
        "with(.a; select(.[0] | . == 1) | .[1:][-1] = 9)",
        "with(.a; select([1, 2] | length == 2) | .[1:][-1] = 9)",
        ".a |= (select(.[0] | . == 1) | .[1:][-1] = 9)",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(
            stderr.contains("index [-1] out of range, array size is 0"),
            "{filter}: {stderr}"
        );
    }
    for filter in [
        "with(.a; select(.[0] | . == 2) | .[1:][-1] = 9)",
        "with(.x; select(.[0] | . == 1) | .[1:][-1] = 9)",
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        let same = r#"{"x":[1,2,3],"a":[1,2,3],"k":1}"#;
        assert_eq!((stdout.trim_end(), code), (same, 0), "{filter}");
    }
    Ok(())
}
