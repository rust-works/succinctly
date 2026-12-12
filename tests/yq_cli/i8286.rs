//! #8286: after a stage that matched nothing, yq evaluates comparisons (`==`, `!=`, `<`, `<=`,
//! `>`, `>=`) and `and`/`or` whenever their left operand re-emits and answers something, with a
//! non-re-emitting right operand reading as empty (`3 == key` is `false`, `null == key` is `true`,
//! `true or key` is `true`, `false or key` is `false`, `true and key` is `false`).
//!
//! Previously `yq_stage_can_reemit` and `yq_empty_context_reemit` required both operands to
//! re-emit, so `|=` (and plain pipes, `map_values`, `with_entries`, `map`, `del`) skipped the
//! stage when only the left operand re-emitted. A left operand that reads the empty context
//! (`key == 3`, `key or true`) or empties on its own (`(1 | select(false)) == 3`,
//! `(1 | select(false)) or true`) still yields nothing, as does arithmetic (`3 + key`, `3 - key`,
//! `3 * key`, `3 / key`, `3 % key`).
//!
//! Every yq row is captured from yq v4.53.3 (`-o=json -I0`). `succinctly jq` is unchanged.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_files, run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "a: 1\n";
const PAIR: &str = "a: 1\nb: 2\n";
const LIST: &str = "a: [1, 2]\n";

