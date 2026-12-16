//! #8972: narrow yq `=` Pass-2 re-read gate (`yq_assign_lhs_may_need_reread`).
//!
//! #8466 re-reads a dynamic LHS of plain `=` over the Pass-1-vivified document whenever
//! `needs_path_prepass` was true. That cloned and compared the document and re-ran `select(...)`
//! even when the predicate only read fields disjoint from the created write tail (e.g.
//! `(.items[] | select(.active)).y = 1`) or when the LHS was a pure static comma (`(.a.b, .c) = 1`).
//!
//! Every yq row below was captured from pinned yq v4.53.3 (`-o=json -I=0` unless noted), except
//! the explicit ADR-0018 rule 4(b) non-discard rows where yq's read-only Pass 2 discards the write
//! and `succinctly yq` keeps Pass 1's target. The jq control row is from `/usr/bin/jq` 1.7.1.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*out, "", 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}

/// Disjoint selective `=` assignments take the fast path (skipping Pass 2 and, for literal RHS,
/// the document clone-and-compare) while preserving exact yq v4.53.3 semantics, including
/// post-vivification RHS reads.
#[test]
fn disjoint_selective_assign_matches_yq_8972() -> Result<()> {
    check(
        "items: [{active: true}, {active: false}]\n",
        &[
            (
                "(.items[] | select(.active)).y = 1",
                "{\"items\":[{\"active\":true,\"y\":1},{\"active\":false}]}\n",
            ),
            (
                "(.items[] | select(.active) | .y) = 1",
                "{\"items\":[{\"active\":true,\"y\":1},{\"active\":false}]}\n",
            ),
            (
                "(.items[] | select(.active | not)).y = 1",
                "{\"items\":[{\"active\":true},{\"active\":false,\"y\":1}]}\n",
            ),
            (
                "(.items[] | select(.active)).y.z = 1",
                "{\"items\":[{\"active\":true,\"y\":{\"z\":1}},{\"active\":false}]}\n",
            ),
            (
                "(.items[] | select(.active)).y = (.items[0] | keys)",
                "{\"items\":[{\"active\":true,\"y\":[\"active\",\"y\"]},{\"active\":false}]}\n",
            ),
            (
                "with(.items; (.[] | select(.active)).y = 1)",
                "{\"items\":[{\"active\":true,\"y\":1},{\"active\":false}]}\n",
            ),
            (
                "(.items[] | select(.active)).y? = 1",
                "{\"items\":[{\"active\":true,\"y\":1},{\"active\":false}]}\n",
            ),
            (
                "(.items[]? | select(.active)).y = 1",
                "{\"items\":[{\"active\":true,\"y\":1},{\"active\":false}]}\n",
            ),
        ],
    )?;
    check(
        "items: [{active: true, score: 10}, {active: true, score: 0}, {active: false, score: 10}]\n",
        &[(
            "(.items[] | select(.active == true and .score > 0)).y = 1",
            "{\"items\":[{\"active\":true,\"score\":10,\"y\":1},{\"active\":true,\"score\":0},{\"active\":false,\"score\":10}]}\n",
        )],
    )?;
    check(
        "items: [{active: true, enabled: true}, {active: true, enabled: false}, {active: false, enabled: true}]\n",
        &[(
            "(.items[] | select(.active) | select(.enabled)).y = 1",
            "{\"items\":[{\"active\":true,\"enabled\":true,\"y\":1},{\"active\":true,\"enabled\":false},{\"active\":false,\"enabled\":true}]}\n",
        )],
    )?;
    check(
        "items: [{meta: {active: true}}, {meta: {active: false}}]\n",
        &[(
            "(.items[] | select(.meta.active)).y = 1",
            "{\"items\":[{\"meta\":{\"active\":true},\"y\":1},{\"meta\":{\"active\":false}}]}\n",
        )],
    )?;
    check(
        "items: [{meta: {y: 1}}, {meta: {y: 2}}]\n",
        &[(
            "(.items[] | select(.meta.y == 1)).y = 9",
            "{\"items\":[{\"meta\":{\"y\":1},\"y\":9},{\"meta\":{\"y\":2}}]}\n",
        )],
    )?;
    check(
        "items: [{tags: [10, 20]}, {tags: [30, 40]}]\n",
        &[(
            "(.items[] | select(.tags[0] == 10)).y = 1",
            "{\"items\":[{\"tags\":[10,20],\"y\":1},{\"tags\":[30,40]}]}\n",
        )],
    )?;
    check(
        "items: [null]\n",
        &[("(.items[] | select(.active)).y = 1", "{\"items\":[null]}\n")],
    )?;
    check(
        "a: [{active: false}, {active: true}]\n",
        &[(
            "(.a[-1] | select(.active)).y = 1",
            "{\"a\":[{\"active\":false},{\"active\":true,\"y\":1}]}\n",
        )],
    )?;
    check(
        "items: [null, {active: true}]\n",
        &[(
            "(.items[] | select(.active == null)).y = 1",
            "{\"items\":[{\"y\":1},{\"active\":true}]}\n",
        )],
    )?;
    check(
        "items: [5, {active: true}]\n",
        &[(
            "(.items[] | select(.active == null)).y = 1",
            "{\"items\":[5,{\"active\":true}]}\n",
        )],
    )?;
    check(
        "a: 1\n",
        &[
            (
                "(.missing[] | select(.active)).y = 1",
                "{\"a\":1,\"missing\":[]}\n",
            ),
            (
                "(.missing | select(.active == null)).y = 1",
                "{\"a\":1,\"missing\":{\"y\":1}}\n",
            ),
        ],
    )?;
    check(
        "active: true\n",
        &[("(select(.active)).y = 1", "{\"active\":true,\"y\":1}\n")],
    )?;
    check(
        "active: false\n",
        &[("(select(.active)).y = 1", "{\"active\":false}\n")],
    )?;
    check(
        "groups: [{enabled: true, items: [{active: true}, {active: false}]}, {enabled: false, items: [{active: true}]}]\n",
        &[(
            "(.groups[] | select(.enabled) | .items[] | select(.active)).y = 1",
            "{\"groups\":[{\"enabled\":true,\"items\":[{\"active\":true,\"y\":1},{\"active\":false}]},{\"enabled\":false,\"items\":[{\"active\":true}]}]}\n",
        )],
    )
}

