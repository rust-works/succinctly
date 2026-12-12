//! #8278: yq builds a constructor (and `env(NAME)`, operators, interpolations) once over an empty
//! context, so a raising value or key inside it fires rather than acting as a parentless `del()`
//! stop. The #8264/#8267 stop rule (`yq_del_target_ends_in_constant` /
//! `yq_del_branches_with_empty_context_stops`) treated any constructor as an unconditional stop
//! without checking whether it raises (and `yq_del_target_answers` turned errors into `None`),
//! answering where yq raises — and under `-i` writing a file that yq leaves untouched.
//!
//! Every yq row is captured from yq v4.53.3; jq rows are captured from `/usr/bin/jq` 1.7.1.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

const DOC: &str = "a: 1\ne: []\nb: 2\n";
const KEPT: &str = r#"{"a":1,"e":[],"b":2}"#;
const NO_A: &str = r#"{"e":[],"b":2}"#;
const NO_B: &str = r#"{"a":1,"e":[]}"#;

/// Runs `succinctly <args>` with `input` on stdin and deterministic env vars: (stdout, stderr, code).
fn run_env(args: &[&str], input: &str) -> Result<(String, String, i32)> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(args)
        .env_remove("NOPE_8278_UNSET")
        .env("TEST_8278_SET", "ok")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let _ = child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(input.as_bytes());
    let output = child.wait_with_output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code().unwrap_or(-1),
    ))
}

