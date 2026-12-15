//! #8973: yq write targets carry each comma and `//` branch's creations into later branches.
//!
//! In `mikefarah/yq`, evaluating a write-target expression (`=`, `|=`, `+=`, `-=`, `*=`, `with`,
//! and `--eval-all`) mutates the live document tree in left-to-right branch order: each comma or
//! `//` branch observes the fields created and arrays padded by earlier branches, and plain `=`
//! runs that sequential walk twice (Pass 1 auto-creating, Pass 2 re-reading over the Pass-1
//! document while still padding arrays and keeping Pass 1 per ADR-0018 rule 4(b) whenever Pass 2
//! would discard a write).
//!
//! Every yq row was captured from pinned yq v4.53.3 (`-o=json -I=0` unless noted), and the jq
//! control rows from `/usr/bin/jq` 1.7.1.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin_with_stderr};

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*out, "", 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}

/// Core comma carry-over for `=`, `|=`, `+=`, `-=`, nested commas, RHS reads, and multi-output RHS.
#[test]
fn comma_assign_carries_branch_creations_8973() -> Result<()> {
    check(
        "a: 1\n",
        &[
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) = 1",
                "{\"a\":1,\"zz\":[null,null,1,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)], .zz[(.zz|length)]) = 1",
                "{\"a\":1,\"zz\":[null,null,null,1,1,1]}\n",
            ),
            (
                "((.zz[(.zz|length)], .zz[(.zz|length)]), .zz[(.zz|length)]) = 1",
                "{\"a\":1,\"zz\":[null,null,null,1,1,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], (.zz[(.zz|length)], .zz[(.zz|length)])) = 1",
                "{\"a\":1,\"zz\":[null,null,null,1,1,1]}\n",
            ),
            (
                "(.b, (.zz[(.zz|length)], .zz[(.zz|length)])) = 1",
                "{\"a\":1,\"b\":1,\"zz\":[null,null,1,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) = (.zz | length)",
                "{\"a\":1,\"zz\":[null,null,4,4]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) = (1, 2)",
                "{\"a\":1,\"zz\":[null,null,2,2]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) = (10, 20, 30)",
                "{\"a\":1,\"zz\":[null,null,30,30]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) = (1 | select(false))",
                "{\"a\":1,\"zz\":[null,null,null,null]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) |= 1",
                "{\"a\":1,\"zz\":[1,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)], .zz[(.zz|length)]) |= 1",
                "{\"a\":1,\"zz\":[1,1,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) |= (.zz | length)",
                "{\"a\":1,\"zz\":[0,0]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) |= key",
                "{\"a\":1,\"zz\":[0,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) |= (parent | length)",
                "{\"a\":1,\"zz\":[2,2]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) |= (. // 0) + 1",
                "{\"a\":1,\"zz\":[1,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) |= (1 | select(false))",
                "{\"a\":1,\"zz\":[null,null]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) += 1",
                "{\"a\":1,\"zz\":[1,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) -= 1",
                "{\"a\":1,\"zz\":[1,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length) + 1], .zz[(.zz|length)]) = 1",
                "{\"a\":1,\"zz\":[null,null,null,null,1,null,1,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length) + 1], .zz[(.zz|length)]) |= 1",
                "{\"a\":1,\"zz\":[1,null,1,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length) - 1]) = 1",
                "{\"a\":1,\"zz\":[null,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length) - 1]) |= 1",
                "{\"a\":1,\"zz\":[1]}\n",
            ),
            (
                "(.zz[0][(.zz[0]|length)], .zz[0][(.zz[0]|length)]) = 1",
                "{\"a\":1,\"zz\":[[null,null,1,1]]}\n",
            ),
            (
                "(.zz[0][(.zz[0]|length)], .zz[0][(.zz[0]|length)]) |= 1",
                "{\"a\":1,\"zz\":[[1,1]]}\n",
            ),
            (
                "with(.zz; (.[length], .[length]) = 1)",
                "{\"a\":1,\"zz\":[null,null,1,1]}\n",
            ),
            (
                "with(.zz; (.[length], .[length]) |= 1)",
                "{\"a\":1,\"zz\":[1,1]}\n",
            ),
            (
                ".zz[(.zz|length), (.zz|length)] = 1",
                "{\"a\":1,\"zz\":[null,1]}\n",
            ),
            (
                ".zz[(.zz|length), (.zz|length)] |= 1",
                "{\"a\":1,\"zz\":[1]}\n",
            ),
            ("(.b, .c) = 1", "{\"a\":1,\"b\":1,\"c\":1}\n"),
            (
                "(.zz[(.zz|length)]?, .zz[(.zz|length)]) = 1",
                "{\"a\":1,\"zz\":[null,null,1,1]}\n",
            ),
        ],
    )?;

    // LHS errors still run before RHS, and postfix `?` on an indexed comma never swallows
    // explicit `error(...)` in the key or out-of-range negative indices.
    for (filter, want_err) in [
        (
            "(.zz[(.zz|length)], .zz[error(\"lhs2\")]) = error(\"rhs\")",
            "Error: lhs2\n",
        ),
        (
            "(.zz[(.zz|length)], .zz[(.zz|length)])[error(\"e\")]? = 1",
            "Error: e\n",
        ),
        (
            "(.zz[(.zz|length)], .zz[(.zz|length)])[error(\"e\")]? |= 1",
            "Error: e\n",
        ),
        (
            "(.zz[(.zz|length)], .zz[(.zz|length)])[-5]? = 1",
            "Error: index [-5] out of range, array size is 0\n",
        ),
        (
            "(.zz[(.zz|length)], .zz[(.zz|length)])[-5]? |= 1",
            "Error: index [-5] out of range, array size is 0\n",
        ),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, "a: 1\n", &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", want_err, 1),
            "{filter}"
        );
    }

    // Existing sequences, empty sequences, root sequences, and `null` root.
    check(
        "zz: [10]\n",
        &[
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) = 9",
                "{\"zz\":[10,null,null,9,9]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) |= 9",
                "{\"zz\":[10,9,9]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) = (8, 9)",
                "{\"zz\":[10,null,null,9,9]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) = (.zz | length)",
                "{\"zz\":[10,null,null,5,5]}\n",
            ),
            (
                "(.zz[(.zz|length) + 1], .zz[(.zz|length)]) = 9",
                "{\"zz\":[10,null,null,null,null,9,9]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length) + 1]) = 9",
                "{\"zz\":[10,null,null,null,9,null,9]}\n",
            ),
            (
                "(.zz[(.zz|length) + 1], .zz[(.zz|length)]) |= 9",
                "{\"zz\":[10,null,9,9]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length) + 1]) |= 9",
                "{\"zz\":[10,9,null,9]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length) - 1]) = 9",
                "{\"zz\":[10,null,9]}\n",
            ),
            (
                "(.zz[(.zz|length) - 1], .zz[(.zz|length)]) = 9",
                "{\"zz\":[10,9,9]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length) - 1]) |= 9",
                "{\"zz\":[10,9]}\n",
            ),
        ],
    )?;
    check(
        "zz: [1, 2]\n",
        &[
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) = 9",
                "{\"zz\":[1,2,null,null,9,9]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) |= 9",
                "{\"zz\":[1,2,9,9]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) += 9",
                "{\"zz\":[1,2,9,9]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) -= 9",
                "{\"zz\":[1,2,9,9]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) |= key",
                "{\"zz\":[1,2,2,3]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)]) |= (parent | length)",
                "{\"zz\":[1,2,4,4]}\n",
            ),
        ],
    )?;
    check(
        "[10]\n",
        &[
            ("(.[length], .[length]) = 9", "[10,null,null,9,9]\n"),
            ("(.[length], .[length]) |= 9", "[10,9,9]\n"),
        ],
    )?;
    check(
        "[]\n",
        &[
            ("(.[length], .[length]) = 9", "[null,null,9,9]\n"),
            ("(.[length], .[length]) |= 9", "[9,9]\n"),
        ],
    )?;
    check(
        "null\n",
        &[
            ("(.[length], .[length]) = 9", "[null,null,9,9]\n"),
            ("(.[length], .[length]) |= 9", "[9,9]\n"),
        ],
    )
}

