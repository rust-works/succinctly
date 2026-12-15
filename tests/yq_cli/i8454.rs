//! #8454: a variable or a built collection at the head of a yq path expression.
//!
//! Part 1: a variable bound to a document node carries its live parent/key slot in yq, so
//! `del($v)`, `del($v | length)`, `del($v[1:])`, `del($v[1:] | length)`, and
//! `.k as $i | .a as $v | del($v[$i:])` delete the bound node from the document, while stepping
//! into `$v`'s copy (`del($v[0])`, `del($v[])`, `del($v[1:] | .[0])`, `$v = 5`, `$v[0] = 5`,
//! `$v |= 5`) leaves the document unchanged.
//!
//! Part 2: a built collection (`[...]` or `{...}`) at the head of a write or `del()`
//! (`([.a[]] | .[0]) = 1`, `[.a[]][0] = 1`, `del([.a[]] | .[0])`, `([.a[]][1:] | .[0]) = 1`,
//! `({"x": .a} | .x) = 1`, updates, and compound assignments) constructs a detached container and
//! leaves the document unchanged while still propagating constructor, index, slice, and RHS
//! errors.
//!
//! Every expected output and exit status below was captured live from pinned yq v4.53.3
//! (`-o=json -I=0`, plus default YAML for the comment-preservation test) and `/usr/bin/jq` 1.7.1
//! for the jq-mode regression checks.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const DOC: &str = "a: [1, 2, 3, 4]\nk: 1\n";
const DOC_JSON: &str = "{\"a\":[1,2,3,4],\"k\":1}\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

fn run(filter: &str, doc: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, doc, JSON)
}

