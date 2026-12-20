//! #9326: an update body that starts with a `select` and writes through an alias ran a target at a
//! time, each turn copying the document, so its cost grew with the square of the aliases. The
//! condition is now asked of every target first, unless a write could change an answer.
//!
//! Every answer is yq v4.53.3's.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const OUTSIDE: &str = "x: &x {p: 1, q: 5, k: {z: 1}}\nrefs: [{e: *x, n: 0, f: true}, {e: *x, n: 1, f: false}, {e: {p: 7, q: 5, k: {z: 2}}, n: 2}, {e: *x, n: 3, f: null}]\nz: *x\n";
const INSIDE: &str = "refs: [{e: &x {p: 1, q: 5, k: {z: 1}}, n: 0, f: true}, {e: *x, n: 1, f: false}, {e: *x, n: 2, f: true}]\nz: *x\n";
const TARGET: &str = "x: &x {p: 1, q: 5, k: {z: 1}, n: 2, f: true}\nrefs: [*x, {e: *x, n: 1}, *x, {e: *x, n: 3, f: true}]\nz: *x\n";

#[test]
fn a_select_before_a_write_through_an_alias_matches_yq_9326() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (OUTSIDE, r#".refs[] |= (select(.n >= 1) | .e.p += 1)"#, r#"{"x":{"p":3,"q":5,"k":{"z":1}},"refs":[{"e":{"p":3,"q":5,"k":{"z":1}},"n":0,"f":true},{"e":{"p":3,"q":5,"k":{"z":1}},"n":1,"f":false},{"e":{"p":8,"q":5,"k":{"z":2}},"n":2},{"e":{"p":3,"q":5,"k":{"z":1}},"n":3,"f":null}],"z":{"p":3,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, r#".refs[] |= (select(.f | not) | .e.p = 9)"#, r#"{"x":{"p":9,"q":5,"k":{"z":1}},"refs":[{"e":{"p":9,"q":5,"k":{"z":1}},"n":0,"f":true},{"e":{"p":9,"q":5,"k":{"z":1}},"n":1,"f":false},{"e":{"p":7,"q":5,"k":{"z":2}},"n":2},{"e":{"p":9,"q":5,"k":{"z":1}},"n":3,"f":null}],"z":{"p":9,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, r#".refs[] |= (select(.f == true and .n > 0) | .e.q = 6)"#, r#"{"x":{"p":1,"q":5,"k":{"z":1}},"refs":[{"e":{"p":1,"q":5,"k":{"z":1}},"n":0,"f":true},{"e":{"p":1,"q":5,"k":{"z":1}},"n":1,"f":false},{"e":{"p":7,"q":5,"k":{"z":2}},"n":2},{"e":{"p":1,"q":5,"k":{"z":1}},"n":3,"f":null}],"z":{"p":1,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, r#".refs[] |= (select(.zz | not) | .e.k.z += 1)"#, r#"{"x":{"p":1,"q":5,"k":{"z":1}},"refs":[{"e":{"p":1,"q":5,"k":{"z":1}},"n":0,"f":true},{"e":{"p":1,"q":5,"k":{"z":1}},"n":1,"f":false},{"e":{"p":7,"q":5,"k":{"z":2}},"n":2},{"e":{"p":1,"q":5,"k":{"z":1}},"n":3,"f":null}],"z":{"p":1,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, r#".refs[] |= (select(.n > 99) | .e.p = 9)"#, r#"{"x":{"p":1,"q":5,"k":{"z":1}},"refs":[{"e":{"p":1,"q":5,"k":{"z":1}},"n":0,"f":true},{"e":{"p":1,"q":5,"k":{"z":1}},"n":1,"f":false},{"e":{"p":7,"q":5,"k":{"z":2}},"n":2},{"e":{"p":1,"q":5,"k":{"z":1}},"n":3,"f":null}],"z":{"p":1,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, r#".refs[] |= (select(.e.p == 1) | .e.p += 1)"#, r#"{"x":{"p":2,"q":5,"k":{"z":1}},"refs":[{"e":{"p":2,"q":5,"k":{"z":1}},"n":0,"f":true},{"e":{"p":2,"q":5,"k":{"z":1}},"n":1,"f":false},{"e":{"p":7,"q":5,"k":{"z":2}},"n":2},{"e":{"p":2,"q":5,"k":{"z":1}},"n":3,"f":null}],"z":{"p":2,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, r#".refs[] |= (select(.e.p < 3) | .e.p += 1)"#, r#"{"x":{"p":3,"q":5,"k":{"z":1}},"refs":[{"e":{"p":3,"q":5,"k":{"z":1}},"n":0,"f":true},{"e":{"p":3,"q":5,"k":{"z":1}},"n":1,"f":false},{"e":{"p":7,"q":5,"k":{"z":2}},"n":2},{"e":{"p":3,"q":5,"k":{"z":1}},"n":3,"f":null}],"z":{"p":3,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, r#".refs[] |= (select(.e.k.z == 1) | .e.k = {"z": 8})"#, r#"{"x":{"p":1,"q":5,"k":{"z":8}},"refs":[{"e":{"p":1,"q":5,"k":{"z":8}},"n":0,"f":true},{"e":{"p":1,"q":5,"k":{"z":8}},"n":1,"f":false},{"e":{"p":7,"q":5,"k":{"z":2}},"n":2},{"e":{"p":1,"q":5,"k":{"z":8}},"n":3,"f":null}],"z":{"p":1,"q":5,"k":{"z":8}}}"#),
        (OUTSIDE, r#".refs[] |= (select(.e.k == {"z": 1}) | .e.k.z += 1)"#, r#"{"x":{"p":1,"q":5,"k":{"z":1}},"refs":[{"e":{"p":1,"q":5,"k":{"z":1}},"n":0,"f":true},{"e":{"p":1,"q":5,"k":{"z":1}},"n":1,"f":false},{"e":{"p":7,"q":5,"k":{"z":2}},"n":2},{"e":{"p":1,"q":5,"k":{"z":1}},"n":3,"f":null}],"z":{"p":1,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, r#".refs[] |= (select(.n >= 0) | .n = 5 | .e.p = 1)"#, r#"{"x":{"p":1,"q":5,"k":{"z":1}},"refs":[{"e":{"p":1,"q":5,"k":{"z":1}},"n":5,"f":true},{"e":{"p":1,"q":5,"k":{"z":1}},"n":5,"f":false},{"e":{"p":1,"q":5,"k":{"z":2}},"n":5},{"e":{"p":1,"q":5,"k":{"z":1}},"n":5,"f":null}],"z":{"p":1,"q":5,"k":{"z":1}}}"#),
        (OUTSIDE, r#".refs[] |= (select(.n == 1) | .e = 3)"#, r#"{"x":{"p":1,"q":5,"k":{"z":1}},"refs":[{"e":{"p":1,"q":5,"k":{"z":1}},"n":0,"f":true},{"e":3,"n":1,"f":false},{"e":{"p":7,"q":5,"k":{"z":2}},"n":2},{"e":{"p":1,"q":5,"k":{"z":1}},"n":3,"f":null}],"z":{"p":1,"q":5,"k":{"z":1}}}"#),
        (INSIDE, r#".refs[] |= (select(.n >= 1) | .e.p += 1)"#, r#"{"refs":[{"e":{"p":3,"q":5,"k":{"z":1}},"n":0,"f":true},{"e":{"p":3,"q":5,"k":{"z":1}},"n":1,"f":false},{"e":{"p":3,"q":5,"k":{"z":1}},"n":2,"f":true}],"z":{"p":3,"q":5,"k":{"z":1}}}"#),
        (INSIDE, r#".refs[] |= (select(.e.p == 1) | .e.p = 9)"#, r#"{"refs":[{"e":{"p":9,"q":5,"k":{"z":1}},"n":0,"f":true},{"e":{"p":9,"q":5,"k":{"z":1}},"n":1,"f":false},{"e":{"p":9,"q":5,"k":{"z":1}},"n":2,"f":true}],"z":{"p":9,"q":5,"k":{"z":1}}}"#),
        (TARGET, r#".refs[] |= (select(.n == 1) | .e.p += 1)"#, r#"{"x":{"p":2,"q":5,"k":{"z":1},"n":2,"f":true},"refs":[{"p":2,"q":5,"k":{"z":1},"n":2,"f":true},{"e":{"p":2,"q":5,"k":{"z":1},"n":2,"f":true},"n":1},{"p":2,"q":5,"k":{"z":1},"n":2,"f":true},{"e":{"p":2,"q":5,"k":{"z":1},"n":2,"f":true},"n":3,"f":true}],"z":{"p":2,"q":5,"k":{"z":1},"n":2,"f":true}}"#),
        (TARGET, r#".refs[] |= (select(.f) | .e.p = 9)"#, r#"{"x":{"p":9,"q":5,"k":{"z":1},"n":2,"f":true,"e":{"p":9}},"refs":[{"p":9,"q":5,"k":{"z":1},"n":2,"f":true,"e":{"p":9}},{"e":{"p":9,"q":5,"k":{"z":1},"n":2,"f":true,"e":{"p":9}},"n":1},{"p":9,"q":5,"k":{"z":1},"n":2,"f":true,"e":{"p":9}},{"e":{"p":9,"q":5,"k":{"z":1},"n":2,"f":true,"e":{"p":9}},"n":3,"f":true}],"z":{"p":9,"q":5,"k":{"z":1},"n":2,"f":true,"e":{"p":9}}}"#),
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

/// 8,000 aliases of one node: a copy of the document per target does not finish in a test's time.
#[test]
fn a_select_over_many_aliases_is_not_quadratic_9326() -> Result<()> {
    let refs: Vec<String> = (0..8000).map(|n| format!("{{e: *x, n: {n}}}")).collect();
    let doc = format!("x: &x {{p: 1}}\nrefs: [{}]\n", refs.join(", "));
    for (filter, p) in [
        (".refs[] |= (select(.n >= 0) | .e.p = 9)", 9),
        (".refs[] |= (select(.n >= 4000) | .e.p += 1)", 4001),
        ("with(.refs[]; select(.n < 10) | .e.p += 1)", 11),
    ] {
        let (stdout, code) = run_yq_stdin(filter, &doc, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "{filter}");
        assert!(
            stdout.starts_with(&format!("{{\"x\":{{\"p\":{p}}},")),
            "{filter}: {stdout:.80}"
        );
        assert_eq!(
            stdout.matches(&format!("\"p\":{p}}}")).count(),
            8001,
            "{filter}"
        );
    }
    Ok(())
}
