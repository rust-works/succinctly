//! #8142: yq resolves every target of an assignment to a node before it writes any of them, and
//! an update replaces a node's children with copies, so a later write to a node that stood under
//! an updated one lands in the detached subtree and is lost. `(.m, .m[1]) = .o` over `m: [p, q]` /
//! `o: {"1": 5}` writes `m: {"1": 5}` in yq v4.53.3; writing the paths in turn resolved `.m[1]`
//! against the new mapping and wrote `m: {"1": {"1": 5}}`. `=` and `op=` follow yq for one narrow
//! shape of nesting; `|=` writes its targets in turn as before, which is a recorded gap. yq's
//! answers are captured from yq v4.53.3 (`-o json -I0`).

use anyhow::Result;

use crate::{run_jq_stdin, run_jq_stdin_with_stderr, run_yq_stdin, run_yq_stdin_with_stderr};

const MIX: &str = "m: [p, q]\no: {\"1\": 5}\nd: {b: {x: 1}}\nn: null\ns: str\n";

/// `MIX` with `m`, `d`, `n` and `s` as given (JSON text).
fn mix(m: &str, d: &str, n: &str, s: &str) -> String {
    format!("{{\"m\":{m},\"o\":{{\"1\":5}},\"d\":{d},\"n\":{n},\"s\":{s}}}\n")
}

const M: &str = "[\"p\",\"q\"]";
const D: &str = "{\"b\":{\"x\":1}}";
const S: &str = "\"str\"";

fn assert_json(filter: &str, input: &str, args: &[&str], expected: &str) -> Result<()> {
    let mut all = vec!["-o", "json", "-I0"];
    all.extend_from_slice(args);
    let (out, code) = run_yq_stdin(filter, input, &all)?;
    assert_eq!((out.as_str(), code), (expected, 0), "{filter} {args:?}");
    Ok(())
}

#[test]
fn a_write_under_a_replaced_node_is_lost_8142() -> Result<()> {
    let o = "{\"1\":5}";
    for (filter, expected) in [
        // The issue's row, and its mirror (already right).
        ("(.m, .m[1]) = .o", mix(o, D, "null", S)),
        ("(.m[1], .m) = .o", mix(o, D, "null", S)),
        // An index the input resolves.
        ("(.m, .m[0]) = [\"a\"]", mix("[\"a\"]", D, "null", S)),
        // A null and a scalar the first write replaces.
        ("(.n, .n.k) = .o", mix(M, D, o, S)),
        ("(.s, .s.k) = .o", mix(M, D, "null", o)),
        (
            "(.o, .o[\"1\"]) = [1]",
            "{\"m\":[\"p\",\"q\"],\"o\":[1],\"d\":{\"b\":{\"x\":1}},\"n\":null,\"s\":\"str\"}\n"
                .to_string(),
        ),
        // The root.
        ("(., .m) = 1", "1\n".to_string()),
        ("(.m, .) = 1", "1\n".to_string()),
        // Three levels where the outer write wins anyway.
        ("(.d, .d.b, .d.b.x) = 3", mix(M, "3", "null", S)),
        // `op=` writes in order: a write under the replaced node is lost, one before it lands.
        (
            "(.d, .d.b) += {\"c\": 1}",
            mix(M, "{\"b\":{\"x\":1},\"c\":1}", "null", S),
        ),
        (
            "(.d.b, .d) += {\"c\": 1}",
            mix(M, "{\"b\":{\"x\":1,\"c\":1},\"c\":1}", "null", S),
        ),
    ] {
        assert_json(filter, MIX, &[], &expected)?;
    }
    Ok(())
}

