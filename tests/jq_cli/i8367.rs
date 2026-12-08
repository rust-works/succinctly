//! #8367: `break` inside `map(f)` did not reach an enclosing `label` on the shipped route.
//!
//! `eval_generic`'s native `Builtin::Map` arm returns a `GenericResult::LazySeq` whose `map(f)`
//! stage runs only when drained. `each_label_generic` forwarded its `sink` straight to
//! `eval_each_generic` without forcing staged `LazySeq` items before the `label` boundary closed,
//! so the sequence escaped `label $f` unexecuted. When `stream_json`, `stream_yaml`, or an outer
//! `try` later drained it, the deferred `break $f` surfaced outside the label — raising
//! `break $f not in label` (exit 5) or letting an outer `try` catch a break meant for an inner
//! `label`.
//!
//! `each_label_generic` now drains any staged `GenericItem::LazySeq` via `LazySeq::drain_atomic`
//! before the `label` exits, keeping live document cursors in `LazySeq::from_mixed` on success
//! and routing any `Control` escape through `StashedEscape` so matching breaks are swallowed and
//! non-matching breaks, errors, and halts propagate cleanly.
//!
//! Every jq row below was captured from `/usr/bin/jq` (1.7.1, macOS arm64) and runs on the
//! shipped route, the call machine, the call machine with document nodes forced, and the shipped
//! evaluators via `i8310::check`.

use std::process::Command;

use anyhow::Result;

use crate::{spawn_with_signal_retry, succinctly_bin};

use super::i8310::check;

