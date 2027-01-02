//! #8825: regression coverage for yq `del()` fallback paths (when `yq_del_walk_admitted` declines
//! a target containing metadata readers, `..`, arithmetic/boolean spine stages, bound variables,
//! or `--jq-extensions` constructs) and for edge/error/optional branches inside `yq_del_walk_*`.
//!
//! All standard yq expected outputs are captured live from pinned `yq` v4.53.3; all jq expected
//! outputs are captured live from `/usr/bin/jq` 1.7.1.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

fn assert_yq_json(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), code),
            (want, 0),
            "{filter} over {input:?} (stderr={err:?})"
        );
    }
    Ok(())
}

fn assert_yq_err(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, needle) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.as_str(), code),
            ("", 1),
            "{filter} over {input:?} expected error containing {needle:?}, stderr={err:?}"
        );
        assert!(
            err.contains(needle),
            "{filter} over {input:?}: expected stderr to contain {needle:?}, got {err:?}"
        );
    }
    Ok(())
}

fn assert_yq_fails(rows: &[(&str, &str)]) -> Result<()> {
    for &(input, filter) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.as_str(), code),
            ("", 1),
            "{filter} over {input:?} expected non-zero error exit (stderr={err:?})"
        );
    }
    Ok(())
}

fn assert_yq_ext_json(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, want) in rows {
        let (out, err, code) =
            run_yq_stdin_with_stderr(filter, input, &["--jq-extensions", "-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), code),
            (want, 0),
            "--jq-extensions {filter} over {input:?} (stderr={err:?})"
        );
    }
    Ok(())
}

/// Cluster 1 (`alias_identity::iterated_del_targets`): still reachable in yq fallback when a
/// metadata reader (`| line`) declines `yq_del_walk_admitted` and `yq_slot_keeping_del_target`
/// strips the reader tail back to an iterated path over an alias document.
#[test]
fn fallback_cluster_1_iterated_del_targets_aliases_8825() -> Result<()> {
    assert_yq_json(&[
        (
            "x: &a [1, 2, 3]\ny: *a\n",
            "del(.[] | .[0] | line)",
            r#"{"x":[3],"y":[3]}"#,
        ),
        (
            "q: &q [1, 2]\nb: [*q]\n",
            "del(.b[][0] | line)",
            r#"{"q":[2],"b":[[2]]}"#,
        ),
        (
            "q: &q [1, 2]\nb: [*q]\n",
            r#"del(.b[]."0" | line)"#,
            r#"{"q":[2],"b":[[2]]}"#,
        ),
        (
            "q: &q [1, 2]\nb: [*q]\n",
            "del(. | .b[][0] | line)",
            r#"{"q":[2],"b":[[2]]}"#,
        ),
        (
            "q: &q [1, 2]\nb: null\n",
            "del(.b[][0] | line)",
            r#"{"q":[1,2],"b":[]}"#,
        ),
        (
            "q: &q [1, 2]\nb: 5\n",
            "del(.b[][0] | line)",
            r#"{"q":[1,2],"b":5}"#,
        ),
    ])
}

/// Cluster 2 (`yq_del_slice_outcome`, `delete_step_expr`, `yq_del_pad_only`, `yq_del_walk_pads`,
/// `yq_del_walk_error`): still reachable in yq fallback for unadmitted `del()` targets involving
/// slices alongside metadata readers.
#[test]
fn fallback_cluster_2_slice_outcome_pad_only_and_walk_error_8825() -> Result<()> {
    assert_yq_json(&[
        (
            r#"{"a":[1,2,3],"b":4}"#,
            "del(.a[0:2] | line)",
            r#"{"b":4}"#,
        ),
        (
            r#"{"a":{"b":[1,2,3],"c":4}}"#,
            "del(.a.b[0:2] | line)",
            r#"{"a":{"c":4}}"#,
        ),
        (
            r#"{"a":[1,2,3],"b":4}"#,
            "del(.a[0:2][0] | line)",
            r#"{"a":[1,2,3],"b":4}"#,
        ),
        (
            r#"{"a":[1,2,3],"b":4}"#,
            "del(.a[0:2].x?, (.b | line))",
            r#"{"a":[1,2,3]}"#,
        ),
        (
            "[1]",
            "del(.[3][0:2][0], (.[0] | line))",
            "[null,null,null]",
        ),
        (
            r#"{"a":null,"b":1}"#,
            "del(.a[2][0:2][0], (.b | line))",
            r#"{"a":[null,null,null]}"#,
        ),
        (
            r#"{"a":[1,2,3],"b":4}"#,
            "del(.a[0:2][0][1:3], (.b | line))",
            r#"{"a":[1,2,3]}"#,
        ),
        (
            r#"{"a":[[1,2],[3,4]],"b":5}"#,
            "del(.a[][0:1] | line)",
            r#"{"a":[],"b":5}"#,
        ),
        (
            r#"{"a":{"x":[1,2],"y":[3,4]},"b":5}"#,
            "del(.a[][0:1] | line)",
            r#"{"a":{},"b":5}"#,
        ),
        (
            r#"{"a":[[1,2]],"b":5}"#,
            "del(.a[][0:1][0] | line)",
            r#"{"a":[[1,2]],"b":5}"#,
        ),
        (
            r#"{"a":{"x":[1,2]},"b":5}"#,
            "del(.a[][0:1][0] | line)",
            r#"{"a":{"x":[1,2]},"b":5}"#,
        ),
        (
            r#"{"a":"hello","b":1}"#,
            "del(.a[0:2].x, (.b | line))",
            r#"{"a":"hello"}"#,
        ),
    ])?;

    assert_yq_err(&[
        (
            r#"{"a":[1,2,3],"b":4}"#,
            "del(.a[0:2].x, (.b | line))",
            "Cannot index array with string \"x\"",
        ),
        (
            r#"{"a":[[1,2]],"b":4}"#,
            "del(.a[0:2][].x, (.b | line))",
            "Cannot index array with string \"x\"",
        ),
        (
            r#"{"a":[[1,2]],"b":4}"#,
            "del(.a[0:2][].x[0:1], (.b | line))",
            "Cannot index array with string \"x\"",
        ),
        (
            r#"{"a":[1,2],"b":4}"#,
            "del(.a[0:2][-5], (.b | line))",
            "index [-5] out of range, array size is 2",
        ),
    ])
}

