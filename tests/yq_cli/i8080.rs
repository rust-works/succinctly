//! #8080: `error(msg)` evaluates its message at the input's position, so a `key`, `path`,
//! `parent` or `line` inside it reads the node the call stands at. It used to be evaluated over a
//! copy with no position: `.b | error(key)` raised `aborted` (the message produced nothing) and
//! `.b | error(path | join("."))` raised an empty message. Every row is captured from yq v4.53.3
//! on `a: 1` / `b: 5`, which writes `Error: <message>` to stderr and exits 1.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const INPUT: &str = "a: 1\nb: 5\n";

/// `(filter, message)`: yq v4.53.3 raises `Error: <message>`.
const ROWS: &[(&str, &str)] = &[
    // The issue's table.
    (".b | error(key)", "b"),
    (".b | error(key | tostring)", "b"),
    (".b | error(\"k=\" + key)", "k=b"),
    (".b | error(path | join(\".\"))", "b"),
    (".b |= error(key)", "b"),
    ("with(.b; . |= error(key))", "b"),
    // The controls, already right.
    (".b | (key as $k | error($k))", "b"),
    (".b | error(.)", "5"),
    // Beyond the table: an iteration, `select`, `map`, an `as` body, `parent`, `line`.
    (".[] | error(key)", "a"),
    (".[] | select(. == 5) | error(key)", "b"),
    (".b | select(error(key))", "b"),
    ("map(error(key))", "a"),
    (".b | . as $v | error(key)", "b"),
    (".b | error(parent | keys | join(\",\"))", "a,b"),
    (".b | error(line)", "2"),
    (".b | error(document_index)", "0"),
    // Interpolation, `//`, and a generator message, whose first output is raised.
    (".b | error(\"\\(key)\")", "b"),
    (".b | error(key // \"d\")", "b"),
    (".b | error(key, \"x\")", "b"),
    // An absent key still has a position.
    (".c | error(key)", "c"),
    (".c | error(path | join(\".\"))", "c"),
    // ... and so does one followed by stages that never run.
    (".c | error(key) | tostring", "c"),
    ("[.c | error(key) | 1]", "c"),
    (".c.d | error(path | join(\".\")) | 1", "c.d"),
    // The raise stops the pipe and the comma.
    (".b | error(key) | 1", "b"),
    (".b | (error(key), 1)", "b"),
    // A message that produces nothing raises `aborted`: `key` at the root has no output.
    (".b as $v | error(key)", "aborted"),
    (".b | error(null)", "null"),
];

#[test]
fn an_error_message_reads_the_inputs_position_8080() -> Result<()> {
    for (filter, message) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter}"
        );
    }
    Ok(())
}

/// The same rule under `--eval-all` and `-o json`, which take other routes to the message.
#[test]
fn an_error_message_reads_the_position_on_every_route_8080() -> Result<()> {
    for args in [&["--eval-all"][..], &["-o", "json"][..]] {
        for (filter, message) in [(".b | error(key)", "b"), (".b |= error(key)", "b")] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, args)?;
            assert_eq!(
                (stdout.as_str(), stderr.trim_end(), code),
                ("", format!("Error: {message}").as_str(), 1),
                "{filter} {args:?}"
            );
        }
    }
    Ok(())
}

/// The recorded divergences (`docs/compliance/yq/limitations.md`, "An `error` message that reads
/// its position"): a positioned message answers what `msg as $m | error($m)` answers, where the
/// construct around it differs from yq. yq v4.53.3's answer is in each row's comment.
#[test]
fn an_error_message_answers_as_its_binding_spelling_does_8080() -> Result<()> {
    let two_docs = "a: 1\n---\nb: 2\n";
    for (filter, input, args, message) in [
        // yq: `aborted`, raised for the first document, whose `.a.x` matched nothing.
        (".a.x | error(key)", two_docs, &[][..], "x"),
        (".a.x | (key as $k | error($k))", two_docs, &[][..], "x"),
        // yq: `aborted`.
        ("[.b | error(key)]", two_docs, &["--eval-all"][..], "b"),
        // yq: `aborted`, at the root, which has no key.
        ("with(..; error(key))", INPUT, &[][..], "a"),
        (
            "with(..; . |= (key as $k | error($k)))",
            INPUT,
            &[][..],
            "a",
        ),
        // yq: `b`, the last target.
        (".[] |= error(key)", INPUT, &[][..], "a"),
        (".[] |= (key as $k | error($k))", INPUT, &[][..], "a"),
        // yq: an empty message, as for any array or mapping.
        (".b | error(path)", INPUT, &[][..], "[\"b\"]"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter} {args:?}"
        );
    }
    Ok(())
}