/// Cross-field branch dependencies, pipes containing or following commas, `select`, `//`, and `as`.
#[test]
fn comma_cross_field_pipe_select_alt_and_as_8973() -> Result<()> {
    // Second branch reads a field created by the first branch (and vice versa on Pass 2).
    check(
        "x: 1\n",
        &[
            (
                "(.a[(.a|length)], .b[(.a|length)]) = 1",
                "{\"x\":1,\"a\":[null,1],\"b\":[null,null,1]}\n",
            ),
            (
                "(.a[(.a|length)], .b[(.a|length)]) |= 1",
                "{\"x\":1,\"a\":[1],\"b\":[null,1]}\n",
            ),
            (
                "(.a[(.a|length)], .b[(.a|length)]) = (.a | length)",
                "{\"x\":1,\"a\":[null,2],\"b\":[null,null,2]}\n",
            ),
            ("(.a, .b[(.a|length)]) = 1", "{\"x\":1,\"a\":1,\"b\":[1]}\n"),
            (
                "(.a, .b[(.a|tag)]) = 1",
                "{\"x\":1,\"a\":1,\"b\":{\"!!null\":1}}\n",
            ),
            (
                "(.a, .b[(.a|length)]) |= 1",
                "{\"x\":1,\"a\":1,\"b\":[1]}\n",
            ),
            (
                "(.a.zz[(.a.zz|length)], .a.zz[(.a.zz|length)]) = 1",
                "{\"x\":1,\"a\":{\"zz\":[]}}\n",
            ),
            (
                "(.a.b[(.b|length)], .a.b[(.b|length)]) = 1",
                "{\"x\":1,\"a\":{\"b\":[null,null,1,1]}}\n",
            ),
            (
                "(.a.b[(.b|length)], .a.b[(.b|length)]) |= 1",
                "{\"x\":1,\"a\":{\"b\":[1,1]}}\n",
            ),
        ],
    )?;
    check(
        "a: 1\n",
        &[
            (
                "(.a[(.a|length)], .b[(.a|length)]) = 1",
                "{\"a\":1,\"b\":[null,1]}\n",
            ),
            (
                "(.x[0], .y[(.x|length)]) = 1",
                "{\"a\":1,\"x\":[1],\"y\":[null,1]}\n",
            ),
            (
                "(.x[0], .y[(.x|length)]) |= 1",
                "{\"a\":1,\"x\":[1],\"y\":[null,1]}\n",
            ),
            (
                "(.x[0], .y[(.x|length)]) = (.y | length)",
                "{\"a\":1,\"x\":[2],\"y\":[null,2]}\n",
            ),
            (
                "(.x[(.x|length)], .y[(.x|length)]) = 1",
                "{\"a\":1,\"x\":[null,1],\"y\":[null,null,1]}\n",
            ),
            (
                "(.x[(.x|length)], .y[(.x|length)]) |= 1",
                "{\"a\":1,\"x\":[1],\"y\":[null,1]}\n",
            ),
            (
                "(.x[(.y|length)], .y[(.x|length)]) = 1",
                "{\"a\":1,\"x\":[null,1],\"y\":[null,null,1]}\n",
            ),
            (
                "(.x[(.y|length)], .y[(.x|length)]) |= 1",
                "{\"a\":1,\"x\":[],\"y\":[1]}\n",
            ),
            (
                "(.x[(.y|length)], .y[0]) = 1",
                "{\"a\":1,\"x\":[null,1],\"y\":[1]}\n",
            ),
            (
                "(.x[(.y|length)], .y[0]) |= 1",
                "{\"a\":1,\"x\":[],\"y\":[1]}\n",
            ),
            // Comma inside a pipe, and pipe / dynamic index after a comma.
            (
                "(.p | (.zz[(.p.zz|length)], .zz[(.p.zz|length)])) = 1",
                "{\"a\":1,\"p\":{\"zz\":[]}}\n",
            ),
            (
                "(.p | (.zz[(.zz|length)], .zz[(.zz|length)])) = 1",
                "{\"a\":1,\"p\":{\"zz\":[null,null,1,1]}}\n",
            ),
            (
                "(.p | (.zz[(.zz|length)], .zz[(.zz|length)])) |= 1",
                "{\"a\":1,\"p\":{\"zz\":[1,1]}}\n",
            ),
            (
                "(.p | .q | (.zz[(.zz|length)], .zz[(.zz|length)])) = 1",
                "{\"a\":1,\"p\":{\"q\":{\"zz\":[null,null,1,1]}}}\n",
            ),
            (
                "(.p | .q | (.zz[(.zz|length)], .zz[(.zz|length)])) |= 1",
                "{\"a\":1,\"p\":{\"q\":{\"zz\":[1,1]}}}\n",
            ),
            (
                "(.p.zz[(.zz|length)], .p.zz[(.zz|length)]) = 1",
                "{\"a\":1,\"p\":{\"zz\":[null,null,1,1]}}\n",
            ),
            (
                "(.p.zz[(.zz|length)], .p.zz[(.zz|length)]) |= 1",
                "{\"a\":1,\"p\":{\"zz\":[1,1]}}\n",
            ),
            (
                "((.p, .p) | (.zz[(.zz|length)], .zz[(.zz|length)])) = 1",
                "{\"a\":1,\"p\":{\"zz\":[null,null,1,1]}}\n",
            ),
            (
                "((.p, .q) | (.zz[(.zz|length)], .zz[(.zz|length)])) = 1",
                "{\"a\":1,\"p\":{\"zz\":[null,null,1,1]},\"q\":{\"zz\":[null,null,1,1]}}\n",
            ),
            (
                "((.zz[(.zz|length)], .zz[(.zz|length)]) | .[0]) = 1",
                "{\"a\":1,\"zz\":[[null],[null],[1],[1]]}\n",
            ),
            (
                "((.zz[(.zz|length)], .zz[(.zz|length)]) | .[0]) |= 1",
                "{\"a\":1,\"zz\":[[1],[1]]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)])[(.zz|length)] = 1",
                "{\"a\":1,\"zz\":[[null,null,null],[null,null,null],[null,null,null,null,1],[null,null,null,null,1]]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length)])[(.zz|length)] |= 1",
                "{\"a\":1,\"zz\":[[null,null,1],[null,null,1]]}\n",
            ),
            // Comma + select(...).
            (
                "(.zz[(.zz|length)], (.zz[(.zz|length)] | select(false))) = 1",
                "{\"a\":1,\"zz\":[null,null,1,null]}\n",
            ),
            (
                "((.zz[(.zz|length)] | select(false)), .zz[(.zz|length)]) = 1",
                "{\"a\":1,\"zz\":[null,null,null,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], (.zz[(.zz|length)] | select(false))) |= 1",
                "{\"a\":1,\"zz\":[1,null]}\n",
            ),
            (
                "((.zz[(.zz|length)] | select(false)), .zz[(.zz|length)]) |= 1",
                "{\"a\":1,\"zz\":[null,1]}\n",
            ),
            (
                "((.zz[(.zz|length)], .zz[(.zz|length)]) | select(false)) = 1",
                "{\"a\":1,\"zz\":[null,null,null,null]}\n",
            ),
            (
                "((.zz[(.zz|length)], .zz[(.zz|length)]) | select(false)) = error(\"rhs\")",
                "{\"a\":1,\"zz\":[null,null,null,null]}\n",
            ),
            (
                "((.zz[(.zz|length)], .zz[(.zz|length)]) | select(false)) |= 1",
                "{\"a\":1,\"zz\":[null,null]}\n",
            ),
            (
                "((.zz[(.zz|length)], .zz[(.zz|length)]) | select(false)) |= error(\"rhs\")",
                "{\"a\":1,\"zz\":[null,null]}\n",
            ),
            (
                "(.zz[(.zz|length)], (.zz[0] | select(. == null))) = 1",
                "{\"a\":1,\"zz\":[1,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], (.zz[(.zz|length)] | select(. == null))) = 1",
                "{\"a\":1,\"zz\":[null,null,1,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], .zz[(.zz|length) | select(. == 1)]) = 1",
                "{\"a\":1,\"zz\":[1,1,1]}\n",
            ),
            (
                "(.zz[(.zz|length) | select(. == 0)], .zz[(.zz|length)]) = 1",
                "{\"a\":1,\"zz\":[1,1,1]}\n",
            ),
            // Alternative `//` carrying left-side padding into right-side dynamic keys.
            (
                "(.zz[(.zz|length)] // .zz[(.zz|length)]) = 1",
                "{\"a\":1,\"zz\":[null,null,null,1]}\n",
            ),
            (
                "(.zz[(.zz|length)] // .zz[(.zz|length)]) |= 1",
                "{\"a\":1,\"zz\":[null,1]}\n",
            ),
            (
                "(.zz[(.zz|length)] // .zz[(.zz|length)]) = (.zz | length)",
                "{\"a\":1,\"zz\":[null,null,null,4]}\n",
            ),
            (
                "(.zz[(.zz|length)] // .other[(.zz|length)]) = 1",
                "{\"a\":1,\"zz\":[null,null],\"other\":[null,null,1]}\n",
            ),
            (
                "(.zz[(.zz|length)] // .other[(.zz|length)]) |= 1",
                "{\"a\":1,\"zz\":[null],\"other\":[null,1]}\n",
            ),
            (
                "((.zz[(.zz|length)] // .zz[(.zz|length)]), .zz[(.zz|length)]) = 1",
                "{\"a\":1,\"zz\":[null,null,null,null,1,1]}\n",
            ),
            (
                "((.zz[(.zz|length)] // .zz[(.zz|length)]), .zz[(.zz|length)]) |= 1",
                "{\"a\":1,\"zz\":[null,1,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], (.zz[(.zz|length)] // .other)) = 1",
                "{\"a\":1,\"zz\":[null,null,1,null],\"other\":1}\n",
            ),
            (
                "(.zz[(.zz|length)], (.zz[(.zz|length)] // .other)) |= 1",
                "{\"a\":1,\"zz\":[1,null],\"other\":1}\n",
            ),
            (
                "(.zz[(.zz|length)], (.zz[(.zz|length)] // .other)) = (.zz | length)",
                "{\"a\":1,\"zz\":[null,null,4,null],\"other\":4}\n",
            ),
            (
                "((.a, .b) // .zz[(.zz|length)]) = 1",
                "{\"a\":1,\"b\":null,\"zz\":[null,1]}\n",
            ),
            // Non-path / literal `//` right-hand sides and `parent` across pipe-comma boundaries.
            ("(.m1 // 1) = 5", "{\"a\":1,\"m1\":null}\n"),
            ("(.m1 // \"x\") |= 5", "{\"a\":1,\"m1\":null}\n"),
            (
                "(.zz[(.zz|length)] // 1) = 5",
                "{\"a\":1,\"zz\":[null,null]}\n",
            ),
            (
                "(.zz[(.zz|length)] // 1) |= 5",
                "{\"a\":1,\"zz\":[null]}\n",
            ),
            (
                "(.zz[(.zz|tag)] // 1) = 5",
                "{\"a\":1,\"zz\":{\"!!null\":null}}\n",
            ),
            (
                "(.zz[(.zz|length)] // .b) = 5",
                "{\"a\":1,\"zz\":[null,null],\"b\":5}\n",
            ),
            (
                "(.zz[(.zz|length)] // .b) = (.zz | length)",
                "{\"a\":1,\"zz\":[null,null],\"b\":2}\n",
            ),
            (
                "(.zz[(.zz|tag)] // .b) = 5",
                "{\"a\":1,\"zz\":{\"!!null\":null},\"b\":5}\n",
            ),
            (
                "(.zz[(.zz|length)] // select(false)) = 5",
                "{\"a\":1,\"zz\":[null,5]}\n",
            ),
            (
                "(.zz[(.zz|length)] // select(false)) |= 5",
                "{\"a\":1,\"zz\":[5]}\n",
            ),
            (
                "((.zz[(.zz|length)], .zz[(.zz|length)]) | parent) = 9",
                "{\"a\":1,\"zz\":9}\n",
            ),
            (
                "((.zz[(.zz|length)], .zz[(.zz|length)]) | parent) |= 9",
                "{\"a\":1,\"zz\":9}\n",
            ),
            ("(.c | (.b, parent)) = 5", "5\n"),
            ("(.c | (.zz[(.zz|length)], parent)) = 9", "9\n"),
            (
                "(.p[] | (.zz[(.zz|length)], .zz[(.zz|length)])) = 9",
                "{\"a\":1,\"p\":[]}\n",
            ),
            // Variable binding inside comma branches.
            (
                "(((.zz|length) as $n | .zz[$n]), ((.zz|length) as $m | .zz[$m])) = 1",
                "{\"a\":1,\"zz\":[null,1,1]}\n",
            ),
            (
                "(((.zz|length) as $n | .zz[$n]), ((.zz|length) as $m | .zz[$m])) |= 1",
                "{\"a\":1,\"zz\":[1]}\n",
            ),
            (
                "(.zz[(.zz|length)], ((.zz|length) as $m | .zz[$m])) = 1",
                "{\"a\":1,\"zz\":[null,null,1,1]}\n",
            ),
            (
                "(.zz[(.zz|length)], ((.zz|length) as $m | .zz[$m])) |= 1",
                "{\"a\":1,\"zz\":[1,1]}\n",
            ),
        ],
    )?;
    check(
        "a: false\nb: null\n",
        &[
            (
                "((.a, .b) // .zz[(.zz|length)]) = 1",
                "{\"a\":false,\"b\":null,\"zz\":[null,null,1,1]}\n",
            ),
            (
                "((.a, .b) // .zz[(.zz|length)]) |= 1",
                "{\"a\":false,\"b\":null,\"zz\":[1,1]}\n",
            ),
        ],
    )?;
    check(
        "p: {zz: [10]}\n",
        &[
            (
                "(.p | (.zz[(.zz|length)], .zz[(.zz|length)])) = 9",
                "{\"p\":{\"zz\":[10,null,null,9,9]}}\n",
            ),
            (
                "(.p | (.zz[(.zz|length)], .zz[(.zz|length)])) |= 9",
                "{\"p\":{\"zz\":[10,9,9]}}\n",
            ),
            (
                "((.p, .p) | (.zz[(.zz|length)], .zz[(.zz|length)])) = 9",
                "{\"p\":{\"zz\":[10,null,null,9,9]}}\n",
            ),
            (
                "((.p, .p) | (.zz[(.zz|length)], .zz[(.zz|length)])) |= 9",
                "{\"p\":{\"zz\":[10,9,9]}}\n",
            ),
        ],
    )?;
    check(
        "a: {x: 1}\n",
        &[
            (
                ".a as $y | ($y.x // .zz[(.zz|length)]) = 9",
                "{\"a\":{\"x\":1}}\n",
            ),
            (
                ".a as $y | ($y.x // .zz[(.zz|length)]) |= 9",
                "{\"a\":{\"x\":1}}\n",
            ),
            (
                ".a as $y | ($y.missing // .zz[(.zz|length)]) = 9",
                "{\"a\":{\"x\":1},\"zz\":[null,9]}\n",
            ),
            (
                ".a as $y | ($y.missing // .zz[(.zz|length)]) |= 9",
                "{\"a\":{\"x\":1},\"zz\":[9]}\n",
            ),
            ("(1 // .zz[(.zz|length)]) = 9", "{\"a\":{\"x\":1}}\n"),
            ("(1 // .zz[(.zz|length)]) |= 9", "{\"a\":{\"x\":1}}\n"),
            (
                "(false // .zz[(.zz|length)]) = 9",
                "{\"a\":{\"x\":1},\"zz\":[null,9]}\n",
            ),
            (
                "(null // .zz[(.zz|length)]) = 9",
                "{\"a\":{\"x\":1},\"zz\":[null,9]}\n",
            ),
            (
                ".a as $y | ((.missing // $y.b) = 5)",
                "{\"a\":{\"x\":1},\"missing\":null}\n",
            ),
        ],
    )?;
    check(
        "p: [{zz: [1]}, {zz: [1, 2]}]\n",
        &[
            (
                "(.p[] | (.zz[(.zz|length)], .zz[(.zz|length)])) = 9",
                "{\"p\":[{\"zz\":[1,null,null,9,9]},{\"zz\":[1,2,null,9,9]}]}\n",
            ),
            (
                "(.p[] | (.zz[(.zz|length)], .zz[(.zz|length)])) |= 9",
                "{\"p\":[{\"zz\":[1,9,9]},{\"zz\":[1,9,9]}]}\n",
            ),
        ],
    )?;
    check(
        "p: {a: {zz: [1]}, b: {zz: [1, 2]}}\n",
        &[
            (
                "(.p[] | (.zz[(.zz|length)], .zz[(.zz|length)])) = 9",
                "{\"p\":{\"a\":{\"zz\":[1,null,null,9,9]},\"b\":{\"zz\":[1,2,null,9,9]}}}\n",
            ),
            (
                "(.p[] | (.zz[(.zz|length)], .zz[(.zz|length)])) |= 9",
                "{\"p\":{\"a\":{\"zz\":[1,9,9]},\"b\":{\"zz\":[1,9,9]}}}\n",
            ),
        ],
    )?;
    check(
        "p: {zz: [1]}\nq: {zz: [1, 2]}\n",
        &[
            (
                "((.p, .q) | (.zz[(.zz|length)], .zz[(.zz|length)])) = 9",
                "{\"p\":{\"zz\":[1,null,null,9,9]},\"q\":{\"zz\":[1,2,null,9,9]}}\n",
            ),
            (
                "((.p, .q) | (.zz[(.zz|length)], .zz[(.zz|length)])) |= 9",
                "{\"p\":{\"zz\":[1,9,9]},\"q\":{\"zz\":[1,9,9]}}\n",
            ),
        ],
    )
}

