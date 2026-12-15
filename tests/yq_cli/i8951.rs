//! #8951: variable-rooted `parent` / `parent(n)` reached through intervening stages
//! (`select(true)`, `.`, `with_dtf`, `eval`, `,`, `//`, `#6821` drain prefixes, built-collection
//! prefixes, `select(parent)`, `| key =`, `=`, `|=`, `+=`, `-=`, `*=`, `//=`) refuses loudly in
//! yq mode instead of silently returning empty and letting `//` write a fallback target.
//!
//! Expected outputs and exit codes for passing rows below were captured live from pinned yq
//! v4.53.3 (`-o=json -I=0`) and `/usr/bin/jq` 1.7.1 for jq mode.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const DOC: &str = "a: 1\nc:\n  b: 2\n  d: [1, {e: 3}]\n";
const DOC_JSON: &str = "{\"a\":1,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]}}\n";
const DOC_A9: &str = "{\"a\":9,\"c\":{\"b\":2,\"d\":[1,{\"e\":3}]}}\n";
const MAP: &str = "a: {b: 1}\nc: {b: 1}\n";
const JSON: &[&str] = &["-o=json", "-I=0"];
const JQ_EXT: &[&str] = &["-o=json", "-I=0", "--jq-extensions"];

fn run(filter: &str, doc: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, doc, JSON)
}

