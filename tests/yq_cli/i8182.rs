//! #8182: yq's lexer reads the null literal in any case, so `Null`, `NULL` and `nULL` are `null`
//! (`succinctly yq` raised `Null/0 is not defined`). As an object key each keeps its text where a
//! `~` key does (#8125): a filter that only reads and builds, with literal computed keys. A bracket
//! key is named by its text, as `.m[~]` is (#8107). Every yq answer here was captured from yq
//! v4.53.3.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin, run_yq_stdin_with_stderr};

/// `(args, filter, input, yq's output)`.
const ROWS: &[(&[&str], &str, &str, &str)] = &[
    (
        &["-o=json", "-I0"],
        "{(Null): 1}",
        "a: 1\n",
        "{\"Null\":1}\n",
    ),
    (&[], "{(Null): 1}", "a: 1\n", "Null: 1\n"),
    (
        &["-o=json", "-I0"],
        "{(NULL): 1}",
        "a: 1\n",
        "{\"NULL\":1}\n",
    ),
    (&[], "{(NULL): 1}", "a: 1\n", "NULL: 1\n"),
    (&["-o=json", "-I0"], "{Null: 1}", "a: 1\n", "{\"Null\":1}\n"),
    (&[], "{NULL: 1}", "a: 1\n", "NULL: 1\n"),
    (
        &["-o=json", "-I0"],
        "{(Null): 1, (null): 2}",
        "a: 1\n",
        "{\"Null\":1,\"null\":2}\n",
    ),
    (
        &[],
        "{(Null): 1, (null): 2}",
        "a: 1\n",
        "Null: 1\nnull: 2\n",
    ),
    (
        &[],
        "{(NULL): 1, (Null): 2}",
        "a: 1\n",
        "NULL: 1\nNull: 2\n",
    ),
    (
        &["-o=json", "-I0"],
        "{(Null): 1, (~): 2}",
        "a: 1\n",
        "{\"Null\":1,\"~\":2}\n",
    ),
    (&[], "{(Null): 1, (~): 2}", "a: 1\n", "Null: 1\n~: 2\n"),
    (
        &["-o=json", "-I0"],
        "{(Null, NULL): 1}",
        "a: 1\n",
        "{\"Null\":1}\n{\"NULL\":1}\n",
    ),
    (&[], "{(Null, NULL): 1}", "a: 1\n", "Null: 1\nNULL: 1\n"),
    (
        &["-o=json", "-I0"],
        "{(Null): .x, (NULL): 2, (~): 3}",
        "x: 1\n",
        "{\"Null\":1,\"NULL\":2,\"~\":3}\n",
    ),
    (&[], "[{(Null): 1}]", "a: 1\n", "- Null: 1\n"),
    (&[], "{\"o\": {(Null): 1}}", "a: 1\n", "o:\n  Null: 1\n"),
    (&[], ".x | {(NULL): .}", "x: 1\n", "NULL: 1\n"),
    (&[], "{(Null: 1)}", "a: 1\n", "Null: 1\n"),
    (&[], "{((NULL)): 1}", "a: 1\n", "NULL: 1\n"),
    (
        &["-o=json", "-I0"],
        "{(nULL): 1}",
        "a: 1\n",
        "{\"nULL\":1}\n",
    ),
    (
        &["-o=json", "-I0"],
        "{(Null): 1, \"Null\": 2}",
        "a: 1\n",
        "{\"Null\":2}\n",
    ),
    (
        &["-o=json", "-I0"],
        "{\"NULL\": 0, (NULL): 1}",
        "a: 1\n",
        "{\"NULL\":1}\n",
    ),
    (
        &["ea", "-o=json", "-I0"],
        "{(Null): 1}",
        "a: 1\n",
        "{\"Null\":1}\n",
    ),
    (&["-o=json", "-I0"], "Null", "a: 1\n", "null\n"),
    (&["-o=json", "-I0"], "NULL", "a: 1\n", "null\n"),
    (&["-o=json", "-I0"], "nULL", "a: 1\n", "null\n"),
    (
        &["-o=json", "-I0"],
        "[Null, NULL, null, ~]",
        "a: 1\n",
        "[null,null,null,null]\n",
    ),
    (&[], "Null == null", "a: 1\n", "true\n"),
    (&[], "NULL == ~", "a: 1\n", "true\n"),
    (&[], "Null | type", "a: 1\n", "!!null\n"),
    (&[], "NULL | tag", "a: 1\n", "!!null\n"),
    (
        &["-o=json", "-I0"],
        "{\"a\": Null}",
        "a: 1\n",
        "{\"a\":null}\n",
    ),
    (&[], "[Null] | length", "a: 1\n", "1\n"),
    (&[], "Null // 3", "a: 1\n", "3\n"),
    (&[], ".[Null]", "{\"Null\": 1, \"null\": 2}\n", "1\n"),
    (&[], ".[NULL]", "{\"Null\": 1, \"null\": 2}\n", "null\n"),
    (&[], ".[(Null)]", "{\"Null\": 1, \"null\": 2}\n", "1\n"),
    (
        &["-o=json", "-I0"],
        ".a = Null",
        "x: 1\n",
        "{\"x\":1,\"a\":null}\n",
    ),
    (&[], "Null | .a", "a: 1\n", "null\n"),
];