/// Part 1: variable bound to a document node in `del(...)` and writes over [`DOC`].
#[test]
fn var_at_head_of_del_and_writes_8454() -> Result<()> {
    let cases: &[(&str, &str)] = &[
        // Direct delete of bound node and parent-preserving stages.
        (".a as $v | del($v)", "{\"k\":1}\n"),
        (".a as $v | del($v | length)", "{\"k\":1}\n"),
        (".a as $v | del($v[1:])", "{\"k\":1}\n"),
        (".a as $v | del($v[1:] | length)", "{\"k\":1}\n"),
        (".k as $i | .a as $v | del($v[$i:])", "{\"k\":1}\n"),
        (".a as $v | del($v[1:][1:])", "{\"k\":1}\n"),
        (".a as $v | del($v | .)", "{\"k\":1}\n"),
        (".a as $v | del(($v))", "{\"k\":1}\n"),
        (".a as $v | del($v | select(true))", "{\"k\":1}\n"),
        (".a as $v | del($v | tostring)", "{\"k\":1}\n"),
        (".a as $v | del($v | type)", "{\"k\":1}\n"),
        (".a as $v | del($v | not)", "{\"k\":1}\n"),
        (".a as $v | del($v | to_json)", "{\"k\":1}\n"),
        (".a as $v | del($v | @json)", "{\"k\":1}\n"),
        // Metadata and slot readers after `$v` keep `$v`'s slot (`CreateReplacement`).
        (".a as $v | del($v | tag)", "{\"k\":1}\n"),
        (".a as $v | del($v | kind)", "{\"k\":1}\n"),
        (".a as $v | del($v | style)", "{\"k\":1}\n"),
        (".a as $v | del($v | anchor)", "{\"k\":1}\n"),
        (".a as $v | del($v | alias)", "{\"k\":1}\n"),
        (".a as $v | del($v | line)", "{\"k\":1}\n"),
        (".a as $v | del($v | column)", "{\"k\":1}\n"),
        (".a as $v | del($v | key)", "{\"k\":1}\n"),
        (".a as $v | del($v | head_comment)", "{\"k\":1}\n"),
        (".a as $v | del($v | line_comment)", "{\"k\":1}\n"),
        (".a as $v | del($v | foot_comment)", "{\"k\":1}\n"),
        (".a as $v | del($v | path)", "{\"k\":1}\n"),
        (".a as $v | del($v | document_index)", "{\"k\":1}\n"),
        (".a as $v | del($v | file_index)", "{\"k\":1}\n"),
        (".a as $v | del($v | filename)", "{\"k\":1}\n"),
        (".a as $v | del($v | tag | length)", "{\"k\":1}\n"),
        (".a as $v | del(.k, ($v | tag))", "{}\n"),
        (". as $r | del($r | tag)", DOC_JSON),
        (". as $r | del(.k, ($r | tag))", DOC_JSON),
        (". as $r | del($r | key)", DOC_JSON),
        (". as $r | del(.k, ($r | key))", "{\"a\":[1,2,3,4]}\n"),
        (".a as $v | del($v[0] | tag)", DOC_JSON),
        (".a as $v | del(.k, ($v[0] | tag))", "{\"a\":[1,2,3,4]}\n"),
        (".a as $v | del($v | key | key)", DOC_JSON),
        (
            ".a as $v | del(.k, ($v | key | key))",
            "{\"a\":[1,2,3,4]}\n",
        ),
        (".a as $v | del($v | [1])", "{\"k\":1}\n"),
        (".a as $v | del($v[0] | parent)", "{\"k\":1}\n"),
        (".a as $v | del($v[1:] | .[0] | parent)", "{\"k\":1}\n"),
        (".a as $v | del($v | parent)", ""),
        // Deleting a bound array element, including after an earlier shift (stale index).
        (".a[1] as $v | del($v)", "{\"a\":[1,3,4],\"k\":1}\n"),
        (
            ".a[1] as $v | del(.a[0]) | del($v)",
            "{\"a\":[2,4],\"k\":1}\n",
        ),
        // Variable binding inside `del(...)` itself.
        ("del(.a as $v | $v)", "{\"k\":1}\n"),
        ("del(.a as $v | $v[1:])", "{\"k\":1}\n"),
        ("del(.a as $v | $v | length)", "{\"k\":1}\n"),
        ("del((.a | . as $v | $v))", "{\"k\":1}\n"),
        ("del(.a | . as $v | $v[1:])", "{\"k\":1}\n"),
        // Re-binding and slot-preserving source expressions.
        (".a[1:] as $v | del($v)", "{\"k\":1}\n"),
        (".k as $i | .a[$i:] as $v | del($v)", "{\"k\":1}\n"),
        (".a as $v | ($v) as $w | del($w)", "{\"k\":1}\n"),
        (".a as $v | $v[1:] as $w | del($w)", "{\"k\":1}\n"),
        (".a as $v | ($v | length) as $w | del($w)", "{\"k\":1}\n"),
        // Comma combinations with live, detached, and parentless variables.
        (".a as $v | del(.k, $v)", "{}\n"),
        (".a as $v | del($v, .k)", "{}\n"),
        (".a as $v | del(.a[0], $v)", "{\"k\":1}\n"),
        (".a as $v | del($v, .a[0])", "{\"k\":1}\n"),
        (".a as $v | del(.k, $v[0])", "{\"a\":[1,2,3,4]}\n"),
        (".a as $v | del($v[0], .k)", "{\"a\":[1,2,3,4]}\n"),
        (".a as $v | del(.k, $v | 1)", DOC_JSON),
        ("([.a[]] | .[0]) as $v | del($v)", DOC_JSON),
        ("([.a[]] | .[0]) as $v | del(.k, $v)", "{\"a\":[1,2,3,4]}\n"),
        ("(.a[1:] | .[0]) as $v | del($v)", DOC_JSON),
        ("5 as $v | del($v)", DOC_JSON),
        ("5 as $v | del(.k, $v)", DOC_JSON),
        ("5 as $v | del($v, .k)", "{\"a\":[1,2,3,4]}\n"),
        (". as $r | del($r)", DOC_JSON),
        (". as $r | del($r | length)", DOC_JSON),
        (". as $r | del($r.a)", DOC_JSON),
        (". as $r | del(.k, $r)", DOC_JSON),
        (". as $r | del($r, .k)", "{\"a\":[1,2,3,4]}\n"),
        // Empty-context stage before `$v` still deletes `.a`.
        (".a as $v | del(select(false) | $v)", "{\"k\":1}\n"),
        (".a as $v | del(.missing | $v)", "{\"k\":1}\n"),
        // Stepping into `$v`'s copy leaves the document unchanged; `$v` itself keeps copy rules.
        (".a as $v | del($v[0])", DOC_JSON),
        (".a as $v | del($v[])", DOC_JSON),
        (".a as $v | del($v[1:] | .[0])", DOC_JSON),
        (".a as $v | del($v[1:][0])", DOC_JSON),
        (".a as $v | del($v | select(false))", DOC_JSON),
        (".a as $v | del($v | 1)", DOC_JSON),
        (".a as $v | del($v | keys)", DOC_JSON),
        (".a as $v | del(.k, ($v | keys))", DOC_JSON),
        (".a as $v | del($v | keys | .[0])", DOC_JSON),
        (
            ".a as $v | del(.k, ($v | keys | .[0]))",
            "{\"a\":[1,2,3,4]}\n",
        ),
        (".a as $v | ($v[0]) as $w | del($w)", DOC_JSON),
        (".a as $v | ($v[1:] | .[0]) as $w | del($w)", DOC_JSON),
        (".a as $v | del($v) | $v", "[1,2,3,4]\n"),
        (".a as $v | del($v[0]) | $v", "[2,3,4]\n"),
        (".a as $v | del($v[]) | $v", "[]\n"),
        (".a as $v | del($v[1:] | .[0]) | $v", "[1,2,3,4]\n"),
        // Assignments/updates to `$v` keep the document unchanged.
        (".a as $v | $v = 5", DOC_JSON),
        (".a as $v | $v[0] = 5", DOC_JSON),
        (".a as $v | $v |= 5", DOC_JSON),
        // Mutations before/after binding and `with(.; ...)`.
        (".a as $v | .k = 2 | del($v)", "{\"k\":2}\n"),
        (".k = 2 | .a as $v | del($v)", "{\"k\":2}\n"),
        (".a as $v | with(.; del($v))", "{\"k\":1}\n"),
        (".a as $v | .k = 2 | with(.; del($v))", "{\"k\":2}\n"),
        // Stepping into a constructed/unplaced value detaches the outer bind slot.
        (".a as $v | {\"a\": 9} | del($v)", "{\"a\":9}\n"),
        (".a as $v | {\"b\": 1} | del(.b, $v)", "{}\n"),
        (".a as $v | 5 | del($v)", "5\n"),
        (
            ".a as $v | (. + {\"b\": 2}) | del($v)",
            "{\"a\":[1,2,3,4],\"k\":1,\"b\":2}\n",
        ),
        (".a as $v | ({} + .) | del($v)", DOC_JSON),
        (
            ".a as $v | (. * {\"b\": 2}) | del($v)",
            "{\"a\":[1,2,3,4],\"k\":1,\"b\":2}\n",
        ),
        (
            ".a as $v | ({\"a\": 9}, {\"a\": 8}) | del($v)",
            "{\"a\":9}\n{\"a\":8}\n",
        ),
        (".a as $v | (. | {\"a\": 9}) | del($v)", "{\"a\":9}\n"),
        // Empty-context re-emission binds a parentless node, never a live slot.
        ("(.a | select(false) | [1]) as $v | del($v)", DOC_JSON),
        (
            ".a as $v | ($v | select(false) | [1]) as $w | del($w)",
            DOC_JSON,
        ),
        ("(.a | select(true) | [1]) as $v | del($v)", "{\"k\":1}\n"),
        (
            ".a as $v | ($v | select(true) | [1]) as $w | del($w)",
            "{\"k\":1}\n",
        ),
        // Built-collection child followed by a literal becomes parentless (stops comma delete).
        ("([.a[]] | .[0] | 1) as $v | del(.k, $v)", DOC_JSON),
        // `select(...)` inside `del($v...)` rebinds `$v`'s copy even when predicate reads `parent`.
        (".a as $v | del($v[] | select(. == 2)) | $v", "[1,3,4]\n"),
        (
            ".a as $v | del($v[] | select(parent | length == 4)) | $v",
            "[]\n",
        ),
        (".a as $v | del($v | select(true) | .[0]) | $v", "[2,3,4]\n"),
        (
            ".a as $v | del($v | select(false) | .[0]) | $v",
            "[1,2,3,4]\n",
        ),
        // Variable stage after a fan-out / empty-producing prefix (#6821 synthetic drain reduce).
        (".k as $v | del(.a[] | $v)", "{\"a\":[1,2,3,4]}\n"),
        (
            ".k as $v | del(.a[] | select(false) | $v)",
            "{\"a\":[1,2,3,4]}\n",
        ),
        (".k as $v | del(select(false) | $v)", "{\"a\":[1,2,3,4]}\n"),
        (".a as $v | del(.a[] | $v[1:])", "{\"k\":1}\n"),
    ];
    for (filter, expected) in cases {
        let (out, err, code) = run(filter, DOC)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }

    // Root slice detaches live bind slot; missing map key + empty-context re-emit stops comma.
    let (out, err, code) = run(".[0] as $v | .[1:] | del($v)", "[10, 20, 30]\n")?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, "[20,30]\n", ""));
    let (out, err, code) = run(
        "(.m | .missing | [1]) as $v | del(.k, $v)",
        "m:\n  x: 1\nk: 1\n",
    )?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "{\"m\":{\"x\":1},\"k\":1}\n", "")
    );
    // Error inside a fan-out prefix before a `$v` stage in `del(...)` still propagates.
    let (out, err, code) = run(".k as $v | del(.a[] | error(\"boom\") | $v)", DOC)?;
    assert_eq!((code, out.as_str(), err.as_str()), (1, "", "Error: boom\n"));
    Ok(())
}