/// Recorded gaps (#8142's second review), pinned at main's answer so a change is deliberate: the
/// detached-target route takes only `=` and `op=`, with one level of nesting between plain fields
/// and non-negative indexes the input resolves, the outer target in the input, each target named
/// once, no alias table and no `select` or descent in the path. Each row is followed by yq
/// v4.53.3's answer.
#[test]
fn nestings_outside_the_route_keep_mains_answer_gap_8142() -> Result<()> {
    let d = "d: {b: {x: 1}}\n";
    for (filter, input, expected) in [
        // yq: m {"1":5}.
        ("(.m, .m[]) = .o", MIX, mix("{\"1\":{\"1\":5}}", D, "null", S)),
        ("(.m, (.m[] | select(. == \"q\"))) = .o", MIX, mix("{\"1\":{\"1\":5}}", D, "null", S)),
        // yq: m ["a","b"].
        ("(.m, .m[-1]) = [\"a\",\"b\"]", MIX, mix("[\"a\",[\"a\",\"b\"]]", D, "null", S)),
        // yq: m {"1":5}.
        ("(.m, .m[5]) = .o", MIX, mix("{\"1\":5,\"5\":{\"1\":5}}", D, "null", S)),
        // yq: zz {"1":5}.
        (
            "(.zz, .zz.k) = .o",
            MIX,
            "{\"m\":[\"p\",\"q\"],\"o\":{\"1\":5},\"d\":{\"b\":{\"x\":1}},\"n\":null,\"s\":\"str\",\"zz\":{\"1\":5,\"k\":{\"1\":5}}}\n".to_string(),
        ),
        // yq: d {"x":2}.
        ("(.d.b, .d, .d.b.x) = {\"x\": 2}", MIX, mix(M, "{\"x\":2,\"b\":{\"x\":{\"x\":2}}}", "null", S)),
        // yq: {"a":1,"zz":{"k":null,"c":1}}.
        ("(.zz, .zz.k) += {\"c\": 1}", "a: 1\n", "{\"a\":1,\"zz\":{\"k\":{\"c\":1},\"c\":1}}\n".to_string()),
    ] {
        assert_json(filter, input, &[], &expected)?;
    }
    // yq: {"b":{"x":1},"z":1} and {"d":[1]}; main raises.
    for (filter, input) in [
        ("(.d, .d[]) += {\"z\": 1}", MIX),
        ("(.d, .d.b, .d.b.x) = [1]", d),
    ] {
        let (_, _, code) = run_yq_stdin_with_stderr(filter, input, &["-o", "json", "-I0"])?;
        assert_eq!(code, 1, "{filter}");
    }
    // #9014 closed the #8142 gap for an alias into the replaced node (live-verified yq v4.53.3).
    assert_json(
        "(.m, .m.a.v) = 5",
        "m: {a: &x {v: 1}}\nr: *x\n",
        &[],
        "{\"m\":5,\"r\":{\"v\":5}}\n",
    )?;
    Ok(())
}

/// Recorded gap (#8142's third review): `|=` writes its targets in the order they are named, as
/// before, where yq updates them last to first and drops a write under a node it replaced. Pinned
/// at main's answer so a change is deliberate; each row is followed by yq v4.53.3's answer.
#[test]
fn an_update_keeps_its_in_order_writes_gap_8142() -> Result<()> {
    for (filter, d) in [
        // yq: d {"x":3}.
        (
            "(.d, .d.b.x) |= {\"x\": 3}",
            "{\"x\":3,\"b\":{\"x\":{\"x\":3}}}",
        ),
        // yq: d null.
        ("(.d, .d.b) |= .b", "{\"x\":1,\"b\":null}"),
        // yq: d {"x":1}.
        ("(.d.b, .d) |= .b", "null"),
        // yq: d {"q":{"b":{"q":{"x":1}}}}.
        (
            "(.d, .d.b) |= {\"q\": .}",
            "{\"q\":{\"b\":{\"x\":1}},\"b\":{\"q\":null}}",
        ),
        // yq: d {"z":1}.
        ("(.d, .d[]) |= {\"z\": 1}", "{\"z\":{\"z\":1}}"),
    ] {
        assert_json(filter, MIX, &[], &mix(M, d, "null", S))?;
    }
    let d = "d: {b: {x: 1}}\n";
    // yq's answer too, since #9343 positions the filter after a `parent`.
    assert_json(
        "(.d.b.x, .d) |= (parent | path | length)",
        d,
        &[],
        "{\"d\":0}\n",
    )?;
    // yq: {"d":{"n":1}}.
    assert_json(
        "(.d, .d.b) |= (. = {\"n\": 1})",
        "d: {b: {x: 0}}\n",
        &[],
        "{\"d\":{\"n\":1,\"b\":{\"n\":1}}}\n",
    )?;
    Ok(())
}

