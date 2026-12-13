//! #8834: later-stage negative indices and pre-`del` assignments keep `&a` / `*a` marks aligned
//! instead of misplacing `&a` or stripping surviving `*a` references.
//!
//! Expected outputs captured live from `yq` v4.53.3. Where `yq` emits a dangling `*a` whose `&a`
//! was deleted (which `yq` itself refuses to parse back), `succinctly yq` prints the resolved
//! value per ADR-0018 rule 4(a).

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};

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
fn later_stage_negative_indices_keep_anchors_and_aliases() {
    let flow = "s: [5, &a 1, 2, *a, *a]\n";
    let block = "s:\n  - 5 # c0\n  - &a 1 # c1\n  - 2 # c2\n  - *a # c3\n  - *a # c4\n";

    // Issue #8834 repro 1a & 1b: multi-stage negative `del` and `delpaths`.
    for filter in [
        "del(.s[0]) | del(.s[-1])",
        r#"delpaths([["s",0],["s",-1]])"#,
        r#"delpaths([["s",-5],["s",-1]])"#,
    ] {
        assert_yq(flow, filter, "s: [&a 1, 2, *a]\n");
        assert_yq_json(flow, filter, "{\"s\":[1,2,1]}\n");
    }
    assert_yq(
        block,
        "del(.s[0]) | del(.s[-1])",
        "s:\n  - &a 1 # c1\n  - 2 # c2\n  - *a # c3\n",
    );

    // Issue #8834 repro 1c: negative `del` followed by negative-index field write through alias.
    let obj_seq = "s: [5, &a {k: 1}, 2, *a]\n";
    assert_yq(
        obj_seq,
        "del(.s[-4]) | .s[-1].k = 9",
        "s: [&a {k: 9}, 2, *a]\n",
    );
    assert_yq_json(
        obj_seq,
        "del(.s[-4]) | .s[-1].k = 9",
        "{\"s\":[{\"k\":9},2,{\"k\":9}]}\n",
    );
    assert_yq(
        "s: [5, &a {k: 1}, 2, *a, 7]\n",
        r#"delpaths([["s",0],["s",-1]]) | .s[-1].k = 9"#,
        "s: [&a {k: 9}, 2, *a]\n",
    );
    assert_yq_json(
        "s: [5, &a {k: 1}, 2, *a, 7]\n",
        r#"delpaths([["s",0],["s",-1]]) | .s[-1].k = 9"#,
        "{\"s\":[{\"k\":9},2,{\"k\":9}]}\n",
    );

    // Multi-stage negative `del` combinations (including repeated indices in one stage).
    assert_yq(flow, "del(.s[-1]) | del(.s[-1])", "s: [5, &a 1, 2]\n");
    assert_yq_json(flow, "del(.s[-1]) | del(.s[-1])", "{\"s\":[5,1,2]}\n");
    assert_yq(flow, "del(.s[0], .s[2]) | del(.s[-1])", "s: [&a 1, *a]\n");
    assert_yq_json(flow, "del(.s[0], .s[2]) | del(.s[-1])", "{\"s\":[1,1]}\n");
    assert_yq(flow, "del(.s[0], .s[-1]) | del(.s[-1])", "s: [&a 1, 2]\n");
    assert_yq_json(flow, "del(.s[0], .s[-1]) | del(.s[-1])", "{\"s\":[1,2]}\n");
    assert_yq(flow, "del(.s[-1], .s[-1])", "s: [5, &a 1, 2, *a]\n");
    assert_yq(
        flow,
        "del(.s[0]) | del(.s[-1], .s[-1])",
        "s: [&a 1, 2, *a]\n",
    );
    assert_yq(flow, "del(.s[-2]) | del(.s[-2])", "s: [5, &a 1, *a]\n");
    assert_yq_json(flow, "del(.s[-2]) | del(.s[-2])", "{\"s\":[5,1,1]}\n");

    // Deleting `&a` itself in a later stage drops the dangling `*a` (ADR-0018 rule 4(a)).
    assert_yq(
        flow,
        "del(.s[-5]) | del(.s[-1]) | del(.s[0])",
        "s: [2, 1]\n",
    );
    assert_yq_json(
        flow,
        "del(.s[-5]) | del(.s[-1]) | del(.s[0])",
        "{\"s\":[2,1]}\n",
    );
    assert_yq(flow, "del(.s[0], .s[0]) | del(.s[-1])", "s: [2, 1]\n");
    assert_yq_json(flow, "del(.s[0], .s[0]) | del(.s[-1])", "{\"s\":[2,1]}\n");
}