/// Part 1: JSON input (`-p=json`) rebases `del($v)` properly on `StandardJson` cursors.
#[test]
fn var_del_json_input_rebasing_8454() -> Result<()> {
    let json_doc = "{\"a\":{\"b\":1,\"c\":2},\"c\":{\"a\":{\"b\":9}}}\n";
    let flags = &["-p=json", "-o=json", "-I=0"];
    for (filter, expected) in [
        (".a.b as $v | .a | del($v)", "{\"c\":2}\n"),
        (".a.b as $v | .c | del($v)", "{\"a\":{\"b\":9}}\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, json_doc, flags)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter}"
        );
    }
    Ok(())
}

/// Part 1: relative subtrees, nested maps, `with(.a; del($v))`, and `del(.a as $y | .c | $y)`.
#[test]
fn var_del_in_nested_subtrees_8454() -> Result<()> {
    let nested = "a:\n  b: 1\n  c: 2\nc:\n  b: 9\nk: 0\n";
    let cases: &[(&str, &str)] = &[
        (".a.b as $v | .a | del($v)", "{\"c\":2}\n"),
        (".a.b as $v | .c | del($v)", "{\"b\":9}\n"),
        (".a.b as $v | .c | del(.b, $v)", "{}\n"),
        (".a.b as $v | .k = 2 | .a | del($v)", "{\"c\":2}\n"),
        (".a.b as $v | .k = 2 | .c | del($v)", "{\"b\":9}\n"),
        (".a as $v | .a | del(.b, $v)", "{\"c\":2}\n"),
        (". as $r | .a | del(.b, $r)", "{\"b\":1,\"c\":2}\n"),
        (
            ".a.b as $v | with(.a; del($v))",
            "{\"a\":{\"c\":2},\"c\":{\"b\":9},\"k\":0}\n",
        ),
        // Self-delete inside `with` / `|=` via `$v` (#8454 + #8462 interaction).
        ("with(.a; . as $v | del($v))", "{\"c\":{\"b\":9},\"k\":0}\n"),
        (
            "with(.a; . as $v | del($v | key))",
            "{\"c\":{\"b\":9},\"k\":0}\n",
        ),
        (".a |= (. as $v | del($v))", "{\"c\":{\"b\":9},\"k\":0}\n"),
        (
            ".a as $v | with(.a; del($v))",
            "{\"c\":{\"b\":9},\"k\":0}\n",
        ),
        (".a as $v | .a |= del($v)", "{\"c\":{\"b\":9},\"k\":0}\n"),
        (
            ". as $r | with(.a; del($r))",
            "{\"a\":{\"b\":1,\"c\":2},\"c\":{\"b\":9},\"k\":0}\n",
        ),
        (
            "with(.; . as $r | del($r))",
            "{\"a\":{\"b\":1,\"c\":2},\"c\":{\"b\":9},\"k\":0}\n",
        ),
        ("del(.a as $v | .c | $v)", "{\"c\":{\"b\":9},\"k\":0}\n"),
    ];
    for (filter, expected) in cases {
        let (out, err, code) = run(filter, nested)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }
    Ok(())
}