/// Mappings with existing keys match yq v4.53.3; branches where yq's Pass 2 would miss a mapping
/// key and discard the write keep Pass 1 per ADR-0018 rule 4(b).
#[test]
fn comma_mapping_and_adr0018_non_discard_8973() -> Result<()> {
    check(
        "zz: {\"2\": 10}\n",
        &[(
            "(.zz[(.zz|length|tostring)], .zz[(.zz|length|tostring)]) = 99",
            "{\"zz\":{\"2\":99,\"1\":null}}\n",
        )],
    )?;
    check(
        "zz: {\"1\": 10, \"3\": 30}\n",
        &[
            (
                "(.zz[(.zz|length|tostring)], .zz[(.zz|length|tostring)]) = 99",
                "{\"zz\":{\"1\":10,\"3\":99,\"2\":null}}\n",
            ),
            (
                "(.zz[(.zz|length|tostring)], .zz[(.zz|length|tostring)]) |= 99",
                "{\"zz\":{\"1\":10,\"3\":99,\"2\":99}}\n",
            ),
        ],
    )?;
    // ADR-0018 rule 4(b): yq's Pass 2 misses `.b["!!map"]` and discards the `.b` write;
    // keep Pass 1's targets instead of dropping `.b`.
    check(
        "a: 1\n",
        &[
            (
                "(.zz[(.zz|length)], .b[(.b|tag)]) = 1",
                "{\"a\":1,\"zz\":[1],\"b\":{\"!!null\":1}}\n",
            ),
            (
                "(.b[(.b|tag)], .zz[(.zz|length)]) = 1",
                "{\"a\":1,\"b\":{\"!!null\":1},\"zz\":[1]}\n",
            ),
            (
                "(.zz[(.zz|length)], .b[(.b|tag)]) |= 1",
                "{\"a\":1,\"zz\":[1],\"b\":{\"!!null\":1}}\n",
            ),
        ],
    )
}