/// A later `|=` that writes the node over a target under it drops that write, in yq too: a value
/// equal to the old one included (`(.m.x, .m) |= {"x": 1}`). Updating last to first without yq's
/// node identity kept the write under the equal value (#8142's third review).
#[test]
fn an_update_writing_an_equal_value_over_a_target_matches_yq_8142() -> Result<()> {
    for (filter, input, expected) in [
        (
            "(.m.x, .m) |= {\"x\": 1}",
            "m: {x: 1}\n",
            "{\"m\":{\"x\":1}}\n",
        ),
        (
            "(.cfg.port, .cfg) |= {\"port\": 8080}",
            "cfg: {port: 8080}\n",
            "{\"cfg\":{\"port\":8080}}\n",
        ),
        ("(.m[0], .m) |= [1, 2]", "m: [1, 2]\n", "{\"m\":[1,2]}\n"),
        (
            "(.m.x.y, .m.x) |= {\"y\": 1}",
            "m: {x: {y: 1}}\n",
            "{\"m\":{\"x\":{\"y\":1}}}\n",
        ),
        (
            "(.m.k, .m) |= {\"k\": null}",
            "m: {}\n",
            "{\"m\":{\"k\":null}}\n",
        ),
        ("(.m, .) |= {\"m\": 1}", "m: 1\n", "{\"m\":1}\n"),
    ] {
        assert_json(filter, input, &[], expected)?;
    }
    Ok(())
}

/// `|=` rows over nested targets where the in-order writes already give yq's answer.
#[test]
fn an_update_over_nested_targets_that_matches_yq_8142() -> Result<()> {
    assert_json("(.d, .d.b) |= .", MIX, &[], &mix(M, D, "null", S))?;
    // Missing targets are created in the order they are named.
    assert_json("(.p, .p.q, .r) |= 1", "{}", &[], "{\"p\":1,\"r\":1}\n")?;
    assert_json("(.p.q, .r, .p) |= 1", "{}", &[], "{\"p\":1,\"r\":1}\n")?;
    for (filter, input, expected) in [
        (
            "(.d, .d.b) |= (.x = 1)",
            "d: {b: {x: 0}}\n",
            "{\"d\":{\"b\":{\"x\":1},\"x\":1}}\n",
        ),
        (
            "(.d.b, .d) |= (. = {\"n\": 1})",
            "d: {b: {x: 0}}\n",
            "{\"d\":{\"n\":1}}\n",
        ),
        (
            "(.a.b, .a) |= (select(tag == \"!!map\") // 5)",
            "a: {b: 0}\n",
            "{\"a\":{\"b\":5}}\n",
        ),
    ] {
        assert_json(filter, input, &[], expected)?;
    }
    Ok(())
}

/// A write through an alias reaches the anchor's node (#1351), which no earlier write replaced; a
/// negative index names the element it resolves to; under `--eval-all` each document's targets
/// are its own.
#[test]
fn aliases_negative_indexes_and_eval_all_8142() -> Result<()> {
    for (filter, input, args, expected) in [
        (
            "(.a, .a.b) = 5",
            "x: &a {b: 1}\na: *a\n",
            &[][..],
            "{\"x\":{\"b\":5},\"a\":5}\n",
        ),
        (
            "(.a, .a.b) = 5",
            "base: &b {b: 1}\na:\n  <<: *b\n  c: 2\n",
            &[],
            "{\"base\":{\"b\":5},\"a\":5}\n",
        ),
        (
            "(.m[-1], .m[1][0]) = 5",
            "m: [p, [a]]\n",
            &[],
            "{\"m\":[\"p\",5]}\n",
        ),
        (
            "(select(di == 0).a, select(di == 1).a.b) = 5",
            "a: {b: 1}\n---\na: {b: 2}\n",
            &["--eval-all"],
            "{\"a\":5}\n{\"a\":{\"b\":5}}\n",
        ),
        (
            "(.a, .a.b) = {\"q\": 1}",
            "a: {b: 1}\n---\na: {b: 2}\n",
            &["--eval-all"],
            "{\"a\":{\"q\":1}}\n{\"a\":{\"q\":1}}\n",
        ),
    ] {
        assert_json(filter, input, args, expected)?;
    }
    let (out, err, code) =
        run_yq_stdin_with_stderr("(.a, .a[-1]) += [9]", "a: [1, 2]\n", &["-o", "json", "-I0"])?;
    assert_eq!((out.as_str(), code), ("", 1));
    assert!(err.contains("cannot be added to a !!int"), "{err}");
    Ok(())
}