/// Overlapping predicates, builtins, dynamic tails, and dynamic commas keep Pass 2 active.
#[test]
fn overlapping_and_dynamic_selective_assign_keeps_reread_8972() -> Result<()> {
    // Cases where Pass 2 shifts or grows targets and both yq v4.53.3 and succinctly adopt Pass 2.
    check(
        "z: 1\n",
        &[
            ("(.a, (select(has(\"a\")) | .z)) = 9", "{\"z\":9,\"a\":9}\n"),
            (
                "(.a.b, (select(.a != null) | .z)) = 9",
                "{\"z\":9,\"a\":{\"b\":9}}\n",
            ),
            (
                "(.a, (.b | select(.a == null))) = 1",
                "{\"z\":1,\"a\":1,\"b\":1}\n",
            ),
        ],
    )?;
    check(
        "items: [{active: true, \"3\": 10}]\n",
        &[(
            "(.items[] | select(.active) | .[(. | length | tostring)]) = 99",
            "{\"items\":[{\"active\":true,\"3\":99,\"2\":null}]}\n",
        )],
    )?;
    check(
        "items: [{active: true, arr: [10]}]\n",
        &[
            (
                "(.items[] | select(.active)).arr[(.arr | length)] = 99",
                "{\"items\":[{\"active\":true,\"arr\":[10,null,99]}]}\n",
            ),
            (
                "(.items[] | select(.active) | .arr[(.arr | length)]) = 99",
                "{\"items\":[{\"active\":true,\"arr\":[10,null,99]}]}\n",
            ),
        ],
    )?;
    // Overlapping reads that still match on Pass 2.
    check(
        "items: [{a: 1}, {y: 2}]\n",
        &[
            (
                "(.items[] | select(.y == null)).y = 1",
                "{\"items\":[{\"a\":1,\"y\":1},{\"y\":2}]}\n",
            ),
            (
                "(.items[] | select(has(\"y\"))).y = 1",
                "{\"items\":[{\"a\":1},{\"y\":1}]}\n",
            ),
        ],
    )?;
    check(
        "items: [{a: 1}, {sub: {x: 2}}]\n",
        &[(
            "(.items[] | select(.sub.x == null)).sub.y = 1",
            "{\"items\":[{\"a\":1,\"sub\":{\"y\":1}},{\"sub\":{\"x\":2}}]}\n",
        )],
    )?;
    check(
        "items: [{a: 1}, {sub: {y: 2}}]\n",
        &[(
            "(.items[] | select(.sub.y == null)).sub.y = 1",
            "{\"items\":[{\"a\":1,\"sub\":{\"y\":1}},{\"sub\":{\"y\":2}}]}\n",
        )],
    )?;
    check(
        "items: [{a: 1}, {y: 1}, {a: 2}]\n",
        &[(
            "(.items[] | select((.a // .y) == 1)).y = 9",
            "{\"items\":[{\"a\":1,\"y\":9},{\"y\":9},{\"a\":2}]}\n",
        )],
    )?;
    check(
        "items: [{active: true}, {active: false}]\n",
        &[(
            "(.items[] | select(.active)) = 1",
            "{\"items\":[1,{\"active\":false}]}\n",
        )],
    )?;
    check(
        "items: [{active: true}, {active: true, y: 2}]\n",
        &[(
            "(.items[] | select(.active) | select(.y == null)).y = 1",
            "{\"items\":[{\"active\":true,\"y\":1},{\"active\":true,\"y\":2}]}\n",
        )],
    )?;
    check(
        "a: [{b: [{}]}]\n",
        &[(
            "(.a[] | select(.b[0].y == null) | .b[]).y = 1",
            "{\"a\":[{\"b\":[{\"y\":1}]}]}\n",
        )],
    )?;
    // ADR-0018 rule 4(b): yq's Pass 2 drops or misses these writes; succinctly keeps Pass 1.
    check(
        "items: [{a: 1}, {sub: {x: 2}}]\n",
        &[(
            "(.items[] | select(.sub == null)).sub.y = 1",
            "{\"items\":[{\"a\":1,\"sub\":{\"y\":1}},{\"sub\":{\"x\":2}}]}\n",
        )],
    )?;
    check(
        "items: [{a: 1}, {a: 1, b: 2}]\n",
        &[
            (
                "(.items[] | select(length == 1)).y = 1",
                "{\"items\":[{\"a\":1,\"y\":1},{\"a\":1,\"b\":2}]}\n",
            ),
            (
                "(.items[] | select(keys | length == 1)).y = 1",
                "{\"items\":[{\"a\":1,\"y\":1},{\"a\":1,\"b\":2}]}\n",
            ),
        ],
    )?;
    check(
        "items: [{a: 1}, {y: 2}]\n",
        &[(
            "(.items[] | select(has(\"y\") | not)).y = 1",
            "{\"items\":[{\"a\":1,\"y\":1},{\"y\":2}]}\n",
        )],
    )?;
    check(
        "items: [{active: true}, {active: true, z: 1}]\n",
        &[(
            "(.items[] | select(. == {\"active\": true})).y = 1",
            "{\"items\":[{\"active\":true,\"y\":1},{\"active\":true,\"z\":1}]}\n",
        )],
    )?;
    check(
        "items: [{active: true}]\n",
        &[(
            "(.items[] | select(.active) | .[(. | length)]) = 1",
            "{\"items\":[{\"active\":true,\"1\":1}]}\n",
        )],
    )
}