/// Variable-rooted `parent` / `parent(n)` reached through any intervening stage refuses loudly
/// (exit 1, empty stdout, non-empty stderr) rather than silently writing `//`'s fallback or
/// silently dropping a direct write.
#[test]
fn var_rooted_parent_through_intervening_stages_refuses_loudly_8951() -> Result<()> {
    let refuse_cases: &[&str] = &[
        // Issue #8951 headline and operator variants.
        "((.c.b as $v | ($v | select(true) | parent)) // .a) = 9",
        "((.c.b as $v | ($v | select(true) | parent)) // .a) |= 9",
        "((.c.b as $v | ($v | select(true) | parent)) // .a) += 9",
        "((.c.b as $v | ($v | select(true) | parent)) // .a) -= 9",
        "((.c.b as $v | ($v | select(true) | parent)) // .a) *= 9",
        "(.c.b as $v | ($v | select(true) | parent)) = 9",
        "(.c.b as $v | ($v | select(true) | parent)) |= 9",
        // Identity, `parent(n)` (positive, zero, negative), and chained navigation before/after.
        "((.c.b as $v | ($v | . | parent)) // .a) = 9",
        "((.c.b as $v | ($v | . | select(true) | parent)) // .a) = 9",
        "((.c.b as $v | ($v | select(true) | . | parent)) // .a) = 9",
        "((.c.b as $v | ($v | select(true) | parent(2))) // .a) = 9",
        "((.c.b as $v | ($v | select(true) | parent(0))) // .a) = 9",
        "((.c.b as $v | ($v | select(true) | parent(-1))) // .a) = 9",
        "((.c as $v | ($v | .b | select(true) | parent)) // .a) = 9",
        "((.c as $v | ($v | .d[1] | select(true) | parent(2))) // .a) = 9",
        "((.c as $v | ($v.b | select(true) | parent(2))) // .a) = 9",
        "((.c as $v | ($v | select(true) | .b | parent(2))) // .a) = 9",
        "((.c.b as $v | ($v | select(true) | parent | .x)) // .a) = 9",
        "((.c.b as $v | ($v | select(true) | parent | key)) // .a) = \"z\"",
        "(.c.b as $v | ($v | select(true) | parent | key)) = \"z\"",
        // Nested parens, commas, alternatives, `with_dtf`, `eval`, and `select(parent)`.
        "((.c.b as $v | ($v | (select(true) | parent))) // .a) = 9",
        "((.c.b as $v | ($v | (., .) | parent)) // .a) = 9",
        "((.c.b as $v | ($v | (., .b) | parent)) // .a) = 9",
        "((.c.b as $v | (($v, .a) | select(true) | parent)) // .a) = 9",
        "((.c.b as $v | ($v | (parent // select(false)))) // .a) = 9",
        "((.c.b as $v | ($v | with_dtf(\"2006\"; parent))) // .a) = 9",
        "((.c.b as $v | ($v | with_dtf(\"2006\"; select(true) | parent))) // .a) = 9",
        "((.c.b as $v | ($v | eval(\"parent\"))) // .a) = 9",
        "((.c.b as $v | ($v | eval(\"select(true) | parent\"))) // .a) = 9",
        "((.c.b as $v | ($v | select(parent))) // .a) = 9",
        "((.c.b as $v | ($v | select(eval(\"parent\")))) // .a) = 9",
        "((.c.b as $v | ($v | . as $w | parent)) // .a) = 9",
        "((.c.b as $v | ($v | (parent, .x))) // .a) = 9",
        "((.c.b as $v | ($v | parent | select(true))) // .a) = 9",
        "((.c.b as $v | ($v | select(true) | parent?)) // .a) = 9",
        "((.c as $v | ($v | (select(true) | .b)? | parent(2))) // .a) = 9",
        "((.c.b as $v | ($v | first | parent)) // .a) = 9",
        // Outer-bound `$v`, outer `as` + `//`, `#6821` drain prefixes, and non-trackable prefixes.
        "(.c as $v | (($v.b | select(true) | parent(2)) // .a)) = 9",
        ".c.b as $v | (($v | select(true) | parent) // .a) = 9",
        ".c.b as $v | ($v | parent) = 9",
        ".c.b as $v | ($v | select(true) | parent) = 9",
        ".c.b as $v | ($v | select(true) | parent) |= 9",
        ".c.b as $v | ($v | select(true) | parent) += 9",
        ".c.b as $v | ($v | eval(\"parent\")) = 9",
        "((.c.b as $v | (select(true) | $v | select(true) | parent)) // .a) = 9",
        "((.c.b as $v | (select(false) | $v | parent)) // .a) = 9",
        "((.c.b as $v | (select(false) | $v | select(true) | parent)) // .a) = 9",
        "((.c.b as $v | ($v | select(false) | $v | parent)) // .a) = 9",
        "((.c.b as $v | (1 | $v | select(true) | parent)) // .a) = 9",
        "((.c.b as $v | ($v | (. + 1) | parent)) // .a) = 9",
        ".c.b as $v | (([1, 2] | $v | parent) // .a) = 9",
        ".c as $v | (([1, 2] | $v.b | parent(2)) // .a) = 9",
        ".c as $v | \"b\" as $k | (([1, 2] | $v[$k] | parent(2)) // .a) = 9",
        ".c as $v | (([1, 2] | ($v // 1) | .b | parent(2)) // .a) = 9",
        ".c as $v | (([1, 2] | ($v, 1) | .b | parent(2)) // .a) = 9",
        ".c as $v | ([1, 2] | ($v // 1) | .b | parent(2)) = 9",
        "(([1, 2] | (.c as $v | $v) | .b | parent(2)) // .a) = 9",
    ];
    for filter in refuse_cases {
        let (out, err, code) = run(filter, DOC)?;
        assert_eq!(code, 1, "{filter}: out={out:?} err={err:?}");
        assert_eq!(out, "", "{filter}");
        assert_ne!(err, "", "{filter}");
    }

    // Bare `first` on an empty-array variable target before `parent` also refuses loudly.
    let (out, err, code) = run(
        "((.c as $v | ($v | first | parent)) // .a) = 9",
        "a: 1\nc: []\n",
    )?;
    assert_eq!(code, 1, "empty-array bare first: out={out:?} err={err:?}");
    assert_eq!(out, "");
    assert_ne!(err, "");

    // Dynamic-key variable target with intervening `select(true)` before `parent(2)` refuses.
    let doc_k = "a: 1\nc: {b: 2}\nk: b\n";
    for filter in [
        "((.c as $v | ($v[.k] | select(true) | parent(2))) // .a) = 9",
        "((.c as $v | ($v[.k] | select(true) | parent(2))) // .a) |= 9",
    ] {
        let (out, err, code) = run(filter, doc_k)?;
        assert_eq!(code, 1, "{filter}: out={out:?} err={err:?}");
        assert_eq!(out, "", "{filter}");
        assert_ne!(err, "", "{filter}");
    }

    // `--jq-extensions` shapes (`//=`, `if parent`, `def p: parent`, `try`, `first(.)`, optional
    // var stage after a built collection) also refuse loudly.
    for filter in [
        "((.c.b as $v | ($v | select(true) | parent)) // .a) //= 9",
        ".c.b as $v | ($v | select(true) | parent) //= 9",
        "def p: parent; .c.b as $v | ($v | p) = 9",
        "((.c.b as $v | ($v | if parent then . else empty end)) // .a) = 9",
        "def p: parent; ((.c.b as $v | ($v | select(true) | p)) // .a) = 9",
        "def p: parent; ((.c.b as $v | ($v | select(p))) // .a) = 9",
        "def p: parent; ((.c.b as $v | ($v | if p then . else empty end)) // .a) = 9",
        "((.c as $v | ($v | try .b | parent(2))) // .a) = 9",
        "((.c.b as $v | ($v | first(.) | parent)) // .a) = 9",
        ".c as $v | (([1, 2] | ($v)? | .b | parent(2)) // .a) = 9",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JQ_EXT)?;
        assert_eq!(code, 1, "{filter}: out={out:?} err={err:?}");
        assert_eq!(out, "", "{filter}");
        assert_ne!(err, "", "{filter}");
    }
    Ok(())
}