#[test]
fn nested_arrays_and_alias_inner_dels_with_negative_indices() {
    let nested = "m: [[5, &a 1, 2, *a]]\n";
    assert_yq(
        nested,
        "del(.m[0][0]) | del(.m[-1][-1])",
        "m: [[&a 1, 2]]\n",
    );
    assert_yq_json(
        nested,
        "del(.m[0][0]) | del(.m[-1][-1])",
        "{\"m\":[[1,2]]}\n",
    );
    assert_yq(
        nested,
        "del(.m[0][0]) | .m[-1][-1] = 9",
        "m: [[&a 1, 2, 9]]\n",
    );
    assert_yq_json(
        nested,
        "del(.m[0][0]) | .m[-1][-1] = 9",
        "{\"m\":[[1,2,9]]}\n",
    );

    assert_yq(
        "m: [[9], [5, &a 1, 2, *a]]\n",
        "del(.m[0]) | del(.m[-1][0]) | del(.m[-1][-1])",
        "m: [[&a 1, 2]]\n",
    );
    assert_yq_json(
        "m: [[9], [5, &a 1, 2, *a]]\n",
        "del(.m[0]) | del(.m[-1][0]) | del(.m[-1][-1])",
        "{\"m\":[[1,2]]}\n",
    );
    assert_yq(
        "m: [[5, &a {k: 1}, 2, *a], [9]]\n",
        "del(.m[-1]) | del(.m[-1][0]) | .m[-1][-1].k = 9",
        "m: [[&a {k: 9}, 2, *a]]\n",
    );
    assert_yq_json(
        "m: [[5, &a {k: 1}, 2, *a], [9]]\n",
        "del(.m[-1]) | del(.m[-1][0]) | .m[-1][-1].k = 9",
        "{\"m\":[[{\"k\":9},2,{\"k\":9}]]}\n",
    );

    // Alias-linked inner array deletions and writes via negative indices.
    let alias_seq = "s: [5, &a [10, 20, 30], 2, *a]\n";
    assert_yq(
        alias_seq,
        "del(.s[0]) | del(.s[-1][-1])",
        "s: [&a [10, 20], 2, *a]\n",
    );
    assert_yq_json(
        alias_seq,
        "del(.s[0]) | del(.s[-1][-1])",
        "{\"s\":[[10,20],2,[10,20]]}\n",
    );
    assert_yq(
        alias_seq,
        "del(.s[0]) | .s[-1][-1] = 99",
        "s: [&a [10, 20, 99], 2, *a]\n",
    );
    assert_yq_json(
        alias_seq,
        "del(.s[0]) | .s[-1][-1] = 99",
        "{\"s\":[[10,20,99],2,[10,20,99]]}\n",
    );
    assert_yq(
        alias_seq,
        "del(.s[0]) | del(.s[0][0]) | del(.s[-1][-1])",
        "s: [&a [20], 2, *a]\n",
    );
    assert_yq_json(
        alias_seq,
        "del(.s[0]) | del(.s[0][0]) | del(.s[-1][-1])",
        "{\"s\":[[20],2,[20]]}\n",
    );
    assert_yq(
        alias_seq,
        "del(.s[0]) | del(.s[0][0]) | .s[-1][-1] = 99",
        "s: [&a [20, 99], 2, *a]\n",
    );
    assert_yq_json(
        alias_seq,
        "del(.s[0]) | del(.s[0][0]) | .s[-1][-1] = 99",
        "{\"s\":[[20,99],2,[20,99]]}\n",
    );
}