/// Filters where yq v4.53.3 raises (exit 1, empty stdout) over [`DOC`].
/// Covers both the #8728 in-place walker and the fallback `resolve_del_path_branches` route
/// (declined by `..`, `line`, `select(key == "z")`, arithmetic, string interpolation, etc.).
#[rustfmt::skip]
const RAISING_FILTERS: &[&str] = &[
    // Issue #8278 repro shapes (direct walker).
    r#"del(.a, (.e[] | {"a": error("x")}))"#,
    r#"del(.a, (.e[] | {"a": ("x" | to_number)}))"#,
    r#"del(.a, (.e[] | {(error("x")): 1}))"#,
    r#"del(.a, (.e[] | {"a": env(NOPE_8278_UNSET)}))"#,
    r#"del(.a, (.e[] | {"a": ({} + 1)}))"#,
    r#"del(.a, (.e[] | {"k": {"v": error("x")}}))"#,
    r#"del(.a, (.e[] | {"t": now, "b": error("x")}))"#,
    // Raising target first, middle, or sole.
    r#"del((.e[] | {"a": error("x")}), .a)"#,
    r#"del(.a, (.e[] | {"a": error("x")}), .b)"#,
    r#"del(.e[] | {"a": error("x")})"#,
    // `select(false)` as the empty stage.
    r#"del(.a, (select(false) | {"a": error("x")}))"#,
    r#"del(.a, (select(false) | {"a": ("x" | to_number)}))"#,
    r#"del(.a, (select(false) | {(error("x")): 1}))"#,
    r#"del(.a, (select(false) | {"a": env(NOPE_8278_UNSET)}))"#,
    r#"del(.a, (select(false) | {"a": ({} + 1)}))"#,
    // Non-constructor empty-context stages that raise.
    "del(.a, (.e[] | env(NOPE_8278_UNSET)))",
    "del(.a, (.e[] | (env(NOPE_8278_UNSET), .b)))",
    "del(.a, (.e[] | ({} + 1)))",
    r#"del(.a, (.e[] | (error("x") as $v | $v)))"#,
    r#"del(.a, (.e[] | "a\(env(NOPE_8278_UNSET))"))"#,
    r#"del(.a, (.e[] | "a\({} + 1)"))"#,
    // Fallback resolver (`resolve_del_path_branches` / `yq_del_branches_with_empty_context_stops`):
    // `..`, `line`, and `select(key == ...)` decline the #8728 walker.
    r#"del((.. | select(false)), .a, (.e[] | {"a": error("x")}))"#,
    r#"del(.a, (.e[] | {"a": error("x")}), (.. | select(false)))"#,
    r#"del((.. | select(false)), .a, (.e[] | {"a": ("x" | to_number)}))"#,
    r#"del((.. | select(false)), .a, (.e[] | {(error("x")): 1}))"#,
    r#"del((.. | select(false)), .a, (.e[] | {"a": env(NOPE_8278_UNSET)}))"#,
    r#"del((.. | select(false)), .a, (.e[] | {"a": ({} + 1)}))"#,
    r#"del((.. | select(false)), .a, (.e[] | {"k": {"v": error("x")}}))"#,
    "del((.. | select(false)), .a, (.e[] | env(NOPE_8278_UNSET)))",
    r#"del(line, .a, (.e[] | {"a": error("x")}))"#,
    r#"del(line, .a, (.e[] | {"a": ("x" | to_number)}))"#,
    r#"del(line, .a, (.e[] | {(error("x")): 1}))"#,
    r#"del(line, .a, (.e[] | {"a": env(NOPE_8278_UNSET)}))"#,
    r#"del(line, .a, (.e[] | {"a": ({} + 1)}))"#,
    r#"del(line, .a, (.e[] | {"t": now, "b": error("x")}))"#,
    r#"del(line, .a, (.e[] | (1, {"a": error("x")})))"#,
    r#"del(line, .a, (.e[] | ({"a": error("x")}, 1)))"#,
    r#"del(line, .a, (.e[] | {"a": 1} | select(error("x"))))"#,
    r#"del(line, .a, (.e[] | {"a": error("x")} | select(false)))"#,
    r#"del((.[] | select(key == "z")), .a, (.e[] | {"a": error("x")}))"#,
    r#"del((.[] | select(key == "z")), .a, (.e[] | {"a": env(NOPE_8278_UNSET)}))"#,
    // Raising intermediate stage before a constant tail (cannot take the inert constant shortcut).
    "del(.a, (.e[] | ({} + 1) | 1), .b)",
    r#"del(line, .a, (.e[] | {"a": error("x")} | 1), .b)"#,
    r#"del(.a, (.e[] | ("x" | to_number) | 1))"#,
    r#"del(.a, (.e[] | "a\(env(NOPE_8278_UNSET))" | 1))"#,
    r#"del(.a, (.e[] | (error("x") as $v | $v) | 1))"#,
    r#"del(line, .a, (.e[] | {"a": error("x")} | {}))"#,
    r#"del(line, .a, (.e[] | error("x") | [1]))"#,
    // Raising empty-context tails: boolean ops, `to_number`, and intermediate re-emit then step/reader.
    r#"del((.. | select(false)), .a, (.e[] | {"a": error("x")} | .a))"#,
    r#"del(line, .a, (.e[] | {"a": error("x")} | .a))"#,
    r#"del(.a, (.e[] | {"a": error("x")} | line))"#,
    r#"del(line, .a, (.e[] | {"a": error("x")} | line))"#,
    r#"del(.a, (.e[] | {"a": error("x")} | .a | line))"#,
    r#"del(line, .a, (.e[] | {"a": error("x")} | .a | line))"#,
    r#"del(.a, (.e[] | (true and error("x"))))"#,
    r#"del(.a, (.e[] | (false or error("x"))))"#,
    r#"del(.a, (.e[] | ("x" | to_number)))"#,
    r#"del(line, (.zz[] | 1), (.e[] | {"a": error("x")}))"#,
    r#"del(line, (.e[] | {"a": error("x")}), (.zz[] | 1))"#,
];

#[test]
fn test_del_raising_constructor_after_empty_stage_raises_8278() -> Result<()> {
    for filter in RAISING_FILTERS {
        let (stdout, stderr, code) = run_env(&["yq", "-o=json", "-I0", filter], DOC)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("", 1),
            "expected raise for `{filter}`, got stdout={stdout:?}, stderr={stderr:?}"
        );
        assert!(
            !stderr.is_empty(),
            "expected error message on stderr for `{filter}`"
        );
    }
    Ok(())
}

