//! #8057: a yq fold that is the whole target of `del(...)` or of `= LITERAL` writes the node it
//! ends on. yq's `reduceOperator` (`pkg/yqlib/operator_reduce.go`, v4.53.3) answers the nodes its
//! last UPDATE returned, so with an UPDATE of `.` the write reaches INIT's nodes, and with an
//! UPDATE of the loop variable the source's last node (INIT's over an empty source).
//! `succinctly yq` resolved the fold with jq's register model and refused (`Invalid path
//! expression near attempt to iterate through ...`) or left the document unchanged. It now writes
//! those nodes for a run of one document from one source, where every step of the source and
//! INIT reaches a node that exists; every other fold, program and run keeps its answer. Every
//! expected document was captured from yq v4.53.3 (`yq -p=json -o=json -I0 FILTER`, plain `yq`
//! for the YAML rows and `yq -i` for the file rows); the kept answers are main's.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-p=json", "-o=json", "-I0"];
const AB: &str = r#"{"a":1,"b":2}"#;
const PAIR: &str = "[1,2]";
const NESTED: &str = r#"{"a":{"b":1,"c":2},"d":[]}"#;

/// `(input, filter, yq's document)`: rows yq v4.53.3 writes or deletes, and `succinctly yq` now
/// does too.
const WRITES: &[(&str, &str, &str)] = &[
    // An UPDATE of `.` ends on INIT's nodes...
    (AB, "del(.[] as $x ireduce (.a; .))", r#"{"b":2}"#),
    (AB, "del((.[] as $x ireduce (.a; .)))", r#"{"b":2}"#),
    (AB, "(.[] as $x ireduce (.a; .)) = 9", r#"{"a":9,"b":2}"#),
    (
        AB,
        "(.[] as $x ireduce ((.a,.b); .)) = 9",
        r#"{"a":9,"b":9}"#,
    ),
    (AB, "(.[] as $x ireduce (.; .)) = 9", "9"),
    (
        AB,
        "(.[]? as $x ireduce (.a?; (.))) = 9",
        r#"{"a":9,"b":2}"#,
    ),
    (PAIR, "(.[] as $x ireduce (.[0]; .)) = 9", "[9,2]"),
    (PAIR, "(.[] as $x ireduce (.[-1]; .)) = null", "[1,null]"),
    (
        NESTED,
        "(.a.b as $x ireduce (.a | .c; .)) = 9",
        r#"{"a":{"b":1,"c":9},"d":[]}"#,
    ),
    // ...and one of `$x` on the source's last node, whatever INIT is...
    (AB, "(.[] as $x ireduce (.a; $x)) = 9", r#"{"a":1,"b":9}"#),
    (
        AB,
        "(.[] as $x ireduce (.a; ($x))) = \"s\"",
        r#"{"a":1,"b":"s"}"#,
    ),
    (PAIR, "del(.[] as $x ireduce (0; $x))", "[1]"),
    (PAIR, "del(.[] as $x ireduce (select(false); $x))", "[1]"),
    (
        NESTED,
        "(.a[] as $x ireduce (\"k\"; $x)) = 9",
        r#"{"a":{"b":1,"c":9},"d":[]}"#,
    ),
    // ...or INIT's over an empty source.
    (
        NESTED,
        "(.d[] as $x ireduce (.a.c; $x)) = 9",
        r#"{"a":{"b":1,"c":9},"d":[]}"#,
    ),
];

#[test]
fn a_fold_as_a_whole_target_writes_the_node_it_ends_on_8057() -> Result<()> {
    for (input, filter, expected) in WRITES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, JSON)?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter} over {input}"
        );
    }
    Ok(())
}