#[test]
fn pre_del_assignments_preserve_surviving_alias_marks() {
    let flow = "s: [5, &a 1, 2, *a, *a]\n";
    let block = "s:\n  - 5 # c0\n  - &a 1 # c1\n  - 2 # c2\n  - *a # c3\n  - *a # c4\n";

    // Issue #8834 repro 2a & 2b: assignment before `del` must clear the shifted written slot and
    // preserve the surviving `*a` that shifted into the pre-delete index.
    for filter in [
        ".s[3] = 99 | del(.s[0])",
        ".s[-2] = 99 | del(.s[0])",
        r#".s[3] = 99 | delpaths([["s",0]])"#,
        "del(.s[0]) | .s[-2] = 99",
    ] {
        assert_yq(flow, filter, "s: [&a 1, 2, 99, *a]\n");
        assert_yq_json(flow, filter, "{\"s\":[1,2,99,1]}\n");
    }
    assert_yq(
        block,
        ".s[3] = 99 | del(.s[0])",
        "s:\n  - &a 1 # c1\n  - 2 # c2\n  - 99 # c3\n  - *a # c4\n",
    );

    assert_yq(
        flow,
        ".s[3] = 99 | del(.s[0]) | .s[0] = 88",
        "s: [&a 88, 2, 99, *a]\n",
    );
    assert_yq_json(
        flow,
        ".s[3] = 99 | del(.s[0]) | .s[0] = 88",
        "{\"s\":[88,2,99,88]}\n",
    );

    // Same-value overwrite before or after `del` still clears the overwritten slot's `*a` while
    // keeping surviving `*a`.
    assert_yq(flow, ".s[3] = 1 | del(.s[0])", "s: [&a 1, 2, 1, *a]\n");
    assert_yq(flow, ".s[-2] = 1 | del(.s[0])", "s: [&a 1, 2, 1, *a]\n");
    assert_yq(
        flow,
        ".s[3] = 99 | del(.s[0]) | .s[-1] = 1",
        "s: [&a 1, 2, 99, 1]\n",
    );

    // Deleting the very element assigned, assigning `&a` itself before `del`, multiple `del`s,
    // and post-del negative assignments.
    assert_yq(flow, ".s[3] = 99 | del(.s[3])", "s: [5, &a 1, 2, *a]\n");
    assert_yq_json(flow, ".s[3] = 99 | del(.s[3])", "{\"s\":[5,1,2,1]}\n");
    assert_yq(flow, ".s[1] = 99 | del(.s[0])", "s: [&a 99, 2, *a, *a]\n");
    assert_yq_json(flow, ".s[1] = 99 | del(.s[0])", "{\"s\":[99,2,99,99]}\n");
    assert_yq(
        flow,
        ".s[3] = 99 | del(.s[0]) | del(.s[0])",
        "s: [2, 99, 1]\n",
    );
    assert_yq_json(
        flow,
        ".s[3] = 99 | del(.s[0]) | del(.s[0])",
        "{\"s\":[2,99,1]}\n",
    );
    assert_yq(
        flow,
        ".s[3] = 99 | del(.s[0]) | .s[-1] = 77",
        "s: [&a 1, 2, 99, 77]\n",
    );
    assert_yq_json(
        flow,
        ".s[3] = 99 | del(.s[0]) | .s[-1] = 77",
        "{\"s\":[1,2,99,77]}\n",
    );
    assert_yq(
        flow,
        ".s[3] = 99 | del(.s[0]) | .s[-2] = 77",
        "s: [&a 1, 2, 77, *a]\n",
    );
    assert_yq_json(
        flow,
        ".s[3] = 99 | del(.s[0]) | .s[-2] = 77",
        "{\"s\":[1,2,77,1]}\n",
    );
    assert_yq(
        flow,
        r#".s[3] = 99 | delpaths([["s",0],["s",-1]])"#,
        "s: [&a 1, 2, 99]\n",
    );
    assert_yq_json(
        flow,
        r#".s[3] = 99 | delpaths([["s",0],["s",-1]])"#,
        "{\"s\":[1,2,99]}\n",
    );

    // Nested field write through alias with negative index before `del`.
    assert_yq(
        "s: [5, &a {k: 1}, 2, *a]\n",
        ".s[-1].k = 9 | del(.s[0])",
        "s: [&a {k: 9}, 2, *a]\n",
    );
    assert_yq_json(
        "s: [5, &a {k: 1}, 2, *a]\n",
        ".s[-1].k = 9 | del(.s[0])",
        "{\"s\":[{\"k\":9},2,{\"k\":9}]}\n",
    );
    assert_yq(
        "s: [5, &a {k: 1}, 2, *a, *a]\n",
        ".s[-1].k = 9 | del(.s[0])",
        "s: [&a {k: 9}, 2, *a, *a]\n",
    );
}