/// `select(false)` ahead of `parent` drops the variable branch before `parent` runs (matching
/// pinned yq v4.53.3), unrelated comma siblings and built-collection `parent` keep working, and
/// jq mode stays untouched.
#[test]
fn var_rooted_parent_select_false_siblings_and_jq_controls_8951() -> Result<()> {
    // Live-verified against pinned yq v4.53.3: `select(false)` yields zero branches so `parent`
    // is never reached and `// .a` writes `.a = 9`.
    let doc_cases: &[(&str, &str)] = &[
        (
            "((.c.b as $v | ($v | select(false) | parent)) // .a) = 9",
            DOC_A9,
        ),
        (
            "((.c.b as $v | ($v | select(false) | parent)) // .a) |= 9",
            DOC_A9,
        ),
        (
            "((.c.b as $v | (select(false) | $v | select(false) | parent)) // .a) = 9",
            DOC_A9,
        ),
        ("(.c.b as $v | ($v | select(false) | parent)) = 9", DOC_JSON),
        (".c.b as $v | ($v | select(false) | parent) = 9", DOC_JSON),
        (
            "(.c.b as $v | ($v | select(false) | parent)) |= 9",
            DOC_JSON,
        ),
        // Built-collection `parent` through `select(true)` (and holding `$v` inside the array
        // constructor) stays unaffected, and `select(false)` falling back to a live `parent`
        // writes the live parent.
        (
            "(([1, 2] | .[0] | select(true) | parent) // .a) = 9",
            DOC_JSON,
        ),
        (
            "(([1, 2] | .[0] | select(true) | parent(2)) // .a) = 9",
            DOC_A9,
        ),
        (".c as $v | (([$v] | .[0] | parent) // .a) = 9", DOC_JSON),
        (
            "((.c.b as $v | ($v | select(false))) // (.c.b | parent)) = 5",
            "{\"a\":1,\"c\":5}\n",
        ),
    ];
    for (filter, expected) in doc_cases {
        let (out, err, code) = run(filter, DOC)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }

    // Unrelated comma siblings combining a var-rooted branch with a live `parent` keep working.
    let sibling_cases: &[(&str, &str)] = &[
        (
            "((.a as $y | .c | $y.b), (.c.b | parent)) = 5",
            "{\"a\":{\"b\":1},\"c\":5}\n",
        ),
        (
            "(.a as $y | ($y.b, (.c.b | parent))) = 5",
            "{\"a\":{\"b\":1},\"c\":5}\n",
        ),
        (
            "((.a as $y | ($y | select(true))), (.c.b | parent)) = 5",
            "{\"a\":{\"b\":1},\"c\":5}\n",
        ),
    ];
    for (filter, expected) in sibling_cases {
        let (out, err, code) = run(filter, MAP)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }

    // jq mode is strictly unaffected: `parent` in a path expression keeps its compile-time refusal.
    for filter in [
        "((.c.b as $v | ($v | select(true) | parent)) // .a) = 9",
        "(.c.b as $v | ($v | select(true) | parent)) = 9",
        "(.c.b as $v | ($v | select(true) | parent)) |= 9",
    ] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, DOC_JSON, &["-c"])?;
        assert_eq!(code, 3, "{filter}: {err}");
        assert_eq!(out, "", "{filter}");
        assert!(err.contains("parent is not supported"), "{filter}: {err}");
    }
    Ok(())
}
