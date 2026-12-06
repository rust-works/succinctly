//! #8438: yq evaluates a slice's bounds against the value being sliced: its `TRAVERSE_ARRAY`
//! hands each bound the traversed node as `.`, so over `a: [1, 2, 3]` `.a[(length - 2):]` is
//! `[2,3]` and `.a[.k:]` raises `cannot index array with 'k'`. `succinctly yq` read them against
//! the input of the whole expression, jq's rule, and answered `[1,2,3]`'s `.[3:]` and `[2]`.
//! The rule holds however the slice is written (after a path, a variable, a collection, a
//! parenthesised term, a `.[]` fan-out, another slice), for a read, `=`, `|=` and `del`, and under
//! `?` and `//`. A computed *index* key keeps jq's rule in yq too (`.a[(.k)]` reads the root's
//! `k`). Every row was captured from yq v4.53.3 (Homebrew, `-o=json -I=0`), and the jq-mode rows
//! from jq 1.7.1, which keeps the whole input as `.`.

use std::io::Write;
use std::process::Command;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr, spawn_with_signal_retry};

const MAP: &str = "a: [1, 2, 3]\nb: [4, 5, 6, 7]\nk: 1\ns: hello\nn: 2\n";
const NESTED: &str = "- [1, 2, 3]\n- [4, 5, 6, 7]\n";
const MAP_JSON: &str = "{\"a\":[1,2,3],\"b\":[4,5,6,7],\"k\":1,\"s\":\"hello\",\"n\":2}\n";

fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for (filter, doc, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Bounds that read the sliced array (`length`, `.[0]`), written after a path.
#[test]
fn a_slice_bound_reads_the_sliced_array_8438() -> Result<()> {
    check(&[
        (".a[(length - 2):]", MAP, "[2,3]\n"),
        (".a[:(length - 1)]", MAP, "[1,2]\n"),
        (".a[(length - 2):(length - 1)]", MAP, "[2]\n"),
        (".a[1:(length)]", MAP, "[2,3]\n"),
        (".a[(. | length) - 2:]", MAP, "[2,3]\n"),
        (".a[(.[0]):2]", MAP, "[2]\n"),
        (".a[.[0]:]", MAP, "[2,3]\n"),
        (".a[(.[0]):(.[1])]", MAP, "[2]\n"),
        (".a[(.[1]):]", MAP, "[3]\n"),
        (".a[(.[-1] - 2):]", MAP, "[2,3]\n"),
        (".a[(.[0] + .[1]):]", MAP, "[]\n"),
        (".s[(length - 2):]", MAP, "\"lo\"\n"),
        (".s[(length - 2):(length)]", MAP, "\"lo\"\n"),
        (".a[(length - 2):] | length", MAP, "2\n"),
        (".a[(length - 2):][0]", MAP, "2\n"),
        ("[.a[(length - 2):][]]", MAP, "[2,3]\n"),
        (".a[(length - 2):] as $x | $x", MAP, "[2,3]\n"),
        // The same slice at the root already read the sliced value, before and after.
        (".a | .[(length - 1):]", MAP, "[3]\n"),
        (".[(length - 2):]", NESTED, "[[1,2,3],[4,5,6,7]]\n"),
    ])
}

/// A bound that reads a variable sees the binding, and the rest of it the sliced array.
#[test]
fn a_slice_bound_reads_variables_as_bound_8438() -> Result<()> {
    check(&[
        (".k as $i | .a[$i:]", MAP, "[2,3]\n"),
        (".k as $i | .a[($i + 1):]", MAP, "[3]\n"),
        (".n as $n | .a[$n:]", MAP, "[3]\n"),
        (".k as $k | .a[(.[0] + $k):]", MAP, "[3]\n"),
        (".a as $x | .b[($x | length):]", MAP, "[7]\n"),
    ])
}

/// A slice of a slice reads the first slice's answer, and a slice after a variable, a collection,
/// a parenthesised term or `.` reads that value.
#[test]
fn a_nested_or_dotless_slice_reads_its_own_target_8438() -> Result<()> {
    check(&[
        (".a[1:][(length - 1):]", MAP, "[3]\n"),
        (".a[(length - 2):][(length - 1):]", MAP, "[3]\n"),
        (".b[1:(length)][(.[0] - 4):]", MAP, "[6,7]\n"),
        (".a[(.[0]):][(.[0]):]", MAP, "[]\n"),
        (".a as $x | $x[(length - 1):]", MAP, "[3]\n"),
        (".a as $x | $x[(.[0]):]", MAP, "[2,3]\n"),
        ("[1,2,3][(length - 1):]", MAP, "[3]\n"),
        ("([1,2,3])[(length - 1):]", MAP, "[3]\n"),
        ("(.a)[(length - 1):]", MAP, "[3]\n"),
        (".a.[(length - 1):]", MAP, "[3]\n"),
        (".[(length - 1):][0][(length - 2):]", NESTED, "[6,7]\n"),
    ])
}

/// Over a `.[]` fan-out or a union each element is the bounds' `.`.
#[test]
fn a_fanned_slice_reads_each_element_8438() -> Result<()> {
    check(&[
        (".[] | .[(length - 2):]", NESTED, "[2,3]\n[6,7]\n"),
        (".[] | .[(.[0]):]", NESTED, "[2,3]\n[]\n"),
        (".[][(length - 2):]", NESTED, "[2,3]\n[6,7]\n"),
        (".[][(.[0]):]", NESTED, "[2,3]\n[]\n"),
        ("map(.[(length - 2):])", NESTED, "[[2,3],[6,7]]\n"),
        (".[1][(length - 2):]", NESTED, "[6,7]\n"),
        (".[0][(.[1]):]", NESTED, "[3]\n"),
        ("(.a, .b) | .[(length - 2):]", MAP, "[2,3]\n[6,7]\n"),
        ("[.a, .b] | .[] | .[(length - 2):]", MAP, "[2,3]\n[6,7]\n"),
        ("[.a[], .b[]] | .[(length - 2):]", MAP, "[6,7]\n"),
    ])
}

/// yq's slice store leaves the document as it was, and its slice `del` removes the sliced node,
/// whatever the bounds: what the rule changes here is which bounds raise.
#[test]
fn a_slice_store_or_delete_reads_bounds_on_the_sliced_array_8438() -> Result<()> {
    let without_a = "{\"b\":[4,5,6,7],\"k\":1,\"s\":\"hello\",\"n\":2}\n";
    check(&[
        (".a[(length - 2):] = [\"x\"]", MAP, MAP_JSON),
        (".a[(length - 2):] |= [\"x\"]", MAP, MAP_JSON),
        (".a[(length - 2):] += [\"x\"]", MAP, MAP_JSON),
        (".a[(.[0]):2] = [\"x\"]", MAP, MAP_JSON),
        (".k as $i | .a[$i:] = [\"x\"]", MAP, MAP_JSON),
        ("with(.a[(length - 2):]; . = [\"x\"])", MAP, MAP_JSON),
        ("del(.a[(length - 2):])", MAP, without_a),
        ("del(.a[(.[0]):])", MAP, without_a),
        (".k as $i | del(.a[$i:])", MAP, without_a),
        (".[] |= .[(length - 2):]", NESTED, "[[2,3],[6,7]]\n"),
        (
            ".[][(length - 2):] = [\"x\"]",
            NESTED,
            "[[1,2,3],[4,5,6,7]]\n",
        ),
        ("del(.[][(length - 2):])", NESTED, "[]\n"),
    ])
}

/// A bound that names a field of the sliced array raises, as in yq, and neither `?` nor `//`
/// suppresses it. The text is jq's (`Cannot index array with string "k"`) where yq's is `cannot
/// index array with 'k'`: the recorded difference in wording of an array-key refusal.
#[test]
fn a_bound_naming_a_field_of_the_sliced_array_raises_8438() -> Result<()> {
    for (filter, key) in [
        (".a[.k:2]", "k"),
        (".a[(.n):]", "n"),
        (".a[(.k):]?", "k"),
        (".a[(.k):] // \"d\"", "k"),
        ("(.a[(.k):]) // \"d\"", "k"),
        (".a[(.k):] = [\"x\"]", "k"),
        ("del(.a[(.k):])", "k"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, MAP, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (
                "",
                format!("Error: Cannot index array with string \"{key}\"\n").as_str(),
                1
            ),
            "{filter}"
        );
    }
    Ok(())
}

/// `path`, `key` and `parent` of a computed-bound slice and of its elements, on the path-context
/// route, which re-slices each resolved pair.
#[test]
fn a_computed_slice_keeps_its_paths_8438() -> Result<()> {
    check(&[
        (".a[(length - 2):] | path", MAP, "[\"a\"]\n"),
        (
            "[.a[(length - 2):][] | path]",
            MAP,
            "[[\"a\",0],[\"a\",1]]\n",
        ),
        (".a[(length - 2):][0] | path", MAP, "[\"a\",0]\n"),
        (".k as $i | .a[$i:] | path", MAP, "[\"a\"]\n"),
        (".a[1:][(length - 1):] | path", MAP, "[\"a\"]\n"),
        (".a[(.[0]):] | key", MAP, "\"a\"\n"),
        ("[.a[(length - 2):][] | key]", MAP, "[0,1]\n"),
        ("[.a[(length - 2):][] | parent]", MAP, "[[2,3],[2,3]]\n"),
        (
            "[.[][(length - 2):][] | path]",
            NESTED,
            "[[0,0],[0,1],[1,0],[1,1]]\n",
        ),
        (".[1][(.[0] - 4):] | path", NESTED, "[1]\n"),
    ])
}

/// `del()` of a position the document does not hold looks at no bound, now that the slice is a
/// stage of its own (#4461's rule): the bound is neither counted nor evaluated, in yq and here,
/// however the slice is spelled. A held position still counts it.
#[test]
fn a_delete_of_an_absent_position_reads_no_bound_8438() -> Result<()> {
    let absent = "{\"b\":1}\n";
    check(&[
        ("del(.a[(0,1):2])", "b: 1\n", absent),
        ("del(.a | .[(0,1):2])", "b: 1\n", absent),
        ("del(.a[error(\"y\"):2])", "b: 1\n", absent),
        ("del(.a | .[error(\"y\"):2])", "b: 1\n", absent),
        (".a as $x | del(.a[(0,1):2])", "b: 1\n", absent),
        ("del(.[][(length - 1):])", "[[1, 2], [3]]\n", "[]\n"),
    ])?;
    for (filter, doc) in [
        ("del(.a[(0,1):2])", "a: [1, 2, 3]\n"),
        ("del(.a[(0,1):2])", "a: null\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", "Error: expected to find 1 number, got 2 instead\n", 1),
            "{filter} on {doc}"
        );
    }
    Ok(())
}