/// The write to the detached node still runs, so its error is still raised.
#[test]
fn a_lost_write_still_raises_8142() -> Result<()> {
    let (out, err, code) =
        run_yq_stdin_with_stderr("(.d, .d.b.x) += {\"c\": 1}", MIX, &["-o", "json", "-I0"])?;
    assert_eq!((out.as_str(), code), ("", 1));
    assert!(err.contains("cannot be added to a !!int"), "{err}");
    // yq reads `=`'s right side again for each target, over the document the writes before it
    // left: once the root is the array, `.m` cannot be read.
    for args in [
        &["-o", "json", "-I0"][..],
        &["--eval-all", "-o", "json", "-I0"],
    ] {
        for filter in ["(., .m) = .m", "(., .m) = .o", "(., .m) = (.o, .m)"] {
            let (out, err, code) = run_yq_stdin_with_stderr(filter, "m: [p, q]\no: [1]\n", args)?;
            assert_eq!((out.as_str(), code), ("", 1), "{filter} {args:?}");
            assert!(err.contains("Cannot index array"), "{filter}: {err}");
        }
    }
    // Under the `--jq-extensions` `?`, that error is swallowed with the rest of the assignment.
    let (out, code) = run_yq_stdin(
        "((., .m) = .m)?",
        "m: [p, q]\n",
        &["--jq-extensions", "-o", "json", "-I0"],
    )?;
    assert_eq!((out.as_str(), code), ("", 0));
    // A right side that still reads: the root's write stands.
    assert_json(
        "(., .m) = .o",
        "m: [p, q]\no: {\"1\": 5}\n",
        &[],
        "{\"1\":5}\n",
    )?;
    Ok(())
}

/// A write that leaves the node's value as it was does not detach what stands under it.
#[test]
fn an_unchanged_value_keeps_the_write_below_it_8142() -> Result<()> {
    // Known gap, pinned so a change is deliberate: yq replaces `a` with the equal value read from
    // `c`, a node of its own, and answers `{"a":{"b":0},"c":{"b":0}}`.
    assert_json(
        "(.a, .a.b) = .c",
        "a: {b: 0}\nc: {b: 0}\n",
        &[],
        "{\"a\":{\"b\":{\"b\":0}},\"c\":{\"b\":0}}\n",
    )?;
    Ok(())
}

/// A target named twice keeps the write loop as it was (#8142's third review): taking the route,
/// `(.m, ., .m) = (. + {})` dropped the last `.m` after writing `.` with the right side as it was
/// first read, where yq reads it once per target. Pinned at main's answer; each row is followed
/// by yq v4.53.3's answer.
#[test]
fn a_target_named_twice_keeps_mains_answer_8142() -> Result<()> {
    for (filter, input, expected) in [
        // yq agrees.
        (
            "(.m, ., .m) = (. + {})",
            "m: null\n",
            "{\"m\":{\"m\":null}}\n",
        ),
        // Gap, yq: {"m":{"m":{}}}.
        ("(.m, ., .m) = .", "m: 1\n", "{\"m\":{\"m\":1}}\n"),
        // Gap, yq: {"m":1}.
        ("(.m, ., .m) = {\"m\": 1}", "m: 1\n", "{\"m\":{\"m\":1}}\n"),
        // Gap, yq: {"m":{"x":1}}.
        (
            "(.m.x, .m, .m.x) = {\"x\": 1}",
            "m: {x: 1}\n",
            "{\"m\":{\"x\":{\"x\":1}}}\n",
        ),
        // Gap, yq: {"m":[1,2]}.
        (
            "(.m[1], .m, .m[1]) = [1, 2]",
            "m: [1, 2]\n",
            "{\"m\":[1,[1,2]]}\n",
        ),
    ] {
        assert_json(filter, input, &[], expected)?;
    }
    Ok(())
}

