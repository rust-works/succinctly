//! #8385: `delpaths` grouped its sorted paths into runs by the value order alone, which never finds
//! a NaN equal to anything, so two paths whose key is one shared array (or object) holding a NaN
//! formed two runs, and the longer path indexed the container first. jq groups by `jv_equal`, which
//! finds one handle on one container equal to itself before it looks inside, and compares contents
//! element by element by the same rule: `[nan] as $v | {"a":1} | delpaths([[$v],[$v,0]])` is one
//! run there, whose shorter path deletes the key (`Cannot delete array field of object`), where
//! succinctly said `Cannot index object with array`.
//!
//! The rows run on every route [`super::i8310::check`] does. Every expected answer was captured
//! from `/usr/bin/jq` (1.7.1, macOS arm64) with the same program and input (`-n` where the row
//! has none).

use std::process::Command;

use anyhow::Result;

use super::i8310::{check, Row};
use crate::{spawn_with_signal_retry, succinctly_bin};

const NODES: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES";

/// One shared container holding a NaN, used as the key of two paths, is one run.
#[test]
fn delpaths_groups_paths_keyed_by_one_shared_container_holding_nan_8385() -> Result<()> {
    check(&[
        (
            r#"[nan] as $v | {"a":1} | try delpaths([[$v],[$v,0]]) catch ."#,
            "",
            "\"Cannot delete array field of object\"\n",
            "",
            0,
        ),
        (
            "[nan] as $v | [[1]] | try delpaths([[$v],[$v,0]]) catch .",
            "",
            "\"Cannot delete array element of array\"\n",
            "",
            0,
        ),
        // A run whose first path ends at the key deletes it without reading it (#8379).
        (
            "[nan] as $v | null | delpaths([[$v],[$v,0]])",
            "",
            "null\n",
            "",
            0,
        ),
        (
            r#"{"x":nan} as $v | {"a":1} | try delpaths([[$v],[$v,0]]) catch ."#,
            "",
            "\"Cannot delete object field of object\"\n",
            "",
            0,
        ),
        (
            r#"{"x":[nan]} as $v | {"a":1} | try delpaths([[$v],[$v,"y"]]) catch ."#,
            "",
            "\"Cannot delete object field of object\"\n",
            "",
            0,
        ),
        (
            r#"[nan] as $v | {"a":[1]} | try delpaths([["a",$v],["a",$v,0]]) catch ."#,
            "",
            "\"Cannot delete array element of array\"\n",
            "",
            0,
        ),
        (
            "[nan] as $v | [[1]] | try delpaths([[$v],[$v,0],[$v,0,1]]) catch .",
            "",
            "\"Cannot delete array element of array\"\n",
            "",
            0,
        ),
        // Read out of a container twice: one handle.
        (
            r#"[[nan]] as $v | {"a":1} | try delpaths([[$v[0]],[$v[0],0]]) catch ."#,
            "",
            "\"Cannot delete array field of object\"\n",
            "",
            0,
        ),
        // Two arrays, each holding the one shared array: equal element by element.
        (
            r#"[nan] as $w | [$w] as $x | [$w] as $y | {"a":1} | try delpaths([[$x],[$y,0]]) catch ."#,
            "",
            "\"Cannot delete array field of object\"\n",
            "",
            0,
        ),
    ])
}

/// Containers that are not one handle, or not equal element by element, stay apart, as in jq.
#[test]
fn delpaths_keeps_unshared_nan_containers_in_separate_runs_8385() -> Result<()> {
    check(&[
        // Two `[nan]`s built apart are two runs, as in jq: the longer path indexes the object.
        (
            r#"[nan] as $v | {"a":1} | try delpaths([[$v],[[nan],0]]) catch ."#,
            "",
            "\"Cannot index object with array\"\n",
            "",
            0,
        ),
        // Written the other way round, jq's sort keeps the longer path first, and it indexes the object.
        (
            r#"[nan] as $v | {"a":1} | try delpaths([[$v,0],[$v]]) catch ."#,
            "",
            "\"Cannot index object with array\"\n",
            "",
            0,
        ),
        (
            r#"[nan] as $v | {"a":1} | try delpaths([[$v],[$v]]) catch ."#,
            "",
            "\"Cannot delete array field of object\"\n",
            "",
            0,
        ),
    ])
}