/// Repros from #8367, nested labels and `try`, owned inputs, and sibling closure-taking builtins.
#[test]
fn break_inside_map_reaches_enclosing_label_8367() -> Result<()> {
    check(&[
        // The issue's two repros (JSON document input).
        (
            "label $f | map(if .==2 then break $f else . end)",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        ("label $out | map(., break $out)", "[0]", "", "", 0),
        // Owned / built input (-n).
        (
            "[1,2,3] | label $f | map(if .==2 then break $f else . end)",
            "",
            "",
            "",
            0,
        ),
        ("[0] | label $out | map(., break $out)", "", "", "", 0),
        // Object input, keys_unsorted, keys (LazyIndexRange), and chained map.
        (
            "label $f | map(if .==2 then break $f else . end)",
            r#"{"a":1,"b":2,"c":3}"#,
            "",
            "",
            0,
        ),
        (
            r#"label $f | keys_unsorted | map(if .=="b" then break $f else . end)"#,
            r#"{"a":1,"b":2}"#,
            "",
            "",
            0,
        ),
        (
            "label $f | keys | map(if .==1 then break $f else . end)",
            "[10,20,30]",
            "",
            "",
            0,
        ),
        (
            "label $f | map(. + 1) | map(if .==3 then break $f else . end)",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        // Comma streams, conditionals, and consumers outside the label.
        (
            "label $f | (1, map(if .==2 then break $f else . end), 3)",
            "[1,2,3]",
            "1\n",
            "",
            0,
        ),
        (
            "(label $f | map(if .==2 then break $f else . end)), 42",
            "[1,2,3]",
            "42\n",
            "",
            0,
        ),
        (
            "(label $f | map(if .==2 then break $f else . end)) | length",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        (
            "label $f | if true then map(if .==2 then break $f else . end) else [] end",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        // Outer label past inner label or try, and outer try around inner label.
        (
            "label $outer | ((label $inner | map(if .==2 then break $outer else . end)), 99)",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        (
            "label $f | ((label $f | map(if .==2 then break $f else . end)), 99)",
            "[1,2,3]",
            "99\n",
            "",
            0,
        ),
        (
            r#"label $f | try map(if .==2 then break $f else . end) catch "caught""#,
            "[1,2,3]",
            "\"caught\"\n",
            "",
            0,
        ),
        (
            r#"try (label $f | map(if .==2 then break $f else . end)) catch "caught""#,
            "[1,2,3]",
            "",
            "",
            0,
        ),
        (
            r#"label $outer | try (label $inner | map(if .==2 then break $outer else . end)) catch "caught""#,
            "[1,2,3]",
            "\"caught\"\n",
            "",
            0,
        ),
        // Local def, `?//` pattern retry, error/halt propagation, and non-breaking cursor map.
        (
            "label $f | def g: if .==2 then break $f else . end; map(g)",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        (
            r#"label $f | (. as [$a] ?// $b | if $a then map(if .==2 then break $f else . end) else "fallback" end)"#,
            "[1,2,3]",
            "\"fallback\"\n",
            "",
            0,
        ),
        (
            r#"label $f | map(if .==2 then error("boom") else . end)"#,
            "[1,2,3]",
            "",
            "jq: error (at <stdin>:0): boom\n",
            5,
        ),
        (
            "label $f | map(if .==2 then halt_error(7) else . end)",
            "[1,2,3]",
            "",
            "2\n",
            7,
        ),
        (
            "label $f | map(.a)",
            r#"[{"a":1},{"a":2}]"#,
            "[1,2]\n",
            "",
            0,
        ),
        // Stage-free LazySeq passthrough (inner label drains into LazySeq::from_mixed; `reverse`
        // builds a stage-free cursor LazySeq).
        (
            "label $outer | label $inner | map(.a)",
            r#"[{"a":1},{"a":2}]"#,
            "[1,2]\n",
            "",
            0,
        ),
        ("label $f | reverse", "[1,2,3]", "[3,2,1]\n", "", 0),
        // Piped `?//` hitting `each_label_generic`'s own `StashedEscape`: retries on `break` and
        // `error`, does not retry on `halt_error(7)`.
        (
            "label $f | ((. as [$a] ?// $b | if $a then . else [9] end) | map(if .==2 then break $f else . end))",
            "[1,2,3]",
            "[9]\n",
            "",
            0,
        ),
        (
            r#"label $f | ((. as [$a] ?// $b | if $a then . else [9] end) | map(if .==2 then error("e") else . end))"#,
            "[1,2,3]",
            "[9]\n",
            "",
            0,
        ),
        (
            "label $f | ((. as [$a] ?// $b | if $a then . else [9] end) | map(if .==2 then halt_error(7) else . end))",
            "[1,2,3]",
            "",
            "2\n",
            7,
        ),
        // Prior output before a failing `map` stays emitted and stops before trailing branches;
        // bounded consumer (`first(...)`) around `label` + `map | .[]` stays atomic.
        (
            r#"label $f | (1, map(if .==2 then error("boom") else . end), 3)"#,
            "[1,2,3]",
            "1\n",
            "jq: error (at <stdin>:0): boom\n",
            5,
        ),
        (
            "first(label $f | (map(if .==2 then break $f else . end) | .[]))",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        // Sibling closure-taking builtins audited against jq 1.7.1.
        (
            "label $f | map_values(if .==2 then break $f else . end)",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        (
            "label $f | map_values(if .==2 then break $f else . end)",
            r#"{"a":1,"b":2,"c":3}"#,
            "",
            "",
            0,
        ),
        (
            "label $f | with_entries(if .value==2 then break $f else . end)",
            r#"{"a":1,"b":2,"c":3}"#,
            "",
            "",
            0,
        ),
        (
            "label $f | sort_by(if .==2 then break $f else . end)",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        (
            "label $f | group_by(if .==2 then break $f else . end)",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        (
            "label $f | min_by(if .==2 then break $f else . end)",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        (
            "label $f | max_by(if .==2 then break $f else . end)",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        (
            "label $f | unique_by(if .==2 then break $f else . end)",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        (
            "label $f | walk(if .==2 then break $f else . end)",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        (
            "label $f | paths(if .==2 then break $f else true end)",
            "[1,2,3]",
            "[0]\n",
            "",
            0,
        ),
        (
            "label $f | any(if .==2 then break $f else false end)",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        (
            "label $f | all(if .==2 then break $f else true end)",
            "[1,2,3]",
            "",
            "",
            0,
        ),
        (
            "label $f | .[] | select(if .==2 then break $f else true end)",
            "[1,2,3]",
            "1\n",
            "",
            0,
        ),
        (
            "label $f | recurse(if .==2 then break $f else . + 1 end)",
            "1",
            "1\n2\n",
            "",
            0,
        ),
    ])
}

/// `yq` mode keeps regular `map`/`map_values` intact and also catches `break` inside `map(f)`
/// under `--jq-extensions`.
#[test]
fn yq_mode_map_and_label_break_8367() -> Result<()> {
    for (args, input, want_out) in [
        (
            &[
                "yq",
                "--jq-extensions",
                "label $f | map(if .==2 then break $f else . end)",
            ][..],
            "[1, 2, 3]\n",
            "",
        ),
        (
            &["yq", "--jq-extensions", "label $f | map(. + 1)"][..],
            "[1, 2, 3]\n",
            "- 2\n- 3\n- 4\n",
        ),
        (&["yq", "map(. + 1)"][..], "[1, 2, 3]\n", "[2, 3, 4]\n"),
        (
            &["yq", "map_values(. + 1)"][..],
            "a: 1\nb: 2\n",
            "a: 2\nb: 3\n",
        ),
    ] {
        let (output, code) = spawn_with_signal_retry(
            || {
                let mut cmd = Command::new(succinctly_bin());
                cmd.args(args);
                cmd
            },
            Some(input.as_bytes()),
        )?;
        assert_eq!(
            (
                String::from_utf8(output.stdout)?.as_str(),
                String::from_utf8(output.stderr)?.as_str(),
                code,
            ),
            (want_out, "", 0),
            "yq {args:?}"
        );
    }
    Ok(())
}