#[test]
fn alias_copy_and_construction_across_del_stages() {
    let flow = "s: [5, &a 1, 2, *a, *a]\n";
    assert_yq(
        flow,
        ".s[2] = .s[3] | del(.s[0])",
        "s: [&a 1, *a, *a, *a]\n",
    );
    assert_yq(
        flow,
        ".s[2] = .s[3] | del(.s[0]) | .s[1] = 77",
        "s: [&a 1, 77, *a, *a]\n",
    );
    assert_yq(
        flow,
        "del(.s[0]) | .s[1] = .s[2]",
        "s: [&a 1, *a, *a, *a]\n",
    );
    assert_yq(
        flow,
        "del(.s[0]) | .s[1] = .s[-1]",
        "s: [&a 1, *a, *a, *a]\n",
    );
    assert_yq(
        flow,
        ".s[2] = [.s[3]] | del(.s[0])",
        "s: [&a 1, [*a], *a, *a]\n",
    );
    assert_yq(
        flow,
        ".x = .s[3] | del(.s[0])",
        "s: [&a 1, 2, *a, *a]\nx: *a\n",
    );
    assert_yq(
        flow,
        "del(.s[0]) | .x = .s[2]",
        "s: [&a 1, 2, *a, *a]\nx: *a\n",
    );
    assert_yq(
        flow,
        ".s[3] = 99 | del(.s[0]) | .x = .s[2]",
        "s: [&a 1, 2, 99, *a]\nx: 99\n",
    );
    assert_yq(
        flow,
        ".s[3] = 99 | del(.s[0]) | .x = .s[3]",
        "s: [&a 1, 2, 99, *a]\nx: *a\n",
    );
    assert_yq(
        "x: 0\ns: [5, &a 1, 2, *a, *a]\n",
        "(.s[2], .s[3]) = .s[4] | del(.x)",
        "s: [5, &a 1, *a, *a, *a]\n",
    );
    assert_yq(
        "s: [5, &a 1, 2, *a, 7]\n",
        ".s[2] = .s[3] | del(.s[0]) | .x = .s[1]",
        "s: [&a 1, *a, *a, 7]\nx: *a\n",
    );
    assert_yq(
        "s: [5, &a 1, 2, *a, 7]\n",
        ".x = .s[3] | del(.s[3])",
        "s: [5, &a 1, 2, 7]\nx: *a\n",
    );
    assert_yq(
        "a: &a 1\ns: [5, *a, 2, *a]\n",
        "del(.s[0]) | .s[2] = .s[1]",
        "a: &a 1\ns: [*a, 2, 2]\n",
    );
    assert_yq(
        "s: [5, &a 1, 2, *a]\n",
        "del(.s[0]) | .s[2] = [.s[2]]",
        "s: [&a 1, 2, [*a]]\n",
    );
}