/// Where jq's sort puts the longer of two such paths first, jq 1.7.1 aborts when it walks into the
/// key and meets the shorter one (`Assertion failed: (jv_array_length(jv_array_get(jv_copy(paths),
/// i)) > start), function delpaths_sorted`, signal 6). These rows pin succinctly's catchable error
/// there, the divergence `docs/compliance/jq/limitations.md` records; the last two are jq's own
/// answers, where it refuses the key before it walks in.
#[test]
fn delpaths_raises_where_jq_aborts_on_a_shorter_path_in_its_run_8385() -> Result<()> {
    const MESSAGE: &str =
        "delpaths: a path ends at a key that a longer path sorted before it continues past";
    let caught = format!("{MESSAGE:?}\n");
    let uncaught = format!("jq: error (at <unknown>): {MESSAGE}\n");
    check(&[
        (
            "[nan] as $v | [] | try delpaths([[[$v],$v],[[$v]]]) catch .",
            "",
            &caught,
            "",
            0,
        ),
        (
            "[nan] as $v | [[1]] | try delpaths([[$v,0],[$v]]) catch .",
            "",
            &caught,
            "",
            0,
        ),
        (
            "[nan] as $v | [[[1]]] | try delpaths([[0,$v,0],[0,$v]]) catch .",
            "",
            &caught,
            "",
            0,
        ),
        (
            "[nan] as $v | [] | delpaths([[[$v],$v],[[$v]]])",
            "",
            "",
            &uncaught,
            5,
        ),
        (
            "[nan] as $v | null | try delpaths([[$v,0],[$v]]) catch .",
            "",
            "\"Cannot index null with array\"\n",
            "",
            0,
        ),
        (
            r#"[nan] as $v | {"a":{"b":1}} | try delpaths([["a",$v,0],["a",$v]]) catch ."#,
            "",
            "\"Cannot index object with array\"\n",
            "",
            0,
        ),
    ])
}

/// The same over a document read from standard input, on the plain route, on the call machine (a
/// recursive `def` in front) and on the machine reading every document node through its index:
/// jq holds `[nan]` in one allocation however often it is read. Not on the shipped evaluators,
/// whose harness reads only well-formed JSON, and `nan` is not; the `-n` rows above cover them.
#[test]
fn delpaths_groups_a_document_container_holding_nan_8385() -> Result<()> {
    const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    let rows: &[Row<'_>] = &[
        (
            r#".[0] as $v | {"a":1} | try delpaths([[$v],[$v,0]]) catch ."#,
            "[[nan]]",
            "\"Cannot delete array field of object\"\n",
            "",
            0,
        ),
        (
            "try delpaths([[.[0]],[.[0],0]]) catch .",
            "[[nan]]",
            "\"Cannot delete array element of array\"\n",
            "",
            0,
        ),
        (
            r#". as $d | {"a":1} | try delpaths([[$d[0]],[$d[0],0]]) catch ."#,
            "[[nan]]",
            "\"Cannot delete array field of object\"\n",
            "",
            0,
        ),
        (
            ".[0] as $v | null | delpaths([[$v],[$v,0]])",
            "[[nan]]",
            "null\n",
            "",
            0,
        ),
    ];
    for &(program, stdin, want_out, want_err, want_code) in rows {
        for (form, nodes) in [
            (program.to_string(), false),
            (format!("{D}{program}"), false),
            (format!("{D}{program}"), true),
        ] {
            let (output, code) = spawn_with_signal_retry(
                || {
                    let mut command = Command::new(succinctly_bin());
                    command.args(["jq", "-c", &form]);
                    command.env_remove(NODES);
                    if nodes {
                        command.env(NODES, "0");
                    }
                    command
                },
                Some(stdin.as_bytes()),
            )?;
            assert_eq!(
                (
                    String::from_utf8(output.stdout)?.as_str(),
                    String::from_utf8(output.stderr)?.as_str(),
                    code
                ),
                (want_out, want_err, want_code),
                "{form} (document nodes: {nodes})"
            );
        }
    }
    Ok(())
}