/// Aliased YAML documents keep Pass 2 active even when the predicate key is syntactically
/// disjoint from the write key, because alias mirroring can expose Pass 1's mutation through
/// another key.
#[test]
fn aliased_documents_keep_reread_8972() -> Result<()> {
    // Pass 1 creates `a.sub = {y: null}`, mirrored into `b.ref.sub`; Pass 2 then matches `items[1]`
    // via `.ref.sub != null` and updates existing `b.sub.y` from 0 to 1 (matches yq v4.53.3).
    check(
        "a: &a {flag: true}\nb: &b {flag: false, ref: *a, sub: {y: 0}}\nitems: [*a, *b]\n",
        &[(
            "(.items[] | select(.ref.sub != null or .flag)).sub.y = 1",
            "{\"a\":{\"flag\":true,\"sub\":{\"y\":1}},\"b\":{\"flag\":false,\"ref\":{\"flag\":true,\"sub\":{\"y\":1}},\"sub\":{\"y\":1}},\"items\":[{\"flag\":true,\"sub\":{\"y\":1}},{\"flag\":false,\"ref\":{\"flag\":true,\"sub\":{\"y\":1}},\"sub\":{\"y\":1}}]}\n",
        )],
    )?;
    // Anchor/alias presentation stays intact in YAML output.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "(.items[] | select(.active)).y = 1",
        "base: &b {active: true}\nitems: [*b, {active: false}]\n",
        &[],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (
            "base: &b {active: true, y: 1}\nitems: [*b, {active: false}]\n",
            "",
            0
        )
    );
    Ok(())
}

