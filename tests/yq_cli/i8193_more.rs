//! #8193 follow-up: `?` merges over live aliases after earlier writes, across multiple targets
//! and right sides, under `*=?+` with non-colliding sequences, inside `|=` / `with` bodies, and
//! before trailing read stages. Every expected output was captured live from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "x: &x {b: 9}\nm: {a: *x, k: 1}\nn: {a: *x, k: 2}\n";
const SEQ: &str = "x: &x {b: 9}\nm: {l: [1, *x]}\n";
const NEST: &str = "x: &x {b: 9}\nm: {e: {a: *x}}\n";
const PLUS: &str = "x: &x {b: 9}\nm: {a: *x, k: 1, s: [1, 2], n: null}\n";
const SUB: &str = "x: &x {b: 9}\nm: {n: 1, e: {a: *x, k: 1}}\nn: {n: 2, e: {a: *x, k: 2}}\n";
const MDOC: &str = "x: &x {p: 1}\nm: {n: 3, e: {<<: *x, q: 1}}\nz: *x\n";

/// `(doc, filter, args, expected stdout)` captured live from yq v4.53.3.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    // Earlier writes before `*=?` that preserve, copy, rebase, or clear alias positions.
    (DOC, r#".m.k = 2 | .m *=? {"a": {"b": 5}}"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 2}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m.k = 2 | .m *=? {"a": {"b": 5}}"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":9},\"m\":{\"a\":{},\"k\":2},\"n\":{\"a\":{\"b\":9},\"k\":2}}\n"),
    (DOC, r#".m.k = 2 | .m *=? {"a": {"b": 5}}"#, &["-P"], "x: &x\n  b: 9\nm:\n  a: {}\n  k: 2\nn:\n  a: *x\n  k: 2\n"),
    (DOC, r#".z = 2 | .m *=? {"a": {"b": 5}}"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\nz: 2\n"),
    (DOC, r#".x.b = 7 | .m *=? {"a": {"b": 5}}"#, &[], "x: &x {b: 7}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m.a.b = 7 | .m *=? {"a": {"b": 5}}"#, &[], "x: &x {b: 7}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\n"),
    (DOC, r#"del(.m.k) | .m *=? {"a": {"b": 5}}"#, &[], "x: &x {b: 9}\nm: {a: {}}\nn: {a: *x, k: 2}\n"),
    (SEQ, r#"del(.m.l[0]) | .m *=?d {"l": [{"b": 5}]}"#, &[], "x: &x {b: 9}\nm: {l: [{}]}\n"),
    (DOC, r#".m.a = .n.a | .m *=? {"a": {"b": 5}}"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m.c = .n.a | .m *=? {"c": {"b": 5}}"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":9},\"m\":{\"a\":{\"b\":9},\"k\":1,\"c\":{}},\"n\":{\"a\":{\"b\":9},\"k\":2}}\n"),
    (DOC, r#".z = .m | .z *=? {"a": {"b": 5}}"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":9},\"m\":{\"a\":{\"b\":9},\"k\":1},\"n\":{\"a\":{\"b\":9},\"k\":2},\"z\":{\"a\":{},\"k\":1}}\n"),
    (DOC, r#".m *=? {"k": 2} | .m *=? {"a": {"b": 5}}"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 2}\nn: {a: *x, k: 2}\n"),
    (DOC, r#"del(.x) | .m *=? {"a": {"b": 5}}"#, &["-o=json", "-I=0"], "{\"m\":{\"a\":{},\"k\":1},\"n\":{\"a\":{\"b\":9},\"k\":2}}\n"),
    (DOC, r#"explode(.n) | .m *=? {"a": {"b": 5}}"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":9},\"m\":{\"a\":{},\"k\":1},\"n\":{\"a\":{\"b\":9},\"k\":2}}\n"),
    (DOC, r#"explode(.) | .m *=? {"a": {"b": 5}}"#, &[], "x: {b: 9}\nm: {a: {b: 5}, k: 1}\nn: {a: {b: 9}, k: 2}\n"),
    (DOC, r#".m |= explode(.) | .m *=? {"a": {"b": 5}}"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":9},\"m\":{\"a\":{\"b\":5},\"k\":1},\"n\":{\"a\":{\"b\":9},\"k\":2}}\n"),
    // Several targets.
    (DOC, r#"(.m, .n) *=? {"a": {"b": 5}, "k": 9}"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 9}\nn: {a: {}, k: 9}\n"),
    (DOC, r#"(.m, .n) *=? {"a": {"b": 5}, "k": 9}"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":9},\"m\":{\"a\":{},\"k\":9},\"n\":{\"a\":{},\"k\":9}}\n"),
    (DOC, r#"(.m, .n) *=? {"a": {"b": 5}, "k": 9}"#, &["-P"], "x: &x\n  b: 9\nm:\n  a: {}\n  k: 9\nn:\n  a: {}\n  k: 9\n"),
    (DOC, r#"(.m, .) *=? {"a": {"b": 5}}"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\n"),
    (DOC, r#"(.m, .m) *=? {"a": {"b": 5}}"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\n"),
    (DOC, r#"(.x, .m) *=? {"a": {"b": 5}, "b": 2}"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":2},\"m\":{\"a\":{},\"k\":1},\"n\":{\"a\":{\"b\":2},\"k\":2}}\n"),
    (NEST, r#"(.m, .m.e) *=? {"a": {"b": 5}}"#, &[], "x: &x {b: 9}\nm: {e: {a: *x}}\n"),
    (NEST, r#"(.m.e, .m) *=? {"a": {"b": 5}}"#, &[], "x: &x {b: 9}\nm: {e: {a: {}}}\n"),
    (DOC, r#".[] *=? {"a": {"b": 5}}"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":9},\"m\":{\"a\":{},\"k\":1},\"n\":{\"a\":{},\"k\":2}}\n"),
    // Several right sides (yq applies the last output).
    (DOC, r#".m *=? ({"k": 2}, {"a": {"b": 1}})"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m *=? ({"a": {"b": 1}}, {"k": 2})"#, &[], "x: &x {b: 9}\nm: {a: *x, k: 2}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m *=? ({"a": 5}, {"a": {"b": 1}})"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\n"),
    (DOC, r#"(.m, .n) *=? ({"k": 9}, {"a": {"b": 1}})"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: {}, k: 2}\n"),
    // `*=?+` with sequences that do not collide with non-sequence keys.
    (PLUS, r#".m *=?+ {"a": {"b": 1}, "s": [5]}"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1, s: [1, 2, 5], n: null}\n"),
    (PLUS, r#".m *=?+ {"a": {"b": [5]}}"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1, s: [1, 2], n: null}\n"),
    (PLUS, r#".m *=?+ {"a": {"b": 1}, "n": [5]}"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1, s: [1, 2], n: [5]}\n"),
    // `|=` and `with` bodies (direct target merge and sub-target `*=?`).
    (DOC, r#".m |= (. *=? {"a": {"b": 5}})"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m |= (. *=? {"a": {"b": 5}})"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":9},\"m\":{\"a\":{},\"k\":1},\"n\":{\"a\":{\"b\":9},\"k\":2}}\n"),
    (DOC, r#"with(.m; . *=? {"a": {"b": 5}})"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m |= (. *? {"a": {"b": 5}})"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m |= (. *? {"a": {"b": 5}})"#, &["-P"], "x: &x\n  b: 9\nm:\n  a: {}\n  k: 1\nn:\n  a: *x\n  k: 2\n"),
    (DOC, r#".m |= (. *? {"a": {"b": .k}})"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m |= (. *? ({"a": {"b": 1}}, {"k": 2}))"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m |= (. *=? ({"a": {"b": 1}}, {"k": 2}))"#, &[], "x: &x {b: 9}\nm: {a: *x, k: 2}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m |= (. *=? ({"k": 2}, {"a": {"b": 1}}))"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\n"),
    (DOC, r#".m |= (. * {"k": 2})"#, &[], "x: &x {b: 9}\nm: {a: *x, k: 2}\nn: {a: *x, k: 2}\n"),
    (DOC, r#"(.m, .n) |= (. *? {"a": {"b": 5}})"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: {}, k: 2}\n"),
    (DOC, r#"(.x, .m) |= (. *? {"a": {"b": 5}, "b": 2})"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":2},\"m\":{\"a\":{},\"k\":1},\"n\":{\"a\":{\"b\":2},\"k\":2}}\n"),
    (DOC, r#"(.x, .m) |= (. *=? {"a": {"b": 5}, "b": 2})"#, &["-o=json", "-I=0"], "{\"x\":{\"b\":2},\"m\":{\"a\":{},\"k\":1},\"n\":{\"a\":{\"b\":2},\"k\":2}}\n"),
    (DOC, r#"del(.x) | (.m, .n) |= (. *? {"a": {"b": 5}})"#, &["-o=json", "-I=0"], "{\"m\":{\"a\":{},\"k\":1},\"n\":{\"a\":{},\"k\":2}}\n"),
    (DOC, r#". |= (. *? {"m": {"a": {"b": 5}}})"#, &[], "x: &x {b: 9}\nm: {a: {}, k: 1}\nn: {a: *x, k: 2}\n"),
    (MDOC, r#". |= (. *? {"m": {"e": {"p": 5}}})"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"p\":1,\"q\":1}},\"z\":{\"p\":1}}\n"),
    (MDOC, r#". |= (. *n {"m": {"e": {"p": 5}}})"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"q\":1,\"p\":5}},\"z\":{\"p\":1}}\n"),
    (SUB, r#".m |= (.e *=? {"a": {"b": 5}})"#, &[], "x: &x {b: 9}\nm: {n: 1, e: {a: {}, k: 1}}\nn: {n: 2, e: {a: *x, k: 2}}\n"),
    (SUB, r#".m |= (.n = 4 | .e *=? {"a": {"b": 5}})"#, &[], "x: &x {b: 9}\nm: {n: 4, e: {a: {}, k: 1}}\nn: {n: 2, e: {a: *x, k: 2}}\n"),
    (SUB, r#"with(.m; .e *=? {"a": {"b": 5}})"#, &[], "x: &x {b: 9}\nm: {n: 1, e: {a: {}, k: 1}}\nn: {n: 2, e: {a: *x, k: 2}}\n"),
    (SUB, r#"(.m, .n) |= (.e *=? {"a": {"b": 5}})"#, &[], "x: &x {b: 9}\nm: {n: 1, e: {a: {}, k: 1}}\nn: {n: 2, e: {a: {}, k: 2}}\n"),
    (SUB, r#".m |= (.e.a = {"b": 9} | .e *=? {"a": {"b": 5}})"#, &[], "x: &x {b: 9}\nm: {n: 1, e: {a: {b: 5}, k: 1}}\nn: {n: 2, e: {a: *x, k: 2}}\n"),
    (MDOC, r#".m.e |= (. *? {"p": 5})"#, &[], "x: &x {p: 1}\nm: {n: 3, e: {!!merge <<: *x, q: 1}}\nz: *x\n"),
    (MDOC, r#".m.e |= (. *? {"p": 5})"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"p\":1,\"q\":1}},\"z\":{\"p\":1}}\n"),
    (MDOC, r#".m.e |= (. *n {"p": 5})"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"q\":1,\"p\":5}},\"z\":{\"p\":1}}\n"),
    (MDOC, r#".m.e |= (. * {"p": 5})"#, &["-o=json", "-I=0"], "{\"x\":{\"p\":1},\"m\":{\"n\":3,\"e\":{\"q\":1,\"p\":5}},\"z\":{\"p\":1}}\n"),
    // `*=?` followed by a trailing read stage (YAML and `-o=json`).
    (DOC, r#".m *=? {"a": {"b": 5}} | .m"#, &[], "{a: {}, k: 1}\n"),
    (DOC, r#".m *=? {"a": {"b": 5}} | .m"#, &["-o=json", "-I=0"], "{\"a\":{},\"k\":1}\n"),
    (DOC, r#".m.k = 2 | .m *=? {"a": {"b": 5}} | .m"#, &["-o=json", "-I=0"], "{\"a\":{},\"k\":2}\n"),
    (DOC, r#"(.m, .n) *=? {"a": {"b": 5}} | [.m.a, .n.a]"#, &["-o=json", "-I=0"], "[{},{}]\n"),
];

#[test]
fn alias_shells_after_writes_across_targets_rhs_and_updates_8193() -> Result<()> {
    for &(doc, filter, args, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{filter} ({args:?}): {stderr}"
        );
    }
    Ok(())
}

/// An error in a `|=` target-root `*=?` right side still propagates as an error (#8193).
#[test]
fn update_body_merge_rhs_error_propagates_8193() -> Result<()> {
    let (stdout, code) = run_yq_stdin(r#".m |= (. *=? error("boom"))"#, DOC, &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    Ok(())
}