#[test]
fn every_document_and_eval_all_8142() -> Result<()> {
    let multi = "m: [p, q]\no: {\"1\": 5}\n---\nm: {k: v}\no: [1]\n";
    assert_json(
        "(.m, .m[1]) = .o",
        multi,
        &[],
        "{\"m\":{\"1\":5},\"o\":{\"1\":5}}\n{\"m\":[1],\"o\":[1]}\n",
    )?;
    assert_json(
        "(.m, .m[1]) = .o",
        multi,
        &["--eval-all"],
        "{\"m\":[1],\"o\":{\"1\":5}}\n{\"m\":[1],\"o\":[1]}\n",
    )?;
    Ok(())
}

/// Spellings and right sides that take other branches of the same route: `?` and parentheses on a
/// path, two dropped writes in a row, an index step on the outer path, paths of equal length, an
/// `op=` whose right side is read again, and a right side that raises only when read again.
#[test]
fn other_spellings_and_reread_right_sides_8142() -> Result<()> {
    let o = "{\"1\":5}";
    for (filter, expected) in [
        ("(.m?, .m[1]?) = .o", mix(o, D, "null", S)),
        ("(.m, (.m[1])) = .o", mix(o, D, "null", S)),
        ("(.m, .m[0], .m[1]) = .o", mix(o, D, "null", S)),
        (
            "(.m, .o) = 1",
            "{\"m\":1,\"o\":1,\"d\":{\"b\":{\"x\":1}},\"n\":null,\"s\":\"str\"}\n".to_string(),
        ),
        (
            "(.d, .d.b) += .o",
            mix(M, "{\"b\":{\"x\":1},\"1\":5}", "null", S),
        ),
    ] {
        assert_json(filter, MIX, &[], &expected)?;
    }
    assert_json(
        "(.m[0], .m[0].k) = .o",
        "{\"m\":[{\"k\":1},\"q\"],\"o\":{\"1\":5}}\n",
        &[],
        "{\"m\":[{\"1\":5},\"q\"],\"o\":{\"1\":5}}\n",
    )?;
    // yq: "cannot get keys of !!str".
    let (out, err, code) = run_yq_stdin_with_stderr(
        "(.m, .m[1]) = (.m[0] | keys)",
        "{\"m\":[{\"a\":1},\"q\"]}\n",
        &["-o", "json", "-I0"],
    )?;
    assert_eq!((out.as_str(), code), ("", 1), "{err}");
    assert!(err.contains("has no keys"), "{err}");
    Ok(())
}

/// jq's `=`, `|=` and `op=` write each path in turn over the document the earlier ones wrote, so
/// `succinctly jq` keeps jq 1.7.1's answers (captured from jq 1.7.1).
#[test]
fn jq_mode_is_unchanged_8142() -> Result<()> {
    let input = "{\"m\":[\"p\",\"q\"],\"o\":{\"1\":5},\"d\":{\"b\":{\"x\":1}}}";
    for (filter, message) in [
        ("(.m, .m[1]) = .o", "Cannot index object with number"),
        ("(.m, .m[1]) |= 3", "Cannot index number with number"),
        ("(., .m) = .m", "Cannot index array with string \"m\""),
    ] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, input, &["-c"])?;
        assert_eq!((out.as_str(), code), ("", 5), "{filter}");
        assert!(err.contains(message), "{filter}: {err}");
    }
    for (filter, expected) in [
        (
            "(.m[1], .m) = .o",
            "{\"m\":{\"1\":5},\"o\":{\"1\":5},\"d\":{\"b\":{\"x\":1}}}\n",
        ),
        (
            "(.d, .d.b) |= .b",
            "{\"m\":[\"p\",\"q\"],\"o\":{\"1\":5},\"d\":{\"x\":1,\"b\":null}}\n",
        ),
        (
            "(.d, .d.b) += {\"c\":1}",
            "{\"m\":[\"p\",\"q\"],\"o\":{\"1\":5},\"d\":{\"b\":{\"x\":1,\"c\":1},\"c\":1}}\n",
        ),
    ] {
        let (out, code) = run_jq_stdin(filter, input, &["-c"])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