/// `(args, filter, input, succinctly's output)` where yq answers otherwise: the value prints as
/// `null` in YAML, a key outside the read-and-build rule is `null`, as a `~` key's is, and a key in
/// another case is printed without yq's `!!null` tag.
const RECORDED_ROWS: &[(&[&str], &str, &str, &str)] = &[
    // yq: "Null\n"
    (&[], "Null", "a: 1\n", "null\n"),
    // yq: "- NULL\n"
    (&[], "[NULL]", "a: 1\n", "- null\n"),
    // yq: "[null]\n"
    (
        &["-o=json", "-I0"],
        "{(Null): 1} | keys",
        "a: 1\n",
        "[\"null\"]\n",
    ),
    // yq: "2\n"
    (&[], "{(Null): 1, (null): 2} | length", "a: 1\n", "1\n"),
    // yq: "!!null nULL: 1\n"
    (&[], "{(nULL): 1}", "a: 1\n", "nULL: 1\n"),
    // yq: "Null\n"
    (&[], "\"\\(Null)\"", "a: 1\n", "null\n"),
    // yq: "1\n3\n"
    (
        &[],
        ".m[Null, NULL]",
        "m:\n  Null: 1\n  NULL: 3\n",
        "null\nnull\n",
    ),
    // yq: "m:\n  Null: 7\n"
    (&["-n"], ".m[Null] = 7", "", "m:\n  \"Null\": 7\n"),
    // yq: "\"Null\": 2\n"
    (&[], "{(Null): 1, \"Null\": 2}", "a: 1\n", "Null: 2\n"),
];

fn assert_prints(rows: &[(&[&str], &str, &str, &str)]) -> Result<()> {
    for &(args, filter, input, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{args:?} {filter} on {input:?}"
        );
    }
    Ok(())
}

#[test]
fn null_in_any_case_is_the_null_literal_8182() -> Result<()> {
    assert_prints(ROWS)
}

#[test]
fn recorded_differences_8182() -> Result<()> {
    assert_prints(RECORDED_ROWS)
}

/// jq has no `Null`: it stays an undefined function there.
#[test]
fn jq_mode_is_unchanged_8182() -> Result<()> {
    for filter in ["Null", "{(NULL): 1}", ".[Null]"] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, "null", &["-c"])?;
        assert_eq!((stdout.as_str(), code), ("", 3), "{filter}");
        assert!(stderr.contains("/0 is not defined"), "{filter}: {stderr}");
    }
    Ok(())
}

/// Like `~`, a spelled null takes no postfix and no arguments: yq answers `bad expression` for
/// `Null.a`, `NULL[0]`, `nULL[]` and `Null(1)`, and its lexer refuses `Null?`.
#[test]
fn a_spelled_null_takes_no_postfix_8182() -> Result<()> {
    for (args, filter) in [
        (&[][..], "Null.a"),
        (&[], "NULL[0]"),
        (&[], "nULL[]"),
        (&[], "Null(1)"),
        (&[], "Null?"),
        (&["-n"], "NuLl.a"),
    ] {
        let (stdout, _, code) = run_yq_stdin_with_stderr(filter, "a: 1\n", args)?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{args:?} {filter}");
    }
    Ok(())
}
