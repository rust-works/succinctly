//! #8444: yq hands every slice bound's scalar text to its `parseInt` (`getSliceNumber`,
//! `pkg/yqlib/operator_slice.go`) whatever the node's tag, so a string bound whose text that reads
//! (`"1"`, `"-1"`, `"+1"`, `"0x1"`, `"0o2"`, `"0_1"`, `"01"`, a `!!str 1` node) slices as the
//! integer, on an array or a string, for a read, `=`, `|=` and `del` alike. `succinctly yq`
//! refused every string bound with `Array/string slice indices must be integers`. Text `parseInt`
//! refuses still raises that, where yq's own words are `strconv.ParseInt: parsing "x": invalid
//! syntax`: the recorded difference in wording of `docs/compliance/yq/limitations.md`. Every row was
//! captured from yq v4.53.3 (Homebrew, `-o=json -I=0`); jq mode refuses every string bound, as jq
//! 1.7.1 does.

use std::process::Command;

use anyhow::Result;

use crate::{run_yq_stdin_with_stderr, spawn_with_signal_retry};

const NESTED: &str = "a: [1, 2, 3]\n";
const KEYED: &str = "a: [1, 2, 3]\nk: \"1\"\n";
const REFUSED: &str = "Error: Array/string slice indices must be integers\n";

fn yq_json(filter: &str, doc: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])
}

/// A string bound `parseInt` reads slices as its integer.
#[test]
fn a_numeric_string_slice_bound_slices_8444() -> Result<()> {
    for (filter, doc, out) in [
        (".a[\"1\":]", NESTED, "[2,3]\n"),
        (".a[(\"1\"):]", NESTED, "[2,3]\n"),
        (".a[:\"2\"]", NESTED, "[1,2]\n"),
        (".a[\"0\":\"2\"]", NESTED, "[1,2]\n"),
        (".a[\"-1\":]", NESTED, "[3]\n"),
        (".a[\"+1\":]", NESTED, "[2,3]\n"),
        (".a[\"0x1\":]", NESTED, "[2,3]\n"),
        (".a[\"0X2\":]", NESTED, "[3]\n"),
        (".a[\"0o2\":]", NESTED, "[3]\n"),
        (".a[\"0_1\":]", NESTED, "[2,3]\n"),
        (".a[\"01\":]", NESTED, "[2,3]\n"),
        (".[\"1\":]", "[1, 2, 3]\n", "[2,3]\n"),
        (".a[\"1\":][\"1\":]", NESTED, "[3]\n"),
        ("[.a[\"1\":][]]", NESTED, "[2,3]\n"),
        // A variable, a quoted scalar and a `!!str`-tagged one.
        ("\"1\" as $i | .a[$i:]", NESTED, "[2,3]\n"),
        ("\"2\" as $i | .a[:$i]", NESTED, "[1,2]\n"),
        (".k as $i | .a[$i:]", KEYED, "[2,3]\n"),
        (
            ".b as $i | .a[$i:]",
            "a: [1, 2, 3]\nb: !!str 1\n",
            "[2,3]\n",
        ),
        // A string target.
        (".s[\"1\":]", "s: hello\n", "\"ello\"\n"),
        ("\"-2\" as $i | .s[$i:]", "s: hello\n", "\"lo\"\n"),
        // A null or mapping target answers an empty sequence, as with an integer bound.
        (".a[\"1\":]", "a: null\n", "[]\n"),
        (".a[\"1\":]", "a: {x: 1}\n", "[]\n"),
        // The fused reads and path context.
        (".a[\"1\":] | length", NESTED, "2\n"),
        (".k as $i | .a[$i:] | length", KEYED, "2\n"),
        (".k as $i | .a[$i:][0]", KEYED, "2\n"),
        (".k as $i | .a[$i:] | .[0]", KEYED, "2\n"),
        (".a[\"1\":][0] | path", NESTED, "[\"a\",0]\n"),
        ("\"1\" as $i | .a[$i:][0] | path", NESTED, "[\"a\",0]\n"),
        (".a[\"1\":] | key", NESTED, "\"a\"\n"),
    ] {
        assert_eq!(
            yq_json(filter, doc)?,
            (out.into(), String::new(), 0),
            "{filter}"
        );
    }
    Ok(())
}