/// Part 1: YAML aliases (deleting the alias key, anchor key, or a shared element).
#[test]
fn var_del_with_yaml_aliases_8454() -> Result<()> {
    let aliased = "x: &x [1, 2]\ny: *x\nz: 3\n";
    let cases: &[(&str, &str)] = &[
        (".y as $v | del($v)", "{\"x\":[1,2],\"z\":3}\n"),
        (".x as $v | del($v)", "{\"y\":[1,2],\"z\":3}\n"),
        (".y[0] as $v | del($v)", "{\"x\":[2],\"y\":[2],\"z\":3}\n"),
        (".x[0] as $v | del($v)", "{\"x\":[2],\"y\":[2],\"z\":3}\n"),
    ];
    for (filter, expected) in cases {
        let (out, err, code) = run(filter, aliased)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }
    Ok(())
}

/// Part 1: multi-document input (per-document and `--eval-all`).
#[test]
fn var_del_multi_doc_and_eval_all_8454() -> Result<()> {
    let multi = "a: [1, 2, 3]\nk: 1\n---\na: [4, 5]\nk: 2\n";
    let (out, err, code) = run(".a as $v | del($v)", multi)?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "{\"k\":1}\n{\"k\":2}\n", "")
    );

    let dir = TempDir::new()?;
    let path = dir.path().join("multi.yaml");
    std::fs::write(&path, multi)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "ea", "-o=json", "-I=0", ".a as $v | del($v)"])
        .arg(&path)
        .output()?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "{\"k\":1}\n{\"k\":2}\n{\"k\":1}\n{\"k\":2}\n"
    );
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");

    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "ea", "-o=json", "-I=0", ".a[1:] as $v | del($v)"])
        .arg(&path)
        .output()?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "{\"k\":1}\n{\"k\":2}\n{\"k\":1}\n{\"k\":2}\n"
    );
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");

    let select_path = dir.path().join("select.yaml");
    std::fs::write(&select_path, "a: 1\nk: 1\n---\na: 2\nk: 2\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args([
            "yq",
            "ea",
            "-o=json",
            "-I=0",
            "(.a | select(di == 0)) as $v | del($v)",
        ])
        .arg(&select_path)
        .output()?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "{\"k\":1}\n{\"a\":2,\"k\":2}\n"
    );
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    Ok(())
}