/// Clusters 3 & 4 (`yq_delete_skips_bound_stage`, `yq_absent_delete_slice`,
/// `names_document_node`, and `resolve_seq_stage`'s absent bound-slice skip): still reachable in
/// yq fallback when a computed-bound slice appears in an unadmitted comma `del()`.
#[test]
fn fallback_clusters_3_and_4_absent_delete_slice_and_bound_skip_8825() -> Result<()> {
    assert_yq_json(&[
        (
            r#"[{"a":[1,2]}]"#,
            r#"del(.[1].a[(error("boom")):][0], (.[0].z | line))"#,
            r#"[{"a":[1,2]},null]"#,
        ),
        (
            r#"[{"a":[1,2]}]"#,
            r#"del(.[1].a[(error("boom")):]?, (.[0].z | line))"#,
            r#"[{"a":[1,2]},null]"#,
        ),
        (
            r#"[{"a":[1,2]}]"#,
            r#"del(.[1].a[(error("boom")):] | .[0 + 0], (.[0].z | line))"#,
            r#"[{"a":[1,2]},null]"#,
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"del(.missing[(error("boom")):], (.b | line))"#,
            r#"{"a":1}"#,
        ),
        (
            r#"{"a":{"x":1},"b":2}"#,
            r#"del(.a[0][(error("boom")):], (.b | line))"#,
            r#"{"a":{"x":1}}"#,
        ),
        (
            r#"{"a":5,"b":2}"#,
            r#"del(.a.x[(error("boom")):], (.b | line))"#,
            r#"{"a":5}"#,
        ),
        (
            r#"{"a":[1],"b":2}"#,
            r#"del(.a[2][0].x[(error("boom")):], (.b | line))"#,
            r#"{"a":[1,null,[null]]}"#,
        ),
    ])?;

    assert_yq_err(&[
        (
            r#"[{"a":[1,2]}]"#,
            r#"del(.[1].a[(error("boom")):] | error("tail"), (.[0].z | line))"#,
            "tail",
        ),
        (
            r#"{"a":[[1,2]],"b":2}"#,
            r#"del(.a[0][(error("boom")):], (.b | line))"#,
            "boom",
        ),
        (
            r#"{"a":[1],"b":2}"#,
            r#"del(.a[-5][(error("boom")):], (.b | line))"#,
            "index [-5] out of range, array size is 1",
        ),
    ])
}

