//! #9014: a multi-target replacing write (`=`, `|=`, `+=`, `*=`, `with`) that replaces a container
//! above an anchor and also writes through one of its aliases or merged keys re-homes the later
//! target onto the surviving node instead of corrupting the newly written container.
//!
//! Every JSON expectation and error expectation was captured from pinned yq v4.53.3.

use std::time::{Duration, Instant};

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*out, "", 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}

/// The issue #9014 repro document.
const REPRO: &str = "l: [[{k: &p {n: 1}}]]\nq: *p\n";

/// Two aliases outside the replaced container.
const MULTI_ALIAS: &str = "l: [[{k: &p {n: 1}}]]\nq: *p\nr: *p\n";

/// Mapping container above an anchor whose member is itself a mapping.
const MAP_CONTAINER: &str = "a: {b: {k: &p {n: {x: 1}}}}\nq: *p\n";

/// Single merge consumer outside the replaced container.
const MERGE_ONE: &str = "l: [[{k: &p {n: 1}}]]\nq:\n  <<: *p\n  m: 2\n";

/// Two merge consumers outside the replaced container.
const MERGE_TWO: &str = "l: [[{k: &p {n: 1}}]]\nq:\n  <<: *p\n  m: 2\nr:\n  <<: *p\n  s: 3\n";

/// One merge consumer and one alias outside the replaced container.
const MERGE_AND_ALIAS: &str = "l: [[{k: &p {n: 1}}]]\nq:\n  <<: *p\n  m: 2\nr: *p\n";

/// Nested anchor inside an anchored mapping, each with an alias outside the replaced container.
const NESTED_ANCHOR: &str = "l: [[{k: &p {inner: &i {n: 1}}}]]\nq: *p\nr: *i\n";