#[test]
fn out_of_bounds_and_inplace_negative_or_predel_writes() -> Result<()> {
    let flow = "s: [5, &a 1, 2, *a, *a]\n";

    // Out-of-bounds negative index in a later stage errors just like yq v4.53.3.
    for filter in ["del(.s[0]) | del(.s[-99])", "del(.s[0]) | .s[-99] = 9"] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, flow, &[])?;
        assert_eq!(out, "", "{filter}");
        assert_ne!(code, 0, "{filter}");
        assert!(
            err.contains("index [-99] out of range, array size is 4"),
            "{filter}: stderr={err:?}"
        );
    }

    // In-place `-i` round-trip for both #8834 patterns.
    for (doc, filter, expected) in [
        (flow, "del(.s[0]) | del(.s[-1])", "s: [&a 1, 2, *a]\n"),
        (
            "s: [5, &a {k: 1}, 2, *a]\n",
            "del(.s[-4]) | .s[-1].k = 9",
            "s: [&a {k: 9}, 2, *a]\n",
        ),
        (
            flow,
            ".s[3] = 99 | del(.s[0]) | .s[0] = 88",
            "s: [&a 88, 2, 99, *a]\n",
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

/// #8834 review findings 1 & 2: 2nd+ assignments reading slots deleted by a later `del` (including
/// chains and constructions through a later-deleted slot) keep `*a`, and LHS/RHS paths descending
/// through an alias redirect onto the anchor before rebasing past `del`.
#[test]
fn stage_order_reads_and_alias_redirected_writes_across_dels() {
    // Finding 1: 2nd+ assignment reading a slot removed by a later `del`.
    let seq = "s: [5, &a 1, 2, *a, 7]\n";
    assert_yq(
        seq,
        ".s[2] = 99 | .x = .s[3] | del(.s[3])",
        "s: [5, &a 1, 99, 7]\nx: *a\n",
    );
    assert_yq_json(
        seq,
        ".s[2] = 99 | .x = .s[3] | del(.s[3])",
        "{\"s\":[5,1,99,7],\"x\":1}\n",
    );
    assert_yq(
        seq,
        ".x = .s[3] | .y = .s[3] | del(.s[3])",
        "s: [5, &a 1, 2, 7]\nx: *a\ny: *a\n",
    );
    assert_yq_json(
        seq,
        ".x = .s[3] | .y = .s[3] | del(.s[3])",
        "{\"s\":[5,1,2,7],\"x\":1,\"y\":1}\n",
    );
    assert_yq(
        seq,
        ".s[0] = 99 | .s[2] = .s[3] | del(.s[3])",
        "s: [99, &a 1, *a, 7]\n",
    );
    assert_yq_json(
        seq,
        ".s[0] = 99 | .s[2] = .s[3] | del(.s[3])",
        "{\"s\":[99,1,1,7]}\n",
    );
    assert_yq(
        seq,
        ".s[0] = .s[3] | .s[2] = .s[0] | del(.s[0])",
        "s: [&a 1, *a, *a, 7]\n",
    );
    assert_yq_json(
        seq,
        ".s[0] = .s[3] | .s[2] = .s[0] | del(.s[0])",
        "{\"s\":[1,1,1,7]}\n",
    );
    assert_yq(
        seq,
        ".s[2] = 99 | .x = [.s[3]] | del(.s[3])",
        "s: [5, &a 1, 99, 7]\nx:\n  - *a\n",
    );
    assert_yq(
        seq,
        ".s[0] = .s[3] | .x = [.s[0]] | del(.s[0])",
        "s: [&a 1, 2, *a, 7]\nx:\n  - *a\n",
    );
    assert_yq(
        seq,
        ".s[0] = .s[3] | .s[0] = 99 | .x = .s[0] | del(.s[0])",
        "s: [&a 1, 2, *a, 7]\nx: 99\n",
    );

    // Finding 2: LHS and RHS paths descending through an alias redirect onto the anchor.
    let aliased_seq = "a: &a [5, &b 1, 2, *b, *b]\nb: *a\n";
    for filter in [".b[3] = 1 | del(.a[0])", ".a[3] = 1 | del(.b[0])"] {
        assert_yq(aliased_seq, filter, "a: &a [&b 1, 2, 1, *b]\nb: *a\n");
        assert_yq_json(aliased_seq, filter, "{\"a\":[1,2,1,1],\"b\":[1,2,1,1]}\n");
    }
    assert_yq(
        aliased_seq,
        ".b[3] = 99 | del(.a[0])",
        "a: &a [&b 1, 2, 99, *b]\nb: *a\n",
    );
    assert_yq_json(
        aliased_seq,
        ".b[3] = 99 | del(.a[0])",
        "{\"a\":[1,2,99,1],\"b\":[1,2,99,1]}\n",
    );
    assert_yq(
        "b: &b 1\ns: [5, &a {x: *b}, 2, *a]\n",
        ".s[-1].x = 1 | del(.s[0])",
        "b: &b 1\ns: [&a {x: 1}, 2, *a]\n",
    );
    assert_yq_json(
        "b: &b 1\ns: [5, &a {x: *b}, 2, *a]\n",
        ".s[-1].x = 1 | del(.s[0])",
        "{\"b\":1,\"s\":[{\"x\":1},2,{\"x\":1}]}\n",
    );
    assert_yq(
        "b: &b 1\na: &a {k: *b}\ns: [*a, 2]\n",
        ".s[0].k = 1 | del(.s[0])",
        "b: &b 1\na: &a {k: 1}\ns: [2]\n",
    );
    assert_yq_json(
        "b: &b 1\na: &a {k: *b}\ns: [*a, 2]\n",
        ".s[0].k = 1 | del(.s[0])",
        "{\"b\":1,\"a\":{\"k\":1},\"s\":[2]}\n",
    );
    assert_yq(
        "b: &b 1\na: &a {k: *b}\ns: [*a, 2]\n",
        ".x = .s[0].k | del(.s[0])",
        "b: &b 1\na: &a {k: *b}\ns: [2]\nx: *b\n",
    );
    assert_yq_json(
        "b: &b 1\na: &a {k: *b}\ns: [*a, 2]\n",
        ".x = .s[0].k | del(.s[0])",
        "{\"b\":1,\"a\":{\"k\":1},\"s\":[2],\"x\":1}\n",
    );
}

/// #8834 review findings 3 & 4: overwriting a container holding `*a` must not jump onto `&a`,
/// and deleting a shortened/mutated anchor while `*a` survives must not resolve later negative
/// indices against stale pristine length.
#[test]
fn invalidated_alias_containers_and_deleted_anchors_stay_sound() {
    // Finding 3: overwritten container holding `*a`.
    let container = "a: &a [10, 20, 30]\ns: [5, *a]\n";
    assert_yq(
        container,
        ".s = [[99], [88]] | del(.s[1][-1])",
        "a: &a [10, 20, 30]\ns: [[99], []]\n",
    );
    assert_yq_json(
        container,
        ".s = [[99], [88]] | del(.s[1][-1])",
        "{\"a\":[10,20,30],\"s\":[[99],[]]}\n",
    );
    assert_yq(
        container,
        ".s = [[99], [88, 77]] | del(.s[0]) | del(.s[-1][-1])",
        "a: &a [10, 20, 30]\ns: [[88]]\n",
    );
    assert_yq_json(
        container,
        ".s = [[99], [88, 77]] | del(.s[0]) | del(.s[-1][-1])",
        "{\"a\":[10,20,30],\"s\":[[88]]}\n",
    );

    // Finding 4: anchor shortened or replaced then deleted while alias survives.
    // yq emits dangling `*a` in YAML; succinctly resolves `*a` per ADR-0018 rule 4(a).
    for (doc, filter, expected_json) in [
        (
            "a: &a [10, 20, 30]\nb: *a\n",
            "del(.a[0]) | del(.a) | del(.b[-1])",
            "{\"b\":[20]}\n",
        ),
        (
            "s: [5, &a [10, 20, 30], 2, *a]\n",
            "del(.s[0]) | del(.s[0][0]) | del(.s[0]) | del(.s[-1][-1])",
            "{\"s\":[2,[20]]}\n",
        ),
        (
            "a: &a [10, 20]\nb: *a\n",
            ".a = [10, 20, 30, 40] | del(.a) | del(.b[-1])",
            "{\"b\":[10,20,30]}\n",
        ),
    ] {
        assert_yq_json(doc, filter, expected_json);
        let (yaml_out, code) = run_yq_stdin(filter, doc, &[]).unwrap();
        assert_eq!(code, 0, "{filter}");
        assert!(
            !yaml_out.contains("*a"),
            "{filter}: dangling *a in {yaml_out:?}"
        );
        assert!(
            !yaml_out.contains("&a"),
            "{filter}: unexpected &a in {yaml_out:?}"
        );
    }
}
