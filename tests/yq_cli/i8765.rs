//! #8765: `map` over nodes that hold an alias never writes `*name` without its `&name`. yq
//! v4.53.3 writes the alias there and then cannot read its own output, so (ADR-0018 rule 4(a))
//! the node is written in its place, as `.a[0]` and `[.a[]]` write it.

use crate::run_yq_stdin;

const OUTSIDE: &str = "b: &b 1\na:\n  - {x: *b}\n";

#[test]
fn an_alias_to_an_anchor_outside_the_result_is_written_as_its_node_8765() -> anyhow::Result<()> {
    for (filter, input, expected) in [
        (".a | map(.)", OUTSIDE, "- {x: 1}\n"),
        (".a | map(select(true))", OUTSIDE, "- {x: 1}\n"),
        (".a | map(.) | map(.)", OUTSIDE, "- {x: 1}\n"),
        (".a | map(.x)", OUTSIDE, "- 1\n"),
        // The anchor is on an element `map` leaves out.
        (
            "map(select(.k))",
            "- &n {v: 1}\n- {k: true, x: *n}\n",
            "- {k: true, x: {v: 1}}\n",
        ),
        // The anchor is inside an element, on a part `map` does not hand on.
        ("map(.x)", "- {y: &n 1, x: *n}\n", "- 1\n"),
        // A merge from outside the result is written resolved.
        (
            ".a | map(.)",
            "base: &base\n  p: 1\na:\n  - <<: *base\n    z: 3\n",
            "- p: 1\n  z: 3\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} {input:?}");
    }
    Ok(())
}

#[test]
fn an_alias_to_an_anchor_in_the_result_stays_an_alias_8765() -> anyhow::Result<()> {
    for (filter, input, expected) in [
        (
            "map(.)",
            "- &n {v: 1}\n- {x: *n}\n",
            "- &n {v: 1}\n- {x: *n}\n",
        ),
        ("map(.)", "- {y: &n 1, x: *n}\n", "- {y: &n 1, x: *n}\n"),
        (
            "map(select(true))",
            "- &n 1\n- 2\n- *n\n",
            "- &n 1\n- 2\n- *n\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} {input:?}");
    }
    Ok(())
}

/// Iterating an alias element hands on the anchored node's own children, which come out of
/// document order.
#[test]
fn a_list_out_of_document_order_keeps_only_aliases_it_can_bind_8765() -> anyhow::Result<()> {
    for (filter, input, expected) in [
        // The anchors' names differ, so an alias whose anchor was already written stays one.
        (
            "map(.[]?)",
            "- &o {p: &m 1, q: *m}\n- *o\n",
            "- &m 1\n- *m\n- &m 1\n- *m\n",
        ),
        // Two anchors share a name. This `*n` names the `2`, but written after the `1` that
        // yq's `*n` binds to, so it is expanded.
        (
            ".a | map(.[]?)",
            "h: &o {p: &n 1}\na:\n  - {p: &n 2}\n  - *o\n  - {q: *n}\n",
            "- &n 2\n- &n 1\n- 2\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} {input:?}");
    }
    Ok(())
}

/// A copy written in place of an alias carries no anchor of its own, even one of a node that is
/// also in the list: it would take over a later alias of that name.
#[test]
fn a_copy_carries_no_anchor_of_a_listed_node_8765() -> anyhow::Result<()> {
    for (third, written) in [
        ("- p: [*t, *x]", "- [{p: {v: 1}}, *x]"),
        ("- p: {<<: *t, q: *x}", "- {p: {v: 1}, q: *x}"),
    ] {
        let input = format!("l:\n  - &t\n    p: &x {{v: 1}}\n  - p: &x {{v: 2}}\n  {third}\n");
        let (out, code) = run_yq_stdin(".l | map(.p)", &input, &[])?;
        let expected = format!("- &x {{v: 1}}\n- &x {{v: 2}}\n{written}\n");
        assert_eq!((out.as_str(), code), (expected.as_str(), 0), "{third}");
    }
    Ok(())
}
