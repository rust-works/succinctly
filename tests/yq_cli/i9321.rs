//! #9321: a write below a navigating first stage (`.svcs | .[].env.X += 1`) reached only the alias
//! it was written through. yq's aliases still name one node there, wherever the anchor stands, so
//! the others under the result follow.
//!
//! Every answer is yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const OUTSIDE: &str =
    "common: &c {X: 1, l: [1, 2]}\nsvcs: {a: {env: *c}, b: {env: *c}, c: {env: {X: 5, l: [6]}}}\n";
const INSIDE: &str = "svcs: {base: &b {X: 1, l: [1, 2]}, a: {env: *b}, b: {env: *b}}\nz: *b\n";

#[test]
fn a_write_below_a_navigating_stage_reaches_every_alias_9321() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (OUTSIDE, ".svcs | .[].env.X += 1", r#"{"a":{"env":{"X":3,"l":[1,2]}},"b":{"env":{"X":3,"l":[1,2]}},"c":{"env":{"X":6,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | . | .[].env.X += 1", r#"{"a":{"env":{"X":3,"l":[1,2]}},"b":{"env":{"X":3,"l":[1,2]}},"c":{"env":{"X":6,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .[].env.X = 9", r#"{"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}},"c":{"env":{"X":9,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .a.env.X = 9", r#"{"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | . | .a.env.X = 9", r#"{"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .a.env.X += 1", r#"{"a":{"env":{"X":2,"l":[1,2]}},"b":{"env":{"X":2,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | del(.a.env.X)", r#"{"a":{"env":{"l":[1,2]}},"b":{"env":{"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | . | del(.a.env.X)", r#"{"a":{"env":{"l":[1,2]}},"b":{"env":{"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .[].env.l[0] = 9", r#"{"a":{"env":{"X":1,"l":[9,2]}},"b":{"env":{"X":1,"l":[9,2]}},"c":{"env":{"X":5,"l":[9]}}}"#),
        (OUTSIDE, ".svcs | .a.env |= (.X = 9)", r#"{"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | with(.[]; .env.X = 9)", r#"{"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}},"c":{"env":{"X":9,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | with(.a.env; .X = 9)", r#"{"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .[] |= (.env.X = 9)", r#"{"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}},"c":{"env":{"X":9,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .a.env.X = 9 | .b.env.X", "9"),
        (OUTSIDE, ".svcs | .a.env.X = 9 | .b.env.X += 1", r#"{"a":{"env":{"X":10,"l":[1,2]}},"b":{"env":{"X":10,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .a.env = 3", r#"{"a":{"env":3},"b":{"env":{"X":1,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .a = .b | .a.env.X = 7", r#"{"a":{"env":{"X":7,"l":[1,2]}},"b":{"env":{"X":7,"l":[1,2]}},"c":{"env":{"X":5,"l":[6]}}}"#),
        (OUTSIDE, ".svcs | .a.env.X = 9 | keys", r#"["a","b","c"]"#),
        (OUTSIDE, ".svcs | [.[].env.X] ", "[1,1,5]"),
        (OUTSIDE, ".svcs | .a.env.X = 9 | .a", r#"{"env":{"X":9,"l":[1,2]}}"#),
        (OUTSIDE, ".svcs.a | .env.X = 9", r#"{"env":{"X":9,"l":[1,2]}}"#),
        (OUTSIDE, ".svcs.a | .env.X += 1", r#"{"env":{"X":2,"l":[1,2]}}"#),
        (OUTSIDE, ".svcs.a.env | .X = 9", r#"{"X":9,"l":[1,2]}"#),
        (INSIDE, ".svcs | .[].env.X += 1", r#"{"base":{"X":3,"l":[1,2],"env":{"X":1}},"a":{"env":{"X":3,"l":[1,2],"env":{"X":1}}},"b":{"env":{"X":3,"l":[1,2],"env":{"X":1}}}}"#),
        (INSIDE, ".svcs | . | .[].env.X += 1", r#"{"base":{"X":3,"l":[1,2],"env":{"X":1}},"a":{"env":{"X":3,"l":[1,2],"env":{"X":1}}},"b":{"env":{"X":3,"l":[1,2],"env":{"X":1}}}}"#),
        (INSIDE, ".svcs | .[].env.X = 9", r#"{"base":{"X":9,"l":[1,2],"env":{"X":9}},"a":{"env":{"X":9,"l":[1,2],"env":{"X":9}}},"b":{"env":{"X":9,"l":[1,2],"env":{"X":9}}}}"#),
        (INSIDE, ".svcs | .a.env.X = 9", r#"{"base":{"X":9,"l":[1,2]},"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | . | .a.env.X = 9", r#"{"base":{"X":9,"l":[1,2]},"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | .a.env.X += 1", r#"{"base":{"X":2,"l":[1,2]},"a":{"env":{"X":2,"l":[1,2]}},"b":{"env":{"X":2,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | del(.a.env.X)", r#"{"base":{"l":[1,2]},"a":{"env":{"l":[1,2]}},"b":{"env":{"l":[1,2]}}}"#),
        (INSIDE, ".svcs | . | del(.a.env.X)", r#"{"base":{"l":[1,2]},"a":{"env":{"l":[1,2]}},"b":{"env":{"l":[1,2]}}}"#),
        (INSIDE, ".svcs | .[].env.l[0] = 9", r#"{"base":{"X":1,"l":[9,2],"env":{"l":[9]}},"a":{"env":{"X":1,"l":[9,2],"env":{"l":[9]}}},"b":{"env":{"X":1,"l":[9,2],"env":{"l":[9]}}}}"#),
        (INSIDE, ".svcs | .a.env |= (.X = 9)", r#"{"base":{"X":9,"l":[1,2]},"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | with(.[]; .env.X = 9)", r#"{"base":{"X":9,"l":[1,2],"env":{"X":9}},"a":{"env":{"X":9,"l":[1,2],"env":{"X":9}}},"b":{"env":{"X":9,"l":[1,2],"env":{"X":9}}}}"#),
        (INSIDE, ".svcs | with(.a.env; .X = 9)", r#"{"base":{"X":9,"l":[1,2]},"a":{"env":{"X":9,"l":[1,2]}},"b":{"env":{"X":9,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | .[] |= (.env.X = 9)", r#"{"base":{"X":9,"l":[1,2],"env":{"X":9}},"a":{"env":{"X":9,"l":[1,2],"env":{"X":9}}},"b":{"env":{"X":9,"l":[1,2],"env":{"X":9}}}}"#),
        (INSIDE, ".svcs | .a.env.X = 9 | .b.env.X", "9"),
        (INSIDE, ".svcs | .a.env.X = 9 | .b.env.X += 1", r#"{"base":{"X":10,"l":[1,2]},"a":{"env":{"X":10,"l":[1,2]}},"b":{"env":{"X":10,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | .a.env = 3", r#"{"base":{"X":1,"l":[1,2]},"a":{"env":3},"b":{"env":{"X":1,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | .a = .b | .a.env.X = 7", r#"{"base":{"X":7,"l":[1,2]},"a":{"env":{"X":7,"l":[1,2]}},"b":{"env":{"X":7,"l":[1,2]}}}"#),
        (INSIDE, ".svcs | .a.env.X = 9 | keys", r#"["base","a","b"]"#),
        (INSIDE, ".svcs | [.[].env.X] ", "[null,1,1]"),
        (INSIDE, ".svcs | .a.env.X = 9 | .a", r#"{"env":{"X":9,"l":[1,2]}}"#),
        (INSIDE, ".svcs.a | .env.X = 9", r#"{"env":{"X":9,"l":[1,2]}}"#),
        (INSIDE, ".svcs.a | .env.X += 1", r#"{"env":{"X":2,"l":[1,2]}}"#),
        (INSIDE, ".svcs.a.env | .X = 9", r#"{"X":9,"l":[1,2]}"#),
    ];
    for (doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// `levels` nodes that each name the one before twice: written out, the last is `2^levels` items.
fn doubling(levels: usize) -> String {
    let mut doc = String::from("s: &s [1, 2]\nhas: {p: *s, q: *s}\nnone: {p: [1]}\nx0: &x0 [0]\n");
    for i in 1..=levels {
        doc.push_str(&format!("x{i}: &x{i} [*x{}, *x{}]\n", i - 1, i - 1));
    }
    doc
}

#[test]
fn a_document_too_large_to_write_out_still_answers_9321() -> Result<()> {
    let json = |filter: &str, doc: &str| -> Result<String> {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((err.as_str(), code), ("", 0), "{filter}");
        Ok(out.trim_end().to_string())
    };
    let (small, large) = (doubling(3), doubling(40));
    // Both items follow, as in yq.
    let filter = ".has | .p[0] = 5";
    assert_eq!(json(filter, &small)?, r#"{"p":[5,2],"q":[5,2]}"#);
    // Past the bound only the item written through does (yq gives the line above here too).
    assert_eq!(json(filter, &large)?, r#"{"p":[5,2],"q":[1,2]}"#);
    let filter = ". | .has | .p[0] = 5";
    assert_eq!(json(filter, &small)?, r#"{"p":[5,2],"q":[5,2]}"#);
    assert_eq!(json(filter, &large)?, r#"{"p":[5,2],"q":[1,2]}"#);
    // A node that holds no alias needs none of it.
    let filter = ".none | .p[0] = 5";
    assert_eq!(json(filter, &small)?, r#"{"p":[5]}"#);
    assert_eq!(json(filter, &large)?, r#"{"p":[5]}"#);
    Ok(())
}

#[test]
fn a_stage_before_the_navigation_changes_nothing_9321() -> Result<()> {
    for (filter, expected) in [
        (
            "select(.none) | .has | .p[0] = 5",
            r#"{"p":[5,2],"q":[5,2]}"#,
        ),
        (
            "select(.none.p) | . | .has | .p[1] += 3",
            r#"{"p":[1,5],"q":[1,5]}"#,
        ),
        (".none.q = 1 | .none | .p[0] = 5", r#"{"p":[5],"q":1}"#),
        (".absent | .x = 1", r#"{"x":1}"#),
    ] {
        let (out, err, code) =
            run_yq_stdin_with_stderr(filter, &doubling(1), &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), err.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// An `explode` gives each alias a node of its own, so a write after it reaches only one. A write
/// before it still reaches them all.
#[test]
fn an_exploded_alias_is_shared_no_more_9321() -> Result<()> {
    const DOC: &str = "common: &c {X: 1}\nsvcs: {a: {env: *c}, b: {env: *c}}\n";
    for (filter, a, b) in [
        ("explode(.) | .svcs | .a.env.X = 9", 9, 1),
        (".svcs | explode(.) | .a.env.X = 9", 9, 1),
        (".svcs | explode(.a) | .a.env.X = 9", 9, 1),
        (".svcs | explode(.a) | .b.env.X = 9", 1, 9),
        (".svcs | . |= explode(.) | .a.env.X = 9", 9, 1),
        (".svcs | .a |= explode(.) | .a.env.X = 9", 9, 1),
        ("explode(.svcs) | .svcs | .a.env.X = 9", 9, 1),
        (".svcs | explode(.) | .a.env.X += 1", 2, 1),
        (".svcs | explode(.) | with(.a; .env.X = 9)", 9, 1),
        (".svcs | .a |= (explode(.) | .env.X = 9)", 9, 1),
        (".svcs | .a.env.X = 9 | explode(.)", 9, 9),
        (".svcs | .a.env.X = 9 | explode(.a)", 9, 9),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        let expected = format!(r#"{{"a":{{"env":{{"X":{a}}}}},"b":{{"env":{{"X":{b}}}}}}}"#);
        assert_eq!(
            (out.trim_end(), err.as_str(), code),
            (expected.as_str(), "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// A `del` in an update body creates what its bracket step implies, and keeps it.
#[test]
fn a_missing_target_below_a_navigating_stage_is_still_created_9321() -> Result<()> {
    const DOC: &str = "common: &c {X: 1}\nsvcs: {a: {env: *c}, b: {env: *c}}\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#".svcs | .zz |= del(.["X"])"#, r#"{"a":{"env":{"X":1}},"b":{"env":{"X":1}},"zz":{}}"#),
        (r#".svcs | .a.zz |= del(.["X"])"#, r#"{"a":{"env":{"X":1},"zz":{}},"b":{"env":{"X":1}}}"#),
        (".svcs | .zz |= del(.[0])", r#"{"a":{"env":{"X":1}},"b":{"env":{"X":1}},"zz":[]}"#),
        (r#".svcs | with(.zz; del(.["X"]))"#, r#"{"a":{"env":{"X":1}},"b":{"env":{"X":1}},"zz":{}}"#),
        (".svcs | .zz |= del(.X)", r#"{"a":{"env":{"X":1}},"b":{"env":{"X":1}},"zz":null}"#),
        (r#"del(.common) | .zz |= del(.["X"])"#, r#"{"svcs":{"a":{"env":{"X":1}},"b":{"env":{"X":1}}},"zz":{}}"#),
    ];
    for (filter, expected) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), err.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// 20,000 aliases: looking at every alias of the node for each path written does not finish in a
/// test's time.
#[test]
fn a_write_through_many_aliases_is_not_quadratic_9321() -> Result<()> {
    const N: usize = 20_000;
    let doc = format!("i: &i {{X: 1}}\nl: [{}]\n", vec!["{e: *i}"; N].join(", "));
    for (filter, x) in [
        (".l | .[].e.X = 9", 9),
        (".l | .[].e.X += 1", N + 1),
        (".l | with(.[]; .e.X = 9)", 9),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, &doc, &["-o=json", "-I=0"])?;
        assert_eq!((err.as_str(), code), ("", 0), "{filter}");
        assert_eq!(
            out.matches(&format!("{{\"X\":{x}}}")).count(),
            N,
            "{filter}"
        );
    }
    Ok(())
}
