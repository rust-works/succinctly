//! #8762: rebasing the alias table and write targets past items removed by `del` and `delpaths`
//! keeps later aliases printing `*a` (and following anchor writes) instead of dropping marks or
//! shifting `&a` onto an unrelated element.
//!
//! Expected outputs captured live from Homebrew `yq` v4.53.3. Where `yq` emits a dangling `*a`
//! whose `&a` was deleted (which `yq` itself refuses to parse back), `succinctly yq` prints the
//! resolved value per ADR-0018 rule 4(a).

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin};

fn assert_yq(doc: &str, filter: &str, expected: &str) {
    let (out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
    assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {doc:?}");
}

fn assert_yq_json(doc: &str, filter: &str, expected: &str) {
    let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"]).unwrap();
    assert_eq!(
        (out.as_str(), code),
        (expected, 0),
        "-o=json {filter} on {doc:?}"
    );
}

#[test]
fn issue_8762_repro_and_adjacent_deletions() {
    let flow = "s: [5, &a 1, 2, *a, *a]\n";
    let block = "s:\n  - 5\n  - &a 1\n  - 2\n  - *a\n  - *a\n";

    // Issue #8762 row 2: multi-path `delpaths` no longer moves `&a` onto `2` or drops `*a`.
    assert_yq(
        flow,
        r#"delpaths([["s",0],["x",0]])"#,
        "s: [&a 1, 2, *a, *a]\n",
    );
    assert_yq(
        block,
        r#"delpaths([["s",0],["x",0]])"#,
        "s:\n  - &a 1\n  - 2\n  - *a\n  - *a\n",
    );
    assert_yq_json(
        flow,
        r#"delpaths([["s",0],["x",0]])"#,
        "{\"s\":[1,2,1,1]}\n",
    );

    // Issue #8762 row 1: removing `&a` itself leaves no declaration; yq emits unreadable
    // `s: [5, 2, *a, *a]`, whereas succinctly emits sound YAML that round-trips cleanly.
    assert_yq(flow, "del(.s[1])", "s: [5, 2, 1, 1]\n");
    assert_yq_json(flow, "del(.s[1])", "{\"s\":[5,2,1,1]}\n");
    assert_yq(flow, "del(.s[0], .s[0])", "s: [2, 1, 1]\n");

    // Removing before, between, or at an alias.
    assert_yq(flow, "del(.s[0])", "s: [&a 1, 2, *a, *a]\n");
    assert_yq(flow, "del(.s[2])", "s: [5, &a 1, *a, *a]\n");
    assert_yq(flow, "del(.s[3])", "s: [5, &a 1, 2, *a]\n");
    assert_yq(flow, "del(.s[-5])", "s: [&a 1, 2, *a, *a]\n");
    assert_yq(flow, "del(.s[0], .s[2])", "s: [&a 1, *a, *a]\n");
    assert_yq(flow, "del(.s[0, 2])", "s: [&a 1, *a, *a]\n");
    assert_yq(flow, "del(.s[2, 0])", "s: [&a 1, *a, *a]\n");
    assert_yq(flow, "del(.s[0, 3])", "s: [&a 1, 2, *a]\n");
    assert_yq(
        "s: [[5, &a 1, *a], [6, &b 2, *b]]\n",
        "del(.s[0, 1][0])",
        "s: [[&a 1, *a], [&b 2, *b]]\n",
    );
}

#[test]
fn multi_path_delpaths_rebases_anchors_and_aliases() {
    let flow = "s: [5, &a 1, 2, *a, *a]\n";
    assert_yq(flow, "delpaths([])", flow);
    assert_yq(flow, r#"delpaths([["s",0]])"#, "s: [&a 1, 2, *a, *a]\n");
    assert_yq(flow, r#"delpaths([["s",0],["s",2]])"#, "s: [&a 1, 2, *a]\n");
    assert_yq(
        flow,
        r#"delpaths([["s",2],["s",0]])"#,
        "s: [&a 1, *a, *a]\n",
    );
    assert_yq(
        flow,
        r#"delpaths([["s","0"],["x",0]])"#,
        "s: [&a 1, 2, *a, *a]\n",
    );
    assert_yq(
        flow,
        r#"delpaths([["s",-5],["x",0]])"#,
        "s: [&a 1, 2, *a, *a]\n",
    );

    let seq = "s: [5, &a [1, 2], 3, *a]\n";
    assert_yq(
        seq,
        r#"delpaths([["s",0],["s",0,0]])"#,
        "s: [&a [2], 3, *a]\n",
    );
    assert_yq_json(
        seq,
        r#"delpaths([["s",0],["s",0,0]])"#,
        "{\"s\":[[2],3,[2]]}\n",
    );
    assert_yq(
        seq,
        r#"delpaths([["s",0],["s",2,0]])"#,
        "s: [&a [2], 3, *a]\n",
    );
    assert_yq_json(
        seq,
        r#"delpaths([["s",0],["s",2,0]])"#,
        "{\"s\":[[2],3,[2]]}\n",
    );
    assert_yq(
        "s: [5, &a {k: 1}, 2, *a, *a]\n",
        r#"delpaths([["s",0],["s",1],["s",1,"k"]])"#,
        "s: [&a {}, *a, *a]\n",
    );
}

#[test]
fn chained_mutations_after_del_follow_rebased_positions() {
    let scalar = "s: [5, &a 1, 2, *a, *a]\n";
    assert_yq(scalar, "del(.s[0]) | .s[0] = 9", "s: [&a 9, 2, *a, *a]\n");
    assert_yq_json(scalar, "del(.s[0]) | .s[0] = 9", "{\"s\":[9,2,9,9]}\n");
    assert_yq(scalar, "del(.s[0]) | .s[2] = 9", "s: [&a 1, 2, 9, *a]\n");
    assert_yq(scalar, "del(.s[0]) | .s[2] = 1", "s: [&a 1, 2, 1, *a]\n");
    assert_yq(scalar, "del(.s[0]) | del(.s[1])", "s: [&a 1, *a, *a]\n");
    assert_yq(
        scalar,
        "del(.s[0]) | del(.s[1]) | .s[0] = 9",
        "s: [&a 9, *a, *a]\n",
    );
    assert_yq(
        scalar,
        "del(.s[0]) | .s[2] = 9 | .s[0] = 8",
        "s: [&a 8, 2, 9, *a]\n",
    );

    let mapping = "s: [0, &a {k: 1}, *a]\n";
    assert_yq(mapping, "del(.s[0]) | .s[0].k = 2", "s: [&a {k: 2}, *a]\n");
    assert_yq(mapping, "del(.s[0]) | .s[1].k = 2", "s: [&a {k: 2}, *a]\n");
    assert_yq_json(
        mapping,
        "del(.s[0]) | .s[1].k = 2",
        "{\"s\":[{\"k\":2},{\"k\":2}]}\n",
    );
    assert_yq(
        "s: [0, &a {k: 1, m: 2}, *a]\n",
        "del(.s[0]) | del(.s[1].k)",
        "s: [&a {m: 2}, *a]\n",
    );
    assert_yq(
        mapping,
        r#"del(.s[0]) | .s[1] = {"k": 2} | .s[1].k = 9"#,
        "s: [&a {k: 1}, {k: 9}]\n",
    );

    let seq = "s: [5, &a [1, 2], 3, *a]\n";
    assert_yq(seq, "del(.s[0]) | .s[0][0] = 9", "s: [&a [9, 2], 3, *a]\n");
    assert_yq(seq, "del(.s[0]) | .s[2][0] = 9", "s: [&a [9, 2], 3, *a]\n");
    assert_yq(seq, "del(.s[0]) | del(.s[2][0])", "s: [&a [2], 3, *a]\n");

    // Writing to an unrelated element that shifted into `&a`'s old slot must not corrupt `*a`.
    assert_yq(
        "s: [1, &a 1, 1, 5]\nb: *a\n",
        "del(.s[0]) | .s[1] = 99",
        "s: [&a 1, 99, 5]\nb: *a\n",
    );
    // Deleting `&a` itself detaches the group so writing the item at `&a`'s old slot does not
    // touch `*a`.
    assert_yq(
        "s: [&a 1, 2, *a]\n",
        "del(.s[0]) | .s[0] = 9",
        "s: [9, 1]\n",
    );
}

#[test]
fn nested_anchors_and_commented_blocks_stay_aligned() {
    let nested = "s: [5, &a [10, &b 1, *b], 3, *a]\n";
    assert_yq(
        nested,
        "del(.s[0], .s[1][0])",
        "s: [&a [&b 1, *b], 3, *a]\n",
    );
    assert_yq(
        nested,
        "del(.s[0], .s[1][0]) | .s[0][0] = 99",
        "s: [&a [&b 99, *b], 3, *a]\n",
    );
    assert_yq(
        nested,
        "del(.s[0], .s[1][0]) | .s[2][0] = 99",
        "s: [&a [&b 99, *b], 3, *a]\n",
    );
    assert_yq(
        nested,
        "del(.s[0]) | .s[0][1] = 99",
        "s: [&a [10, &b 99, *b], 3, *a]\n",
    );

    let commented =
        "s:\n  - 5 # c0\n  - &a\n    - 1 # a0\n    - 2 # a1\n  - 3 # c2\n  - *a # alias\n";
    let deleted_a0 = "s:\n  - &a\n    - 2 # a1\n  - 3 # c2\n  - *a # alias\n";
    assert_yq(commented, "del(.s[0]) | del(.s[2][0])", deleted_a0);
    assert_yq(commented, r#"delpaths([["s",0],["s",2,0]])"#, deleted_a0);
    assert_yq(commented, "del(.s[0], .s[3][0])", deleted_a0);
    assert_yq(
        commented,
        "del(.s[0]) | .s[2][0] = 9",
        "s:\n  - &a\n    - 9 # a0\n    - 2 # a1\n  - 3 # c2\n  - *a # alias\n",
    );
}

#[test]
fn merged_members_and_single_path_del_rebase_past_removed_items() {
    let merged = "s: [0, &a {k: 1}, {<<: *a, m: 2}]\n";
    assert_yq_json(
        merged,
        "del(.s[0]) | .s[1].k = 9",
        "{\"s\":[{\"k\":9},{\"k\":9,\"m\":2}]}\n",
    );
    assert_yq_json(
        merged,
        "del(.s[0]) | .s[0].k = 9",
        "{\"s\":[{\"k\":9},{\"k\":9,\"m\":2}]}\n",
    );
    assert_yq_json(
        merged,
        "del(.s[0]) | del(.s[1].k)",
        "{\"s\":[{},{\"m\":2}]}\n",
    );
    assert_yq_json(
        merged,
        "del(.s[0]) | del(.s[0].k)",
        "{\"s\":[{},{\"m\":2}]}\n",
    );
    // Multi-source merge fallback promotion after shifting a sequence.
    let multi = "s: [0, &a {k: 1}, &b {k: 2, j: 3}, {<<: [*a, *b], m: 4}]\n";
    assert_yq_json(
        multi,
        "del(.s[0]) | del(.s[0].k)",
        "{\"s\":[{},{\"k\":2,\"j\":3},{\"k\":2,\"j\":3,\"m\":4}]}\n",
    );
    assert_yq_json(
        multi,
        "del(.s[0]) | del(.s[0].k) | .s[2].k = 9",
        "{\"s\":[{},{\"k\":9,\"j\":3},{\"k\":9,\"j\":3,\"m\":4}]}\n",
    );
    assert_yq_json(
        merged,
        "del(.s[0]) | del(.s[0]) | .s[0].k = 9",
        "{\"s\":[{\"k\":9,\"m\":2}]}\n",
    );

    // Optional single-path `del` shapes (routed through `del_on_owned`'s single-path walk).
    assert_yq(
        "s: [0, &x [1, 2], *x]\n",
        "del(.s[0]?) | .s[1][0] = 9",
        "s: [&x [9, 2], *x]\n",
    );
    assert_yq(
        "s: [0, &x [1, 2], *x]\n",
        "del(.s[\"0\"]?) | .s[1][0] = 9",
        "s: [&x [9, 2], *x]\n",
    );
    assert_yq(
        "a: 1\ns: [0, &x {k: 1}, *x]\n",
        "del(.a?) | .s[2].k = 9",
        "s: [0, &x {k: 9}, *x]\n",
    );
    assert_yq(
        "s: [0, &x {k: 1}, *x]\n",
        "del(.s[0]) | del(.s[0].k?)",
        "s: [&x {}, *x]\n",
    );
    // String-spelled array index and numeric mapping key in multi-path trie `del`.
    assert_yq(
        "s: [5, &a [3, 4], *a]\n",
        r#"del(.s["0"], .s["1"][0])"#,
        "s: [&a [4], *a]\n",
    );
    assert_yq(
        "m:\n  0: &a {k: 1, j: 2}\n  1: *a\nx: 1\n",
        "del(.m[0].k, .x)",
        "m:\n  0: &a {j: 2}\n  1: *a\n",
    );
}

#[test]
fn inplace_delpaths_and_piped_del_keep_alias_marks() -> Result<()> {
    for (doc, filter, expected) in [
        (
            "s: [5, &a 1, 2, *a, *a]\n",
            r#"delpaths([["s",0],["x",0]])"#,
            "s: [&a 1, 2, *a, *a]\n",
        ),
        (
            "s: [0, &a {k: 1}, *a]\n",
            "del(.s[0]) | .s[1].k = 2",
            "s: [&a {k: 2}, *a]\n",
        ),
    ] {
        let file = NamedTempFile::new()?;
        std::fs::write(file.path(), doc)?;
        let path = file.path().to_str().expect("temp path is utf-8");
        let (out, code) = run_yq_file(filter, path, &["-i"])?;
        assert_eq!((out.as_str(), code), ("", 0), "-i {filter}");
        let written = std::fs::read_to_string(file.path())?;
        assert_eq!(written, expected, "-i {filter}");
    }
    Ok(())
}

/// #8762 review: `del`/`delpaths` inside subexpressions whose copy of `.` is discarded (assignment
/// RHS, dynamic LHS index, `select` predicate, `as` source, `setpath`/`delpaths` arguments,
/// `debug(msg)`) must not mutate or rebase the outer `AliasTable`.
#[test]
fn subexpression_del_does_not_corrupt_outer_alias_table() {
    let mapping_seq = "s: [5, &a {k: 1}, 2, *a]\n";
    assert_yq(
        mapping_seq,
        ".s[3].k = (del(.s[0]) | .s[0].k + 8)",
        "s: [5, &a {k: 9}, 2, *a]\n",
    );

    let scalar_seq = "s: [5, &a 1, 2, *a]\n";
    assert_yq(
        scalar_seq,
        ".x = (del(.s[0]) | .s[0]) | .s[1] = 99",
        "s: [5, &a 99, 2, *a]\nx: 1\n",
    );
    assert_yq(
        scalar_seq,
        "select((del(.s[0]) | .s[0]) == 1) | .s[1] = 99",
        "s: [5, &a 99, 2, *a]\n",
    );
    assert_yq(
        scalar_seq,
        "(del(.s[0]) | .s[0]) as $v | .s[1] = 99",
        "s: [5, &a 99, 2, *a]\n",
    );
    assert_yq(
        scalar_seq,
        "(del(.s[0]) | select(false)) as $v | .s[1] = 99",
        "s: [5, &a 99, 2, *a]\n",
    );
    assert_yq(
        scalar_seq,
        r#"setpath(["x"]; del(.s[0]) | .s[0]) | .s[1] = 99"#,
        "s: [5, &a 99, 2, *a]\nx: 1\n",
    );
    assert_yq(
        scalar_seq,
        r#"setpath(["x", (del(.s[0]) | .s[0])]; 7) | .s[1] = 99"#,
        "s: [5, &a 99, 2, *a]\nx:\n  - null\n  - 7\n",
    );
    assert_yq(
        scalar_seq,
        r#"delpaths([["x", (del(.s[0]) | .s[0])]]) | .s[1] = 99"#,
        "s: [5, &a 99, 2, *a]\n",
    );
    assert_yq(
        scalar_seq,
        ".s[(del(.s[0]) | .s[0])] = 99",
        "s: [5, &a 99, 2, *a]\n",
    );
    assert_yq(
        scalar_seq,
        "del(.x[(del(.s[0]) | .s[0])]) | .s[1] = 99",
        "s: [5, &a 99, 2, *a]\n",
    );
    assert_yq(
        scalar_seq,
        ".s[1] += (del(.s[0]) | .s[0])",
        "s: [5, &a 2, 2, *a]\n",
    );
    let (out, code) = run_yq_stdin(
        "debug(del(.s[0]) | .s[0]) | .s[1] = 99",
        scalar_seq,
        &["--jq-extensions"],
    )
    .expect("yq runs");
    assert_eq!((out.as_str(), code), ("s: [5, &a 99, 2, *a]\n", 0));
}

/// #8762 review: multi-binding `as` (and pattern destructuring `as`) on the CLI cursor path must
/// restore the pre-`as` `AliasTable` before each iteration so Iteration 1's rebased table never
/// leaks into Iteration 2.
#[test]
fn multi_binding_as_isolates_rebased_alias_table_per_iteration() {
    let doc = "s: [5, &a {k: 1}, 2, *a]\n";
    assert_yq_json(
        doc,
        "(0, 2) as $i | del(.s[$i]) | .s[2].k = 99",
        "{\"s\":[{\"k\":99},2,{\"k\":99}]}\n{\"s\":[5,{\"k\":99},{\"k\":99}]}\n",
    );
    assert_yq_json(
        doc,
        "(2, 0) as $i | del(.s[$i]) | .s[2].k = 99",
        "{\"s\":[5,{\"k\":99},{\"k\":99}]}\n{\"s\":[{\"k\":99},2,{\"k\":99}]}\n",
    );
    assert_yq_json(
        "s: [9, 5, &a {k: 1}, 2, *a]\n",
        "del(.s[0]) | (0, 2) as $i | del(.s[$i]) | .s[2].k = 99",
        "{\"s\":[{\"k\":99},2,{\"k\":99}]}\n{\"s\":[5,{\"k\":99},{\"k\":99}]}\n",
    );
    for (prog, expected) in [
        (
            "([0], [2]) as [$i] | del(.s[$i]) | .s[2].k = 99",
            "{\"s\":[{\"k\":99},2,{\"k\":99}]}\n{\"s\":[5,{\"k\":99},{\"k\":99}]}\n",
        ),
        (
            "([2], [0]) as [$i] | del(.s[$i]) | .s[2].k = 99",
            "{\"s\":[5,{\"k\":99},{\"k\":99}]}\n{\"s\":[{\"k\":99},2,{\"k\":99}]}\n",
        ),
    ] {
        let (out, code) =
            run_yq_stdin(prog, doc, &["--jq-extensions", "-o=json", "-I=0"]).expect("yq runs");
        assert_eq!((out.as_str(), code), (expected, 0), "{prog}");
    }
}

/// #8762 review: deleting a whole `<<` source mapping must detach the merged member rather than
/// promoting `render_home` onto a lower-priority source or falling `write_home` back onto a
/// higher-priority source mapping.
#[test]
fn deleting_whole_merge_source_mapping_does_not_corrupt_member_or_peer() {
    // Deleting `&a` (`render_home` source mapping): writing surviving `&b.k = 9` leaves `m.k = 1`
    // (matches yq v4.53.3).
    assert_yq_json(
        "s: [0, &a {k: 1}, &b {k: 1, j: 3}, {<<: [*a, *b], m: 4}]\n",
        "del(.s[1]) | .s[1].k = 9",
        "{\"s\":[0,{\"k\":9,\"j\":3},{\"k\":1,\"j\":3,\"m\":4}]}\n",
    );
    // Deleting `&b` (`write_home` source mapping): writing `m.k = 9` must not corrupt surviving
    // `&a.k = 1`, while writing surviving `&a.k = 9` still mirrors into `m.k`.
    let multi = "s: [0, &a {k: 1}, &b {k: 2, j: 3}, {<<: [*a, *b], m: 4}]\n";
    assert_yq_json(
        multi,
        "del(.s[2]) | .s[2].k = 9",
        "{\"s\":[0,{\"k\":1},{\"k\":9,\"j\":3,\"m\":4}]}\n",
    );
    assert_yq_json(
        multi,
        "del(.s[2]) | .s[1].k = 9",
        "{\"s\":[0,{\"k\":9},{\"k\":9,\"j\":3,\"m\":4}]}\n",
    );
    // Deleting only the key `k` from surviving `&b` or `&a` still falls back / promotes (with
    // #8482 reordering `k` after `&b`'s surviving key `j`, matching yq v4.53.3).
    assert_yq_json(
        multi,
        "del(.s[2].k) | .s[3].k = 9",
        "{\"s\":[0,{\"k\":9},{\"j\":3},{\"j\":3,\"k\":9,\"m\":4}]}\n",
    );
    assert_yq_json(
        multi,
        "del(.s[1].k) | .s[2].k = 9",
        "{\"s\":[0,{},{\"k\":9,\"j\":3},{\"k\":9,\"j\":3,\"m\":4}]}\n",
    );
}

/// #8762 review polish: nested comma inside a `del` index (`del(.s[(0, 1), 2])`) flattens all
/// static index keys so alias marks stay aligned.
#[test]
fn nested_comma_del_index_preserves_alias_marks() {
    assert_yq(
        "s: [5, 6, 7, &a 1, *a]\n",
        "del(.s[(0, 1), 2])",
        "s: [&a 1, *a]\n",
    );
}
