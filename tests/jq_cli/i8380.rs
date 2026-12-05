//! #8380: a slice store that writes nothing built a new array anyway, so `[nan] as $a | $a |
//! (.[0:0] = []) == $a` was `false` where jq 1.7.1 says `true`. jq's `jv_set` for a slice key moves
//! the elements past the slice and writes the new ones through `jv_array_set`, which copies a shared
//! array first; an empty slice given an empty array writes nothing, so the handle it was given comes
//! back, and `jv_equal` finds it equal to `$a` by identity although `nan == nan` is `false`. Every
//! other splice still builds a new array, as before (#8310), and deleting a slice is `jv_dels`,
//! which always does.
//!
//! The `-n` rows run on every route [`super::i8310::check`] does. Every expected answer was
//! captured from `/usr/bin/jq` (1.7.1, macOS arm64) with the same program and input.

use std::process::Command;

use anyhow::Result;

use super::i8310::{check, Row};
use crate::{spawn_with_signal_retry, succinctly_bin};

const NODES: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES";

/// An empty slice given an empty array keeps the array, through `=`, `|=`, the arithmetic
/// updates, `setpath`, a nested slice, and a deletion through the slice.
#[test]
fn an_empty_slice_store_keeps_the_array_8380() -> Result<()> {
    check(&[
        (
            r#"[nan] as $a | $a | setpath([{"start":0,"end":0}]; []) == $a"#,
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[0:0] = []) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[1:1] = []) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[5:5] = []) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[1:0] = []) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            r#"[nan] as $a | $a | setpath([{"start":null,"end":0}]; []) == $a"#,
            "",
            "true\n",
            "",
            0,
        ),
        (
            r#"[nan] as $a | $a | setpath([{"start":-1,"end":-1}]; []) == $a"#,
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[0:0] |= .) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[0:0] |= []) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[0:0] += []) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[0:0] -= []) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[0:0] //= []) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[0:0] = $a[0:0]) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[0:0] |= map(.)) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        // A slice through a slice, written back by the same `jv_set`.
        (
            "[nan] as $a | $a | (.[0:0][0:0] = []) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            r#"[nan] as $a | $a | setpath([{"start":0,"end":0},{"start":0,"end":0}]; []) == $a"#,
            "",
            "true\n",
            "",
            0,
        ),
        (
            r#"[nan] as $a | {"k":$a} | (.k[0:0] = []) == {"k":$a}"#,
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | [$a] | (.[0][0:0] = []) | .[0] == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan, nan] as $a | $a | (.[1:1] = []) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | reduce range(3) as $i (.; .[0:0] = []) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[0:0], .[1:1]) |= [] | . == $a",
            "",
            "true\n",
            "",
            0,
        ),
        // A deletion through an empty slice writes it back with `jv_set` as well.
        (
            "[nan] as $a | $a | del(.[0:0][0]) == $a",
            "",
            "true\n",
            "",
            0,
        ),
        (
            r#"[nan] as $a | $a | delpaths([[{"start":0,"end":0},0]]) == $a"#,
            "",
            "true\n",
            "",
            0,
        ),
    ])
}

/// A splice that writes, a deleted slice and a store on `null` build a new array, as in jq.
#[test]
fn a_slice_store_that_writes_builds_a_new_array_8380() -> Result<()> {
    check(&[
        // A splice that writes builds a new array (#8310).
        (
            "[nan] as $a | $a | (.[0:1] = []) == $a",
            "",
            "false\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[0:0] = [1]) == $a",
            "",
            "false\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[0:1] = [$a[0]]) == $a",
            "",
            "false\n",
            "",
            0,
        ),
        (
            r#"[nan] as $a | $a | setpath([{"start":0,"end":null}]; $a) == $a"#,
            "",
            "false\n",
            "",
            0,
        ),
        (
            r#"[nan] as $a | $a | setpath([{"start":0.5,"end":0.7}]; []) == $a"#,
            "",
            "false\n",
            "",
            0,
        ),
        // Deleting a slice is `jv_dels`, which builds a new array even when it removes nothing.
        ("[nan] as $a | $a | del(.[0:0]) == $a", "", "false\n", "", 0),
        (
            r#"[nan] as $a | $a | delpaths([[{"start":0,"end":0}]]) == $a"#,
            "",
            "false\n",
            "",
            0,
        ),
        (
            "[nan] as $a | $a | (.[0:0] |= empty) == $a",
            "",
            "false\n",
            "",
            0,
        ),
        // A slice store on `null` builds a new array (#5761).
        (
            "[nan] as $a | null | (.[0:0] = []) == $a",
            "",
            "false\n",
            "",
            0,
        ),
        (
            r#"[nan] as $a | $a | try setpath([{"start":0,"end":0}]; 1) catch ."#,
            "",
            "\"A slice of an array can only be assigned another array\"\n",
            "",
            0,
        ),
    ])
}

/// The same over a document read from standard input, on the plain route, on the call machine (a
/// recursive `def` in front) and on the machine reading every document node through its index.
/// Not on the shipped evaluators, whose harness reads only well-formed JSON, and `nan` is not; the
/// `-n` rows above cover them.
#[test]
fn an_empty_slice_store_keeps_a_document_array_8380() -> Result<()> {
    const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    let rows: &[Row<'_>] = &[
        (". as $a | (.[0:0] = []) == $a", "[nan]", "true\n", "", 0),
        (
            r#". as $a | setpath([{"start":1,"end":1}]; []) == $a"#,
            "[nan]",
            "true\n",
            "",
            0,
        ),
        (". as $a | del(.[0:0][0]) == $a", "[nan]", "true\n", "", 0),
        (". as $a | (.[0:1] = []) == $a", "[nan]", "false\n", "", 0),
        (
            ".k as $a | .k[0:0] = [] | .k == $a",
            r#"{"k":[nan]}"#,
            "true\n",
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
