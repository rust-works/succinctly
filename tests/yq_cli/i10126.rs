//! #10126: yq finds (and creates) every target of a `|=` first and then updates them from the last
//! to the first, so a container named before its members is updated after them, and a member of a
//! container that was already replaced is no longer in the document. Every expected value was
//! captured from yq v4.53.3, but for the recorded gaps.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o", "json", "-I0"];
const LT: &str = "l:\n  - id: 1\n    t: [x, y]\n  - id: 2\n    t: [z, w]\n";
const D: &str = "d: {b: {x: 1}}\n";
const DB: &str = "d: {b: {b: {x: 1}}}\n";
const ALIAS: &str = "a: &x [[1, 2], [3, 4]]\nb: *x\n";
const C: &str = "c: [1]\n";

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (input, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, input, JSON)?;
        assert_eq!(
            (out.trim_end(), code),
            (*expected, 0),
            "{filter} over {input}"
        );
    }
    Ok(())
}

/// The container is named first, so it is updated last, over what its members became.
#[test]
#[rustfmt::skip]
fn the_outer_target_is_updated_after_its_members_10126() -> Result<()> {
    check(&[
        (LT, "(.l, .l[0].t) |= .[1:]", r#"{"l":[{"id":2,"t":["z","w"]}]}"#),
        (LT, "(.l, .l[-1].t) |= .[1:]", r#"{"l":[{"id":2,"t":["w"]}]}"#),
        (LT, r#"(.. | select(kind == "seq")) |= filter(.id != 1)"#, r#"{"l":[{"id":2,"t":["z","w"]}]}"#),
        (D, r#"(.d, .d.b) |= with_entries(.key |= "K" + .)"#, r#"{"d":{"Kb":{"Kx":1}}}"#),
        (D, r#"(.d, .d.b, .d.b.x) |= {"k": .}"#, r#"{"d":{"k":{"b":{"k":{"x":{"k":1}}}}}}"#),
        (D, "(.d, .d.b) |= (.k = 9)", r#"{"d":{"b":{"x":1,"k":9},"k":9}}"#),
        ("a: [{b: 1}, {b: 2}]\n", r#"(.a[] | (., .b)) |= {"k": .}"#, r#"{"a":[{"k":{"b":{"k":1}}},{"k":{"b":{"k":2}}}]}"#),
        ("a: {b: {c: 1}}\n", r#"((.a, .a.b) | (.y, .b)) |= {"k": .}"#, r#"{"a":{"b":{"k":{"c":1,"y":null,"b":{"k":null}}},"y":{"k":null}}}"#),
    ])
}

/// The container is named last, so it is updated first, and its old members are no longer in it.
#[test]
#[rustfmt::skip]
fn a_member_of_a_replaced_container_is_detached_10126() -> Result<()> {
    check(&[
        (D, "(.d.b, .d) |= (.b // 5)", r#"{"d":{"x":1}}"#),
        (D, r#"(.d.b, .d) |= (. = {"k": .})"#, r#"{"d":{"k":{"b":{"x":1}}}}"#),
        (D, "(.d.b, .d) |= with_entries(.value = [.value])", r#"{"d":{"b":[{"x":1}]}}"#),
        (D, r#"(.d.b, .d) |= . * {"x": 2}"#, r#"{"d":{"b":{"x":1},"x":2}}"#),
        (D, r#"(.d, .) |= {"k": .}"#, r#"{"k":{"d":{"b":{"x":1}}}}"#),
        ("l: [{t: [1]}, {t: [2]}]\n", r#"(.l[].t, .l[]) |= {"k": .}"#, r#"{"l":[{"k":{"t":[1]}},{"k":{"t":[2]}}]}"#),
        // Inside an update that runs at an alias; yq writes `a`, the alias's node, too.
        (ALIAS, ".b |= [(.[0][0], .[0]) |= .[1:]] | .b", "[[[2],[3,4]]]"),
        (ALIAS, ".b |= [(.[0][0], .[0]) |= length] | .b", "[[2,[3,4]]]"),
        (DB, "(.d.b.b, .d.b, .d) |= .b", r#"{"d":{"b":{"x":1}}}"#),
        (DB, r#"(.d.b, .d.b.b, .d) |= {"b": .}"#, r#"{"d":{"b":{"b":{"b":{"x":1}}}}}"#),
        (D, r#"(.d, .d.b, .d) |= {"k": .}"#, r#"{"d":{"k":{"k":{"b":{"x":1}}}}}"#),
    ])
}

/// yq creates a missing target, and pads an array for it, while it finds the targets.
#[test]
#[rustfmt::skip]
fn targets_are_created_before_any_is_updated_10126() -> Result<()> {
    check(&[
        ("a: 1\n", r#"(.zz, .zz.k) |= {"c": .}"#, r#"{"a":1,"zz":{"c":{"k":{"c":null}}}}"#),
        ("a: 1\n", r#"(.zz.k, .zz) |= {"c": .}"#, r#"{"a":1,"zz":{"c":{"k":null}}}"#),
        ("a: 1\n", r#"(.a, .a.k) |= {"c": .}"#, r#"{"a":{"c":1}}"#),
        (C, r#"(.c[], .c[2], .c) |= {"k": .}"#, r#"{"c":{"k":[1,null,null]}}"#),
        (C, r#"(.c, .c[2], .c[]) |= {"k": .}"#, r#"{"c":{"k":[{"k":1},{"k":null},{"k":{"k":null}}]}}"#),
        ("c: [1, 2]\n", r#"(.c, .c[-1], .c[3]) |= {"k": .}"#, r#"{"c":{"k":[1,{"k":2},null,{"k":null}]}}"#),
    ])
}

/// The first error met from the last target back is raised, a detached member's too.
#[test]
#[rustfmt::skip]
fn the_error_met_first_is_raised_10126() -> Result<()> {
    for (input, filter, message) in [
        (D, r#"(.d, .d.b.x) |= (.b // error("in"))"#, "Error: in"),
        (D, r#"(.d.b.x, .d) |= (.b // error("in"))"#, "Error: in"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, JSON)?;
        assert_eq!((out.as_str(), err.trim_end(), code), ("", message, 1), "{filter}");
    }
    // A target that cannot be created raises before any is updated, as in yq.
    let (out, err, code) = run_yq_stdin_with_stderr(r#"(.p, .p.q) |= {"k": .}"#, "p: [1]\n", JSON)?;
    assert_eq!((out.as_str(), code), ("", 1), "{err}");
    assert!(err.contains("index array with"), "{err}");
    Ok(())
}

#[test]
fn each_document_is_updated_on_its_own_10126() -> Result<()> {
    let input = "a: {b: {c: 1}}\n---\na: {b: 2}\n";
    let expected = "{\"a\":{\"k\":{\"b\":{\"k\":{\"c\":1}}}}}\n{\"a\":{\"k\":{\"b\":{\"k\":2}}}}\n";
    for args in [JSON, &["--eval-all", "-o", "json", "-I0"]] {
        let (out, code) = run_yq_stdin(r#"(.a, .a.b) |= {"k": .}"#, input, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{args:?}");
    }
    Ok(())
}

/// Recorded gaps, which keep the order the targets are named in; each is followed by yq's answer.
#[test]
#[rustfmt::skip]
fn updates_that_keep_the_named_order_10126() -> Result<()> {
    check(&[
        // yq: {"l":[[3,4]]}
        ("l: [[1, 2], [3, 4]]\n", "(.l, .l[0]) |= del(.[0])", r#"{"l":[[4]]}"#),
        // yq: {"d":{"x":1}}
        (D, "(.d.b, .d) |= (select(.x != 5) | .b)", r#"{"d":null}"#),
    ])
}

/// jq updates its paths in the order `path()` names them.
#[test]
fn jq_mode_is_unchanged_10126() -> Result<()> {
    let (out, code) = run_jq_stdin("(.d, .d.b) |= .b", r#"{"d":{"b":{"x":1}}}"#, &["-c"])?;
    assert_eq!((out.trim_end(), code), (r#"{"d":{"x":1,"b":null}}"#, 0));
    Ok(())
}
