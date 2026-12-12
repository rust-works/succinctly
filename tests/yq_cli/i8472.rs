//! #8472: yq lexes and parses each string interpolation `\(...)` slot lazily only when the
//! enclosing string is evaluated, so a slot that is never reached behind a short-circuit
//! (`//`, `or`, `and`, etc.) is never refused there. Every yq row below was captured live against
//! Homebrew yq v4.53.3 (`-o=json -I=0`), and every jq row against `/usr/bin/jq` 1.7.1 (`-c`).

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const ARR: &str = "[1]\n";

/// Unevaluated bad interpolation slots must succeed (exit 0) in yq mode, matching yq v4.53.3.
#[test]
fn unevaluated_bad_interpolation_slots_succeed_8472() -> Result<()> {
    let args = &["-o=json", "-I=0", "--"];
    for &(filter, input, want) in &[
        // Issue #8472 table rows.
        (r#".[0] // "\(.a | first)""#, ARR, "1\n"),
        (r#"true or "\(.a | first)""#, ARR, "true\n"),
        (r#"false and "\(.a | first)""#, ARR, "false\n"),
        (r#".[0] // "\(-.a)""#, ARR, "1\n"),
        // Lexer, syntax, bracket, trailing-token, and undefined-function errors inside a slot.
        (r#".[0] // "\(if)""#, ARR, "1\n"),
        (r#".[0] // "\(@@@)""#, ARR, "1\n"),
        (r#".[0] // "\(1 +)""#, ARR, "1\n"),
        (r#".[0] // "\(1 2)""#, ARR, "1\n"),
        (r#".[0] // "\(1 + [)""#, ARR, "1\n"),
        (r#".[0] // "\(1 + {)""#, ARR, "1\n"),
        (r#".[0] // "\(1 + ])""#, ARR, "1\n"),
        (r#".[0] // "\(nope)""#, ARR, "1\n"),
        (r#".[0] // "\(true or nope)""#, ARR, "1\n"),
        (r#".[0] // "\(true or (.a | first))""#, ARR, "1\n"),
        (r#".[0] // "\(last)""#, ARR, "1\n"),
        (r#".[0] // "\(input)""#, ARR, "1\n"),
        (r#".[0] // "\((.a | first))""#, ARR, "1\n"),
        (r#".[0] // "\\\\(.a | first)""#, ARR, "1\n"),
        (r#".[0] // "\(1\())""#, ARR, "1\n"),
        (r#".[0] // "\(1\))""#, ARR, "1\n"),
        (r#".[0] // "\(1\\\))""#, ARR, "1\n"),
        (r#".[0] // "\(\"a)b\")""#, ARR, "1\n"),
        (r#".[0] // "\(\"unclosed)""#, ARR, "1\n"),
        // Other contexts where the string is never evaluated.
        (r#"false and {"\(.a | first)": 1}"#, ARR, "false\n"),
        (r#"select(false) | ["\(.a | first)"]"#, ARR, "[]\n"),
        (r#"select(false) | .a = "\(.a | first)""#, "{\"a\":1}\n", ""),
        (
            r#"select(false) | .a |= "\(.a | first)""#,
            "{\"a\":1}\n",
            "",
        ),
        (r#"{(select(false)): "\(.a | first)"} "#, ARR, ""),
        (r#"with(select(false); "\(.a | first)")"#, ARR, "[1]\n"),
        (r#"[] | map("\(.a | first)")"#, ARR, "[]\n"),
        (
            r#".[] as $item ireduce (0; "\(.a | first)")"#,
            "[]\n",
            "0\n",
        ),
        (r#"true or ("\(.a | first)" as $x | 1)"#, ARR, "true\n"),
        (
            r#".a | (true or "\(key) \(.a | first)")"#,
            "a: 1\n",
            "true\n",
        ),
        (r#"eval(".[0] // \"\\(.a | first)\"")"#, ARR, "1\n"),
        // Parser state hygiene: a deferred bad slot must not corrupt outer parsing.
        (r#"(.[0] // "\(.a | first)") + 2"#, ARR, "3\n"),
        (
            r#"{"a": (true or "\(.a | first)"), "b": (1 + 2)}"#,
            ARR,
            "{\"a\":true,\"b\":3}\n",
        ),
        // Null spelling re-parse path (`~` / `Null`) with a lazy bad slot.
        (r#".[0] // "\(~ | first)""#, ARR, "1\n"),
        // Unbound variables inside and outside interpolation slots stay permissive in yq.
        (r#""\($missing)""#, ARR, "\"\"\n"),
        (r#".[0] // "\($missing) \(nope)""#, ARR, "1\n"),
        ("$missing // 1", ARR, "1\n"),
        (r#"1 as $x | "\($x)""#, ARR, "\"1\"\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, args)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{filter:?}"
        );
    }
    Ok(())
}

/// Evaluated bad interpolation slots must still fail (exit 1, zero stdout) with the slot's error,
/// including empty-context re-emits and left-to-right multi-slot evaluation order.
#[test]
fn evaluated_bad_interpolation_slots_fail_8472() -> Result<()> {
    let args = &["-o=json", "-I=0", "--"];
    for &(filter, input, needle) in &[
        (
            r#".[5] // "\(.a | first)""#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#"false or "\(.a | first)""#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#"true and "\(.a | first)""#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#".[5] // "\(-.a)""#,
            ARR,
            "'-' expects 2 args but there is 1",
        ),
        (r#".[5] // "\(if)""#, ARR, "--jq-extensions"),
        (r#".[5] // "\(@@@)""#, ARR, ""),
        (r#".[5] // "\(1 +)""#, ARR, ""),
        (r#".[5] // "\(1 2)""#, ARR, ""),
        (r#".[5] // "\(1 + [)""#, ARR, ""),
        (r#".[5] // "\(1 + {)""#, ARR, ""),
        (r#".[5] // "\(1 + ])""#, ARR, ""),
        (r#".[5] // "\(nope)""#, ARR, "nope/0 is not defined"),
        // Short-circuit inside the slot itself must not hide a lexer/parse/resolve error in the slot.
        (r#".[5] // "\(true or nope)""#, ARR, "nope/0 is not defined"),
        (
            r#".[5] // "\(true or (.a | first))""#,
            ARR,
            "'or' expects 2 args but there is 1",
        ),
        (r#".[5] // "\(last)""#, ARR, "--jq-extensions"),
        (r#".[5] // "\(input)""#, ARR, "not supported in yq mode"),
        (
            r#".[5] // "\((.a | first))""#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#".[5] // "\\\\(.a | first)""#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (r#".[5] // "\(\"a)b\")""#, ARR, ""),
        (r#".[5] // "\(\"unclosed)""#, ARR, ""),
        // Empty-context re-emit evaluates the interpolation and raises, matching yq v4.53.3.
        (
            r#"select(false) | "\(.a | first)""#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#"[] | .[] | "\(.a | first)""#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#"select(false) | {"k": "\(.a | first)"} "#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#"select(false) | {"\(.a | first)": 1}"#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#"select(false) | ("\(.a | first)" + "x")"#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#"select(false) | (1, "\(.a | first)")"#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#"[1] | map("\(.a | first)")"#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#""\(.a | first)" // "fallback""#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#".a | (false or "\(key) \(.a | first)")"#,
            "a: 1\n",
            "'|' expects 2 args but there is 1",
        ),
        (
            r#"eval(".[5] // \"\\(.a | first)\"")"#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        // Multi-slot evaluation order: left-to-right, and empty/multi-value earlier slot does not
        // hide or leak output before a later failing slot.
        (r#""\(error(1)) \(.a | first)""#, ARR, "1"),
        (
            r#""\(.a | first) \(error(1))""#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#""\(select(false)) \(.a | first)""#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#""\((1, 2)) \(.a | first)""#,
            ARR,
            "'|' expects 2 args but there is 1",
        ),
        (r#""\(.a) \(if)""#, ARR, "Cannot index array with string"),
        // Empty input in yq is a null document, so the string is evaluated and fails.
        (
            r#""\(.a | first)""#,
            "",
            "'|' expects 2 args but there is 1",
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, args)?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter:?}: {err}");
        if !needle.is_empty() {
            assert!(
                err.contains(needle),
                "{filter:?}: want {needle:?}, got {err:?}"
            );
        }
    }

    // Metadata write whose target names no node still evaluates a closed RHS once (#8141).
    let (out, err, code) =
        run_yq_stdin_with_stderr(r#".r.x line_comment = "\(.a | first)""#, "r: 5\n", &[])?;
    assert_eq!((out.as_str(), code), ("", 1), "meta assign: {err}");
    assert!(err.contains("'|' expects 2 args but there is 1"), "{err}");
    Ok(())
}

/// Empty / whitespace / comment-only slots evaluate as `.`, and `# )` closes at the `)`, matching
/// yq v4.53.3.
#[test]
fn empty_and_comment_slots_match_yq_8472() -> Result<()> {
    let args = &["-o=json", "-I=0", "--"];
    for &(filter, input, want) in &[
        (r#""\()""#, "1\n", "\"1\"\n"),
        (r#""\(   )""#, "1\n", "\"1\"\n"),
        ("\"\\(# c\n)\"", "1\n", "\"1\"\n"),
        (r#"select(false) | "\()""#, "1\n", "\"\"\n"),
        (r#".[0] // "\()""#, ARR, "1\n"),
        (r#"false // "\()""#, ARR, "\"[1]\"\n"),
        (r#"false or "\()""#, ARR, "true\n"),
        (r#""\(1 # )""#, ARR, "\"1\"\n"),
        ("\"\\(1 # )\n)\"", ARR, "\"1\\n)\"\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, args)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{filter:?}"
        );
    }
    Ok(())
}

/// Unescaped quotes inside a slot end the outer string in yq's lexer (#5452), so without
/// `--jq-extensions` they stay immediate parse errors even behind a short-circuit.
#[test]
fn unescaped_quote_in_slot_stays_immediate_parse_error_8472() -> Result<()> {
    for filter in [r#".[0] // "\("a")""#, r#"false and "\("a")""#] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, ARR, &["-o=json", "-I=0", "--"])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter:?}: {err}");
        assert!(err.contains("--jq-extensions"), "{filter:?}: {err}");
    }
    // An unescaped `"` inside a `#` comment ends the outer string in yq's lexer (`Error: 1:9:
    // lexer: invalid input text "x\n)\""`), so it is also refused at parse time.
    let (out, err, code) =
        run_yq_stdin_with_stderr("\"\\(1 # \"x\n)\"", ARR, &["-o=json", "-I=0", "--"])?;
    assert_eq!((out.as_str(), code), ("", 1), "comment quote: {err}");
    Ok(())
}

/// `--jq-extensions`: lazy slot errors compose with jq-only control flow (`if`, `def`), nested
/// string literals, nested interpolations, and builtin shadowing.
#[test]
fn jq_extensions_lazy_interpolation_slots_8472() -> Result<()> {
    let args = &["--jq-extensions", "-o=json", "-I=0", "--"];
    for &(filter, want) in &[
        (r#"if false then "\(.a | first)" else 1 end"#, "1\n"),
        (r#"if false then "\("a \(.b | first)")" else 1 end"#, "1\n"),
        (r#""\(true or "a \(.b | first)")""#, "\"true\"\n"),
        (r#"def f: 1; .[5] // "\(f)""#, "\"1\"\n"),
        (r#"def length: 42; "\(length)""#, "\"42\"\n"),
        (r#"def f: 1; .[0] // "\(nope)""#, "1\n"),
        (r#""\(true or "\(nope)")""#, "\"true\"\n"),
        (r#".[0] // "\(if true then 1 else 2 end)""#, "1\n"),
        (r#".[5] // "\(if true then 1 else 2 end)""#, "\"1\"\n"),
        (r#".[5] // "\("a)b")""#, "\"a)b\"\n"),
        (r#".[5] // "\("a\"b")""#, "\"a\\\"b\"\n"),
        (r#".[0] // "\(\"a\")""#, "1\n"),
        (r#".[0] // "\(1\))""#, "1\n"),
        // Escaped `)` runs under `--jq-extensions` (#7105 parity): `\)` and `\\)` do not close
        // prematurely; `\\\)` closes its slot (top-level and nested).
        (r#".[0] // "\(1\) + "x")""#, "1\n"),
        (r#".[0] // "\(1\\) + "x")""#, "1\n"),
        (r#".[0] // "\(1\\\))""#, "1\n"),
        (r#".[0] // "\((1\\\)))""#, "1\n"),
        // Comments inside `--jq-extensions` slots ignore unmatched `(` and `"`.
        ("if false then \"\\(.a | first # (\n)\" else 1 end", "1\n"),
        ("if false then \"\\(.a | first # \"\n)\" else 1 end", "1\n"),
        // Local `def` and `label`/`break` inside a `--jq-extensions` slot.
        (r#""\(def f: 1; f)""#, "\"1\"\n"),
        (r#"label $out | "\(break $out)""#, ""),
        (r#".[0] // "\(break $missing)""#, "1\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, ARR, args)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{filter:?}"
        );
    }
    for &(filter, needle) in &[
        (
            r#"if true then "\(.a | first)" else 1 end"#,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#"if true then "\("a \(.b | first)")" else 1 end"#,
            "'|' expects 2 args but there is 1",
        ),
        (
            r#""\(false or "a \(.b | first)")""#,
            "'|' expects 2 args but there is 1",
        ),
        (r#"def f: 1; .[5] // "\(nope)""#, "nope/0 is not defined"),
        (r#""\(false or "\(nope)")""#, "nope/0 is not defined"),
        (r#""\(error("boom")) \(.a | first)""#, "boom"),
        (
            r#""\(.a | first) \(error("boom"))""#,
            "'|' expects 2 args but there is 1",
        ),
        (
            "if true then \"\\(.a | first # (\n)\" else 1 end",
            "'|' expects 2 args but there is 1",
        ),
        (
            "if true then \"\\(.a | first # \"\n)\" else 1 end",
            "'|' expects 2 args but there is 1",
        ),
        (r#""\(1\)""#, ""),
        (r#""\(1\\\))""#, ""),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, ARR, args)?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter:?}: {err}");
        if !needle.is_empty() {
            assert!(
                err.contains(needle),
                "{filter:?}: want {needle:?}, got {err:?}"
            );
        }
    }
    Ok(())
}

/// `--eval-all`, `--split-exp`, and `--string-interpolation=false` honour lazy slot errors.
#[test]
fn flags_honour_lazy_interpolation_slots_8472() -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(
        r#".[0] // "\(.a | first)""#,
        ARR,
        &["--eval-all", "-o=json", "-I=0", "--"],
    )?;
    assert_eq!((out.as_str(), err.as_str(), code), ("1\n", "", 0));

    let (out, err, code) = run_yq_stdin_with_stderr(
        r#""\(.a | first)""#,
        ARR,
        &["--string-interpolation=false", "-o=json", "-I=0", "--"],
    )?;
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        ("\"\\\\(.a | first)\"\n", "", 0)
    );

    let dir = TempDir::new()?;
    let out_base = dir.path().join("out");
    let split_exp = format!(r#""{}" // "\(nope)""#, out_base.display());
    let (out, err, code) = run_yq_stdin_with_stderr(".", ARR, &["--split-exp", &split_exp, "--"])?;
    assert_eq!((out.as_str(), err.as_str(), code), ("", "", 0));
    assert!(dir.path().join("out.yml").exists());
    Ok(())
}

/// jq 1.7.1 parity: `succinctly jq` MUST continue to refuse bad interpolation slots at compile
/// time (exit 3) even when they sit behind a short-circuit.
#[test]
fn jq_mode_still_refuses_bad_interpolation_slots_at_compile_time_8472() -> Result<()> {
    for filter in [
        r#".[0] // "\(1 +)""#,
        r#"true or "\(1 +)""#,
        r#"false and "\(1 +)""#,
        r#"if false then "\(1 +)" else 1 end"#,
        r#"select(false) | "\(1 +)""#,
        r#".[0] // "\(@@@)""#,
        r#".[0] // "\(nope)""#,
        r#".[0] // "\()""#,
        r#".[0] // "\(if)""#,
    ] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, ARR, &["-c"])?;
        assert_eq!(
            (out.as_str(), code),
            ("", 3),
            "jq mode must reject {filter:?} at compile time, got stderr={err:?}"
        );
    }
    Ok(())
}
