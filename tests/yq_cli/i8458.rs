//! #8458: a yq write through an empty index key (`.q[.zz] = 1`, `.q[select(false)] = 9`,
//! `.q[$nope] = 1`, `.b[.zz] = 1` over `b: null`, etc.) creates the missing empty sequence `[]`
//! without evaluating its right side, matching yq v4.53.3 (#4139 residual).
//!
//! Every expected output below was captured live from pinned `yq v4.53.3` (and `/usr/bin/jq`
//! 1.7.1 for the jq-mode parity test).

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin, run_yq_stdin_with_stderr};

#[test]
fn absent_container_writes_create_empty_sequence_8458() -> Result<()> {
    for (input, filter, expected) in [
        ("{}", ".q[.zz] = 1", "q: []\n"),
        ("a: 1\n", ".q[.zz] = 1", "a: 1\nq: []\n"),
        ("x: 1\n", ".a[.b] = 1", "x: 1\na: []\n"),
        ("a: 1\n", ".q[select(false)] = 9", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[$nope] = 1", "a: 1\nq: []\n"),
        ("e: []\n", ".q[.e[]] = 1", "e: []\nq: []\n"),
        ("a: 1\n", ".q.r[.zz] = 1", "a: 1\nq:\n  r: []\n"),
        ("a: 1\n", ".q.r[select(false)] = 1", "a: 1\nq:\n  r: []\n"),
        ("x: {a: 1}\n", ".x.w[.x.w] = 1", "x: {a: 1, w: []}\n"),
        ("a: 1\n", ".zz.q[.zz] = 1", "a: 1\nzz:\n  q: []\n"),
        ("a: 1\n", ".q[0][.zz] = 1", "a: 1\nq:\n  - []\n"),
        ("a: 1\n", ".q[1][.zz] = 1", "a: 1\nq:\n  - null\n  - []\n"),
        ("a: 1\n", ".q[0].r[.zz] = 1", "a: 1\nq:\n  - r: []\n"),
        ("q: [{}]\n", ".q[].r[.zz] = 1", "q: [{r: []}]\n"),
        ("a: 1\n", ".q[(.zz, .yy)] = 1", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[.zz]? = 1", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[select(false)]? = 1", "a: 1\nq: []\n"),
        (
            "a: 1\n",
            "select(false) as $x | .q[$x] = 1",
            "a: 1\nq: []\n",
        ),
        (
            "a: 1\n",
            "(select(false) as $x | .q[$x]) = 1",
            "a: 1\nq: []\n",
        ),
        // Steps after the empty index receive zero children; only `q: []` is created.
        ("a: 1\n", ".q[.zz].x = 1", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[select(false)].x = 1", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[select(false)].x.y = 1", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[.zz][0] = 1", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[.zz][-1] = 9", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[.zz][0:1] = 9", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[.zz][1.5] = 9", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[.zz][.nan] = 9", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[.zz][0:1+0] = 9", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[.zz][error(\"s\"):1] = 9", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[.zz][.a] = 9", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[.zz][(0, 1)] = 9", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[.zz][.yy] = 1", "a: 1\nq: []\n"),
        (
            "a: 1\n",
            ".q[select(false)][select(false)] = 1",
            "a: 1\nq: []\n",
        ),
        ("a: 1\n", ".q[select(false)][] = 1", "a: 1\nq: []\n"),
        ("a: 1\n", "(.q[.zz] | select(. == 1)) = 9", "a: 1\nq: []\n"),
        ("a: 1\n", "(.q[.zz] | select(. == 1)) |= 9", "a: 1\nq: []\n"),
        ("a: 1\n", "(.q[.zz] | select(. == 1)) += 9", "a: 1\nq: []\n"),
        (
            "a: 1\n",
            "(.q[.zz] | select(error(\"s\"))) = 9",
            "a: 1\nq: []\n",
        ),
        ("a: 1\n", "(.q[.zz] | .[.a]) = 9", "a: 1\nq: []\n"),
        (
            "a: 1\n",
            "(.q[.zz] | .[error(\"k2\")]) = 9",
            "a: 1\nq: []\n",
        ),
        ("a: 1\n", "(.q[.zz] | (.a, .b)) = 9", "a: 1\nq: []\n"),
        ("a: 1\n", "(.q[.zz] | .[].x) = 9", "a: 1\nq: []\n"),
        ("a: 1\n", "(.q[.zz] | 1) = 9", "a: 1\nq: []\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "{filter:?} over {input:?}"
        );
    }
    Ok(())
}

#[test]
fn null_container_and_root_null_writes_create_empty_sequence_8458() -> Result<()> {
    for (input, filter, expected) in [
        ("b: null\n", ".b[.zz] = 1", "b: []\n"),
        ("b: ~\n", ".b[.zz] = 1", "b: []\n"),
        ("b:\n", ".b[.zz] = 1", "b: []\n"),
        ("b: null\n", ".b[select(false)] = 9", "b: []\n"),
        ("b: null\n", ".b[$nope] = 1", "b: []\n"),
        ("b: null\n", ".b[select(false)]? = 1", "b: []\n"),
        ("b: null\n", ".b[select(false)].x = 1", "b: []\n"),
        ("b: null\n", ".b.c[select(false)] = 1", "b:\n  c: []\n"),
        ("b: null\n", ".b[0][select(false)] = 1", "b:\n  - []\n"),
        ("null\n", ".[select(false)] = 1", "[]\n"),
        ("null\n", ".[$nope] = 1", "[]\n"),
        ("~\n", ".[select(false)] = 1", "[]\n"),
        ("null\n", ".[select(false)].x = 1", "[]\n"),
        ("null\n", ".[.zz] |= 1", "[]\n"),
        ("null\n", ".[.zz] += 1", "[]\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "{filter:?} over {input:?}"
        );
    }

    // `--null-input` (`-n`)
    for (filter, expected) in [
        (".q[.zz] = 1", "q: []\n"),
        (".q[select(false)] = 1", "q: []\n"),
        (".[select(false)] = 1", "[]\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "", &["-n"])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "{filter:?}"
        );
    }
    Ok(())
}

#[test]
fn existing_non_null_containers_and_scalars_are_preserved_8458() -> Result<()> {
    for (input, filter, expected) in [
        ("m: {k: 1, j: 2}\n", ".m[.zz] = 9", "m: {k: 9, j: 9}\n"),
        ("m: {}\n", ".m[.zz] = 9", "m: {}\n"),
        ("m: {k: 1}\n", ".m[select(false)] = 9", "m: {k: 9}\n"),
        ("s: [10, 20]\n", ".s[.zz] = 1", "s: [1, 1]\n"),
        ("s: []\n", ".s[.zz] = 1", "s: []\n"),
        ("s: [10, 20]\n", ".s[select(false)] = 9", "s: [9, 9]\n"),
        ("n: 5\n", ".n[.zz] = 1", "n: 5\n"),
        ("n: \"hi\"\n", ".n[.zz] = 1", "n: \"hi\"\n"),
        ("n: true\n", ".n[.zz] = 1", "n: true\n"),
        ("n: 5\n", ".n[select(false)] = 1", "n: 5\n"),
        ("5\n", ".q[.zz] = 1", "5\n"),
        ("5\n", ".[.zz] = 1", "5\n"),
        ("\"hi\"\n", ".[.zz] = 1", "hi\n"),
        ("true\n", ".[.zz] = 1", "true\n"),
        ("{}\n", ".[.zz] = 1", "{}\n"),
        ("a: 1\n", ".[.zz] = 1", "a: 1\n"),
        ("m: {k: 1}\n", ".m[select(false)].x = 1", "m: {k: 1}\n"),
        (
            "m: {k: {}}\n",
            ".m[select(false)].x = 1",
            "m: {k: {x: 1}}\n",
        ),
        (
            "m: {k: null}\n",
            ".m[select(false)].x = 1",
            "m: {k: {x: 1}}\n",
        ),
        ("m: {}\n", ".m[select(false)].x = 1", "m: {}\n"),
        ("s: [null]\n", ".s[select(false)].x = 1", "s: [{x: 1}]\n"),
        ("s: []\n", ".s[select(false)].x = 1", "s: []\n"),
        // Chained dynamic index producing an owned array or mapping target.
        (
            "m: [[1, 2]]\nk: 0\n",
            ".m[.k][.zz] = 9",
            "m: [[9, 9]]\nk: 0\n",
        ),
        (
            "m: {a: {x: 1}}\nk: \"a\"\n",
            ".m[.k][.zz] = 9",
            "m: {a: {x: 9}}\nk: \"a\"\n",
        ),
        // Untracked literal/constructed target with an empty index key is a no-op.
        ("a: 1\n", "(null)[select(false)] = 1", "a: 1\n"),
        ("a: 1\n", "([1, 2])[select(false)] = 1", "a: 1\n"),
        // Non-raising re-emitted stage after empty index still creates `q: []`.
        ("a: 1\n", "(.q[.zz] | .x | 1) = 1", "a: 1\nq: []\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "{filter:?} over {input:?}"
        );
    }

    // Indexing a sequence with a non-integer field name still raises.
    let (_out, _err, code) = run_yq_stdin_with_stderr(".q[.zz] = 1", "[1, 2]\n", &[])?;
    assert_eq!(code, 1);
    Ok(())
}

#[test]
fn write_operators_with_del_sort_keys_and_commas_8458() -> Result<()> {
    for (input, filter, expected) in [
        ("a: 1\n", ".q[.zz] |= 1", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[.zz] |= . + 1", "a: 1\nq: []\n"),
        ("b: null\n", ".b[.zz] |= 1", "b: []\n"),
        ("a: 1\n", ".q[.zz] += 1", "a: 1\nq: []\n"),
        ("b: null\n", ".b[.zz] += 1", "b: []\n"),
        ("a: 1\n", ".q[.zz] -= 1", "a: 1\nq: []\n"),
        ("b: null\n", ".b[.zz] -= 1", "b: []\n"),
        ("a: 1\n", ".q[.zz] *= 1", "a: 1\nq: []\n"),
        ("b: null\n", ".b[.zz] *= 1", "b: []\n"),
        ("a: 1\n", ".q[select(false)] |= 1", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[select(false)] += 1", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[select(false)] -= 1", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[select(false)] *= 1", "a: 1\nq: []\n"),
        ("a: 1\n", "with(.q[.zz]; . = 1)", "a: 1\nq: []\n"),
        ("a: 1\n", "with(.q[select(false)]; . = 1)", "a: 1\nq: []\n"),
        ("b: null\n", "with(.b[.zz]; . = 1)", "b: []\n"),
        ("a: 1\n", "with(.q; .[select(false)] = 1)", "a: 1\nq: []\n"),
        ("a: 1\n", "with(.q; .[.zz] |= 1)", "a: 1\nq: []\n"),
        ("b: null\n", "with(.b; .[.zz] |= 1)", "b: []\n"),
        ("a: 1\n", "with(.q.r[.zz]; . = 1)", "a: 1\nq:\n  r: []\n"),
        ("a: 1\n", "with(.q[.zz].x; . = 1)", "a: 1\nq: []\n"),
        ("a: 1\n", "with(.q[.zz]; .)", "a: 1\nq: []\n"),
        ("b: null\n", "with(.b[.zz]; .)", "b: []\n"),
        ("a: 1\n", "del(.q[.zz])", "a: 1\n"),
        ("a: 1\n", "del(.q[select(false)])", "a: 1\n"),
        ("b: null\n", "del(.b[.zz])", "b: []\n"),
        ("b: null\n", "del(.b[select(false)])", "b: []\n"),
        ("null\n", "del(.[select(false)])", "[]\n"),
        ("a: 1\n", "sort_keys(.q[.zz])", "a: 1\n"),
        ("b: null\n", "sort_keys(.b[.zz])", "b: []\n"),
        ("a: 1\n", "(.q[.zz], .r[.zz]) = 1", "a: 1\nq: []\nr: []\n"),
        ("a: 1\n", "(.q[.zz], .a) = 2", "a: 2\nq: []\n"),
        ("a: 1\n", "(.a, .q[.zz]) = 2", "a: 2\nq: []\n"),
        ("a: 1\n", "(.q[.zz], .a) |= . + 1", "a: 2\nq: []\n"),
        ("a: 1\n", "(.a, .q[.zz]) += 1", "a: 2\nq: []\n"),
        ("a: 1\n", "(.q[.zz], .a) = (. | length)", "a: 2\nq: []\n"),
        ("a: 1\n", "(.q[.zz], .a) = (.q | key)", "a: q\nq: []\n"),
        ("a: 1\n", "(select(false) | .q[.zz]) = 1", "a: 1\n"),
        ("a: 1\n", "(.q | .[.zz]) |= 1", "a: 1\nq: []\n"),
        ("a: 1\n", ".a = 2 | .q[.zz] = 1", "a: 2\nq: []\n"),
        ("a: 1\n", ".q[.zz] = 1 | .q", "[]\n"),
        ("a: 1\n", ".q[.zz] = 1 | .q | path", "- q\n"),
        ("a: 1\n", ".q[.zz] = 1 | .q | key", "q\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "{filter:?} over {input:?}"
        );
    }
    Ok(())
}

#[test]
fn unread_rhs_errors_and_mixed_keys_8458() -> Result<()> {
    // Unread RHS is not evaluated when an empty index creates `[]` with zero children.
    for (input, filter, expected) in [
        (
            "a: 1\n",
            ".q[select(false)] = error(\"x\")",
            "a: 1\nq: []\n",
        ),
        ("a: 1\n", ".q[.zz] = error(\"x\")", "a: 1\nq: []\n"),
        (
            "a: 1\n",
            ".q[select(false)] |= error(\"x\")",
            "a: 1\nq: []\n",
        ),
        (
            "a: 1\n",
            ".q[select(false)] += error(\"x\")",
            "a: 1\nq: []\n",
        ),
        ("a: 1\n", ".q[.zz][0:1] = error(\"rhs\")", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[.zz] = (.a | error(key))", "a: 1\nq: []\n"),
        ("b: null\n", ".b[.zz] = (.b | error(key))", "b: []\n"),
        (
            "a: 1\n",
            "(.q[.zz], .r[.zz]) = error(\"rhs\")",
            "a: 1\nq: []\nr: []\n",
        ),
        ("a: 1\n", ".q[select(false)] = (1, 2)", "a: 1\nq: []\n"),
        (
            "a: 1\n",
            ".q[select(false)] = select(false)",
            "a: 1\nq: []\n",
        ),
        (
            "a: 1\n",
            ".q[select(false)] |= select(false)",
            "a: 1\nq: []\n",
        ),
        ("m: {}\n", ".m[select(false)] = error(\"x\")", "m: {}\n"),
        // Mixed key streams and explicit `null` / `true` keys keep their exact container types.
        (
            "a: 1\n",
            ".q[(select(false), \"k\")] = 1",
            "a: 1\nq:\n  k: 1\n",
        ),
        (
            "a: 1\n",
            ".q[(\"k\", select(false))] = 1",
            "a: 1\nq:\n  k: 1\n",
        ),
        ("a: 1\n", ".q[(select(false), 0)] = 1", "a: 1\nq:\n  - 1\n"),
        ("a: 1\n", ".q[(0, select(false))] = 1", "a: 1\nq:\n  - 1\n"),
        ("a: 1\n", ".q[(.zz, \"k\")] = 1", "a: 1\nq:\n  k: 1\n"),
        ("a: 1\n", ".q[(.zz, 0)] = 1", "a: 1\nq:\n  - 1\n"),
        (
            "b: null\n",
            ".b[(select(false), \"k\")] = 1",
            "b:\n  k: 1\n",
        ),
        ("b: null\n", ".b[(select(false), 0)] = 1", "b:\n  - 1\n"),
        ("a: 1\n", ".q[null] = 1", "a: 1\nq:\n  null: 1\n"),
        ("a: 1\n", ".q[true] = 1", "a: 1\nq:\n  true: 1\n"),
        ("a: 1\n", ".zz[.zz] = 1", "a: 1\nzz:\n  null: 1\n"),
        ("a: null\n", ".q[.a] = 1", "a: null\nq:\n  null: 1\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "{filter:?} over {input:?}"
        );
    }

    // Errors that yq still raises: key error, error stage (simple or compound) after empty index,
    // empty-context `error(expr)` -> `aborted`, and non-empty target RHS.
    for (input, filter, needle) in [
        ("a: 1\n", ".q[error(\"k\")] = 1", "k"),
        ("a: 1\n", ".q[error(\"k\")] = (.a | key)", "k"),
        ("a: 1\n", ".q[.zz][error(\"k2\")] = 9", "k2"),
        ("a: 1\n", ".q[.zz][(0, error(\"k2\"))] = 9", "k2"),
        ("a: 1\n", "(.q[.zz] | error(\"stage\")) = 9", "stage"),
        ("a: 1\n", "(.q[.zz][0] | error(\"stage\")) = 1", "stage"),
        ("a: 1\n", "(.q[.zz] | .a | error(\"stage\")) = 9", "stage"),
        ("a: 1\n", "(.q[.zz] | (error(\"s1\"), .x)) = 1", "s1"),
        ("a: 1\n", "(.q[.zz] | (.x, error(\"s1\"))) = 1", "s1"),
        ("a: 1\n", "(.q[.zz] | error(\"s1\") // .x) = 1", "s1"),
        ("a: 1\n", "(.q[.zz] | error(\"s1\") + 1) = 1", "s1"),
        ("a: 1\n", "(.q[.zz] | \"hi\" as $v | error($v)) = 1", "hi"),
        (
            "a: 1\n",
            "(.q[.zz] | .x | \"hi\" as $v | error($v)) = 1",
            "hi",
        ),
        ("a: 1\n", "(.q[.zz] | 1 | error(.)) = 1", "1"),
        (
            "a: 1\n",
            "(.q[.zz] | 1 | select(false) | error(\"s\")) = 1",
            "s",
        ),
        (
            "a: 1\n",
            "(.q[.zz] | (1 | select(false)) | error(\"s\")) = 1",
            "s",
        ),
        ("a: 1\n", "(.q[.zz] | error(.)) = 1", "aborted"),
        ("a: 1\n", "(.q[.zz] | error(type)) = 1", "aborted"),
        ("a: 1\n", "(.q[.zz] | error(. == null)) = 1", "aborted"),
        ("a: 1\n", "(.q[.zz] | [1, 2] | .x) = 1", "array"),
        ("m: {k: 1}\n", ".m[select(false)] = error(\"x\")", "x"),
    ] {
        let (_out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(code, 1, "{filter:?}");
        assert!(err.contains(needle), "{filter:?}: {err:?}");
    }

    // Bounded path consumers (`limit(1; ...)` under `--jq-extensions`) stop cleanly after one
    // emitted branch for array/object splats and vivify-only branches alike.
    for (input, filter, expected) in [
        ("s: [10, 20]\n", "limit(1; .s[.zz]) = 9", "s: [9, 20]\n"),
        (
            "m: {k: 1, j: 2}\n",
            "limit(1; .m[.zz]) = 9",
            "m: {k: 9, j: 2}\n",
        ),
        ("a: 1\n", "limit(1; .q[.zz].x) = 1", "a: 1\nq: []\n"),
        ("a: 1\n", "limit(1; .q[.zz][.a]) = 1", "a: 1\nq: []\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &["--jq-extensions"])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "--jq-extensions {filter:?} over {input:?}"
        );
    }
    Ok(())
}

#[test]
fn presentation_anchors_inplace_json_multidoc_and_eval_all_8458() -> Result<()> {
    // Comments, flow style, and anchors/aliases are preserved.
    for (input, filter, expected) in [
        ("b: null # keep\n", ".b[.zz] = 1", "b: [] # keep\n"),
        ("a: 1 # keep\n", ".q[.zz] = 1", "a: 1 # keep\nq: []\n"),
        ("{a: 1}\n", ".q[.zz] = 1", "{a: 1, q: []}\n"),
        ("a: &x null\nb: *x\n", ".b[.zz] = 1", "a: &x []\nb: *x\n"),
        ("a: &x null\nb: *x\n", ".a[.zz] = 1", "a: &x []\nb: *x\n"),
        (
            "a: &x {}\nb: *x\n",
            ".b.q[.zz] = 1",
            "a: &x\n  q: []\nb: *x\n",
        ),
        (
            "a: &x null\nb: *x\n",
            ".b[.zz] = error(\"rhs\") | .c = .b",
            "a: &x []\nb: *x\nc: *x\n",
        ),
        (
            "a: &x {}\nb: *x\n",
            ".b.q[.zz] = error(\"rhs\") | .c = .b",
            "a: &x\n  q: []\nb: *x\nc: *x\n",
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "{filter:?} over {input:?}"
        );
    }

    // `-o=json`
    let (out, code) = run_yq_stdin(".q[.zz] = 1", "a: 1\n", &["-o=json", "-I=0"])?;
    assert_eq!((out.as_str(), code), ("{\"a\":1,\"q\":[]}\n", 0));
    let (out, code) = run_yq_stdin(
        ".b[.zz] = error(\"rhs\") | .c = .b",
        "a: &x null\nb: *x\n",
        &["-o=json", "-I=0"],
    )?;
    assert_eq!((out.as_str(), code), ("{\"a\":[],\"b\":[],\"c\":[]}\n", 0));

    // `-i` in-place write
    let mut file = NamedTempFile::new()?;
    write!(file, "a: 1 # keep\nb: null # keep-b\n")?;
    let (stdout, stderr, code) = run_yq_files(
        ".q[.zz] = 1 | .b[select(false)] = 9",
        &[file.path()],
        &["-i"],
    )?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "a: 1 # keep\nb: [] # keep-b\nq: []\n"
    );

    // Multi-document stream
    let md = "---\na: 1\n---\nb: null\n---\nm: {k: 1}\n";
    let (out, err, code) = run_yq_stdin_with_stderr(".q[.zz] = 1", md, &[])?;
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        (
            "---\na: 1\nq: []\n---\nb: null\nq: []\n---\nm: {k: 1}\nq: []\n",
            "",
            0
        )
    );
    let (out, err, code) = run_yq_stdin_with_stderr(".m[.zz] = 9", md, &[])?;
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        (
            "---\na: 1\nm: []\n---\nb: null\nm: []\n---\nm: {k: 9}\n",
            "",
            0
        )
    );

    // `--eval-all` (`ea`) over one document and over multiple documents
    for (input, filter, expected) in [
        ("a: 1\n", ".q[.zz] = 1", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[select(false)] = 1", "a: 1\nq: []\n"),
        ("a: 1\n", ".q[$nope] = 1", "a: 1\nq: []\n"),
        (
            "a: 1\n---\nb: null\n",
            ".q[select(false)] = 1",
            "a: 1\nq: []\n---\nb: null\nq: []\n",
        ),
        (
            "a: 1\n---\nb: null\n",
            ".q[$nope] = 1",
            "a: 1\nq: []\n---\nb: null\nq: []\n",
        ),
        (
            "a: 1\n---\nb: null\n",
            ".b[select(false)] = 1",
            "a: 1\nb: []\n---\nb: []\n",
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &["--eval-all"])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "ea {filter:?} over {input:?}"
        );
    }
    Ok(())
}

/// Control: `succinctly jq` keeps jq 1.7.1's generator model (no container created on empty key).
#[test]
fn jq_mode_keeps_generator_model_8458() -> Result<()> {
    for (input, filter, expected) in [
        ("{}", ".q[empty] = 1", "{}\n"),
        ("{\"a\":1}", ".q[select(false)] = 1", "{\"a\":1}\n"),
        ("{\"b\":null}", ".b[empty] = 1", "{\"b\":null}\n"),
        ("null", ".[empty] = 1", "null\n"),
        ("{}", ".[empty] = 1", "{}\n"),
    ] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, input, &["-c"])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "jq {filter:?} over {input:?}"
        );
    }

    // `.q[.zz] = 1` in jq mode still raises `Cannot index null with null`.
    let (_out, err, code) = run_jq_stdin_with_stderr(".q[.zz] = 1", "{\"a\":1}", &["-c"])?;
    assert_eq!(code, 5);
    assert!(err.contains("Cannot index null with null"), "{err:?}");
    Ok(())
}