/// Fixed-position static commas skip Pass 2, while commas with `Iterate`, `Slice`, or negative
/// indices fall back to Pass 2 — all preserving exact yq v4.53.3 output.
#[test]
fn static_and_length_dependent_commas_match_yq_8972() -> Result<()> {
    check(
        "z: 1\n",
        &[
            ("(.a.b, .c) = 1", "{\"z\":1,\"a\":{\"b\":1},\"c\":1}\n"),
            ("(.a, .a.b) = 1", "{\"z\":1,\"a\":1}\n"),
            ("(.a.b, .a) = 1", "{\"z\":1,\"a\":1}\n"),
            ("(.a[0], .a[1]) = 1", "{\"z\":1,\"a\":[1,1]}\n"),
            ("(.a[1], .a[0]) = 1", "{\"z\":1,\"a\":[1,1]}\n"),
            ("(.a[0], .a[2]) = 1", "{\"z\":1,\"a\":[1,null,1]}\n"),
            (
                "(.a.b, .a.c) = (.a | keys)",
                "{\"z\":1,\"a\":{\"b\":[\"b\",\"c\"],\"c\":[\"b\",\"c\"]}}\n",
            ),
        ],
    )?;
    check(
        "a: [10]\n",
        &[
            ("(.a[], .a[2]) = 1", "{\"a\":[1,1,1]}\n"),
            ("(.a[2], .a[]) = 9", "{\"a\":[9,9,9]}\n"),
            ("(.a[-1], .a[2]) = 1", "{\"a\":[10,null,1]}\n"),
            ("(.a[2], .a[-1]) = 1", "{\"a\":[10,null,1]}\n"),
        ],
    )?;
    check(
        "a: [10, 20]\n",
        &[("(.a[0:2], .a[3]) = 1", "{\"a\":[10,20,null,1]}\n")],
    )
}

/// jq mode is completely untouched by the yq Pass-2 gate (`/usr/bin/jq` 1.7.1).
#[test]
fn jq_mode_unaffected_8972() -> Result<()> {
    let (stdout, stderr, code) = run_jq_stdin_with_stderr(
        "(.items[] | select(.active)).y = 1",
        "{\"items\":[{\"active\":true},{\"active\":false}]}",
        &["-c"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (
            "{\"items\":[{\"active\":true,\"y\":1},{\"active\":false}]}\n",
            "",
            0
        )
    );
    Ok(())
}
