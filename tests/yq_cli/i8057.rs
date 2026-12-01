//! #8057: a yq fold used as a path writes the node it ends on. yq's `reduceOperator`
//! (`pkg/yqlib/operator_reduce.go`, v4.53.3) answers the nodes its last UPDATE returned, so with an
//! UPDATE of `.` a `del`, `=`, `|=` or compound operator reaches INIT's nodes, and with an UPDATE
//! of the loop variable the source's last node (INIT's over an empty source). `succinctly yq`
//! resolved the fold with jq's register model and refused (`Invalid path expression near attempt
//! to iterate through ...`) or left the document unchanged. It now writes those nodes where every
//! step of the source and INIT reaches a node that exists; anything else keeps its answer. Every
//! expected document was captured from yq v4.53.3 (`yq -p=json -o=json -I0 FILTER`, and `yq -i`
//! for the file rows); the kept refusals are succinctly's own.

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
    (AB, "(.[] as $x ireduce (.a; .)) = 9", r#"{"a":9,"b":2}"#),
    (
        AB,
        "(.[] as $x ireduce (.a; .)) |= . + 1",
        r#"{"a":2,"b":2}"#,
    ),
    (AB, "(.[] as $x ireduce (.a; .)) += 9", r#"{"a":10,"b":2}"#),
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
    (
        AB,
        "(.[] as $x ireduce (select(true); .)) |= {\"z\": .}",
        r#"{"z":{"a":1,"b":2}}"#,
    ),
    (PAIR, "(.[] as $x ireduce (.[0]; .)) = 9", "[9,2]"),
    (PAIR, "(.[] as $x ireduce (.[-1]; .)) *= 3", "[1,6]"),
    (
        NESTED,
        "(.a | .[] as $x ireduce (.b; .)) = 9",
        r#"{"a":{"b":9,"c":2},"d":[]}"#,
    ),
    (
        NESTED,
        "(.a.b as $x ireduce (.a | .c; .)) = 9",
        r#"{"a":{"b":1,"c":9},"d":[]}"#,
    ),
    // ...and one of `$x` on the source's last node, whatever INIT is...
    (AB, "(.[] as $x ireduce (.a; $x)) = 9", r#"{"a":1,"b":9}"#),
    (
        AB,
        "(.[] as $x ireduce (.a; ($x))) |= \"s\"",
        r#"{"a":1,"b":"s"}"#,
    ),
    (PAIR, "del(.[] as $x ireduce (0; $x))", "[1]"),
    (PAIR, "del(.[] as $x ireduce (select(false); $x))", "[1]"),
    (PAIR, "(.[] as $x ireduce (null; $x)) |= . + 1", "[1,3]"),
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
fn a_fold_as_a_path_writes_the_node_it_ends_on_8057() -> Result<()> {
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

/// Every document of a stream is folded on its own, as in yq.
#[test]
fn each_document_writes_its_own_node_8057() -> Result<()> {
    let input = "a: 1\nb: 2\n---\na: 3\nc: 4\n";
    for (filter, expected) in [
        ("del(.[] as $x ireduce (.a; .))", "b: 2\n---\nc: 4\n"),
        (
            "(.[] as $x ireduce (.a; $x)) = 9",
            "a: 1\nb: 9\n---\na: 3\nc: 9\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// `-i` rewrites the file as yq does, comments and flow style kept on the nodes not written.
#[test]
fn a_fold_as_a_path_rewrites_the_file_in_place_8057() -> Result<()> {
    let text = "a: 1 # keep\nb: 2\nc: [3, 4] # flow\n";
    for (filter, expected) in [
        ("del(.[] as $x ireduce (.a; .))", "b: 2\nc: [3, 4] # flow\n"),
        (
            "(.[] as $x ireduce (.a; $x)) = 9",
            "a: 1 # keep\nb: 2\nc: 9 # flow\n",
        ),
        (
            "(.[] as $x ireduce (.a; .)) |= . + 1",
            "a: 2 # keep\nb: 2\nc: [3, 4] # flow\n",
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

/// Folds left as they were, each for its own reason. A step that finds no node, or `.[]` on a
/// scalar, adds nodes in yq (`(.[] as $x ireduce (.[5]; .)) = 9` over `[1,2]` is
/// `[1,2,null,null,null,9]`); an UPDATE that computes, a literal among the targets and a source
/// or INIT that computes write nothing or something else there; and the loop variable over
/// several accumulators is one copy per accumulator here (#8036), which the value route does
/// not agree with. Each answer is the one main gave.
#[test]
fn a_fold_the_rule_does_not_prove_keeps_its_answer_8057() -> Result<()> {
    let refused = |near: &str| format!("Error: Invalid path expression near attempt to {near}");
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
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, JSON)?;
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
    Ok(())
}

/// A document with an alias, where yq writes the alias node itself (`a: &an 9` and `b: *an`
/// both become `9` under `|= 9`), and an `--eval-all` document list keep their refusal.
#[test]
fn aliases_and_eval_all_keep_the_refusal_8057() -> Result<()> {
    for (input, args) in [
        ("a: &an {x: 3}\nb: *an\n", &[][..]),
        ("a: 1\nb: 2\n", &["ea"][..]),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr("(.[] as $x ireduce (.a; .)) = 9", input, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("", 1),
            "{input:?} {args:?}: {stderr}"
        );
        assert!(
            stderr.starts_with("Error: Invalid path expression near attempt to iterate through"),
            "{input:?} {args:?}: {stderr}"
        );
    }
    Ok(())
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