/// Part 1: errors inside `del($v ...)` are preserved.
#[test]
fn var_del_errors_preserved_8454() -> Result<()> {
    for filter in [
        ".a as $v | del($v | error(\"boom\"))",
        ".a as $v | del($v[error(\"boom\"):])",
    ] {
        let (out, err, code) = run(filter, DOC)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (1, "", "Error: boom\n"),
            "{filter}"
        );
    }
    let (out, err, code) = run(".a as $v | del($v[\"x\":])", DOC)?;
    assert_eq!(code, 1);
    assert_eq!(out, "");
    assert_ne!(err, "");
    // `keys` on a scalar variable still raises yq's type error.
    let (out, err, code) = run(".k as $v | del($v | keys)", DOC)?;
    assert_eq!(code, 1);
    assert_eq!(out, "");
    assert_ne!(err, "");
    // #4476: `reverse` is now admitted as a slot-keeping transform ahead of `tag`, matching yq
    // v4.53.3 (deletes `.a`).
    let (out, err, code) = run(".a as $v | del($v | reverse | tag)", DOC)?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, "{\"k\":1}\n", ""));
    // Non-allowlisted transforms ahead of a metadata reader still refuse rather than silently
    // dropping the delete.
    let (out, err, code) = run(".a as $v | del($v | flatten | tag)", DOC)?;
    assert_eq!(code, 1);
    assert_eq!(out, "");
    assert_ne!(err, "");
    Ok(())
}