/// The written node keeps yq's presentation: a literal replaces the tag and the quoting, and the
/// line comment stays; a deleted node takes its comment with it.
#[test]
fn a_fold_target_keeps_yqs_presentation_8057() -> Result<()> {
    for (input, filter, expected) in [
        (
            "a: 1\nb: !!str 3 # note\n",
            "(.[] as $x ireduce (.a; $x)) = 9",
            "a: 1\nb: 9 # note\n",
        ),
        (
            "a: 'x' # q\nb: \"y\"\n",
            "(.[] as $x ireduce (.a; $x)) = \"s\"",
            "a: 'x' # q\nb: \"s\"\n",
        ),
        (
            "k: {p: [1, 2]} # m\nq: [a, b] # n\n",
            "del(.[] as $x ireduce (.k; $x))",
            "k: {p: [1, 2]} # m\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

/// `-i` rewrites the file as yq does.
#[test]
fn a_fold_target_rewrites_the_file_in_place_8057() -> Result<()> {
    for (text, filter, expected) in [
        (
            "a: 1 # keep\nb: 2\nc: [3, 4] # flow\n",
            "del(.[] as $x ireduce (.a; .))",
            "b: 2\nc: [3, 4] # flow\n",
        ),
        (
            "a: 1 # keep\nb: 2\nc: [3, 4] # flow\n",
            "(.[] as $x ireduce (.a; $x)) = 9",
            "a: 1 # keep\nb: 2\nc: 9 # flow\n",
        ),
        (
            "a: 1\nb: !!str 3 # note\n",
            "(.[] as $x ireduce (.a; $x)) = 9",
            "a: 1\nb: 9 # note\n",
        ),
    ] {
        let dir = TempDir::new()?;
        let path = dir.path().join("f.yaml");
        std::fs::write(&path, text)?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-i", filter])
            .arg(&path)
            .output()?;
        assert_eq!(output.status.code(), Some(0), "{filter}");
        assert_eq!(std::fs::read_to_string(&path)?, expected, "{filter}");
    }
    Ok(())
}

fn refused(near: &str) -> String {
    format!("Error: Invalid path expression near attempt to {near}")
}

/// Asserts `filter` over `input` answers `expected`: a document, or a refusal with no output.
fn assert_answer(input: &str, filter: &str, args: &[&str], expected: Result<&str, String>) {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args).unwrap();
    match expected {
        Ok(document) => assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (document, "", 0),
            "{filter}"
        ),
        Err(message) => assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", message.as_str(), 1),
            "{filter}"
        ),
    }
}