/// jq mode keeps jq 1.7.1's answers (captured from `/usr/bin/jq`): its messages never read a
/// position, so none of them takes the new route.
#[test]
fn jq_error_messages_are_unchanged_8080() -> Result<()> {
    let input = "{\"a\":{\"x\":1},\"b\":\"hi\"}\n";
    for (filter, expected) in [
        (".a | try error(.) catch .", "{\"x\":1}"),
        (".a | try error(.x) catch .", "1"),
        ("try error(path(..)) catch .", "[]"),
        (".b | try error(\"k=\" + .) catch .", "\"k=hi\""),
        ("[.a | try error((1, 2)) catch .]", "[1]"),
        ("[.a | try error(empty) catch .]", "[]"),
        // jq 1.7.1 has no `key`, `path` or `line` (it rejects these at compile time); as
        // succinctly extensions they read the position as `key as $k | error($k)` already did.
        (".a | try error(key) catch .", "\"a\""),
        (".a.x | try error(path) catch .", "[\"a\",\"x\"]"),
        (".a.x | try error(line) catch .", "1"),
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, input, &["-c"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// A user definition named like a position builtin is a call, not the builtin, so its message
/// reads nothing (jq 1.7.1 answers each row, captured from `/usr/bin/jq`).
#[test]
fn jq_definitions_shadow_the_position_builtins_8080() -> Result<()> {
    for (filter, expected) in [
        ("def key: \"k\"; try error(key) catch .", "\"k\""),
        ("def path: \"p\"; try error(path) catch .", "\"p\""),
        ("def line: 7; try error(line) catch .", "7"),
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, "{\"a\":1}\n", &["-c"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Review of #8080, F1: an `error` that never fires, on the right of a `//` whose left side
/// answers, keeps the pipe on the cursor route, so the node prints as written -- its flow style
/// and its comment -- as yq v4.53.3 prints it.
#[test]
fn an_unfired_positioned_error_keeps_the_node_as_written_8080() -> Result<()> {
    let one = "x:\n  a: {b: 1} # c\n";
    let items = "items:\n  - name: \"Alice\" # first\n    v: 1.50\n    m: {p: 1} # flow\n  - name: 'Bob'\n    v: 0x10\n    m: {p: 2}\n";
    for (filter, input, expected) in [
        ("(.x // error(key)) | .a", one, "{b: 1} # c\n"),
        (".x | (.a // error(key))", one, "{b: 1} # c\n"),
        ("[.x | (.a // error(key))]", one, "- {b: 1} # c\n"),
        (
            ".items | map(.m // error(key))",
            items,
            "- {p: 1} # flow\n- {p: 2}\n",
        ),
        // A collect that reads position under a head that may be absent keeps its members too.
        (".x | [.[] | select(key != \"q\")]", one, "- {b: 1} # c\n"),
        (
            ".items | [.[] | .m // key]",
            items,
            "- {p: 1} # flow\n- {p: 2}\n",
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

/// Review of #8080, F2: an `error` after a stage that re-emits over an empty context reads the
/// re-emitted node, which has no position, so yq v4.53.3 raises `aborted` (or the message with an
/// empty key) where the write's right side matched nothing.
#[test]
fn an_error_after_an_empty_stage_reads_the_reemitted_node_8080() -> Result<()> {
    for (filter, message) in [
        (".b |= (select(false) | 1 | error(key))", "aborted"),
        (".b |= (select(false) | \"s\" | error(\"k\" + key))", "k"),
        ("map_values(select(false) | 1 | error(key))", "aborted"),
        ("with(.b; . |= (select(false) | 1 | error(key)))", "aborted"),
        (".b |= (.zz | 1 | error(key))", "aborted"),
        (".x = (.b | select(false) | 1 | error(key))", "aborted"),
        (".[] |= (select(. > 3) | 1 | error(key))", "aborted"),
        (".b |= (select(false) | 1 | error(line))", "0"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter}"
        );
    }
    Ok(())
}

/// The owned identity pipe's own `error` arm (`.a | . as $v | error(...)` runs there), through
/// succinctly's jq-mode `key`/`parent` extensions, which jq 1.7.1 rejects: a message with no
/// output raises nothing in jq mode (#3488), and a `parent(n)` whose count is not a number raises
/// while the message is resolved.
#[test]
fn the_owned_identity_error_arm_8080() -> Result<()> {
    let input = "{\"a\":{\"x\":1},\"b\":5}\n";
    let (stdout, stderr, code) =
        run_jq_stdin_with_stderr("[.a | . as $v | error(key | empty)]", input, &["-c"])?;
    assert_eq!((stdout.trim_end(), stderr.as_str(), code), ("[]", "", 0));
    let (stdout, stderr, code) =
        run_jq_stdin_with_stderr(".a | . as $v | error(parent(\"s\"))", input, &["-c"])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        (
            "",
            "jq: error (at <stdin>:1): expected number, got string",
            5
        )
    );
    Ok(())
}

/// The re-emit decline asks the `needs_path_context_outside_errors` walk of every stage after the
/// candidate, whatever its shape: an interpolation, a definition's body, a shared argument. Each
/// answer is main's, unchanged by #8080. A read outside an `error` message declines the re-emit,
/// so the target keeps its value (yq answers `b: k=` for the interpolation, the recorded gap of
/// the empty-stage section of `docs/compliance/yq/limitations.md`); one inside a message does not.
#[test]
fn the_reemit_decline_reads_every_later_stage_8080() -> Result<()> {
    for (filter, args, stdout_expected, stderr_expected, code_expected) in [
        (
            ".b |= (select(false) | 1 | \"k=\\(key)\")",
            &[][..],
            "a: 1\nb: 5\n",
            "",
            0,
        ),
        (
            "def f: key; .b |= (select(false) | 1 | f)",
            &["--jq-extensions"][..],
            "a: 1\nb: 5\n",
            "",
            0,
        ),
        (
            "def g(x): x; .b |= (select(false) | 1 | g(key))",
            &["--jq-extensions"][..],
            "a: 1\nb: 5\n",
            "",
            0,
        ),
        (
            "def f: error(key); .b |= (select(false) | 1 | f)",
            &["--jq-extensions"][..],
            "",
            "Error: aborted",
            1,
        ),
        (
            ".b |= (select(false) | 1 | error(\"k=\\(key)\"))",
            &[][..],
            "",
            "Error: k=",
            1,
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            (stdout_expected, stderr_expected, code_expected),
            "{filter}"
        );
    }
    Ok(())
}

/// Review of #8080, round 2: a `map` whose body raises a positioned `error` raises at the member
/// that fails, whatever consumes the result, and one whose body answers keeps every member as
/// written, an anchor and an alias included. Every row is captured from yq v4.53.3 (which also
/// writes a merge-anchor warning before `Error: k`).
#[test]
fn a_map_with_a_positioned_error_8080() -> Result<()> {
    let m = "items:\n  - {p: 1} # flow\n  - &y {m: 2}\n  - *y\n";
    let mk = "base: &b {k: 1, j: 2}\no:\n  <<: *b\n  z: 3 # zc\n";
    for (filter, input, message) in [
        (".items | map(.m // error(key))", m, "0"),
        (
            ".items | map(.m // error(path | join(\".\")))",
            m,
            "items.0",
        ),
        (".items | map(.p // error(key))", m, "1"),
        (".items | map(.p // error(key)) | .[0]", m, "1"),
        (".items | map(.p // error(key)) | length", m, "1"),
        (".items | map(.p // error(key)), 1", m, "1"),
        (".items | map(.p // error(key)) | . + 1", m, "1"),
        (".o | map(select(. == 9) // error(key))", mk, "k"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter}"
        );
    }
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".items | map(. // error(key))", m, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("- {p: 1} # flow\n- &y {m: 2}\n- *y\n", "", 0)
    );
    Ok(())
}

/// Review of #8080, round 2: an unfired `error` on the right of a `//` keeps the cursor route
/// whatever its message is built from -- the answer before #8080, when no message counted -- so
/// the node prints as written. Under `--jq-extensions`, for the constructs yq's lexer rejects.
#[test]
fn an_unfired_error_keeps_the_cursor_route_whatever_its_message_8080() -> Result<()> {
    let one = "x:\n  a: {b: 1} # c\n";
    for message in [
        "getpath([key])",
        ". as $v | $v | key",
        "getpath([\"a\"]) | key",
        ".. | key",
        "any_c(key == \"a\")",
        "with_entries(.value = key)",
        "limit(1; key)",
    ] {
        let filter = format!("(.x // error({message})) | .a");
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(&filter, one, &["--jq-extensions"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("{b: 1} # c\n", "", 0),
            "{filter}"
        );
    }
    Ok(())
}