/// Non-raising constructors and constants after an empty stage still match yq v4.53.3 on both
/// direct and fallback routes.
#[rustfmt::skip]
const NON_RAISING_ROWS: &[(&str, &str)] = &[
    // Parentless stops (keep `.a`).
    (r#"del(.a, (.e[] | {"a": 1}))"#, KEPT),
    ("del(.a, (.e[] | [1]))", KEPT),
    ("del(.a, (.e[] | {}))", KEPT),
    ("del(.a, (.e[] | []))", KEPT),
    ("del(.a, (.e[] | 1))", KEPT),
    (r#"del(.a, (.e[] | "s"))"#, KEPT),
    // In yq v4.53.3, `[...]` over an empty context emits `[]` without evaluating its body.
    (r#"del(.a, (.e[] | [error("x")]))"#, KEPT),
    (r#"del(.a, (.e[] | [("x" | to_number)]))"#, KEPT),
    ("del(.a, (.e[] | [env(NOPE_8278_UNSET)]))", KEPT),
    (r#"del(.a, (.e[] | [{"k": error("x")}]))"#, KEPT),
    (r#"del(.a, (.e[] | {"k": [error("x")]}))"#, KEPT),
    // `strenv` (even unset), `now`, set `env`, non-raising arithmetic/literal keys.
    (r#"del(.a, (.e[] | {"a": strenv(NOPE_8278_UNSET)}))"#, KEPT),
    ("del(.a, (.e[] | strenv(NOPE_8278_UNSET)))", KEPT),
    ("del(.a, (.e[] | now))", KEPT),
    (r#"del(.a, (.e[] | {"t": now}))"#, KEPT),
    ("del(.a, (.e[] | (now, .b)))", KEPT),
    ("del(.a, (.e[] | (strenv(NOPE_8278_UNSET), .b)))", KEPT),
    (r#"del(.a, (.e[] | {"a": env(TEST_8278_SET)}))"#, KEPT),
    ("del(.a, (.e[] | env(TEST_8278_SET)))", KEPT),
    (r#"del(.a, (.e[] | {"a": (1 + 2)}))"#, KEPT),
    ("del(.a, (.e[] | {(1): 1}))", KEPT),
    ("del(.a, (.e[] | {(true): 1}))", KEPT),
    ("del(.a, (.e[] | {(null): 1}))", KEPT),
    ("del(.a, (.e[] | {(now): 1}))", KEPT),
    ("del(.a, (.e[] | {(strenv(NOPE_8278_UNSET)): 1}))", KEPT),
    // Fallback route non-raising stops.
    (r#"del((.. | select(false)), .a, (.e[] | {"a": 1}))"#, KEPT),
    (r#"del((.. | select(false)), .a, (.e[] | [error("x")]))"#, KEPT),
    (r#"del((.. | select(false)), .a, (.e[] | {"k": [error("x")]}))"#, KEPT),
    (r#"del((.. | select(false)), .a, (.e[] | {"a": env(TEST_8278_SET)}))"#, KEPT),
    (r#"del((.. | select(false)), .a, (.e[] | {"a": strenv(NOPE_8278_UNSET)}))"#, KEPT),
    (r#"del((.. | select(false)), .a, (.e[] | {"t": now}))"#, KEPT),
    ("del((.. | select(false)), .a, (.e[] | now))", KEPT),
    (r#"del(line, .a, (.e[] | {"a": 1}))"#, KEPT),
    (r#"del(line, .a, (.e[] | {"a": (1 + 2)}))"#, KEPT),
    (r#"del(line, .a, (.e[] | {"a": env(TEST_8278_SET)}))"#, KEPT),
    ("del(line, .a, (.e[] | env(TEST_8278_SET)))", KEPT),
    // Stop before `.b` deletes `.b` only.
    (r#"del(.a, (.e[] | {"a": 1}), .b)"#, NO_B),
    (r#"del(line, .a, (.e[] | {"a": 1}), .b)"#, NO_B),
    (r#"del(line, .a, (.e[] | {"a": (1 + 2)}), .b)"#, NO_B),
    ("del(.a, (.e[] | (1 + 1) | 1), .b)", NO_B),
    (r#"del(line, .a, (.e[] | {"a": 1} | 1), .b)"#, NO_B),
    ("del(line, .a, (.e[] | 1 | select(false) | 1), .b)", NO_B),
    // Boolean ops, `to_number`, and metadata reader over a parentless value act as stops.
    (r#"del(.a, (.e[] | (false and error("x"))))"#, KEPT),
    (r#"del(.a, (.e[] | (true or error("x"))))"#, KEPT),
    ("del(.a, (.e[] | (true and true)))", KEPT),
    ("del(.a, (.e[] | (false or true)))", KEPT),
    ("del(.a, (.e[] | (true and false)))", KEPT),
    ("del(.a, (.e[] | (true and true)), .b)", NO_B),
    (r#"del(.a, (.e[] | ("1" | to_number)))"#, KEPT),
    (r#"del(.a, (.e[] | ("1" | to_number)), .b)"#, NO_B),
    (r#"del(.a, (.e[] | {"a": 1} | line))"#, KEPT),
    (r#"del(line, .a, (.e[] | {"a": 1} | line))"#, KEPT),
    (r#"del(.a, (.e[] | {"a": 1} | select(true) | line))"#, KEPT),
    ("del(.a, (.e[] | 1 | line))", KEPT),
    (r#"del(.a, (.e[] | {"a": 1} | tag))"#, KEPT),
    (r#"del(.a, (.e[] | {"a": 1} | style))"#, KEPT),
    (r#"del(.a, (.e[] | {"a": 1} | path))"#, KEPT),
    // Answers nothing (or navigates a temporary container child with a parent) -> no stop, deletes `.a`.
    (r#"del(.a, (.e[] | {"a": .b}))"#, NO_A),
    (r#"del(line, .a, (.e[] | {"a": .b}))"#, NO_A),
    (r#"del(.a, (.e[] | {"a": (1 | select(false))}))"#, NO_A),
    (r#"del(line, .a, (.e[] | {"a": (1 | select(false))}))"#, NO_A),
    (r#"del(.a, (.e[] | ("1" | to_number) | select(false)))"#, NO_A),
    (r#"del(.a, (.e[] | {"a": 1} | .a))"#, NO_A),
    (r#"del(.a, (.e[] | {"a": 1} | .missing))"#, NO_A),
    (r#"del((.. | select(false)), .a, (.e[] | {"a": 1} | .a))"#, NO_A),
    (r#"del((.. | select(false)), .a, (.e[] | {"a": 1} | .missing))"#, NO_A),
    (r#"del(.a, (.e[] | {"a": 1} | .a | line))"#, NO_A),
    (r#"del(line, .a, (.e[] | {"a": 1} | .a | line))"#, NO_A),
    (r#"del(.a, (.e[] | {"a": 1} | .a | tag))"#, NO_A),
    (r#"del(.a, (.e[] | {"a": 1} | .missing | line))"#, NO_A),
    ("del(.a, (.e[] | [1] | .[0] | line))", NO_A),
    (r#"del(.a, (.e[] | {"a": 1} | .a | select(true) | line))"#, NO_A),
    (r#"del(.a, (.e[] | {"a": 1} | key))"#, NO_A),
    (r#"del(.a, (.e[] | {"a": 1} | .a | key))"#, NO_A),
    // Stop before `.a` still deletes `.a`.
    (r#"del((.e[] | [error("x")]), .a)"#, NO_A),
];

#[test]
fn test_del_non_raising_constructors_still_stop_8278() -> Result<()> {
    for (filter, expected) in NON_RAISING_ROWS {
        let (stdout, stderr, code) = run_env(&["yq", "-o=json", "-I0", filter], DOC)?;
        assert_eq!(
            (stdout.as_str(), code),
            (&*format!("{expected}\n"), 0),
            "{filter} (stderr={stderr:?})"
        );
    }
    Ok(())
}

/// Multi-document streams and `--eval-all` (`ea`): raising constructors raise, non-raising stop.
#[test]
fn test_del_raising_constructor_multidoc_and_eval_all_8278() -> Result<()> {
    let two = "a: 1\ne: [1]\nb: 2\n---\na: 10\ne: []\nb: 20\n";
    for mode in [&[][..], &["ea"][..]] {
        for filter in [
            r#"del(.a, (.e[] | {"a": error("x")}))"#,
            r#"del(line, .a, (.e[] | {"a": error("x")}))"#,
        ] {
            let mut args = vec!["yq"];
            args.extend_from_slice(mode);
            args.extend_from_slice(&["-o=json", "-I0", filter]);
            let (_, stderr, code) = run_env(&args, two)?;
            assert_eq!(code, 1, "{mode:?} {filter} (stderr={stderr:?})");
        }
        let mut args = vec!["yq"];
        args.extend_from_slice(mode);
        args.extend_from_slice(&["-o=json", "-I0", r#"del(line, .a, (.e[] | {"a": 1}))"#]);
        let (stdout, stderr, code) = run_env(&args, two)?;
        assert_eq!(
            (stdout.as_str(), code),
            (
                "{\"a\":1,\"e\":[1],\"b\":2}\n{\"a\":10,\"e\":[],\"b\":20}\n",
                0
            ),
            "{mode:?} non-raising (stderr={stderr:?})"
        );
    }
    Ok(())
}

/// `-i` leaves the file untouched when a raising constructor after an empty stage fires, and still
/// writes the kept/deleted document for a non-raising stop.
#[test]
fn test_del_raising_constructor_in_place_leaves_file_untouched_8278() -> Result<()> {
    for filter in [
        r#"del(.a, (.e[] | {"a": error("x")}))"#,
        r#"del((.. | select(false)), .a, (.e[] | {"a": error("x")}))"#,
        r#"del(line, .a, (.e[] | {"a": env(NOPE_8278_UNSET)}))"#,
        "del(.a, (.e[] | ({} + 1) | 1), .b)",
        r#"del(line, .a, (.e[] | {"a": error("x")} | 1), .b)"#,
    ] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{DOC}")?;
        let path = file.path().to_str().expect("utf-8 temp path");
        let (_, stderr, code) = run_env(&["yq", "-i", filter, path], "")?;
        assert_eq!(code, 1, "{filter} (stderr={stderr:?})");
        assert_eq!(
            std::fs::read_to_string(file.path())?,
            DOC,
            "`-i` must not modify file when `{filter}` raises"
        );
    }
    let mut file = NamedTempFile::new()?;
    write!(file, "{DOC}")?;
    let path = file.path().to_str().expect("utf-8 temp path");
    let (_, stderr, code) = run_env(
        &["yq", "-i", r#"del(line, .a, (.e[] | {"a": 1}), .b)"#, path],
        "",
    )?;
    assert_eq!(code, 0, "stderr={stderr:?}");
    assert_eq!(std::fs::read_to_string(file.path())?, "a: 1\ne: []\n");
    Ok(())
}

/// Fallback resolver edge cases: missing-key error propagation (`Err(target_escape)`),
/// bare object entry (`ObjectKey::Bare => false`), and side-effect decline (`yq_del_target_has_side_effect`).
#[test]
fn test_del_fallback_missing_key_bare_key_and_side_effect_8278() -> Result<()> {
    // Missing-key list (`missing_iterated == true`) propagates the raising empty-context target's
    // own error (`Error: x`) rather than the missing-key iteration error.
    let (stdout, stderr, code) = run_env(
        &[
            "yq",
            "-o=json",
            "-I0",
            r#"del(line, (.zz[] | 1), (.e[] | {"a": error("x")}))"#,
        ],
        DOC,
    )?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    assert!(
        stderr.contains('x'),
        "expected target error `x` on stderr, got {stderr:?}"
    );

    // Bare object entry `{.b}` (`ObjectKey::Bare`) is not treated as an inert constant.
    let (stdout, stderr, code) = run_env(
        &["yq", "-o=json", "-I0", "del(line, .a, (.e[] | {.b}))"],
        DOC,
    )?;
    assert_eq!(
        (stdout.as_str(), code),
        (&*format!("{NO_A}\n"), 0),
        "stderr={stderr:?}"
    );

    // Targets containing side effects (`debug`) decline `yq_del_target_answers` in both the
    // once-answered branch and the `other` branch so the side effect is not re-run.
    for filter in [
        r#"del(.a, (.e[] | "x\(debug)"))"#,
        "del(.a, (.e[] | debug), (.e[] | 1))",
    ] {
        let (stdout, stderr, code) =
            run_env(&["yq", "--jq-extensions", "-o=json", "-I0", filter], DOC)?;
        assert_eq!(
            (stdout.as_str(), code),
            (&*format!("{NO_A}\n"), 0),
            "{filter} (stderr={stderr:?})"
        );
    }
    Ok(())
}

/// `succinctly jq` is unchanged: in jq 1.7.1 an empty `.e[]` stops the pipe before the constructor
/// runs, so `.a` is deleted and nothing raises.
#[test]
fn test_jq_del_unchanged_8278() -> Result<()> {
    let json = r#"{"a":1,"e":[],"b":2}"#;
    for filter in [
        r#"del(.a, (.e[] | {"a": error("x")}))"#,
        r#"del(.a, (.e[] | {"a": ("x" | tonumber)}))"#,
        r#"del(.a, (.e[] | {(error("x")): 1}))"#,
        r#"del(.a, (.e[] | {"a": 1}))"#,
        r#"del(.a, (.e[] | [error("x")]))"#,
    ] {
        let (stdout, stderr, code) = run_env(&["jq", "-c", filter], json)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("{\"e\":[],\"b\":2}\n", 0),
            "jq {filter} (stderr={stderr:?})"
        );
    }
    Ok(())
}