/// A literal string bound takes the literal integer's route (#8455's review): a slice of an alias
/// is empty, and the slice keeps its elements' comments and anchor marks, as `.a[1:]` does.
#[test]
fn a_literal_numeric_string_bound_is_the_literal_integer_8444() -> Result<()> {
    let alias = "x: &x [1, 2, 3]\ny: *x\n";
    for (filter, out) in [
        (".y[\"1\":]", "[]\n"),
        (".y[\"1\":][0]", "null\n"),
        (".y[1:]", "[]\n"),
    ] {
        assert_eq!(
            yq_json(filter, alias)?,
            (out.into(), String::new(), 0),
            "{filter}"
        );
    }
    let marked = "a:\n  - 1 # one\n  - &t 2 # two\n  - *t\n";
    for filter in [".a[\"1\":]", ".a[1:]"] {
        assert_eq!(
            run_yq_stdin_with_stderr(filter, marked, &[])?,
            ("- &t 2 # two\n- *t\n".into(), String::new(), 0),
            "{filter}"
        );
    }
    // `path` names the numeric descriptor, as for the integer (`--jq-extensions`).
    for filter in ["path(.a[\"1\":])", "path(.a[1:])"] {
        assert_eq!(
            run_yq_stdin_with_stderr(filter, NESTED, &["--jq-extensions", "-o=json", "-I=0"])?,
            (
                "[\"a\",{\"start\":1,\"end\":null}]\n".into(),
                String::new(),
                0
            ),
            "{filter}"
        );
    }
    Ok(())
}

/// A write or `del` through such a slice does what it does through an integer one in yq: `del`
/// removes the sliced node, and `=` and `|=` leave the document as it was.
#[test]
fn a_write_through_a_numeric_string_slice_bound_8444() -> Result<()> {
    for (filter, doc, out) in [
        ("del(.a[\"1\":])", NESTED, "{}\n"),
        ("del(.a[\"0\":\"1\"])", NESTED, "{}\n"),
        (".k as $i | del(.a[$i:])", KEYED, "{\"k\":\"1\"}\n"),
        (".a[\"1\":] = [\"x\"]", NESTED, "{\"a\":[1,2,3]}\n"),
        (".a[\"1\":] |= [\"x\"]", NESTED, "{\"a\":[1,2,3]}\n"),
        (
            ".k as $i | .a[$i:] = [\"x\"]",
            KEYED,
            "{\"a\":[1,2,3],\"k\":\"1\"}\n",
        ),
    ] {
        assert_eq!(
            yq_json(filter, doc)?,
            (out.into(), String::new(), 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Text `parseInt` refuses is still refused, `?` included (yq: `strconv.ParseInt: parsing "x":
/// invalid syntax`, or `value out of range`).
#[test]
fn a_string_slice_bound_parse_int_refuses_is_refused_8444() -> Result<()> {
    for filter in [
        ".a[\"1.5\":]",
        ".a[\"1.0\":]",
        ".a[\"x\":]",
        ".a[\"\":]",
        ".a[\" 1\":]",
        ".a[\"0b1\":]",
        ".a[\"-0x1\":]",
        ".a[\"99999999999999999999\":]",
        ".a[\"x\":]?",
        ".a[:\"x\"]",
        "\"x\" as $i | .a[$i:]",
        ".a[\"x\":] = [\"y\"]",
        "del(.a[\"x\":])",
    ] {
        assert_eq!(
            yq_json(filter, NESTED)?,
            (String::new(), REFUSED.into(), 1),
            "{filter}"
        );
    }
    Ok(())
}

/// jq mode refuses every string bound, as jq 1.7.1 does.
#[test]
fn jq_mode_refuses_a_numeric_string_slice_bound_8444() -> Result<()> {
    for filter in [".[\"1\":]", "\"1\" as $i | .[$i:]", ".[:\"2\"]"] {
        let (output, code) = spawn_with_signal_retry(
            || {
                let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
                command.args(["jq", "-c", filter]);
                command
            },
            Some(b"[1,2,3]"),
        )?;
        assert_eq!(String::from_utf8(output.stdout)?, "", "{filter}");
        let stderr = String::from_utf8(output.stderr)?;
        assert!(
            stderr.ends_with("): Array/string slice indices must be integers\n"),
            "{filter}: {stderr}"
        );
        assert_eq!(code, 5, "{filter}");
    }
    Ok(())
}