/// Anchors and aliases stay linked across sequential comma branches in YAML output.
#[test]
fn comma_assign_preserves_aliases_8973() -> Result<()> {
    let aliased = "b: &b [1]\nc: *b\n";
    for (filter, want) in [
        (
            "(.b[(.b|length)], .b[(.b|length)]) = 9",
            "b: &b [1, null, null, 9, 9]\nc: *b\n",
        ),
        (
            "(.b[(.b|length)], .b[(.b|length)]) |= 9",
            "b: &b [1, 9, 9]\nc: *b\n",
        ),
        (
            "(.c[(.b|length)], .b[(.b|length)]) = 9",
            "b: &b [1, null, null, 9, 9]\nc: *b\n",
        ),
        (
            "(.c[(.b|length)], .b[(.b|length)]) |= 9",
            "b: &b [1, 9, 9]\nc: *b\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, aliased, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// `--eval-all` (`ea`) carries each comma branch's creations across all documents on Pass 1 and 2.
#[test]
fn comma_assign_eval_all_8973() -> Result<()> {
    let ea = ["--eval-all", "-o=json", "-I=0"];
    for (doc, filter, want) in [
        (
            "a: 1\n",
            "(.zz[(.zz|length)], .zz[(.zz|length)]) = 1",
            "{\"a\":1,\"zz\":[null,null,1,1]}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            "(.zz[(.zz|length)], .zz[(.zz|length)]) = 1",
            "{\"a\":1,\"zz\":[null,null,1,1]}\n{\"a\":2,\"zz\":[null,null,1,1]}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            "(.zz[(.zz|length)], .zz[(.zz|length)]) |= 1",
            "{\"a\":1,\"zz\":[1,1]}\n{\"a\":2,\"zz\":[1,1]}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            "((.zz[(.zz|length)], .zz[(.zz|length)]), .zz[(.zz|length)]) = 1",
            "{\"a\":1,\"zz\":[null,null,null,1,1,1]}\n{\"a\":2,\"zz\":[null,null,null,1,1,1]}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            "(.zz[(.zz|length)], .zz[(.zz|length)]) = (.zz | length)",
            "{\"a\":1,\"zz\":[null,null,4,4]}\n{\"a\":2,\"zz\":[null,null,4,4]}\n",
        ),
        (
            "zz: [1]\n---\nzz: [1, 2]\n",
            "(.zz[(.zz|length)], .zz[(.zz|length)]) = 99",
            "{\"zz\":[1,null,null,null,99,99]}\n{\"zz\":[1,2,null,null,99,99]}\n",
        ),
        (
            "zz: [1]\n---\nzz: [1, 2]\n",
            "(.zz[(.zz|length)], .zz[(.zz|length)]) |= 99",
            "{\"zz\":[1,99,99,99]}\n{\"zz\":[1,99,99,99]}\n",
        ),
        (
            "zz: [1]\n---\nzz: [1, 2]\n",
            "(.zz[(.zz|length)], .zz[(.zz|length)]) = (.zz | length)",
            "{\"zz\":[1,null,null,null,6,6]}\n{\"zz\":[1,2,null,null,6,6]}\n",
        ),
        (
            "zz: [1]\n---\nzz: [1, 2]\n",
            "(.zz[(.zz|length)], .zz[(.zz|length) + 1]) = 99",
            "{\"zz\":[1,null,null,null,null,99,null,99]}\n{\"zz\":[1,2,null,null,null,99,null,99]}\n",
        ),
        (
            "zz: [1]\n---\nzz: [1, 2]\n",
            "(.zz[(.zz|length)], .zz[(.zz|length) + 1]) |= 99",
            "{\"zz\":[1,99,99,null,99]}\n{\"zz\":[1,99,99,null,99]}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            "(.x[(.x|length)], .y[(.x|length)]) = 1",
            "{\"a\":1,\"x\":[null,1],\"y\":[null,null,1]}\n{\"a\":2,\"x\":[null,1],\"y\":[null,null,1]}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            "(.x[(.y|length)], .y[0]) = 1",
            "{\"a\":1,\"x\":[null,1],\"y\":[1]}\n{\"a\":2,\"x\":[null,1],\"y\":[1]}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            "(.zz[(.zz|length)], (.zz[(.zz|length)] // .other)) = 1",
            "{\"a\":1,\"zz\":[null,null,1,null],\"other\":1}\n{\"a\":2,\"zz\":[null,null,1,null],\"other\":1}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            "(.zz[(.zz|length)], (.zz[(.zz|length)] // .other)) |= 1",
            "{\"a\":1,\"zz\":[1,null],\"other\":1}\n{\"a\":2,\"zz\":[1,null],\"other\":1}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            "(.zz[(.zz|length)]?, .zz[(.zz|length)]) = 1",
            "{\"a\":1,\"zz\":[null,null,1,1]}\n{\"a\":2,\"zz\":[null,null,1,1]}\n",
        ),
        (
            "a: 1\n---\na: 2\n",
            "((.zz[(.zz|length)]?, .zz[(.zz|length)]), .zz[(.zz|length)]) = 1",
            "{\"a\":1,\"zz\":[null,null,null,1,1,1]}\n{\"a\":2,\"zz\":[null,null,null,1,1,1]}\n",
        ),
    ] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{doc}")?;
        let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &ea)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "ea {filter} on {doc:?}"
        );
    }
    Ok(())
}

/// jq mode keeps single-pass non-mutating comma path resolution untouched (`/usr/bin/jq` 1.7.1).
#[test]
fn jq_mode_keeps_single_pass_comma_assign_8973() -> Result<()> {
    for (json, filter, want) in [
        (
            "{\"a\":1}",
            "(.zz[(.zz|length)], .zz[(.zz|length)]) = 1",
            "{\"a\":1,\"zz\":[1]}\n",
        ),
        (
            "{\"zz\":[10]}",
            "(.zz[(.zz|length)], .zz[(.zz|length)]) = 9",
            "{\"zz\":[10,9]}\n",
        ),
        (
            "{\"a\":1}",
            "(.zz[(.zz|length)], .zz[(.zz|length)]) |= 1",
            "{\"a\":1,\"zz\":[1]}\n",
        ),
        (
            "{\"a\":1}",
            "(.x[(.x|length)], .y[(.x|length)]) = 1",
            "{\"a\":1,\"x\":[1],\"y\":[1]}\n",
        ),
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, json, &["-c"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "jq {filter} on {json}"
        );
    }
    Ok(())
}