/// A computed index key keeps reading the expression's input in yq, as yq does.
#[test]
fn a_computed_index_key_still_reads_the_whole_input_8438() -> Result<()> {
    check(&[
        (".a[(.k)]", MAP, "2\n"),
        (".a[(length - 1)]", MAP, "null\n"),
    ])
}

/// jq mode keeps jq's rule: a bound reads the input of the whole expression.
#[test]
fn jq_mode_reads_a_slice_bound_against_the_whole_input_8438() -> Result<()> {
    for (filter, out) in [
        (".a[(length - 2):]", "[]\n"),
        (".a[.k:2]", "[2]\n"),
        (".a[:(length - 1)]", "[1,2,3]\n"),
        (".a[(.k):]?", "[2,3]\n"),
        (".a[1:][(length - 1):]", "[]\n"),
        (".a as $x | $x[(length - 1):]", "[]\n"),
        ("[1,2,3][(length - 1):]", "[]\n"),
        ("[.a, .b] | .[] | .[(length - 2):]", "[2,3]\n[6,7]\n"),
        (".s[(length - 4):]", "\"ello\"\n"),
        (
            ".a[(length - 4):] = [\"x\"]",
            "{\"a\":[1,\"x\"],\"b\":[4,5,6,7],\"k\":1,\"s\":\"hello\",\"n\":2}\n",
        ),
        (
            "del(.a[(length - 4):])",
            "{\"a\":[1],\"b\":[4,5,6,7],\"k\":1,\"s\":\"hello\",\"n\":2}\n",
        ),
    ] {
        let (output, code) = spawn_with_signal_retry(
            || {
                let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
                command.args(["jq", "-c", filter]);
                command
            },
            Some(MAP_JSON.as_bytes()),
        )?;
        assert_eq!(String::from_utf8(output.stdout)?, out, "{filter}");
        assert_eq!(code, 0, "{filter}");
    }
    Ok(())
}

/// A write, `del` or `with` through a variable's slice followed by a pipe changes nothing, exit 0,
/// as in yq: the slice is a fresh array with no place in the document. This raised `Invalid path
/// expression` while the chain was one nested stage of the pipe (#8441's review). `-i` leaves the
/// file byte for byte, comments and anchors included, as yq does.
#[test]
fn a_write_through_a_variables_slice_changes_nothing_8438() -> Result<()> {
    let doc = "a: [1,2,3,4]\nk: 1\nj: 1\n";
    let same = "{\"a\":[1,2,3,4],\"k\":1,\"j\":1}\n";
    check(&[
        (".k as $i | .a as $v | ($v[$i:] | .[0]) = 1", doc, same),
        (".k as $i | .a as $v | ($v[$i:] | .[0]) |= 1", doc, same),
        (".k as $i | .a as $v | del($v[$i:] | .[0])", doc, same),
        (
            ".k as $i | .a as $v | with($v[$i:] | .[0]; . = 1)",
            doc,
            same,
        ),
    ])?;
    let text = "# head\na: &x [1, 2, 3, 4] # line\nk: 1\nj: 1\nc: *x\n";
    for filter in [
        ".k as $i | .a as $v | ($v[$i:] | .[0]) = 1",
        ".k as $i | .a as $v | del($v[$i:] | .[0])",
    ] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{text}")?;
        let (_, stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
        assert_eq!(code, 0, "{filter}: {stderr}");
        assert_eq!(std::fs::read_to_string(file.path())?, text, "{filter}");
    }
    Ok(())
}

/// `parent` of a node below a computed slice's element reads that element, as in yq.
#[test]
fn parent_below_a_computed_slices_element_8438() -> Result<()> {
    check(&[(
        ".k as $i | .b[$i:][0].x | parent | length",
        "b: [{x: 1}, {x: 2}, {x: 3}]\nk: 1\n",
        "1\n",
    )])
}