/// A fold that is not the whole target of `del` or of `= LITERAL` keeps its answer: an update,
/// a compound operator, a computed right side, a fold behind or beside other steps. yq writes
/// these too, but with bytes a fold target does not reproduce here in every case (the right
/// side's presentation, a comma's order of writes, `parent` past the fold).
#[test]
fn a_fold_inside_a_larger_target_keeps_its_answer_8057() {
    let iterate = || Err(refused(r#"iterate through {"a":1,"b":2}"#));
    for (filter, expected) in [
        ("(.[] as $x ireduce (.a; .)) |= . + 1", iterate()),
        ("(.[] as $x ireduce (.a; .)) += 9", iterate()),
        ("(.[] as $x ireduce (.a; .)) = .b", iterate()),
        ("((.[] as $x ireduce (.a; .))) |= 9", iterate()),
        // yq writes `!!int -0`, which a plain path here does not.
        ("(.[] as $x ireduce (.a; .)) = -0", iterate()),
    ] {
        assert_answer(AB, filter, JSON, expected);
    }
    assert_answer(
        NESTED,
        "(.a | .[] as $x ireduce (.b; .)) = 9",
        JSON,
        Err(refused(r#"iterate through {"b":1,"c":2}"#)),
    );
    // A comma under `|=`, which main answers as yq does.
    assert_answer(
        "a: [1, 2]\n",
        "((.a[] as $x ireduce (select(true); $x)), .a) |= . + \"s\"",
        &[],
        Ok("a: [1, 2, s]"),
    );
}

/// A run over several documents, several files or `--eval-all` keeps its answer for every
/// document: where yq's fold adds a node in one document (`.[1]` of a mapping), the others would
/// be written beside a document left alone.
#[test]
fn a_run_over_more_than_one_document_keeps_its_answer_8057() -> Result<()> {
    assert_answer(
        "a: 1\nb: 2\n---\na: 3\nc: 4\n",
        "del(.[] as $x ireduce (.a; .))",
        &[],
        Err(refused(r#"iterate through {"a":1,"b":2}"#)),
    );
    assert_answer(
        "a: 1\nb: 2\n---\n- 1\n- 2\n",
        "(.[1] as $x ireduce (.; $x)) = 9",
        &[],
        Ok("a: 1\nb: 2\n---\n- 1\n- 2"),
    );
    assert_answer(
        "a: 1\nb: 2\n",
        "(.[] as $x ireduce (.a; .)) = 9",
        &["ea"],
        Err(refused(r#"iterate through {"a":1,"b":2}"#)),
    );
    let dir = TempDir::new()?;
    let (one, two) = (dir.path().join("f1.yaml"), dir.path().join("f2.yaml"));
    std::fs::write(&one, "a: 1\nb: 2\n")?;
    std::fs::write(&two, "a: 3\nb: 4\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", "(.[] as $x ireduce (.a; $x)) = 9"])
        .args([&one, &two])
        .output()?;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(&one)?, "a: 1\nb: 2\n");
    assert_eq!(std::fs::read_to_string(&two)?, "a: 3\nb: 4\n");
    Ok(())
}

/// Folds whose target the rule does not prove keep main's answer. A step that finds no node, or
/// `.[]` on a scalar, adds nodes in yq (`(.[] as $x ireduce (.[5]; .)) = 9` over `[1,2]` is
/// `[1,2,null,null,null,9]`); an UPDATE that computes, a literal among the targets and a source
/// or INIT that computes write nothing or something else there; and the loop variable over
/// several accumulators is one copy per accumulator here (#8036), which the value route does
/// not agree with.
#[test]
fn a_fold_the_rule_does_not_prove_keeps_its_answer_8057() {
    let rows: Vec<(&str, &str, Result<&str, String>)> = vec![
        // Missing nodes, and steps into the wrong kind of node.
        (
            AB,
            "(.c[] as $x ireduce (.a; .)) = 9",
            Err(refused(r#"access element "c" of {"a":1,"b":2}"#)),
        ),
        (
            PAIR,
            "(.[] as $x ireduce (.[5]; .)) = 9",
            Err(refused("iterate through [1,2]")),
        ),
        (
            AB,
            "(.a as $x ireduce (.[0]; .)) = 9",
            Err(refused(r#"access element "a" of {"a":1,"b":2}"#)),
        ),
        (
            NESTED,
            "(.a.b[] as $x ireduce (.d; .)) = 9",
            Err(refused(
                r#"access element "a" of {"a":{"b":1,"c":2},"d":[]}"#,
            )),
        ),
        (
            NESTED,
            "(.a as $x ireduce (.a.b.c; .)) = 9",
            Ok(r#"{"a":{"b":1,"c":2},"d":[]}"#),
        ),
        // A computed UPDATE, source or INIT.
        (
            AB,
            "(.[] as $x ireduce (.a; . + 1)) = 9",
            Err(refused(r#"iterate through {"a":1,"b":2}"#)),
        ),
        (
            NESTED,
            "((1 | .a) as $x ireduce (.d; .)) = 9",
            Ok(r#"{"a":{"b":1,"c":2},"d":9}"#),
        ),
        (AB, "([] as $x ireduce (.a; .)) = 9", Ok(r#"{"a":9,"b":2}"#)),
        (NESTED, "(.a.b as $x ireduce (select(.a); .)) = 9", Ok("9")),
        // A literal target.
        (AB, "((.b,1) as $x ireduce (5; $x)) = 9", Ok(AB)),
        (AB, "(.[] as $x ireduce (5; .)) = 9", Ok(AB)),
        // Several accumulators under the loop variable.
        (
            AB,
            "(.[] as $x ireduce ((.a,.b); $x)) = 9",
            Err(refused(r#"iterate through {"a":1,"b":2}"#)),
        ),
    ];
    for (input, filter, expected) in rows {
        assert_answer(input, filter, JSON, expected);
    }
}

/// A document with an alias, where yq writes the alias node itself (`a: &an 9` and `b: *an`
/// both become `9` under `|= 9`), keeps the refusal.
#[test]
fn an_alias_document_keeps_the_refusal_8057() {
    assert_answer(
        "a: &an {x: 3}\nb: *an\n",
        "(.[] as $x ireduce (.a; .)) = 9",
        &[],
        Err(refused(r#"iterate through {"a":{"x":3},"b":{"x":3}}"#)),
    );
}

/// jq's `reduce` as a path is unchanged: its source still may not navigate (jq 1.7.1).
#[test]
fn jq_reduce_as_a_path_is_unchanged_8057() -> Result<()> {
    for filter in [
        "path(reduce .[] as $x (.a; .))",
        "del(reduce .[] as $x (.a; $x))",
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, AB, &["-c"])?;
        assert_eq!((stdout.as_str(), code), ("", 5), "{filter}");
        assert!(
            stderr.contains("Invalid path expression near attempt to iterate through"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