/// Part 2: built collections (`[...]`, `{...}`) at the head of a write or `del()`.
#[test]
fn built_collection_head_writes_and_del_8454() -> Result<()> {
    let noops: &[&str] = &[
        "([.a[]] | .[0]) = 1",
        "[.a[]][0] = 1",
        "del([.a[]] | .[0])",
        "del([.a[]][0])",
        "([.a[]][1:] | .[0]) = 1",
        ".k as $i | del([.a[]][$i:] | .[0])",
        "del([.a[]])",
        "({\"x\": .a} | .x) = 1",
        "({\"x\": .a} | .x[0]) = 1",
        "del({\"x\": .a} | .x)",
        "del({\"x\": .a} | .x[0])",
        "([.a[]] | .[0]) |= 9",
        "([.a[]] | .[0]) |= . + 1",
        "([.a[]] | .[0]) += 1",
        "([.a[]] | .[0]) -= 1",
        "([.a[]] | .[0]) *= 2",
        "([.a[]] | .[1:]) = [9]",
        "([.a[]] | .[]) = 9",
        "([1, 2][0]) = 9",
        "del([1, 2][0])",
        "[.a[]][.k] = 9",
        "[.a[]][.k] |= 9",
        "[1, 2][.k] |= 9",
        "[1, 2][.z] = 9",
        ".k as $i | ([.a[]] | .[$i]) = 9",
        ".k as $i | ([.a[]] | .[$i]) |= 9",
        ".k as $i | ([.a[]] | .[$i]) += 1",
        ".k as $i | ([.a[]] | .[$i:]) = [9]",
        "[.a[]] = 1",
        "{\"x\": .a} = 1",
    ];
    for filter in noops {
        let (out, err, code) = run(filter, DOC)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, DOC_JSON, ""),
            "{filter}"
        );
    }

    // Sibling targets in a comma are still written.
    for filter in ["([.a[]][0], .k) = 9", "(.k, [.a[]][0]) = 9"] {
        let (out, err, code) = run(filter, DOC)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, "{\"a\":[1,2,3,4],\"k\":9}\n", ""),
            "{filter}"
        );
    }

    // Iterating an empty built array runs zero update filter iterations.
    let (out, err, code) = run("([.a[]] | .[]) |= error(\"e\")", "a: []\n")?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, "{\"a\":[]}\n", ""));
    Ok(())
}

