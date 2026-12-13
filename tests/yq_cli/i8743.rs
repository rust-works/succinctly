//! #8743: in `succinctly yq`, binding a document node (`. as $d | ...`) keeps the bound node
//! lazy/cursor-backed until the body actually reads or materializes `$d`, matching `jq` mode
//! while preserving all yq read, metadata, empty-context re-emit, write, alias, comment, and `ea`
//! semantics. Every non-extension row was captured live against yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const SEQ: &str = "- 10\n- 20\n- 30\n";
const MAP_PLAIN: &str = "a: 1 # inline a\nb: \"quoted\" # inline b\nc:\n  - x\n  - y\n";
const MAP_HEAD: &str = "# doc head\na: 1 # inline a\nb: \"quoted\" # inline b\nc:\n  - x\n  - y\n";
const ALIAS_BLOCK: &str = "a: &x\n  p: 1\nb: *x\nc: 3\n";
const MULTI: &str = "a: 1\nb: 2\n---\na: 3\nc: 4\n";

#[test]
fn yq_lazy_root_binding_sequence_reads_and_metadata_8743() -> Result<()> {
    let args = &["-o=json", "-I=0"];
    for (filter, expected) in [
        (". as $d | 1", "1\n"),
        (". as $d | .[1]", "20\n"),
        (". as $d | $d[1]", "20\n"),
        (". as $d | ($d | length)", "3\n"),
        (". as $d | ($d | line)", "1\n"),
        (". as $d | ($d | column)", "1\n"),
        (". as $d | ($d | path)", "[]\n"),
        (
            ". as $d | ($d[1] | [path, key, line, column])",
            "[[1],1,2,3]\n",
        ),
        (". as $d | 1 as $d | $d", "1\n"),
        (". as $d | $d as $e | $e[1]", "20\n"),
        (". as $d | [$d, $d]", "[[10,20,30]]\n"),
        (
            r#". as $d | {"a": $d, "b": $d}"#,
            "{\"a\":[10,20,30],\"b\":[10,20,30]}\n",
        ),
        (
            r#". as $d | .[] | {"r": $d}"#,
            "{\"r\":[10,20,30]}\n{\"r\":[10,20,30]}\n{\"r\":[10,20,30]}\n",
        ),
        (". as $d | ($d + [4]) | path", "[]\n"),
        (". as $d | ($d | length) | path", "[]\n"),
        (". as $d | ($d | length) | line", "0\n"),
        (". as $d | [$d] | .[0] | path", "[0]\n"),
        (
            ". as $d | (select(false), select(false)) | $d",
            "[10,20,30]\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, SEQ, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn yq_lazy_root_binding_with_jq_extension_path_8743() -> Result<()> {
    let args = &["--jq-extensions", "-o=json", "-I=0"];
    for (filter, expected) in [
        (". as $d | 1 as $k | path(.[$k])", "[1]\n"),
        (". as $d | 2 as $k | path(.[$k])", "[2]\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, SEQ, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn yq_lazy_root_binding_mapping_reads_reemit_and_writes_8743() -> Result<()> {
    let args = &["-o=json", "-I=0"];
    for (filter, expected) in [
        (". as $d | 1", "1\n"),
        (". as $d | .missing", "null\n"),
        (".missing as $d | 1", "1\n"),
        (". as $d | $d.a", "1\n"),
        (". as $d | $d.c[1]", "\"y\"\n"),
        (
            ". as $d | ($d.b | [path, key, line, column, style, tag])",
            "[[\"b\"],\"b\",2,4,\"double\",\"!!str\"]\n",
        ),
        (". as $d | ($d | [path, line, column])", "[[],1,1]\n"),
        (". as $d | ($d.a | line_comment)", "\"inline a\"\n"),
        (". as $d | ($d.missing | path)", "[\"missing\"]\n"),
        (". as $d | ($d.c | parent | keys)", "[\"a\",\"b\",\"c\"]\n"),
        (
            ". as $d | select(false) | $d",
            "{\"a\":1,\"b\":\"quoted\",\"c\":[\"x\",\"y\"]}\n",
        ),
        (
            r#". as $d | select(false) | {"k": $d}"#,
            "{\"k\":{\"a\":1,\"b\":\"quoted\",\"c\":[\"x\",\"y\"]}}\n",
        ),
        (". as $d | select(false) | [$d]", "[]\n"),
        (". as $d | select(false) | $d.a", "1\n"),
        (
            ". as $d | .[] | select(false) | $d",
            "{\"a\":1,\"b\":\"quoted\",\"c\":[\"x\",\"y\"]}\n",
        ),
        (". as $d | ($d.a // 1) | path", "[\"a\"]\n"),
        (". as $d | select(.a == $d.a) | path", "[]\n"),
        (". as $d | ($d, .) | path", "[]\n[]\n"),
        (
            ". as $d | .a = 9",
            "{\"a\":9,\"b\":\"quoted\",\"c\":[\"x\",\"y\"]}\n",
        ),
        (
            ". as $d | .a = 9 | $d",
            "{\"a\":1,\"b\":\"quoted\",\"c\":[\"x\",\"y\"]}\n",
        ),
        (
            ". as $d | .a = $d.b",
            "{\"a\":\"quoted\",\"b\":\"quoted\",\"c\":[\"x\",\"y\"]}\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, MAP_PLAIN, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }

    let (out, code) = run_yq_stdin(". as $d | ($d | head_comment)", MAP_HEAD, args)?;
    assert_eq!((out.as_str(), code), ("\"doc head\"\n", 0));

    for filter in [
        "(.a, error(\"boom\")) as $d | 1",
        "(.missing | error(\"boom\")) as $d | 1",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, MAP_PLAIN, args)?;
        assert!(out.is_empty(), "{filter}: {out}");
        assert_eq!(code, 1, "{filter}");
        assert!(err.contains("boom"), "{filter}: {err}");
    }
    Ok(())
}

#[test]
fn yq_lazy_root_binding_preserves_yaml_presentation_and_aliases_8743() -> Result<()> {
    let (out, code) = run_yq_stdin(". as $d | $d", MAP_HEAD, &[])?;
    assert_eq!((out.as_str(), code), (MAP_HEAD, 0));

    let (out, code) = run_yq_stdin(". as $d | .a = 9", MAP_HEAD, &[])?;
    assert_eq!(
        (out.as_str(), code),
        (
            "# doc head\na: 9 # inline a\nb: \"quoted\" # inline b\nc:\n  - x\n  - y\n",
            0
        )
    );

    let (out, code) = run_yq_stdin(". as $d | .a = $d.b", MAP_HEAD, &[])?;
    assert_eq!(
        (out.as_str(), code),
        (
            "# doc head\na: \"quoted\" # inline b\nb: \"quoted\" # inline b\nc:\n  - x\n  - y\n",
            0
        )
    );

    let (out, code) = run_yq_stdin(". as $d | $d", ALIAS_BLOCK, &[])?;
    assert_eq!((out.as_str(), code), (ALIAS_BLOCK, 0));

    let (bound, bound_code) = run_yq_stdin(". as $d | $d.a", ALIAS_BLOCK, &[])?;
    let (direct, direct_code) = run_yq_stdin(".a", ALIAS_BLOCK, &[])?;
    assert_eq!((bound, bound_code), (direct, direct_code));

    let (out, code) = run_yq_stdin(". as $d | .c = 9", ALIAS_BLOCK, &[])?;
    assert_eq!((out.as_str(), code), ("a: &x\n  p: 1\nb: *x\nc: 9\n", 0));

    let (out, code) = run_yq_stdin(". as $d | ($d.a | anchor)", ALIAS_BLOCK, &[])?;
    assert_eq!((out.as_str(), code), ("x\n", 0));
    Ok(())
}

#[test]
fn yq_lazy_root_binding_eval_all_shapes_8743() -> Result<()> {
    let args = &["--eval-all", "-o=json", "-I=0"];
    for (filter, expected) in [
        (". as $d | 1", "1\n"),
        (". as $d | .[1]", "20\n"),
        (". as $d | $d[1]", "20\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, SEQ, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
    // Multi-doc `ea`: `. as $d | 1` crossing documents is tracked separately in #8452.
    for (filter, expected) in [
        (". as $d | $d", "{\"a\":1,\"b\":2}\n{\"a\":3,\"c\":4}\n"),
        (
            ". as $d | select(false) | $d",
            "{\"a\":1,\"b\":2}\n{\"a\":3,\"c\":4}\n",
        ),
        (
            ". as $item ireduce ({}; . * $item)",
            "{\"a\":3,\"b\":2,\"c\":4}\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, MULTI, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn yq_lazy_root_binding_absent_path_and_reattached_alias_edge_cases_8743() -> Result<()> {
    // Review regression 1: `$var` at or after a position-reading stage in a pipe
    // that may enter `eval_owned_identity_pipe` via `try_path_context_absent_sink`.
    let nested_map = "a:\n  k: 1\nb: 2\n";
    let nested_seq = "a:\n  - x: 1\nb: 2\n";
    let json_args = &["-o=json", "-I=0"];
    for (doc, filter, expected) in [
        (
            nested_map,
            ". as $d | .a[] | $d.b as $x | key | path",
            "[\"a\",\"k\"]\n",
        ),
        (
            nested_map,
            ". as $d | .a[] | (($d.b == 2) as $ok | key | path)",
            "[\"a\",\"k\"]\n",
        ),
        (
            nested_map,
            ". as $d | .a[] | select($d.b == 2 and (key | path)[1] == \"k\")",
            "1\n",
        ),
        (
            nested_seq,
            ". as $d | .a[] | ($d.b as $x | (. + {}) | path)",
            "[\"a\",0]\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, json_args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }

    // Review regression 2: detached root slice followed by an alias dereference
    // whose bind temporarily re-attaches origin while evaluating its source.
    let multi_alias = "- &x\n  p:\n    q: 1\n- *x\n---\n- &y\n  p:\n    q: 2\n- *y\n";
    let (out, code) = run_yq_stdin(
        ".[1:2][0] | .p as $d | $d | document_index",
        multi_alias,
        &[],
    )?;
    assert_eq!((out.as_str(), code), ("0\n---\n1\n", 0));

    let (out, code) = run_yq_stdin(
        ".[1:2][0] | .p as $d | $d | document_index",
        multi_alias,
        json_args,
    )?;
    assert_eq!((out.as_str(), code), ("0\n1\n", 0));
    Ok(())
}
