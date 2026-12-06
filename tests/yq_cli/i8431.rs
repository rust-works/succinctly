//! #8431: yq has no absent slice bound to read a `null` as. It hands every bound's scalar text to
//! `strconv.ParseInt`, so a `null` bound, written (`null`, `~`, `Null`, `NULL`, in parentheses or
//! not) or computed (`.[5]` past the end, a `null` variable), is refused for a read, a write, an
//! update and `del` alike, and neither `?` nor `//` suppresses it. `succinctly yq` read it as an
//! absent bound, as jq does. It now refuses it with the text it already gives a non-numeric bound
//! (`Array/string slice indices must be integers`), where yq's own is `strconv.ParseInt: parsing
//! "null": invalid syntax`: the recorded difference in wording of
//! `docs/compliance/yq/limitations.md`. Every row was captured from yq v4.53.3 (Homebrew,
//! `-o=json -I=0`); jq mode keeps reading a `null` bound as an absent one.

use std::process::Command;

use anyhow::Result;

use crate::{run_yq_stdin_with_stderr, spawn_with_signal_retry};

const ARRAY: &str = "[1, 2, 3]\n";
const NESTED: &str = "a: [1, 2, 3]\nn: null\nk: 1\n";
const REFUSED: &str = "Error: Array/string slice indices must be integers\n";

/// Each refused in yq (`strconv.ParseInt: parsing "null"` or the spelling it was given).
#[test]
fn a_null_slice_bound_is_refused_8431() -> Result<()> {
    for (filter, doc) in [
        (".[null:2]", ARRAY),
        (".[~:2]", ARRAY),
        (".[Null:2]", ARRAY),
        (".[NULL:2]", ARRAY),
        (".[1:null]", ARRAY),
        (".[1:~]", ARRAY),
        (".[null:null]", ARRAY),
        (".[~:~]", ARRAY),
        (".[(null):2]", ARRAY),
        (".[(~):2]", ARRAY),
        (".[1:(null)]", ARRAY),
        (".[null:2] | length", ARRAY),
        (".[null:2]?", ARRAY),
        ("(.[null:2]) // \"d\"", ARRAY),
        (".a[null:2]", NESTED),
        // Computed: an index past the end, and a variable.
        (".[(.[5]):2]", ARRAY),
        (".[1:(.[5])]", ARRAY),
        (".[(.[5]):(.[5])]", ARRAY),
        ("null as $n | .[$n:2]", ARRAY),
        (".[0:(.[5])] | length", ARRAY),
        // Writes, updates and deletions.
        (".[null:2] = [\"x\"]", ARRAY),
        (".[null:2] |= [\"x\"]", ARRAY),
        (".[1:null] = [\"x\"]", ARRAY),
        (".a[null:2] = [\"x\"]", NESTED),
        (".[(.[5]):2] = [\"x\"]", ARRAY),
        (".[(.[5]):2] |= [\"x\"]", ARRAY),
        ("del(.[null:2])", ARRAY),
        ("del(.[1:null])", ARRAY),
        ("del(.[(.[5]):2])", ARRAY),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", REFUSED, 1),
            "{filter}"
        );
    }
    Ok(())
}

/// Integer bounds, an absent one and a computed integer slice as before, as in yq.
#[test]
fn an_integer_or_absent_slice_bound_is_unchanged_8431() -> Result<()> {
    for (filter, out) in [
        (".[0:2]", "[1,2]\n"),
        (".[:2]", "[1,2]\n"),
        (".[1:]", "[2,3]\n"),
        (".[-1:]", "[3]\n"),
        (".[(.[0] - 1):2]", "[1,2]\n"),
        // yq's slice store and `del` leave the array as it was.
        (".[0:2] = [\"x\"]", "[1,2,3]\n"),
        ("del(.[1:2])", "[1,2,3]\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, ARRAY, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// The open side of a computed slice is no bound at all, not a `null` one: `path`, `key` and
/// `parent` re-slice each resolved pair on the path-context route, which must not read that side
/// as a refused `null` (#8437's review). Captured from yq v4.53.3; `key` and `parent` of a slice
/// print nothing there.
#[test]
fn an_open_side_of_a_computed_slice_is_not_a_null_bound_8431() -> Result<()> {
    for (filter, doc, out) in [
        (".[(1+0):] | path", "[10,20,30]\n", "[]\n"),
        ("[.[(1+0):] | path]", "[10,20,30]\n", "[[]]\n"),
        (".[:(1+1)] | path", "[10,20,30]\n", "[]\n"),
        ("1 as $x | .[$x:] | path", "[10,20,30]\n", "[]\n"),
        (".[(1+0):][] | path", "[10,20,30]\n", "[0]\n[1]\n"),
        (".a[(1+0):] | path", "a: [10,20,30]\n", "[\"a\"]\n"),
        (".[(1+0):] | key", "[10,20,30]\n", ""),
        (".[:(1+1)] | key", "[10,20,30]\n", ""),
        (".[(1+0):] | parent", "[10,20,30]\n", ""),
        ("1 as $x | .[$x:] | parent", "[10,20,30]\n", ""),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, "", 0),
            "{filter}"
        );
    }
    // A `null` a bound expression produced is still refused there.
    for filter in [".[null:] | path", ".[(.[5]):] | path", ".[1:(.[5])] | key"] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, "[10,20,30]\n", &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", REFUSED, 1),
            "{filter}"
        );
    }
    Ok(())
}

/// jq mode reads a `null` bound as an absent one, as jq 1.7.1 does.
#[test]
fn jq_mode_keeps_a_null_slice_bound_absent_8431() -> Result<()> {
    for (filter, out) in [
        (".[null:2]", "[1,2]\n"),
        (".[1:null]", "[2,3]\n"),
        (".[(.[5]):2]", "[1,2]\n"),
        ("null as $n | .[$n:2]", "[1,2]\n"),
    ] {
        let (output, code) = spawn_with_signal_retry(
            || {
                let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
                command.args(["jq", "-c", filter]);
                command
            },
            Some(b"[1,2,3]"),
        )?;
        assert_eq!(String::from_utf8(output.stdout)?, out, "{filter}");
        assert_eq!(code, 0, "{filter}");
    }
    Ok(())
}