/// Part 2: constructor, index, slice, and RHS errors on built-collection-headed paths still raise.
#[test]
fn built_collection_head_errors_preserved_8454() -> Result<()> {
    let exact_errors: &[(&str, &str)] = &[
        ("([.a[]] | .[error(\"e\")]) = 1", "Error: e\n"),
        ("([.a[]] | .[error(\"e\")]) |= 9", "Error: e\n"),
        ("([.a[]] | .[error(\"e\")]) += 1", "Error: e\n"),
        ("del([.a[]] | .[error(\"e\")])", "Error: e\n"),
        ("([.a[error(\"e\")]] | .[0]) = 1", "Error: e\n"),
        ("([.a[error(\"e\")]] | .[0]) |= 9", "Error: e\n"),
        ("([.a[]] | .[0]) = error(\"e\")", "Error: e\n"),
        ("([.a[]] | .[0]) |= error(\"e\")", "Error: e\n"),
        ("([.a[]] | .[0]) += error(\"e\")", "Error: e\n"),
        ("([.a[]] | .[99]) |= error(\"e\")", "Error: e\n"),
        (
            "([.a[]] | .[\"x\"]) = 1",
            "Error: Cannot index array with string \"x\"\n",
        ),
        (
            "([.a[]] | .[\"x\"]) |= 9",
            "Error: Cannot index array with string \"x\"\n",
        ),
        (
            "del([.a[]] | .[\"x\"])",
            "Error: Cannot index array with string \"x\"\n",
        ),
        (
            "([.a[]] | .[.k]) = 9",
            "Error: Cannot index array with string \"k\"\n",
        ),
        (
            "([.a[]] | .[.k]) |= 9",
            "Error: Cannot index array with string \"k\"\n",
        ),
        (
            "([.a[]] | .[-99]) = 1",
            "Error: index [-99] out of range, array size is 4\n",
        ),
        (
            "([.a[]] | .[-99]) |= 9",
            "Error: index [-99] out of range, array size is 4\n",
        ),
        (
            "del([.a[]] | .[-99])",
            "Error: index [-99] out of range, array size is 4\n",
        ),
        // Fan-out keys, post-absent steps, and filtered errors on built-collection heads.
        ("([.a[]] | .[0, error(\"e\")]) = 1", "Error: e\n"),
        (
            "([.a[]] | .[0, \"x\"]) = 1",
            "Error: Cannot index array with string \"x\"\n",
        ),
        (
            "([.a[]] | .[0, -99]) = 1",
            "Error: index [-99] out of range, array size is 4\n",
        ),
        ("([.a[]] | .[99] | error(\"e\")) = 1", "Error: e\n"),
        (
            "([.a[]] | .[99] | .[-5]) = 1",
            "Error: index [-5] out of range, array size is 0\n",
        ),
        (
            "({\"x\": .a} | .y[-5]) = 1",
            "Error: index [-5] out of range, array size is 0\n",
        ),
        (
            "([.a[]] | .[] | select(. == 3) | error(\"e\")) = 1",
            "Error: e\n",
        ),
        // Comma targets in `|=` and mixed comma with live target.
        ("([.a[]][0], [.a[]][1]) |= error(\"e\")", "Error: e\n"),
        (
            "([.a[]][0], (.k | select(false))) |= error(\"e\")",
            "Error: e\n",
        ),
    ];
    for (filter, expected_err) in exact_errors {
        let (out, err, code) = run(filter, DOC)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (1, "", *expected_err),
            "{filter}"
        );
    }

    // Mixed comma where the live `.k` target does not trigger the error, only `[.a[]][0]` does.
    let (out, err, code) = run(
        "([.a[]][0], .k) |= (select(. == 1) | error(\"e\"))",
        "a: [1, 2, 3, 4]\nk: 2\n",
    )?;
    assert_eq!((code, out.as_str(), err.as_str()), (1, "", "Error: e\n"));

    // Mixed comma targets combining a built-collection head with a filtered live target.
    for (filter, expected) in [
        ("([.a[]][0], (.k | select(false))) = 1", DOC_JSON),
        (
            "([.a[]][0], (.k | select(. == 1))) = 9",
            "{\"a\":[1,2,3,4],\"k\":9}\n",
        ),
        (
            "([.a[]][0], (.k | select(. == 1))) |= . + 10",
            "{\"a\":[1,2,3,4],\"k\":11}\n",
        ),
    ] {
        let (out, err, code) = run(filter, DOC)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter}"
        );
    }

    // Compound assignment type error on a built-collection target still raises.
    let (out, err, code) = run("([.a[]] | .[0]) -= \"bad\"", DOC)?;
    assert_eq!(code, 1);
    assert_eq!(out, "");
    assert_ne!(err, "");
    Ok(())
}

/// YAML comment and presentation preservation for both Part 1 and Part 2.
#[test]
fn yaml_comments_preserved_8454() -> Result<()> {
    let comment_doc = "# top\na: [1, 2, 3] # a comment\nk: 1 # k comment\n";
    let (out, err, code) = run_yq_stdin_with_stderr(".a as $v | del($v)", comment_doc, &[])?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "# top\nk: 1 # k comment\n", "")
    );
    for filter in ["([.a[]] | .[0]) = 1", "del([.a[]] | .[0])"] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, comment_doc, &[])?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, comment_doc, ""),
            "{filter}"
        );
    }
    Ok(())
}

/// jq mode is strictly unaffected: every shape still fails with jq's `Invalid path expression`.
#[test]
fn jq_mode_unchanged_8454() -> Result<()> {
    for filter in [
        ".a as $v | del($v)",
        "([.a[]] | .[0]) = 1",
        "[.a[]][0] = 1",
        "del([.a[]] | .[0])",
    ] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, DOC_JSON, &["-c"])?;
        assert_eq!(code, 5, "{filter}: {err}");
        assert_eq!(out, "", "{filter}");
        assert!(err.contains("Invalid path expression"), "{filter}: {err}");
    }
    Ok(())
}