fn rows(input: &str, args: &[&str], cases: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in cases {
        let (stdout, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(stdout, *expected, "{filter}");
    }
    Ok(())
}

/// The issue's rows and all six comparison operators with a re-emitting left operand and an empty
/// right operand on `|=`, `=`, `with(.a; . |= ...)` and standalone pipes.
#[test]
fn comparison_with_reemitting_left_after_empty_stage_8286() -> Result<()> {
    rows(
        DOC,
        &["-o=json", "-I0"],
        &[
            // Issue #8286 repros.
            (".a |= (select(false) | (3 == key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (true or key))", "{\"a\":true}\n"),
            // All six comparison operators with non-null left and empty right (`key` / `.`).
            (".a |= (select(false) | (3 != key))", "{\"a\":true}\n"),
            (".a |= (select(false) | (3 < key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (3 <= key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (3 > key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (3 >= key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (3 == .))", "{\"a\":false}\n"),
            (".a |= (select(false) | (3 != .))", "{\"a\":true}\n"),
            (".a |= (select(false) | (3 < .))", "{\"a\":false}\n"),
            (".a |= (select(false) | (3 <= .))", "{\"a\":false}\n"),
            (".a |= (select(false) | (3 > .))", "{\"a\":false}\n"),
            (".a |= (select(false) | (3 >= .))", "{\"a\":false}\n"),
            // `null` on the left: `==` is `true`, `!=` and ordering comparisons are `false`.
            (".a |= (select(false) | (null == key))", "{\"a\":true}\n"),
            (".a |= (select(false) | (null != key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (null < key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (null <= key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (null > key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (null >= key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (null == .))", "{\"a\":true}\n"),
            // Matching the target's actual key or value still compares against empty, not target.
            (".a |= (select(false) | (\"a\" == key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (\"a\" != key))", "{\"a\":true}\n"),
            (".a |= (select(false) | (1 == .))", "{\"a\":false}\n"),
            (".a |= (select(false) | (1 != .))", "{\"a\":true}\n"),
            (".a |= (select(false) | (3 == path))", "{\"a\":false}\n"),
            (".a |= (select(false) | (3 == parent))", "{\"a\":false}\n"),
            (
                ".a |= (select(false) | (3 == parent(1)))",
                "{\"a\":false}\n",
            ),
            (
                ".a |= (select(false) | ([\"a\"] == path))",
                "{\"a\":false}\n",
            ),
            // Non-literal re-emitting left operands.
            (".a |= (select(false) | ([1] == key))", "{\"a\":false}\n"),
            (
                ".a |= (select(false) | ({\"k\": 1} == key))",
                "{\"a\":false}\n",
            ),
            (
                ".a |= (select(false) | ((1 + 2) == key))",
                "{\"a\":false}\n",
            ),
            (
                ".a |= (select(false) | ((select(false) | 3) == key))",
                "{\"a\":false}\n",
            ),
            (".a |= (select(false) | (now == key))", "{\"a\":false}\n"),
            (
                ".a |= (select(false) | (\"a\\(.)\" == key))",
                "{\"a\":false}\n",
            ),
            (
                ".a |= (select(false) | ((. as $x | 3) == key))",
                "{\"a\":false}\n",
            ),
            (
                ".a |= (select(false) | (([] | length) == key))",
                "{\"a\":false}\n",
            ),
            (
                ".a |= (select(false) | (([1] | .[0]) == key))",
                "{\"a\":true}\n",
            ),
            (
                ".a as $v | .a |= (select(false) | ($v == key))",
                "{\"a\":false}\n",
            ),
            // Plain `=`, `with(.a; . |= ...)`, and standalone pipes agree.
            (".a = (select(false) | (3 == key))", "{\"a\":false}\n"),
            (".a = (select(false) | (\"a\" == key))", "{\"a\":false}\n"),
            (
                "with(.a; . |= (select(false) | (3 == key)))",
                "{\"a\":false}\n",
            ),
            ("select(false) | (3 == key)", "false\n"),
            ("select(false) | (3 != key)", "true\n"),
            ("select(false) | (null == key)", "true\n"),
            ("select(false) | (null <= key)", "false\n"),
            ("select(false) | ((1, null) == key)", "false\ntrue\n"),
            ("select(false) | (3 == (key, 3))", "true\n"),
            ("select(false) | (3 == (key, 4))", "false\n"),
            ("select(false) | ((key, 3) == key)", "false\n"),
            ("select(false) | ((key, null) == key)", "true\n"),
            (
                "select(false) | (((1 | select(true)) | (null, 3)) == key)",
                "true\nfalse\n",
            ),
        ],
    )
}

/// Boolean operators `and` / `or` after an empty stage with a re-emitting left operand and an
/// empty right operand, including short-circuiting and truthy/falsy scalars.
#[test]
fn boolean_with_reemitting_left_after_empty_stage_8286() -> Result<()> {
    rows(
        DOC,
        &["-o=json", "-I0"],
        &[
            (".a |= (select(false) | (true or key))", "{\"a\":true}\n"),
            (".a |= (select(false) | (false or key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (true and key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (false and key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (true or .))", "{\"a\":true}\n"),
            (".a |= (select(false) | (false or .))", "{\"a\":false}\n"),
            (".a |= (select(false) | (true and .))", "{\"a\":false}\n"),
            (".a |= (select(false) | (false and .))", "{\"a\":false}\n"),
            (".a |= (select(false) | (1 or key))", "{\"a\":true}\n"),
            (".a |= (select(false) | (0 or key))", "{\"a\":true}\n"),
            (".a |= (select(false) | (null or key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (\"\" or key))", "{\"a\":true}\n"),
            (".a |= (select(false) | ([1] or key))", "{\"a\":true}\n"),
            (".a |= (select(false) | ([1] and key))", "{\"a\":false}\n"),
            (".a |= (select(false) | (now or key))", "{\"a\":true}\n"),
            (".a |= (select(false) | (now and key))", "{\"a\":false}\n"),
            (
                ".a as $v | .a |= (select(false) | ($v or key))",
                "{\"a\":true}\n",
            ),
            (
                ".a as $v | .a |= (select(false) | ($v and key))",
                "{\"a\":false}\n",
            ),
            (
                ".a |= (select(false) | (true or error(\"e\")))",
                "{\"a\":true}\n",
            ),
            (
                ".a |= (select(false) | (false and error(\"e\")))",
                "{\"a\":false}\n",
            ),
            ("select(false) | (true or key)", "true\n"),
            ("select(false) | (false or key)", "false\n"),
            ("select(false) | (true and key)", "false\n"),
            ("select(false) | (false and key)", "false\n"),
            ("select(false) | ((true, false) or key)", "true\nfalse\n"),
            ("select(false) | ((true, false) and key)", "false\nfalse\n"),
            (
                "select(false) | (((1 | select(true)) | (false, true)) or key)",
                "false\ntrue\n",
            ),
            ("select(false) | (true or error(\"e\"))", "true\n"),
            ("select(false) | (false and error(\"e\"))", "false\n"),
            ("select(false) | (3 == key) | not", "true\n"),
            (".a |= (select(false) | (3 == key) | not)", "{\"a\":true}\n"),
            (
                ".a |= (select(false) | (true or key) | not)",
                "{\"a\":false}\n",
            ),
        ],
    )?;
    for filter in [
        "select(false) | (false or error(\"e\"))",
        "select(false) | (true and error(\"e\"))",
        "select(false) | (3 == error(\"e\"))",
        "select(false) | (error(\"e\") == key)",
        "select(false) | (((1 | error(\"e\")), (2 | select(true))) == key)",
        ".a |= (select(false) | (false or error(\"e\")))",
        ".a |= (select(false) | (true and error(\"e\")))",
        ".a |= (select(false) | (3 == error(\"e\")))",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I0"])?;
        assert_eq!(code, 1, "{filter}");
        assert_eq!(stdout, "", "{filter}");
        assert_eq!(stderr, "Error: e\n", "{filter}");
    }
    Ok(())
}

/// An empty-reading left operand, a left operand that empties on its own, and arithmetic with an
/// empty operand all still yield nothing (write nothing on `|=`).
#[test]
fn empty_left_and_arithmetic_still_yield_nothing_8286() -> Result<()> {
    rows(
        DOC,
        &["-o=json", "-I0"],
        &[
            // Empty-reading left operand + literal right operand.
            (".a |= (select(false) | (key == 3))", "{\"a\":1}\n"),
            (".a |= (select(false) | (key != 3))", "{\"a\":1}\n"),
            (".a |= (select(false) | (key < 3))", "{\"a\":1}\n"),
            (".a |= (select(false) | (key <= 3))", "{\"a\":1}\n"),
            (".a |= (select(false) | (key > 3))", "{\"a\":1}\n"),
            (".a |= (select(false) | (key >= 3))", "{\"a\":1}\n"),
            (".a |= (select(false) | (. == 3))", "{\"a\":1}\n"),
            (".a |= (select(false) | (key == null))", "{\"a\":1}\n"),
            (".a |= (select(false) | (key or true))", "{\"a\":1}\n"),
            (".a |= (select(false) | (key or false))", "{\"a\":1}\n"),
            (".a |= (select(false) | (key and true))", "{\"a\":1}\n"),
            (".a |= (select(false) | (key and false))", "{\"a\":1}\n"),
            (
                ".a |= (select(false) | (key == error(\"e\")))",
                "{\"a\":1}\n",
            ),
            (
                ".a |= (select(false) | (key or error(\"e\")))",
                "{\"a\":1}\n",
            ),
            (
                ".a |= (select(false) | (key and error(\"e\")))",
                "{\"a\":1}\n",
            ),
            // Both empty.
            (".a |= (select(false) | (key == key))", "{\"a\":1}\n"),
            (".a |= (select(false) | (. == .))", "{\"a\":1}\n"),
            (".a |= (select(false) | (key or key))", "{\"a\":1}\n"),
            (".a |= (select(false) | (key and key))", "{\"a\":1}\n"),
            // Left operand that re-emits and then empties on its own.
            (
                ".a |= (select(false) | ((1 | select(false)) == key))",
                "{\"a\":1}\n",
            ),
            (
                ".a |= (select(false) | ((1 | select(false)) == 3))",
                "{\"a\":1}\n",
            ),
            (
                ".a |= (select(false) | ((1 | select(false)) or true))",
                "{\"a\":1}\n",
            ),
            (
                ".a |= (select(false) | ((1 | select(false)) and false))",
                "{\"a\":1}\n",
            ),
            (
                ".a |= (select(false) | ((1 | select(false)) == error(\"e\")))",
                "{\"a\":1}\n",
            ),
            // A later re-emitting stage still runs when the guarded left emptied.
            (
                ".a |= (select(false) | ((1 | select(false)) == key) | 9)",
                "{\"a\":9}\n",
            ),
            (
                ".a |= (select(false) | ((1 | select(false)) or true) | 9)",
                "{\"a\":9}\n",
            ),
            // Arithmetic with an empty operand stays empty.
            (".a |= (select(false) | (3 + key))", "{\"a\":1}\n"),
            (".a |= (select(false) | (3 - key))", "{\"a\":1}\n"),
            (".a |= (select(false) | (3 * key))", "{\"a\":1}\n"),
            (".a |= (select(false) | (3 / key))", "{\"a\":1}\n"),
            (".a |= (select(false) | (3 % key))", "{\"a\":1}\n"),
            (".a |= (select(false) | (key + 3))", "{\"a\":1}\n"),
            // Standalone pipe equivalents.
            ("select(false) | (key == 3)", ""),
            ("select(false) | (key or true)", ""),
            ("select(false) | (key and false)", ""),
            ("select(false) | ((1 | select(false)) == 3)", ""),
            ("select(false) | ((1 | select(false)) == key)", ""),
            ("select(false) | ((1 | select(false)) or true)", ""),
            ("select(false) | ((1 | select(false)) and false)", ""),
            ("select(false) | (((1 | select(false)) == 2) // 9)", ""),
            ("select(false) | ((3 == (1 | select(false))) // 9)", "9\n"),
            (
                "select(false) | ((true and (1 | select(false))) // 9)",
                "9\n",
            ),
            ("select(false) | (3 + key)", ""),
            ("select(false) | (3 - key)", ""),
        ],
    )
}

/// Multi-target updates, `map_values`, `with_entries`, `map`, `del`, compound expressions,
/// multi-stage pipes, `--eval-all` and `-i`.
#[test]
fn collections_builtins_del_and_modes_8286() -> Result<()> {
    rows(
        PAIR,
        &["-o=json", "-I0"],
        &[
            (
                ".[] |= (select(. == 99) | (3 == key))",
                "{\"a\":false,\"b\":false}\n",
            ),
            (
                ".[] |= (select(. == 1) | (3 == key))",
                "{\"a\":false,\"b\":false}\n",
            ),
            (
                ".[] |= (select(false) | (true or key))",
                "{\"a\":true,\"b\":true}\n",
            ),
            (".[] |= (select(false) | (key == 3))", "{\"a\":1,\"b\":2}\n"),
            (
                "map_values(select(false) | (3 == key))",
                "{\"a\":false,\"b\":false}\n",
            ),
            (
                "map_values(select(false) | (true or key))",
                "{\"a\":true,\"b\":true}\n",
            ),
            (
                "map_values(select(false) | (key == 3))",
                "{\"a\":1,\"b\":2}\n",
            ),
            (
                "map_values(select(false) | (3 == key) | (4 != key))",
                "{\"a\":true,\"b\":true}\n",
            ),
            (
                "map_values(select(false) | (3 == key) | select(false) | (4 != key))",
                "{\"a\":true,\"b\":true}\n",
            ),
            ("map(select(key == \"zz\") | 1 | (4 != key))", "[true]\n"),
            (
                "map(select(key == \"zz\") | (3 == key) | select(false) | (4 != key))",
                "[true]\n",
            ),
            (
                "with_entries(select(false) | {\"key\": \"z\", \"value\": (3 == key)})",
                "{\"z\":false,\"z\":false}\n",
            ),
            // `del()` stops at a parentless boolean emitted after an empty stage.
            (
                "del(.a, (select(false) | (3 == key)))",
                "{\"a\":1,\"b\":2}\n",
            ),
            ("del((select(false) | (3 == key)), .a)", "{\"b\":2}\n"),
            (
                "del(.a, (select(false) | (true or key)))",
                "{\"a\":1,\"b\":2}\n",
            ),
            ("del(.a, (select(false) | (key == 3)))", "{\"b\":2}\n"),
            (
                "del(.a, (select(false) | ((1 | select(false)) == key)))",
                "{\"b\":2}\n",
            ),
            (
                "del(.a, (select(false) | (3 == key) | select(false)))",
                "{\"b\":2}\n",
            ),
        ],
    )?;
    rows(
        LIST,
        &["-o=json", "-I0"],
        &[
            (".a |= map(select(false) | (3 == key))", "{\"a\":[false]}\n"),
            (
                ".a[] |= (select(. == 1) | (3 == key))",
                "{\"a\":[false,false]}\n",
            ),
            (
                ".a[] |= (select(false) | (null == key))",
                "{\"a\":[true,true]}\n",
            ),
            (
                ".a[] |= (select(false) | (false or key))",
                "{\"a\":[false,false]}\n",
            ),
        ],
    )?;
    // Compound expressions and multi-stage pipes around `3 == key` / `true or key`.
    rows(
        DOC,
        &["-o=json", "-I0"],
        &[
            ("select(false) | {\"k\": (3 == key)}", "{\"k\":false}\n"),
            ("select(false) | {\"k\": (true or key)}", "{\"k\":true}\n"),
            ("select(false) | \"x\\(3 == key)\"", "\"xfalse\"\n"),
            ("select(false) | \"x\\(true or key)\"", "\"xtrue\"\n"),
            ("select(false) | ((3 == key) // 5)", "5\n"),
            ("select(false) | with_dtf(\"2006\"; 3 == key)", "false\n"),
            (
                ".a |= (select(false) | (3 == key) | . == false)",
                "{\"a\":true}\n",
            ),
            (".a |= (select(false) | (3 == key) | key)", "{\"a\":1}\n"),
            (
                ".a |= (select(false) | (3 == key) | (4 != key))",
                "{\"a\":true}\n",
            ),
            (".a |= (select(false) | 1 | (4 != key))", "{\"a\":true}\n"),
            (
                ".a |= (select(false) | 1 | (\"a\" == key))",
                "{\"a\":false}\n",
            ),
            (
                ".a |= (select(false) | (3 == key) | select(false) | (4 != key))",
                "{\"a\":true}\n",
            ),
            ("[select(false) | (3 == key)]", "[false]\n"),
            ("[select(false) | (key == 3)]", "[]\n"),
        ],
    )?;
    // `+=` raises because `1 + false` is a type error in yq; `error(3 == key)` raises `false`.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        ".a += (select(false) | (3 == key))",
        DOC,
        &["-o=json", "-I0"],
    )?;
    assert_eq!(code, 1);
    assert_eq!(stdout, "");
    assert_ne!(stderr, "");
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr("select(false) | error(3 == key)", DOC, &["-o=json", "-I0"])?;
    assert_eq!(code, 1);
    assert_eq!(stdout, "");
    assert_eq!(stderr, "Error: false\n");
    // `--eval-all` over two documents.
    rows(
        "a: 1\n---\na: 2\n",
        &["--eval-all", "-o=json", "-I0"],
        &[
            ("select(false) | (3 == key)", "false\n"),
            ("select(false) | (true or key)", "true\n"),
            ("select(false) | (key == 3)", ""),
            (
                ".a |= (select(false) | (3 == key))",
                "{\"a\":false}\n{\"a\":false}\n",
            ),
            (
                ".a |= (select(false) | (true or key))",
                "{\"a\":true}\n{\"a\":true}\n",
            ),
            (
                ".a |= (select(false) | (key == 3))",
                "{\"a\":1}\n{\"a\":2}\n",
            ),
        ],
    )?;
    // `-i` in-place write.
    let mut file = NamedTempFile::new()?;
    writeln!(file, "a: 1")?;
    let (_, stderr, code) = run_yq_files(
        ".a |= (select(false) | (3 == key))",
        &[file.path()],
        &["-i"],
    )?;
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(std::fs::read_to_string(file.path())?, "a: false\n");
    Ok(())
}

/// `succinctly jq` is unchanged (verified against `/usr/bin/jq` 1.7.1): jq's pipe loops zero
/// times over an empty stage, and `|=` deletes a target whose filter produces nothing.
#[test]
fn jq_is_unchanged_8286() -> Result<()> {
    for (filter, expected) in [
        (".a |= (select(false) | (3 == .))", "{}\n"),
        (".a |= (select(false) | (true or .))", "{}\n"),
        ("select(false) | (3 == .)", ""),
        ("select(false) | (true or .)", ""),
    ] {
        let (stdout, code) = run_jq_stdin(filter, "{\"a\":1}\n", &["-c"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(stdout, expected, "{filter}");
    }
    Ok(())
}