/// Cluster 5 (`resolve_del_path_branches` tail, `yq_del_branches_after_last_stop`,
/// `yq_del_branches_with_empty_context_stops` and its helpers, `yq_slot_keeping_del_target`):
/// still reachable for unadmitted arithmetic/boolean/metadata-reader/recursive-descent targets.
#[test]
fn fallback_cluster_5_empty_context_stops_and_slot_keeping_8825() -> Result<()> {
    assert_yq_json(&[
        (
            r#"{"a":1,"b":2,"e":[]}"#,
            "del(.a, (.e[] | 1 + 1), .b)",
            r#"{"a":1,"e":[]}"#,
        ),
        (
            r#"{"a":1,"b":2,"e":[]}"#,
            "del(.a, (.e[] | 1), (.b | line))",
            r#"{"a":1,"e":[]}"#,
        ),
        (
            r#"{"a":1,"b":2}"#,
            "del(.a, (.zz[] | 1), (.b | line))",
            r#"{"a":1}"#,
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"del(.a, (.zz[] | {"k":[1]}), (.b | line))"#,
            r#"{"a":1}"#,
        ),
        (
            r#"{"a":1,"b":2,"e":[]}"#,
            "del(.a, (.e[] | (1, .b) | select(false)), (.b | line))",
            r#"{"e":[]}"#,
        ),
        (
            r#"{"a":1,"b":2,"e":[]}"#,
            "del(.a, (.e[] | 1 as $x | $x), (.b | line))",
            r#"{"a":1,"e":[]}"#,
        ),
        (
            r#"{"a":1,"b":2,"e":[]}"#,
            "del(.a, (.e[] | 1 | line), .b)",
            r#"{"a":1,"e":[]}"#,
        ),
        (r#"{"a":1,"b":2}"#, "del((.a | line), .b)", "{}"),
        (
            r#"{"a":1,"b":2}"#,
            "del((.a | tostring), (.b | line))",
            "{}",
        ),
        (r#"{"a":1,"b":2}"#, "del(.. | line)", "{}"),
        (r#"{"a":1,"b":2}"#, "del((., .a) | line)", r#"{"b":2}"#),
        (r#"{"a":1,"b":2}"#, "del(.a | key)", r#"{"b":2}"#),
        (
            r#"{"a":1,"b":2}"#,
            "del(.a | key | key)",
            r#"{"a":1,"b":2}"#,
        ),
        ("true", "del(true and true)", "true"),
    ])?;

    assert_yq_err(&[(
        r#"{"a":1,"b":2,"e":[]}"#,
        r#"del(.a, (.e[] | {"k":error("boom")} | 1), (.b | line))"#,
        "boom",
    )])
}

/// Cluster 6 (`yq_del_front_counted_paths`, `del_branch_slice_paths`,
/// `delete_trie_array_by_names`, and `delete_trie_array`'s yq-mode arms): still reachable for
/// multi-path yq fallback deletes.
#[test]
fn fallback_cluster_6_front_counted_and_delete_trie_yq_8825() -> Result<()> {
    assert_yq_json(&[
        (
            r#"{"s":[[[10,20]],[[30]],[[40]]],"z":1}"#,
            "del(.s[-3][0], .s[0][0][0], (.z | line))",
            r#"{"s":[[],[[30]],[[40]]]}"#,
        ),
        (
            r#"{"s":[[10,20]],"z":1}"#,
            r#"del(.s["0"][0], .s[0][1], (.z | line))"#,
            r#"{"s":[[]]}"#,
        ),
        (
            r#"{"s":[[10]],"z":1}"#,
            "del(.s[2], .s[-1][0], (.z | line))",
            r#"{"s":[[10],null]}"#,
        ),
        (
            "[10,20,30,40]",
            r#"del(.["0"], .[1], (.[2] | line))"#,
            "[40]",
        ),
        (
            r#"[{"a":1,"b":2,"c":3}]"#,
            r#"del(.["0"].a, .[0].b, (.[0].z | line))"#,
            r#"[{"c":3}]"#,
        ),
        (
            r#"{"x":null,"y":1,"z":2}"#,
            "del(.x[2], .y, (.z | line))",
            r#"{"x":[null,null]}"#,
        ),
        (
            r#"{"a":{"1":{"b":1,"c":2}},"l":[10,20],"z":3}"#,
            "del(.a[1].b, .l[0], (.z | line))",
            r#"{"a":{"1":{"c":2}},"l":[20]}"#,
        ),
        ("2.5", "del(.[(0,1)], (.. | select(false)))", "2.5"),
        (
            "null",
            "del(.[2], .[3], (.. | select(false)))",
            "[null,null]",
        ),
    ])
}

/// Clusters 7 & 8 (`rewrite_yq_del_comma_branches`, `fold_root_slice_bounds`, `yq_del_stop_leaf`,
/// `del_leaf_only_deletes`, `vivify_del_comma_iterate_targets`, `vivify_del_null_bracket_targets`,
/// `vivify_recurse`, `fold_literal_bracket_keys`): still reachable for unadmitted comma and `..`
/// `del()` targets.
#[test]
fn fallback_clusters_7_and_8_comma_rewrite_and_vivify_prepasses_8825() -> Result<()> {
    assert_yq_json(&[
        (
            r#"{"a":1,"b":2,"c":3}"#,
            "del((.a, .[2:3]), (.c | line))",
            r#"{"a":1,"b":2}"#,
        ),
        (
            r#"{"a":1,"b":1,"c":3}"#,
            "del(.a, .[(.b):3], (.c | line))",
            r#"{"a":1,"b":1}"#,
        ),
        (
            r#"{"a":[1,2],"b":[3,4],"c":5}"#,
            "del(.a[0:1], .b[0:2][0], (.c | line))",
            r#"{"b":[3,4]}"#,
        ),
        (
            r#"{"a":[1,2],"c":3}"#,
            "del(.a[0], .[2:3], (.c | line))",
            r#"{"a":[1,2]}"#,
        ),
        (
            r#"{"a":[1,2],"c":3}"#,
            "del(.a[], .[2:3], (.c | line))",
            r#"{"a":[1,2]}"#,
        ),
        (
            r#"{"n":null,"c":3}"#,
            "del(.n.k, .[2:3], (.c | line))",
            r#"{"n":null}"#,
        ),
        (r#"{"c":3}"#, "del(.missing, .[2:3], (.c | line))", "{}"),
        (
            "[1,2]",
            "del(.[5][], (.[0] | line))",
            "[2,null,null,null,[]]",
        ),
        (
            r#"{"a":1,"b":2}"#,
            "del(.missing[].x, (.a | line))",
            r#"{"b":2}"#,
        ),
        (
            r#"{"a":1,"b":2}"#,
            "del(.missing[]?, (.a | line))",
            r#"{"b":2}"#,
        ),
        (
            r#"{"a":[1,2],"b":3}"#,
            "del((.a[5][] | line), (.missing[] | line))",
            r#"{"a":[1,2,null,null,null,[]],"b":3}"#,
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"del(.missing[], .a[("k0","k1")], (.b | line))"#,
            r#"{"a":1}"#,
        ),
        (
            r#"{"a":null,"b":1}"#,
            r#"del(.. | .["k"])"#,
            r#"{"a":{},"b":1}"#,
        ),
        (
            r#"{"a":null,"n":"k"}"#,
            "del(.a[.n], (.. | select(false)))",
            r#"{"a":{},"n":"k"}"#,
        ),
        (
            r#"{"a":null,"b":[null],"c":1}"#,
            r#"del((.a[0]["k"], .b[]["k"]), .. | select(false))"#,
            r#"{"a":[{}],"b":[{}],"c":1}"#,
        ),
        (
            r#"{"a":null,"b":null,"c":1}"#,
            r#"del((.a, .b)[0]["k"], (.. | select(false)))"#,
            r#"{"a":[{}],"b":[{}],"c":1}"#,
        ),
        (
            r#"{"a":null,"b":1}"#,
            r#"del(.a[0]["k"], (.b | line))"#,
            r#"{"a":[{}]}"#,
        ),
    ])
}

/// Clusters 9 & 10 (`del_on_owned` fallback dispatch, `delete_at_path`, and `delete_path_steps`
/// yq-mode arms): still reachable for unadmitted single-path, root-delete, and bound-variable
/// `del()` targets.
#[test]
fn fallback_clusters_9_and_10_del_on_owned_and_delete_path_steps_8825() -> Result<()> {
    assert_yq_json(&[
        (r#"{"a":1}"#, "del(., (.. | select(false)))", ""),
        (
            r#"{"a":1,"b":2}"#,
            "del(.[0:2], (.. | select(false)))",
            r#"{"a":1,"b":2}"#,
        ),
        (r#"{"a":1,"b":2}"#, ". as $r | del($r)", r#"{"a":1,"b":2}"#),
        ("[1,2]", "del(.[5].a | line)", "[1,2,null,null,null,null]"),
        (
            "[1,2]",
            "del(.[3][2].a | line)",
            "[1,2,null,[null,null,null]]",
        ),
        (
            "[1,2]",
            "del(.[5].missing[2] | line)",
            "[1,2,null,null,null,null]",
        ),
        (
            r#"{"a":{"1":{"b":1,"c":2}}}"#,
            "del(.a[1].b | line)",
            r#"{"a":{"1":{"c":2}}}"#,
        ),
        (
            r#"{"a":{"x":1}}"#,
            "del(.a[5].y | line)",
            r#"{"a":{"x":1}}"#,
        ),
        ("[1,2]", "del(.[5][] | line)", "[1,2,null,null,null,[]]"),
        (r#"{"x":null}"#, "del(.x.a[].b | line)", r#"{"x":null}"#),
        (r#"{"a":5}"#, "del(.a[].b | line)", r#"{"a":5}"#),
    ])?;

    assert_yq_err(&[(
        r#"{"a":[1,2]}"#,
        "del(.a[-5].b | line)",
        "index [-5] out of range, array size is 2",
    )])
}

/// Edge and error branches inside `yq_del_walk_*` for `YqDelNode::with_value`,
/// `yq_del_step_index`, `yq_del_step_field`, `yq_del_eval_slice_bound`, `Expr::Iterate`,
/// `Expr::IndexExpr`, `Expr::SliceExpr`, formats/builtins, `//`, and `as`.
#[test]
fn yq_del_walk_index_field_slice_and_iterate_edges_8825() -> Result<()> {
    assert_yq_json(&[
        // `YqDelNode::with_value` on Live, Parentless, and Detached arrays + Detached Null/Object/Scalar
        (
            r#"{"a":[1],"b":2}"#,
            "del(.a | [1] | .[2] | parent)",
            r#"{"b":2}"#,
        ),
        (
            r#"{"a":[1],"b":2}"#,
            "del([1] | .[2] | parent)",
            r#"{"a":[1],"b":2}"#,
        ),
        (
            r#"{"a":[1],"b":2}"#,
            "del(.a | [[1]] | .[0][2] | parent)",
            r#"{"a":[1],"b":2}"#,
        ),
        (
            r#"{"a":[1],"b":2}"#,
            "del(.a | [[1]] | .[0][2] | parent | parent)",
            r#"{"b":2}"#,
        ),
        (
            r#"{"a":[1,2,3],"b":4}"#,
            "del(.a | [null] | .[0][2] | parent)",
            r#"{"a":[1,2,3],"b":4}"#,
        ),
        (
            r#"{"a":[1,2,3],"b":4}"#,
            "del(.a | [null] | .[0][2] | parent | parent)",
            r#"{"b":4}"#,
        ),
        (
            r#"{"a":[1],"b":2}"#,
            r#"del(.a | [{"1":10}] | .[0][1] | parent)"#,
            r#"{"a":[1],"b":2}"#,
        ),
        (
            r#"{"a":[1],"b":2}"#,
            r#"del(.a | [{"1":10}] | .[0][1] | parent | parent)"#,
            r#"{"b":2}"#,
        ),
        (
            r#"{"a":[1],"b":2}"#,
            r#"del(.a | [{"1":10}] | .[0][9] | parent)"#,
            r#"{"a":[1],"b":2}"#,
        ),
        (
            r#"{"a":[1],"b":2}"#,
            "del(.a | [5] | .[0][0] | parent)",
            r#"{"a":[1],"b":2}"#,
        ),
        // Live ObjectIntKey terminal no-op (#2353) vs mid-chain navigation (#4085) and scalar no-op
        ("a:\n  1: 10\n", "del(.a[1])", r#"{"a":{"1":10}}"#),
        ("a:\n  1: 10\n", "del(.a[9])", r#"{"a":{"1":10}}"#),
        (
            "a:\n  1: {b: 2, c: 3}\n",
            "del(.a[1].b)",
            r#"{"a":{"1":{"c":3}}}"#,
        ),
        (r#"{"a":"hi"}"#, "del(.a[0])", r#"{"a":"hi"}"#),
        (r#"{"a":5}"#, "del(.a[0])", r#"{"a":5}"#),
        // Detached slice indexing (negative in-bounds, positive pad + parent)
        (r#"{"a":[1,2,3]}"#, "del(.a[0:2][-1])", r#"{"a":[1,2,3]}"#),
        (r#"{"a":[1,2,3]}"#, "del(.a[0:2][4] | parent)", "{}"),
        // `yq_del_step_field` on Detached, string-integer array keys, and `?`-suppressed array field
        (
            r#"{"a":[1],"b":2}"#,
            r#"del(.a | [{"x":1}] | .[0].x | parent)"#,
            r#"{"a":[1],"b":2}"#,
        ),
        (
            r#"{"a":[1],"b":2}"#,
            r#"del(.a | [{"x":1}] | .[0].x | parent | parent)"#,
            r#"{"b":2}"#,
        ),
        (r#"{"a":[10,20]}"#, r#"del(.a."0")"#, r#"{"a":[20]}"#),
        (r#"{"a":[10,20]}"#, r#"del(.a."-1")"#, r#"{"a":[10]}"#),
        (r#"{"a":[10,20]}"#, "del(.a.x?)", r#"{"a":[10,20]}"#),
        // Detached `slice_origin` nested object, array, and iterate through aliases
        (
            "a: &a {y: 1}\ns: [{x: {z: *a}}]\n",
            "del(.s[0:1][0].x.z.y)",
            r#"{"a":{},"s":[{"x":{"z":{}}}]}"#,
        ),
        (
            "a: &a {k: 1}\ns: [{p: *a, q: 2}]\n",
            "del(.s[0:1][0][].k)",
            r#"{"a":{},"s":[{"p":{},"q":2}]}"#,
        ),
        (
            "a: &a {k: 1}\ns: [[*a, 5]]\n",
            "del(.s[0:1][0][0].k)",
            r#"{"a":{},"s":[[{},5]]}"#,
        ),
        (
            "a: &a {k: 1}\ns: [5]\n",
            "del(.s[0:1][0][])",
            r#"{"a":{"k":1},"s":[5]}"#,
        ),
        // Live and Detached Iterate on Object, Null, and Scalar
        (
            r#"{"a":{"x":1,"y":2},"b":3}"#,
            "del(.a[])",
            r#"{"a":{},"b":3}"#,
        ),
        (r#"{"a":null,"b":3}"#, "del(.a[])", r#"{"a":[],"b":3}"#),
        (r#"{"a":5,"b":3}"#, "del(.a[])", r#"{"a":5,"b":3}"#),
        (
            r#"{"a":[1],"b":2}"#,
            r#"del(.a | [{"x":1}] | .[0][] | parent)"#,
            r#"{"a":[1],"b":2}"#,
        ),
        (
            r#"{"a":[1],"b":2}"#,
            r#"del(.a | [{"x":1}] | .[0][] | parent | parent)"#,
            r#"{"b":2}"#,
        ),
        (
            r#"{"a":[1],"b":2}"#,
            "del(.a | [5] | .[0][] | parent)",
            r#"{"a":[1],"b":2}"#,
        ),
        // `IndexExpr` & `SliceExpr` edge cases
        (r#"{"a":[1,2]}"#, "del(.missing[0 + 1])", r#"{"a":[1,2]}"#),
        (
            r#"{"a":null,"b":1}"#,
            r#"del(.a["k"])"#,
            r#"{"a":{},"b":1}"#,
        ),
        (r#"{"a":null,"b":1}"#, "del(.a[1.5])", r#"{"a":{},"b":1}"#),
        (r#"{"a":null,"b":1}"#, "del(.a[true])", r#"{"a":{},"b":1}"#),
        (
            r#"{"a":{"true":1,"b":2}}"#,
            "del(.a[true])",
            r#"{"a":{"b":2}}"#,
        ),
        (r#"{"a":5,"b":2}"#, "del(.a[true])", r#"{"a":5,"b":2}"#),
        (r#"{"a":[1,2]}"#, "del(.a[true]?)", r#"{"a":[1,2]}"#),
        (r#"{"a":[1,2]}"#, "del(.a[1.5]?)", r#"{"a":[1,2]}"#),
        (
            r#"{"a":[1,2,3]}"#,
            "del(.missing[0 + 1:2])",
            r#"{"a":[1,2,3]}"#,
        ),
        (r#"{"a":[1,2,3]}"#, r#"del(.a["0":"2"])"#, "{}"),
        (
            r#"{"a":[1,2,3],"b":4}"#,
            r#"del(.a[("0" + ""):("2" + "")])"#,
            r#"{"b":4}"#,
        ),
        // Slot-keeping formats/builtins, `now`, `strenv`, `Object` with computed key, `//`, `as`, stops
        (r#"{"a":1,"b":2}"#, "del(.a | tostring)", r#"{"b":2}"#),
        (r#"{"a":1,"b":2}"#, "del(.a | length)", r#"{"b":2}"#),
        (r#"{"a":1,"b":2}"#, "del(.a | not)", r#"{"b":2}"#),
        (r#"{"a":1,"b":2}"#, "del(.a | type)", r#"{"b":2}"#),
        (r#"{"a":1,"b":2}"#, "del(.a | to_json)", r#"{"b":2}"#),
        (r#"{"a":1,"b":2}"#, "del(.a | @json)", r#"{"b":2}"#),
        (r#"{"a":1,"b":2}"#, "del(.a | to_yaml(2))", r#"{"b":2}"#),
        (
            r#"{"a":1,"b":2,"e":[]}"#,
            "del(.a, (.e[] | now), .b)",
            r#"{"a":1,"e":[]}"#,
        ),
        (
            r#"{"a":1,"b":2,"e":[]}"#,
            "del(.a, (.e[] | strenv(SUCCINCTLY_TEST_UNSET_8825)), .b)",
            r#"{"a":1,"e":[]}"#,
        ),
        (
            r#"{"k":"x","a":1,"b":2}"#,
            "del({(.k): .a})",
            r#"{"k":"x","a":1,"b":2}"#,
        ),
        (r#"{"a":1,"b":2}"#, "del(.missing // .b)", r#"{"a":1}"#),
        (r#"{"a":1,"b":2}"#, "del(.a // .b)", r#"{"b":2}"#),
        (r#"{"a":false,"b":2}"#, "del(.a // .b)", r#"{"a":false}"#),
        (
            r#"{"a":[false,true,null]}"#,
            "del(.a[] // select(false))",
            r#"{"a":[]}"#,
        ),
        (
            r#"{"e":[],"a":[10,20]}"#,
            "del((.e[] | 1) as $x | .a[$x])",
            r#"{"e":[],"a":[10]}"#,
        ),
        (
            r#"{"e":[],"b":1,"c":2}"#,
            "del(.e[] as $x | .b)",
            r#"{"e":[],"c":2}"#,
        ),
        (r#"{"a":1,"b":2}"#, "del(.a, .)", ""),
        (r#"{"a":1,"b":2}"#, "del(.a, 1, .b)", r#"{"a":1}"#),
        (r#"{"a":1,"b":2}"#, "del(.missing)", r#"{"a":1,"b":2}"#),
    ])?;

    assert_yq_err(&[
        (
            r#"{"a":[1,2,3]}"#,
            "del(.a[0:2][-5])",
            "index [-5] out of range, array size is 2",
        ),
        (
            r#"{"a":[1,2,3]}"#,
            "del([null] | .[0][-1])",
            "index [-1] out of range, array size is 0",
        ),
        (
            r#"{"a":[10,20]}"#,
            "del(.a.x)",
            "Cannot index array with string \"x\"",
        ),
        (
            r#"{"a":[1,2]}"#,
            "del(.a[true])",
            "Cannot index array with boolean",
        ),
        (r#"{"a":[1,2]}"#, "del(.a[1.5])", "array"),
        (r#"{"a":[1,2,3],"b":4}"#, "del(.a[0.5:2])", "integer"),
        (r#"{"a":1,"b":2}"#, r#"del(.a | error("z"))"#, "z"),
        (r#"{"a":1,"b":2}"#, r#"del(error("z") as $x | .b)"#, "z"),
        (
            r#"{"a":1,"b":2,"e":[]}"#,
            "del(.a, (.e[] | env(SUCCINCTLY_TEST_UNSET_8825)), .b)",
            "SUCCINCTLY_TEST_UNSET_8825",
        ),
    ])
}

/// Subexpression admission, `yq_del_subexpr_preserves_parent`, `yq_del_eval_binary_subexpr`,
/// `ParentN`, and error propagation inside `yq_del_walk_expr_inner`.
#[test]
fn yq_del_walk_subexpr_binary_parent_and_errors_8825() -> Result<()> {
    let ab = r#"{"a":[1],"b":2}"#;
    let obj_a = r#"{"a":{"x":[1],"e":[]},"b":2}"#;
    assert_yq_json(&[
        // `yq_del_subexpr_preserves_parent` & `yq_del_subexpr_admitted_in`
        (
            ab,
            "del(.a | select((.[0] // 1 | parent | length) == 1))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select(((.[0], .[0]) | parent | length) == 1))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((.[0]? | parent | length) == 1))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((.[0 + 0] | parent | length) == 1))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((.[0:1 + 0] | parent | .b) == 2))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((1 as $x | .[0] | parent | length) == 1))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((.[0] | parent(1) | length) == 1))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((select(parent | .b == 2)) | length == 1))",
            r#"{"b":2}"#,
        ),
        (
            r#"{"a":[1],"k":"x","b":2}"#,
            "del(.a | select({(parent | .k): .[0]} | .x == 1))",
            r#"{"k":"x","b":2}"#,
        ),
        (
            r#"{"a":[1,2],"s":0,"e":1,"b":2}"#,
            "del(.a | select(.[(parent | .s):(parent | .e)] | length == 1))",
            r#"{"s":0,"e":1,"b":2}"#,
        ),
        // `key` inside `select` declines walker cleanly into fallback
        (
            ab,
            r#"del(.a | select(1 as $v | $v == 1 and key == "a"))"#,
            r#"{"b":2}"#,
        ),
        (
            ab,
            r#"del(1 as $v | .a | select(key == "a" and $v == 1))"#,
            r#"{"b":2}"#,
        ),
        // `yq_del_eval_binary_subexpr`: empty-left, empty-right, both-empty, re-emit, skip-right
        (obj_a, "del(.a | select((.e[] | 1) == .x[0]))", r#"{"b":2}"#),
        (obj_a, "del(.a | select(.x[0] == (.e[] | 1)))", r#"{"b":2}"#),
        (
            obj_a,
            "del(.a | select(.missing == (.e[] | .y)))",
            r#"{"b":2}"#,
        ),
        (obj_a, "del(.a | select(.missing == (.e[] | 1)))", obj_a),
        (obj_a, "del(.a | select((.e[] | 1) == .missing))", obj_a),
        (obj_a, "del(.a | select(.missing == .x[0]))", obj_a),
        (obj_a, "del(.a | select(.x[0] == .missing))", obj_a),
        (
            obj_a,
            "del(.a | select((.missing + .x[0]) == 1))",
            r#"{"b":2}"#,
        ),
        (
            obj_a,
            "del(.a | select((.x[0] + .missing) == 1))",
            r#"{"b":2}"#,
        ),
        (obj_a, "del(.a | select((.missing * .x[3]) == 1))", obj_a),
        (
            obj_a,
            r#"del(.a | select((.missing * error("z")) == 1))"#,
            obj_a,
        ),
        (obj_a, "del(.a | select((.x[0] * .missing) == 1))", obj_a),
        (
            obj_a,
            "del(.a | select((.missing == .x[3]) | not))",
            r#"{"a":{"x":[1,null,null,null],"e":[]},"b":2}"#,
        ),
        (
            obj_a,
            "del(.a | select((.x[3] == .missing) | not))",
            r#"{"a":{"x":[1,null,null,null],"e":[]},"b":2}"#,
        ),
        // Subexpr fallback stage (`to_number`) and `ParentN` exceeding depth / negative wraparound
        (
            r#"{"a":["42"],"b":2}"#,
            "del(.a | select((.[0] | to_number) == 42))",
            r#"{"b":2}"#,
        ),
        (
            r#"{"a":{"b":1},"c":2}"#,
            "del(.a.b | parent(5))",
            r#"{"a":{"b":1},"c":2}"#,
        ),
        (r#"{"a":{"b":1},"c":2}"#, "del(.a.b | parent(-1))", ""),
    ])?;

    assert_yq_err(&[
        (ab, r#"del(.a | select(.[0] | error("z")))"#, "z"),
        (ab, r#"del(.a | select(.[0] and error("z")))"#, "z"),
        (ab, r#"del(.a | select(.[0] == 9 or error("z")))"#, "z"),
        (ab, r#"del(.a | [error("z")])"#, "z"),
        (ab, r#"del(.a | {"k": error("z")})"#, "z"),
    ])?;

    assert_yq_fails(&[
        (ab, "del(.a | select(({} + .[0]) == 1))"),
        (
            r#"{"a":["bad"],"b":2}"#,
            "del(.a | select((.[0] | to_number) == 1))",
        ),
    ])?;

    // `parent(f)` needs `--jq-extensions` (#10289).
    for filter in [r#"del(.a.b | parent("bad"))"#, "del(.a.b | parent(-0.5))"] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(
            filter,
            r#"{"a":{"b":1},"c":2}"#,
            &["-o=json", "-I=0", "--jq-extensions"],
        )?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    }
    Ok(())
}

/// `--jq-extensions` shapes inside `yq_del_walk_*` and fallback (`empty`, `if`, `def`, and
/// generic `?` error suppression).
#[test]
fn yq_del_walk_and_fallback_jq_extensions_8825() -> Result<()> {
    let ab = r#"{"a":[1],"b":2}"#;
    assert_yq_ext_json(&[
        (r#"{"a":1,"b":2}"#, "del(empty)", r#"{"a":1,"b":2}"#),
        (
            r#"{"a":[1,2],"b":3}"#,
            "del(.a[empty])",
            r#"{"a":[],"b":3}"#,
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"del(.a | error("z")?)"#,
            r#"{"a":1,"b":2}"#,
        ),
        (r#"{"a":1,"b":2}"#, r#"del(.a | error("z"))?"#, ""),
        (
            r#"{"a":[1,2],"b":3}"#,
            r#"del(.a[] | select(error("z"))?)"#,
            r#"{"a":[1,2],"b":3}"#,
        ),
        (
            r#"{"a":[[1],[2]],"b":3}"#,
            r#"del(.a[] | select(.[0] | error("z"))?)"#,
            r#"{"a":[[1],[2]],"b":3}"#,
        ),
        (
            r#"{"a":{"b":1},"c":2}"#,
            r#"del(.a.b | parent(error("z"))?)"#,
            r#"{"a":{"b":1},"c":2}"#,
        ),
        (
            r#"{"a":{"b":1},"c":2}"#,
            r#"del(.a.b | parent("bad")?)"#,
            r#"{"a":{"b":1},"c":2}"#,
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"del(.a | [error("z")]?)"#,
            r#"{"a":1,"b":2}"#,
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"del(.a | {"k": error("z")}?)"#,
            r#"{"a":1,"b":2}"#,
        ),
        (
            r#"{"a":1,"b":2}"#,
            r#"del((error("z") as $x | .b)?)"#,
            r#"{"a":1,"b":2}"#,
        ),
        (
            r#"{"a":1,"b":2}"#,
            "del(.a | (env(SUCCINCTLY_TEST_UNSET_8825))?)",
            r#"{"a":1,"b":2}"#,
        ),
        (
            ab,
            "del(.a | select(if true then .[0] == 1 else false end))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select(if false then true else .[0] == 1 end))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            "del(.a | select((if true then .[0] else .[0] end | parent | length) == 1))",
            r#"{"b":2}"#,
        ),
        (
            ab,
            r#"del(.a | select((if (.[0] | error("z")) then true else false end)?))"#,
            ab,
        ),
        (ab, r#"del(.a | select((.[0] and error("z"))?))"#, ab),
        (ab, r#"del(.a | select((.[0] == 9 or error("z"))?))"#, ab),
        (ab, "del(.a | select(({} + .[0])?))", ab),
        (
            r#"{"a":["bad"],"b":2}"#,
            "del(.a | select((.[0] | to_number)?))",
            r#"{"a":["bad"],"b":2}"#,
        ),
        // Unadmitted `def` and spine `if` fall through cleanly to `del_on_owned` fallback
        (
            r#"{"a":[1,2],"b":3}"#,
            "def f: .a[0]; del(f)",
            r#"{"a":[2],"b":3}"#,
        ),
        (
            r#"{"a":[1,2],"b":3}"#,
            "del(if true then .a[0] else .b end)",
            r#"{"a":[2],"b":3}"#,
        ),
        (r#"{"a":1}"#, "del(if true then . else .a end)", ""),
    ])
}

/// `succinctly jq` stays untouched and matches `/usr/bin/jq` 1.7.1 on all relevant shapes.
#[test]
fn jq_mode_stays_untouched_8825() -> Result<()> {
    for (input, filter, want) in [
        (
            r#"{"a":[1,2,3],"b":4}"#,
            "del(.a[0:2])",
            r#"{"a":[3],"b":4}"#,
        ),
        (
            r#"{"a":[1,2,3],"b":4}"#,
            "del(.a[0:2][0])",
            r#"{"a":[2,3],"b":4}"#,
        ),
        (
            r#"{"a":null,"b":1}"#,
            r#"del(.a["k"])"#,
            r#"{"a":null,"b":1}"#,
        ),
        (r#"{"a":null,"b":1}"#, "del(.a[2])", r#"{"a":null,"b":1}"#),
        ("[1,2]", "del(.[5].a)", "[1,2]"),
        (r#"{"a":[1,2]}"#, "del(.a[-5].b)", r#"{"a":[1,2]}"#),
        (
            r#"{"a":1,"b":2,"e":[]}"#,
            "del(.a, (.e[] | 1), .b)",
            r#"{"e":[]}"#,
        ),
        (r#"{"a":1,"b":2}"#, "del(.a, .)", "null"),
        (r#"{"a":1,"b":2}"#, "del(.missing // .b)", r#"{"a":1}"#),
        (r#"{"a":false,"b":2}"#, "del(.a // .b)", r#"{"a":false}"#),
        (
            r#"{"a":[1,2],"b":3}"#,
            "def f: .a[0]; del(f)",
            r#"{"a":[2],"b":3}"#,
        ),
        (
            r#"{"a":[1,2],"b":3}"#,
            "del(if true then .a[0] else .b end)",
            r#"{"a":[2],"b":3}"#,
        ),
    ] {
        let (out, code) = run_jq_stdin(filter, input, &["-c"])?;
        assert_eq!(
            (out.trim_end(), code),
            (want, 0),
            "jq {filter} over {input:?}"
        );
    }
    Ok(())
}