#[test]
fn nested_iter_assign_above_anchor_does_not_corrupt_container_9014() -> Result<()> {
    let repro_out = r#"{"l":[{"k":{"n":5}}],"q":{"n":{"k":{"n":5}}}}"#;
    check(
        REPRO,
        &[
            (r#".[][] = {"k": {"n": 5}}"#, repro_out),
            (r#".[][] |= {"k": {"n": 5}}"#, repro_out),
            (r#"with(.[][]; . = {"k": {"n": 5}})"#, repro_out),
            ("with(.[][]; . = 5)", r#"{"l":[5],"q":{"n":5}}"#),
            (".[][] += 1", r#"{"l":[[{"k":{"n":1}},1]],"q":{"n":2}}"#),
            ("del(.[][])", r#"{"l":[],"q":{}}"#),
            (".[][] = (.q.n + 1)", r#"{"l":[2],"q":{"n":2}}"#),
            (
                r#".l[] = [{"k": {"n": 5}}]"#,
                r#"{"l":[[{"k":{"n":5}}]],"q":{"n":1}}"#,
            ),
            (
                r#"(.. | select(tag == "!!int")) = 9"#,
                r#"{"l":[[{"k":{"n":9}}]],"q":{"n":9}}"#,
            ),
        ],
    )?;
    check(
        "l: [[{k: &p {n: 1}}], [{m: 2}]]\nq: *p\n",
        &[(
            r#".[][] = {"k": {"n": 5}}"#,
            r#"{"l":[{"k":{"n":5}},{"k":{"n":5}}],"q":{"n":{"k":{"n":5}}}}"#,
        )],
    )
}

#[test]
fn comma_targets_work_in_either_order_9014() -> Result<()> {
    let l0_qn = r#"{"l":[5],"q":{"n":5}}"#;
    let l_qn = r#"{"l":5,"q":{"n":5}}"#;
    let l0_q = r#"{"l":[5],"q":5}"#;
    check(
        REPRO,
        &[
            ("(.l[0], .q.n) = 5", l0_qn),
            ("(.q.n, .l[0]) = 5", l0_qn),
            ("(.l, .q.n) = 5", l_qn),
            ("(.q.n, .l) = 5", l_qn),
            ("(.l[0], .q) = 5", l0_q),
            ("(.q, .l[0]) = 5", l0_q),
            ("(.l[0], .q.n) |= 5", l0_qn),
            ("(.q.n, .l[0]) |= 5", l0_qn),
            ("with((.l[0], .q.n); . = 5)", l0_qn),
            ("with((.q.n, .l[0]); . = 5)", l0_qn),
            (
                "(.l[0], .q.n) += 1",
                r#"{"l":[[{"k":{"n":1}},1]],"q":{"n":2}}"#,
            ),
            ("del(.l[0], .q.n)", r#"{"l":[],"q":{}}"#),
            ("del(.q.n, .l[0])", r#"{"l":[],"q":{}}"#),
            (
                "(.l[0], .q.newkey) = 5",
                r#"{"l":[5],"q":{"n":1,"newkey":5}}"#,
            ),
            (
                "(.l[0], .q.newkey) += 1",
                r#"{"l":[[{"k":{"n":1,"newkey":null}},1]],"q":{"n":1,"newkey":1}}"#,
            ),
            ("(.l[0], .q.n) = (.q.n + 1)", r#"{"l":[2],"q":{"n":2}}"#),
            (
                "(.l[0], .q.n) = (.l[0] | length)",
                r#"{"l":[1],"q":{"n":1}}"#,
            ),
            ("(.l[0], .q.n) = (5, 6)", r#"{"l":[6],"q":{"n":6}}"#),
            ("(.l[0], .l[0][0].k.n) = 5", l0_qn),
            ("(.l[0][0].k.n, .l[0]) = 5", l0_qn),
            (
                "(.l[0], .l[0][0].k.n, .q.m) = 5",
                r#"{"l":[5],"q":{"n":5,"m":5}}"#,
            ),
        ],
    )
}

#[test]
fn multiple_aliases_stay_linked_across_and_after_replace_9014() -> Result<()> {
    check(
        MULTI_ALIAS,
        &[
            (
                r#".[][] = {"k": {"n": 5}}"#,
                r#"{"l":[{"k":{"n":5}}],"q":{"n":{"k":{"n":5}}},"r":{"n":{"k":{"n":5}}}}"#,
            ),
            (
                r#".[][] = {"k": {"n": 5}} | .r.m = 9"#,
                r#"{"l":[{"k":{"n":5}}],"q":{"n":{"k":{"n":5}},"m":9},"r":{"n":{"k":{"n":5}},"m":9}}"#,
            ),
            (
                r#".[][] = {"k": {"n": 5}} | .l[0].k.n = 99"#,
                r#"{"l":[{"k":{"n":99}}],"q":{"n":{"k":{"n":5}}},"r":{"n":{"k":{"n":5}}}}"#,
            ),
            (
                ".[][] += 1",
                r#"{"l":[[{"k":{"n":1}},1]],"q":{"n":3},"r":{"n":3}}"#,
            ),
            ("(.l[0], .q.n) = 5", r#"{"l":[5],"q":{"n":5},"r":{"n":5}}"#),
            ("(.q.n, .l[0]) = 5", r#"{"l":[5],"q":{"n":5},"r":{"n":5}}"#),
            (
                "(.l[0], .q.n, .r.m) = 5",
                r#"{"l":[5],"q":{"n":5,"m":5},"r":{"n":5,"m":5}}"#,
            ),
            (
                "(.l[0], .q.n) = 5 | .r.m = 9",
                r#"{"l":[5],"q":{"n":5,"m":9},"r":{"n":5,"m":9}}"#,
            ),
            (
                "(.l[0], .q) = 5 | .r.n = 9",
                r#"{"l":[5],"q":5,"r":{"n":9}}"#,
            ),
            ("(.l[0], .q, .r.n) = 5", r#"{"l":[5],"q":5,"r":{"n":5}}"#),
            ("(.l[0], .r, .q.n) = 5", r#"{"l":[5],"q":{"n":5},"r":5}"#),
        ],
    )?;
    check(
        "s: {a: &p {n: 1}}\nq: *p\nr: *p\n",
        &[(".s = 5 | (.q, .r.n) = 9", r#"{"s":5,"q":9,"r":{"n":9}}"#)],
    )?;
    check(
        "l: [[{k: &p 1}]]\nq: *p\nr: *p\n",
        &[
            ("(.l[0], .l[0][0].k) = 5", r#"{"l":[5],"q":5,"r":5}"#),
            ("(.l[0], .l[0][0].k) |= 5", r#"{"l":[5],"q":5,"r":5}"#),
        ],
    )?;
    check(
        MULTI_ALIAS,
        &[
            (
                r#"(.l[0], .l[0][0].k) = {"a": 2} | .r.a = 9"#,
                r#"{"l":[{"a":2}],"q":{"a":9},"r":{"a":9}}"#,
            ),
            (
                r#"(.l[0], .l[0][0].k) = {"a": 2} | .q.a = 9"#,
                r#"{"l":[{"a":2}],"q":{"a":9},"r":{"a":9}}"#,
            ),
            (
                r#"(.l[0], .l[0][0].k) = {"a": 2} | .r = 9"#,
                r#"{"l":[{"a":2}],"q":{"a":2},"r":9}"#,
            ),
            (
                r#"(.l[0], .l[0][0].k, .q.n) = {"a": 2}"#,
                r#"{"l":[{"a":2}],"q":{"a":2},"r":{"a":2}}"#,
            ),
            (
                r#"(.l[0], .l[0][0].k, .q.n) |= {"a": 2}"#,
                r#"{"l":[{"a":2}],"q":{"a":2},"r":{"a":2}}"#,
            ),
        ],
    )?;
    check(
        REPRO,
        &[(
            r#"(.l[0], .l[0][0].k, .q.n) = {"a": 2}"#,
            r#"{"l":[{"a":2}],"q":{"a":2}}"#,
        )],
    )?;
    check(
        "l: [[{k: &p {n: &i {x: 1}}}]]\nq: *p\nr: *i\n",
        &[(
            r#"(.l[0], .l[0][0].k, .q.n.x) = {"a": 2}"#,
            r#"{"l":[{"a":2}],"q":{"a":2},"r":{"x":{"a":2}}}"#,
        )],
    )
}

#[test]
fn container_shapes_compound_ops_and_in_place_updates_9014() -> Result<()> {
    let map_mul = r#"{"a":{"b":{"k":{"n":{"x":1}},"z":2}},"q":{"n":{"x":1,"z":2}}}"#;
    let map_mul_rev = r#"{"a":{"b":{"k":{"n":{"x":1,"z":2}},"z":2}},"q":{"n":{"x":1,"z":2}}}"#;
    check(
        MAP_CONTAINER,
        &[
            (r#".[][] *= {"z": 2}"#, map_mul),
            (r#".[][] += {"z": 2}"#, map_mul),
            (r#"(.a.b, .q.n) *= {"z": 2}"#, map_mul),
            (r#"(.a.b, .q.n) += {"z": 2}"#, map_mul),
            (r#"(.q.n, .a.b) *= {"z": 2}"#, map_mul_rev),
            (r#"(.q.n, .a.b) += {"z": 2}"#, map_mul_rev),
            (
                r#".[][] |= {"z": 2}"#,
                r#"{"a":{"b":{"z":2}},"q":{"n":{"z":2}}}"#,
            ),
            // A body that edits in place leaves the anchored node linked.
            (".[][] |= (.z = 2)", map_mul_rev),
            ("(.a.b, .q.n) |= (.z = 2)", map_mul_rev),
            ("(.q.n, .a.b) |= (.z = 2)", map_mul_rev),
            (
                r#".a.b += {"z": 2} | .q.n.x = 9"#,
                r#"{"a":{"b":{"k":{"n":{"x":1}},"z":2}},"q":{"n":{"x":9}}}"#,
            ),
            (
                r#".a.b *= {"z": 2} | .q.n.x = 9"#,
                r#"{"a":{"b":{"k":{"n":{"x":1}},"z":2}},"q":{"n":{"x":9}}}"#,
            ),
        ],
    )?;
    check(
        "l: [[{k: &p [1, 2]}]]\nq: *p\n",
        &[
            (".[][] = 5", r#"{"l":[5],"q":[5,5]}"#),
            ("(.l[0], .q[0]) = 5", r#"{"l":[5],"q":[5,2]}"#),
        ],
    )?;
    check(
        "l: [[{k: &p 1}]]\nq: *p\n",
        &[
            (".[][] = 5", r#"{"l":[5],"q":1}"#),
            ("(.l[0], .l[0][0].k) = 5", r#"{"l":[5],"q":5}"#),
        ],
    )?;
    check(
        "l: [[{k: &p {n: 1}}], *p]\n",
        &[(
            r#".l[][] = {"k": {"n": 5}}"#,
            r#"{"l":[[{"k":{"n":5}}],{"n":{"k":{"n":5}}}]}"#,
        )],
    )?;
    check(
        "l: {a: {x: [[{k: &p {n: 1}}]], y: *p}}\n",
        &[(".l[][][] = 5", r#"{"l":{"a":{"x":[5],"y":{"n":5}}}}"#)],
    )?;
    check(
        "l: {a: {k: &p {n: 1}}, b: *p}\n",
        &[("(.l, .l.b.n) = 5", r#"{"l":5}"#)],
    )?;
    check(
        "l: {a: {k: &p {n: 1}}, b: *p}\nq: *p\n",
        &[
            ("(.l, .l.b.n) = 5", r#"{"l":5,"q":{"n":5}}"#),
            (
                "(.l, .l.b.n) = 5 | .q.m = 9",
                r#"{"l":5,"q":{"n":5,"m":9}}"#,
            ),
        ],
    )
}

#[test]
fn merge_keys_follow_replaced_source_containers_9014() -> Result<()> {
    check(
        MERGE_ONE,
        &[
            (".[][] = 5", r#"{"l":[5],"q":{"n":5,"m":5}}"#),
            ("(.l[0], .q.n) = 5", r#"{"l":[5],"q":{"n":5,"m":2}}"#),
            ("(.q.n, .l[0]) = 5", r#"{"l":[5],"q":{"n":5,"m":2}}"#),
            (
                "(.l[0], .l[0][0].k.n) = 5",
                r#"{"l":[5],"q":{"n":5,"m":2}}"#,
            ),
            (
                "(.l[0][0].k.n, .l[0]) = 5",
                r#"{"l":[5],"q":{"n":5,"m":2}}"#,
            ),
            (".l[0] = 5 | .q.n = 9", r#"{"l":[5],"q":{"n":9,"m":2}}"#),
            ("del(.[][])", r#"{"l":[],"q":{}}"#),
            ("del(.l[0], .q.n)", r#"{"l":[],"q":{"m":2}}"#),
            ("del(.q.n, .l[0])", r#"{"l":[],"q":{"m":2}}"#),
        ],
    )?;
    check(
        MERGE_TWO,
        &[
            (
                ".[][] = 5",
                r#"{"l":[5],"q":{"n":5,"m":5},"r":{"n":5,"s":5}}"#,
            ),
            (
                ".[][] += 1",
                r#"{"l":[[{"k":{"n":1}},1]],"q":{"n":3,"m":3},"r":{"n":3,"s":4}}"#,
            ),
            (
                "(.l[0], .q.n) = 5",
                r#"{"l":[5],"q":{"n":5,"m":2},"r":{"n":5,"s":3}}"#,
            ),
            (
                "(.q.n, .l[0]) = 5",
                r#"{"l":[5],"q":{"n":5,"m":2},"r":{"n":5,"s":3}}"#,
            ),
            (
                ".l[0] = 5 | .q.n = 9",
                r#"{"l":[5],"q":{"n":9,"m":2},"r":{"n":9,"s":3}}"#,
            ),
            (
                r#".l[0] = 5 | .q = {"n": 99}"#,
                r#"{"l":[5],"q":{"n":99},"r":{"n":1,"s":3}}"#,
            ),
            (
                r#"(.l[0], .q) = {"n": 99}"#,
                r#"{"l":[{"n":99}],"q":{"n":99},"r":{"n":1,"s":3}}"#,
            ),
        ],
    )?;
    check(
        "l: [[{k: &p {n: 1}}]]\nq:\n  <<: *p\n  m: 2\nr:\n  <<: *p\n  s: 3\nt:\n  <<: *p\n  u: 4\n",
        &[(
            r#".l[0] = 5 | .q = {"n": 99} | .r.n = 7"#,
            r#"{"l":[5],"q":{"n":99},"r":{"n":7,"s":3},"t":{"n":7,"u":4}}"#,
        )],
    )?;
    check(
        MERGE_AND_ALIAS,
        &[
            (".[][] = 5", r#"{"l":[5],"q":{"n":5,"m":5},"r":{"n":5}}"#),
            (
                "(.l[0], .q.n) = 5",
                r#"{"l":[5],"q":{"n":5,"m":2},"r":{"n":5}}"#,
            ),
            (
                "(.l[0], .r.n) = 5",
                r#"{"l":[5],"q":{"n":5,"m":2},"r":{"n":5}}"#,
            ),
            (
                ".l[0] = 5 | .q.n = 9",
                r#"{"l":[5],"q":{"n":9,"m":2},"r":{"n":9}}"#,
            ),
            (
                ".l[0] = 5 | .r.n = 9",
                r#"{"l":[5],"q":{"n":9,"m":2},"r":{"n":9}}"#,
            ),
            (
                r#".l[0] = 5 | .r = {"n": 99}"#,
                r#"{"l":[5],"q":{"n":1,"m":2},"r":{"n":99}}"#,
            ),
            (
                r#"(.l[0], .r) = {"n": 99}"#,
                r#"{"l":[{"n":99}],"q":{"n":1,"m":2},"r":{"n":99}}"#,
            ),
            (
                r#".l[0] = 5 | .r = {"n": 99} | .q.n = 7"#,
                r#"{"l":[5],"q":{"n":7,"m":2},"r":{"n":99}}"#,
            ),
            (
                r#"(.l[0], .l[0][0].k) = {"n": 99}"#,
                r#"{"l":[{"n":99}],"q":{"n":99,"m":2},"r":{"n":99}}"#,
            ),
        ],
    )?;
    // Control: editing the original anchor directly still reaches its merged mapping.
    check(
        "l: {k: &p {n: 1}}\nq:\n  <<: *p\n  m: 2\n",
        &[(
            r#".l.k = {"n": 99}"#,
            r#"{"l":{"k":{"n":99}},"q":{"n":99,"m":2}}"#,
        )],
    )
}

#[test]
fn nested_anchors_and_at_anchor_targets_9014() -> Result<()> {
    check(
        NESTED_ANCHOR,
        &[
            (".[][] = 5", r#"{"l":[5],"q":{"inner":5},"r":5}"#),
            (".[][] = 5 | .r = 9", r#"{"l":[5],"q":{"inner":5},"r":9}"#),
            (
                "(.l[0], .q.inner.n) = 5",
                r#"{"l":[5],"q":{"inner":{"n":5}},"r":{"n":5}}"#,
            ),
            (
                "(.l[0], .r.n) = 5",
                r#"{"l":[5],"q":{"inner":{"n":5}},"r":{"n":5}}"#,
            ),
            (
                "(.l[0], .q.inner.n, .r.m) = 5",
                r#"{"l":[5],"q":{"inner":{"n":5,"m":5}},"r":{"n":5,"m":5}}"#,
            ),
            (
                "(.l[0], .q.inner.n) = 5 | .r.m = 9",
                r#"{"l":[5],"q":{"inner":{"n":5,"m":9}},"r":{"n":5,"m":9}}"#,
            ),
        ],
    )?;
    check(
        "l: {k: &p {n: 1}}\nq: *p\n",
        &[
            (
                r#"(.l.k, .q.n) = {"a": 2}"#,
                r#"{"l":{"k":{"a":2}},"q":{"a":2}}"#,
            ),
            (
                r#"(.q.n, .l.k) = {"a": 2}"#,
                r#"{"l":{"k":{"a":2}},"q":{"a":2}}"#,
            ),
            ("(.l.k, .q.n) = 9", r#"{"l":{"k":9},"q":9}"#),
            ("(.q.n, .l.k) = 9", r#"{"l":{"k":9},"q":9}"#),
        ],
    )?;
    check(
        "l: {k: &p {n: &i {x: 1}}}\nq: *p\nr: *i\n",
        &[(
            r#"(.l.k, .q.n.x) = {"a": 2}"#,
            r#"{"l":{"k":{"a":2}},"q":{"a":2},"r":{"x":{"a":2}}}"#,
        )],
    )?;
    // Multi-stage nested anchor re-homing across an external group.
    check(
        "l: [[{k: &p {inner: &i {n: 1}}}]]\nq: *p\ns: *p\nr: *i\n",
        &[
            (
                ".l[0] = 5 | .q = 5 | .r.n = 9",
                r#"{"l":[5],"q":5,"s":{"inner":{"n":9}},"r":{"n":9}}"#,
            ),
            (
                ".l[0] = 5 | .q = 5 | .s.inner.n = 9",
                r#"{"l":[5],"q":5,"s":{"inner":{"n":9}},"r":{"n":9}}"#,
            ),
        ],
    )
}

#[test]
fn failed_multi_target_write_restores_alias_table_9014() -> Result<()> {
    let doc = "a: {b: {k: &p {n: 1}}}\nq: *p\n";
    let want = r#"{"a":{"b":{"k":{"n":9}}},"q":{"n":9}}"#;
    for filter in [
        r#"(((.a.b, .q.n) *= {"z": 2})? // .) | .q.n = 9"#,
        r#"(((.a.b, .q.n) |= (. * {"z": 2}))? // .) | .q.n = 9"#,
        r#"(try ((.a.b, .q.n) *= {"z": 2}) catch empty), .q.n = 9"#,
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, doc, &["--jq-extensions", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn target_error_order_and_detached_errors_match_yq_9014() -> Result<()> {
    for (doc, filter, want_err) in [
        (
            REPRO,
            r#"(.l[0], .q.n) *= {"z": 2}"#,
            "cannot multiply !!seq with !!map",
        ),
        (
            REPRO,
            r#"(.q.n, .l[0]) *= {"z": 2}"#,
            "cannot multiply !!int with !!map",
        ),
        (
            "l: {k: &p {n: 1}}\nq: *p\n",
            r#"(.l.k, .q.n) *= {"a": 2}"#,
            "cannot multiply !!int with !!map",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(code, 1, "{filter}: expected exit 1, stdout={stdout:?}");
        assert!(stdout.is_empty(), "{filter}: stdout={stdout:?}");
        assert!(
            stderr.contains(want_err),
            "{filter}: expected {want_err:?} in stderr, got {stderr:?}"
        );
    }
    Ok(())
}

#[test]
fn yaml_output_is_sound_and_round_trips_9014() -> Result<()> {
    // Where `&p` is replaced, yq emits a dangling `q: *p` that cannot be read back; succinctly
    // expands `q` soundly (ADR-0018 rule 4(a)) and preserves the exact value on round-trip.
    for (filter, expected_json) in [
        (
            r#".[][] = {"k": {"n": 5}}"#,
            r#"{"l":[{"k":{"n":5}}],"q":{"n":{"k":{"n":5}}}}"#,
        ),
        ("(.l[0], .q.n) = 5", r#"{"l":[5],"q":{"n":5}}"#),
        ("(.q.n, .l[0]) = 5", r#"{"l":[5],"q":{"n":5}}"#),
    ] {
        let (yaml_out, stderr, code) = run_yq_stdin_with_stderr(filter, REPRO, &["-o=yaml"])?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{filter}");
        assert!(
            !yaml_out.contains("*p"),
            "{filter}: emitted dangling alias in {yaml_out:?}"
        );
        let (rt_json, rt_err, rt_code) =
            run_yq_stdin_with_stderr(".", &yaml_out, &["-o=json", "-I=0"])?;
        assert_eq!(
            (rt_json.trim_end(), rt_err.as_str(), rt_code),
            (expected_json, "", 0),
            "{filter}: YAML round-trip mismatch for {yaml_out:?}"
        );
    }
    // Where `&p` itself survives, YAML output keeps `&p` and `*p` byte-for-byte as yq does.
    for (doc, filter, want_yaml) in [
        (
            "l: [&p {n: 1}]\nq: *p\n",
            "(.l[0], .q.n) = 5",
            "l: [&p 5]\nq: *p\n",
        ),
        (
            REPRO,
            r#"(.. | select(tag == "!!int")) = 9"#,
            "l: [[{k: &p {n: 9}}]]\nq: *p\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=yaml"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want_yaml, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn relink_and_equal_value_rebind_with_replaced_anchors_9014() -> Result<()> {
    // Interactions between replaced-anchor re-homing (#9014) and equal-value rebind / relink (#9004).
    check(
        "l: [{k: &p {n: 1}}]\nq: *p\nr: 5\n",
        &[(
            ".l[0] = 5 | .r = .q | .r.n = 9",
            r#"{"l":[5],"q":{"n":9},"r":{"n":9}}"#,
        )],
    )?;
    check(
        "s: {a: &p {n: 1}}\nq: *p\nr: *p\n",
        &[
            (
                r#".s = 5 | (.q, .r.n) = {"n": 1}"#,
                r#"{"s":5,"q":{"n":1},"r":{"n":{"n":1}}}"#,
            ),
            (
                r#".s = 5 | (.q, .r.n) = {"n": 1} | .q.n = 9"#,
                r#"{"s":5,"q":{"n":9},"r":{"n":{"n":1}}}"#,
            ),
            (".s = 5 | (.q, .r.n) |= 9", r#"{"s":5,"q":9,"r":{"n":9}}"#),
        ],
    )?;
    check(
        "s: {a: &p {n: 1}}\nq: *p\nr: 5\n",
        &[(
            "(.s, .r) = .q | .r.n = 9",
            r#"{"s":{"n":9},"q":{"n":9},"r":{"n":9}}"#,
        )],
    )?;
    check(
        "l: [[{k: &p {inner: &i {n: 1}}}]]\nq: *p\ns: *p\nr: *i\n",
        &[(
            ".l[0] = 5 | .q |= 5 | .r.n = 9",
            r#"{"l":[5],"q":5,"s":{"inner":{"n":9}},"r":{"n":9}}"#,
        )],
    )
}

/// The limitations.md examples #9014 rewrote (`docs/compliance/yq/limitations.md`, the replaced
/// container gaps of #9000): the gaps are pinned at succinctly's answer, with yq v4.53.3's after
/// each, and the old equal-value example, which now matches yq.
#[test]
fn rewritten_replaced_container_examples_9014() -> Result<()> {
    check(
        "items: [&p {n: 1}, *p]\nq: *p\n",
        &[
            // yq: {"items":[{"n":5},{"n":1},{"n":3}],"q":{"n":3}}.
            (
                r#".items = [{"n": 5}] + .items | .q.n = 3"#,
                r#"{"items":[{"n":5},{"n":1},{"n":1}],"q":{"n":3}}"#,
            ),
            // yq: {"items":[{"n":1},{"n":4},{"n":5}],"q":{"n":4}}.
            (
                r#".items += [{"n": 5}] | .q.n = 4"#,
                r#"{"items":[{"n":1},{"n":1},{"n":5}],"q":{"n":4}}"#,
            ),
        ],
    )?;
    check(
        "s: {a: &p {n: 1}, b: *p}\nq: *p\n",
        &[
            (
                r#".s = {"a": {"n": 1}} | .q.n = 3"#,
                r#"{"s":{"a":{"n":1}},"q":{"n":3}}"#,
            ),
            // yq: {"s":{"a":{"n":1},"b":{"n":1}},"q":{"n":3}}.
            (
                r#".s = {"a": {"n": 1}, "b": {"n": 1}} | .q.n = 3"#,
                r#"{"s":{"a":{"n":3},"b":{"n":3}},"q":{"n":3}}"#,
            ),
        ],
    )
}

/// N anchored mappings, and N aliases of them, one each (as in i6869).
/// An alias rebound by a multi-target `|=` detaches even when an earlier range of targets is
/// flushed mid-loop: by a slice target whose body writes, or by a target that deletes itself.
/// The later `.b.z = 9` / `.a.z = 9` tells a detached `b` from one still linked to `a`.
#[test]
fn rebound_alias_detaches_across_mid_loop_flushes_9014() -> Result<()> {
    check(
        "a: &x {z: 1}\nb: *x\ny: &y {w: 1}\ns: [*y, 2]\n",
        &[
            (
                r#"(.b, .s[0:1][]) |= (({"t": 0} | .t = 1) | {"z": 1}) | .b.z = 9"#,
                r#"{"a":{"z":1},"b":{"z":9},"y":{"w":1},"s":[{"w":1},2]}"#,
            ),
            (
                r#"(.b, .s[0:1][]) |= (({"t": 0} | .t = 1) | {"z": 1}) | .a.z = 9"#,
                r#"{"a":{"z":9},"b":{"z":1},"y":{"w":1},"s":[{"w":1},2]}"#,
            ),
            (
                "(.b, .s[0:1][]) |= (.t = 1) | .y.w = 9",
                r#"{"a":{"z":1,"t":1},"b":{"z":1,"t":1},"y":{"w":9,"t":1},"s":[{"w":9,"t":1},2]}"#,
            ),
        ],
    )?;
    check(
        "a: &x {z: 1}\nb: *x\ns: [*x, 2]\n",
        &[
            (
                r#"(.b, .s[0:1][]) |= (({"t": 0} | .t = 1) | {"z": 1}) | .b.z = 9"#,
                r#"{"a":{"z":1},"b":{"z":9},"s":[{"z":1},2]}"#,
            ),
            (
                r#"(.b, .s[0:1][]) |= (({"t": 0} | .t = 1) | {"z": 1}) | .a.z = 9"#,
                r#"{"a":{"z":9},"b":{"z":1},"s":[{"z":9},2]}"#,
            ),
        ],
    )?;
    check(
        "a: &x {z: 1}\nb: *x\nc: [1, 2]\n",
        &[
            (
                r#"(.b, .c[0]) |= (del(select(tag == "!!int")) | {"z": 1}) | .b.z = 9"#,
                r#"{"a":{"z":1},"b":{"z":9},"c":[2]}"#,
            ),
            (
                r#"(.b, .c[0]) |= (del(select(tag == "!!int")) | {"z": 1}) | .a.z = 9"#,
                r#"{"a":{"z":9},"b":{"z":1},"c":[2]}"#,
            ),
            (
                r#"(.c[0], .b) |= (del(select(tag == "!!int")) | {"z": 1}) | .b.z = 9"#,
                r#"{"a":{"z":1},"b":{"z":9},"c":[2]}"#,
            ),
        ],
    )
}

fn anchors(n: usize) -> String {
    let mut doc = String::from("l:\n");
    for i in 0..n {
        doc.push_str(&format!("  - &a{i} {{p: {i}}}\n"));
    }
    doc.push_str("m:\n");
    for i in 0..n {
        doc.push_str(&format!("  - *a{i}\n"));
    }
    doc
}

/// Targets that replace anchors side by side, and aliases they rebind, reach nothing another
/// target replaced, so they keep the one-pass route: the per-step one took time quadratic in the
/// number of anchors (#9014's review: 1.4 s, 5.4 s and 21 s for 2,000, 4,000 and 8,000 anchors
/// in a release build, against 0.04-0.07 s on main).
#[test]
fn side_by_side_anchor_writes_are_not_quadratic_9014() -> Result<()> {
    check(
        &anchors(3),
        &[
            (".[][] = 1", r#"{"l":[1,1,1],"m":[1,1,1]}"#),
            (
                r#".[][] |= {"p": 0}"#,
                r#"{"l":[{"p":0},{"p":0},{"p":0}],"m":[{"p":0},{"p":0},{"p":0}]}"#,
            ),
            ("(.l[], .z) = 1", r#"{"l":[1,1,1],"m":[1,1,1],"z":1}"#),
        ],
    )?;
    let n = 30_000;
    let doc = anchors(n);
    for (filter, item) in [(".[][] = 1", "1"), (r#".[][] |= {"p": 0}"#, r#"{"p":0}"#)] {
        let started = Instant::now();
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, &doc, &["-o=json", "-I=0"])?;
        let took = started.elapsed();
        assert_eq!((stderr.as_str(), code), ("", 0), "{filter}");
        let items = vec![item; n].join(",");
        assert_eq!(
            stdout.trim_end(),
            format!(r#"{{"l":[{items}],"m":[{items}]}}"#),
            "{filter}"
        );
        assert!(took < Duration::from_secs(60), "{filter} took {took:?}");
    }
    Ok(())
}
