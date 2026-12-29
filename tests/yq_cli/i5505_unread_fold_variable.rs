//! #5505: an `ireduce` that never reads its loop variable (`.. as $n ireduce (0; . + 1)`) copies
//! none of the nodes its source finds. Each was copied with its whole subtree, which is quadratic
//! in the depth and exponential over nested aliases.
//!
//! Expected output captured from yq v4.53.3. The rows pin that leaving the nodes out changes no
//! answer: every kind of node (an alias, a merge key, a tagged sequence, a scalar), an empty
//! source, several INIT outputs, an UPDATE that drops or raises, a second variable of the same
//! name. That the nodes are not copied is pinned by `test_fold_loop_var_projection_5519` and
//! `a_yq_fold_element_nothing_reads_is_not_converted_5505`.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "a: &k {p: 1, q: [2, 3]}
b: *k
c:
  <<: *k
  z: 5
d: !!seq [1]
e: hi
";

/// `(program, stdout)`.
const ROWS: &[(&str, &str)] = &[
    (".. as $n ireduce (0; . + 1)", "13\n"),
    (".[] as $n ireduce (0; . + 1)", "5\n"),
    ("... as $n ireduce (0; . + 1)", "22\n"),
    (".b as $n ireduce (0; . + 1)", "1\n"),
    (r#"(.a, .b, .e) as $n ireduce ("s"; . + "x")"#, "sxxx\n"),
    (r#".a | (.[] as $n ireduce ([]; . + ["y"]))"#, "- y\n- y\n"),
    (".zz[] as $n ireduce (7; . + 1)", "7\n"),
    (".[] as $n ireduce (0; select(false))", ""),
    (".[] as $n ireduce ((0, 100); . + 1)", "5\n105\n"),
    (".[] as $n ireduce (.a.p; . + 1)", "6\n"),
    (".. as $n ireduce (0; . + 1 | . * 2)", "16382\n"),
    (r#".a.q as $n ireduce (.e; . + "!")"#, "hi!\n"),
    (".[] as $n ireduce ({}; .n += 1)", "n: 5\n"),
    (r#".[] as $n ireduce (0; . + ("a" | length))"#, "5\n"),
    // Another variable, and an inner one of the same name, are not the loop variable.
    (".a[] as $n ireduce (0; . + ($m // 1))", "2\n"),
    (".a as $n ireduce (0; .[] as $n ireduce (.; . + 1))", "0\n"),
    (
        ".c = (.[] as $n ireduce (0; . + 1))",
        "a: &k {p: 1, q: [2, 3]}\nb: *k\nc: 5\nd: !!seq [1]\ne: hi\n",
    ),
];

#[test]
fn test_a_fold_that_never_reads_its_variable_matches_yq_5505() -> Result<()> {
    for (program, want) in ROWS {
        let (out, code) = run_yq_stdin(program, DOC, &[])?;
        assert_eq!((out.as_str(), code), (*want, 0), "{program}");
    }
    let program = r#".d[] as $n ireduce (0; error("boom"))"#;
    let (out, err, code) = run_yq_stdin_with_stderr(program, DOC, &[])?;
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        ("", "Error: boom\n", 1),
        "{program}"
    );
    Ok(())
}

/// Four levels of ten aliases over a list of ten: a value of 100,000 numbers for `l4` written out.
#[test]
fn test_a_fold_that_never_reads_its_variable_over_nested_aliases_matches_yq_5505() -> Result<()> {
    let mut doc = String::from("l0: &l0 [1, 2, 3, 4, 5, 6, 7, 8, 9, 0]\n");
    for level in 1..5 {
        let below = format!("*l{}", level - 1);
        let items = vec![below; 10].join(", ");
        doc.push_str(&format!("l{level}: &l{level} [{items}]\n"));
    }
    for (program, want) in [
        (".[] as $n ireduce (0; . + 1)", "5\n"),
        (".. as $n ireduce (0; . + 1)", "56\n"),
        (".l4 as $n ireduce (0; . + 1)", "1\n"),
    ] {
        let (out, code) = run_yq_stdin(program, &doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{program}");
    }
    Ok(())
}
