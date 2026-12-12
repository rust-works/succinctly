//! #8489: navigating below an alias element of a slice in yq mode.
//!
//! 1. Path through an alias element continues from the anchor's document position (both present
//!    and absent children, parenthesized sub-pipes, leading `select(...)` filters, nested aliases,
//!    root-sequence slices, and `--eval-all`), while the alias node itself keeps its slice
//!    position.
//! 2. Slicing an alias element of a slice reads the alias node's own empty content (`[]`), matching
//!    `.l[1] | .[1:]` without a slice above it, across chained slices, `.[]`, `?`, string/map/seq
//!    aliases, negative-index errors, and `--eval-all`, while non-alias and anchored sequence
//!    elements inside a slice keep their own elements.
//!
//! Every expected output was captured live from Homebrew `yq` v4.53.3 (`-o=json -I=0`).

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_stdin_with_stderr;

/// `SEQ` document of `tests/yq_cli/i8444_slice_member.rs`: `a[0]` is `&one {p: 1}` on line 4,
/// `a[2]` is `*one` on line 7.
const SEQ: &str = "k: 1\nj: 3\na: &arr\n  - &one {p: 1} # line of one\n  # head of two\n  - two # line of two\n  - *one # line of alias\n  - !!str 3 # tagged\n  - [3, 4]\n  # foot of a\nc: *arr\n";

/// `al.yaml` of #8489: `b: &s [1, 2] # sc` / `l: [0, *s, 3]` / `m: {x: 1, y: 2, z: 3}` in block
/// style.
const AL: &str = "b: &s\n  - 1\n  - 2 # sc\nl:\n  - 0\n  - *s\n  - 3\nm:\n  x: 1\n  y: 2\n  z: 3\n";

/// Nested alias (`&a` -> `*a` inside `&b` -> `*b` as an element of `l`).
const NESTED_ALIAS: &str = "a: &a\n  p: 1\nb: &b\n  q: *a\nl:\n  - 0\n  - *b\n";

/// Two-document root sequence whose third element aliases the first.
const ROOT_SEQ: &str = "- &one {p: 1}\n- 0\n- *one\n---\n- &two {p: 2}\n- 0\n- *two\n";

/// Two-document root sequence whose second element aliases a sequence.
const ROOT_SEQ_ARR: &str = "- &s [10, 20, 30]\n- *s\n---\n- &t [40, 50, 60]\n- *t\n";

/// Sequence containing a string alias element.
const STR_ALIAS: &str = "s: &s \"abcdef\"\nl:\n  - 0\n  - *s\n";

/// Sequence containing a mapping alias element.
const MAP_ALIAS: &str = "b: &m\n  x: 1\n  y: 2\nl:\n  - 0\n  - *m\n  - 3\n";

/// Non-alias and anchored sequence elements inside a slice (controls: must still slice to `[2]`).
const NON_ALIAS: &str = "l:\n  - 0\n  - [1, 2]\n  - 3\n";
const ANCHORED_ELEM: &str = "l:\n  - 0\n  - &s [1, 2]\n  - 3\n";

/// Mapping with an integer key holding an anchor referenced by an alias element of `l`.
const INT_KEY_ANCHOR: &str = "1: &one\n  p: 1\n  2: two\nl:\n  - 0\n  - *one\n";

/// Duplicate mapping keys shadowing the anchor's key (same and disjoint child keys, last-wins
/// control, and nested children).
const DUP_SHADOW_SAME: &str = "x: &first\n  p: 1\nx:\n  p: 2\nl:\n  - 0\n  - *first\n";
const DUP_SHADOW_DIFF: &str = "x: &first\n  p: 1\nx:\n  q: 2\nl:\n  - 0\n  - *first\n";
const DUP_SHADOW_LAST: &str = "x:\n  p: 2\nx: &second\n  p: 1\nl:\n  - 0\n  - *second\n";
const DUP_SHADOW_NESTED: &str =
    "x: &first\n  a:\n    b: 1\nx:\n  a:\n    b: 2\nl:\n  - 0\n  - *first\n";

/// Sequence whose third element aliases a sequence, for testing `.[key]` after `select(key == 1)`.
const IDX_KEY: &str = "b: &s\n  - 10\n  - 20\n  - 30\nl:\n  - 0\n  - 1\n  - *s\n";

/// Complex (sequence and mapping) YAML keys holding an anchor.
const COMPLEX_SEQ_KEY: &str = "? [1, 2]\n: &a\n  p: 1\nl:\n  - 0\n  - *a\n";
const COMPLEX_MAP_KEY: &str = "? {k: 1}\n: &a\n  p: 1\nl:\n  - 0\n  - *a\n";

fn yq_json(filter: &str, input: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, input, &["-o=json", "-I=0"])
}

fn ea_json(filter: &str, input: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, input, &["ea", "-o=json", "-I=0"])
}

#[test]
fn path_through_alias_element_of_slice_follows_anchor_8489() -> Result<()> {
    for (doc, filter, expected) in [
        // Headline #8489 path case and non-slice control.
        (
            SEQ,
            ".a[1:] | .[1] | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (SEQ, ".a[2] | .p | [path, line]", "[[\"a\",0,\"p\"],4]\n"),
        // Chained navigation, iteration, and `select(...)` gates.
        (SEQ, ".a[1:][1].p | [path, line]", "[[\"a\",0,\"p\"],4]\n"),
        (
            SEQ,
            ".a[1:] | .[] | .p? | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[] | select(kind == \"alias\") | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[] | select(key == 1) | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[] | select(key == 1) | (.p | [path, line])",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[] | select(key == 1) | select(kind == \"alias\") | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        // At the alias node itself, path and parent stay at the slice position.
        (SEQ, ".a[1:] | .[1] | [path, line]", "[[\"a\",1],7]\n"),
        (SEQ, ".a[2] | [path, line]", "[[\"a\",2],7]\n"),
        (SEQ, ".a[1:] | .[1] | parent | path", "[\"a\"]\n"),
        (SEQ, ".a[1:] | .[1] | .. | [path, line]", "[[\"a\",1],7]\n"),
        // Below the alias, `key` and `parent` reflect the anchor's position and node.
        (SEQ, ".a[1:] | .[1] | .p | key", "\"p\"\n"),
        (SEQ, ".a[1:] | .[1] | .p | parent | path", "[\"a\",0]\n"),
        (
            SEQ,
            ".a[1:] | .[1] | .p | parent | [path, line, anchor, alias, kind]",
            "[[\"a\",0],4,\"one\",\"\",\"map\"]\n",
        ),
        // Computed index, negative index, chained slices, and parenthesized sub-pipes.
        (
            SEQ,
            "1 as $i | .a[1:] | .[$i] | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[-3] | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[0:][1:] | .[1] | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[0:] | .[1:] | .[1] | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[1] | (.p | [path, line])",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[1:][1] | (.p | [path, line])",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[(1+0):] | .[1] | (.p | [path, line])",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[(1+0)] | (.p | [path, line])",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[1] | [., (.p | path), path]",
            "[{\"p\":1},[\"a\",0,\"p\"],[\"a\",1]]\n",
        ),
        // Absent children below an alias also continue from the anchor's path and parent.
        (
            SEQ,
            ".a[1:] | .[1] | .missing | [path, line]",
            "[[\"a\",0,\"missing\"],0]\n",
        ),
        (
            SEQ,
            ".a[2] | .missing | [path, line]",
            "[[\"a\",0,\"missing\"],0]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[1] | .missing | parent | [path, line]",
            "[[\"a\",0],4]\n",
        ),
        (
            SEQ,
            ".a[2] | .missing | parent | [path, line]",
            "[[\"a\",0],4]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[1] | .[\"m\" + \"iss\"] | [path, line]",
            "[[\"a\",0,\"miss\"],0]\n",
        ),
        (AL, ".l[1:] | .[0] | .[0] | [path, line]", "[[\"b\",0],2]\n"),
        (AL, ".l[1:] | .[0] | .[9] | [path, line]", "[[\"b\",9],0]\n"),
        // Integer-keyed anchor.
        (
            INT_KEY_ANCHOR,
            ".l[1:] | .[0] | .p | [path, line]",
            "[[1,\"p\"],2]\n",
        ),
        (
            INT_KEY_ANCHOR,
            ".l[1:] | .[0] | .[2] | [path, line]",
            "[[1,2],3]\n",
        ),
        (
            INT_KEY_ANCHOR,
            ".l[1:] | .[0] | .missing | [path, line]",
            "[[1,\"missing\"],0]\n",
        ),
        // Nested aliases (`&a` -> `*a` inside `&b` -> `*b`).
        (
            NESTED_ALIAS,
            ".l[1:] | .[0] | .q | [path, line, kind, alias]",
            "[[\"b\",\"q\"],4,\"alias\",\"a\"]\n",
        ),
        (
            NESTED_ALIAS,
            ".l[1:] | .[0] | .q | .p | [path, line]",
            "[[\"a\",\"p\"],2]\n",
        ),
        (
            NESTED_ALIAS,
            ".l[1:] | .[0].q.p | [path, line]",
            "[[\"a\",\"p\"],2]\n",
        ),
        (
            NESTED_ALIAS,
            ".l[1:] | .[0] | .q | .missing | [path, line]",
            "[[\"a\",\"missing\"],0]\n",
        ),
        // Root-sequence slices: alias itself stays detached (`di == 0`), stepping below re-attaches.
        (
            ROOT_SEQ,
            ".[1:] | .[1] | [path, line, document_index]",
            "[[1],3,0]\n[[1],7,0]\n",
        ),
        (
            ROOT_SEQ,
            ".[1:] | .[1] | .p | [path, line, document_index]",
            "[[0,\"p\"],1,0]\n[[0,\"p\"],5,1]\n",
        ),
        (
            ROOT_SEQ,
            ".[1:] | .[1] | .missing | [path, line, document_index]",
            "[[0,\"missing\"],0,0]\n[[0,\"missing\"],0,1]\n",
        ),
        (
            ROOT_SEQ_ARR,
            ".[1:] | .[0] | .[0] | [path, line, document_index]",
            "[[0,0],1,0]\n[[0,0],4,1]\n",
        ),
        (
            ROOT_SEQ_ARR,
            ".[1:] | .[0] | .[9] | [path, line, document_index]",
            "[[0,9],0,0]\n[[0,9],0,1]\n",
        ),
        // Dereference steps reading slice position metadata (`key`, `parent`).
        (IDX_KEY, ".l[1:] | .[] | select(key == 1) | .[key]", "20\n"),
        (
            IDX_KEY,
            ".l[1:] | .[] | select(key == 1) | .[key] | [., path, line]",
            "[20,[\"b\",1],3]\n",
        ),
        (
            IDX_KEY,
            ".l[1:] | .[] | select(key == 1) | .[key]? | [., path, line]",
            "[20,[\"b\",1],3]\n",
        ),
        (
            IDX_KEY,
            ".l[1:] | .[] | select(key == 1) | .[key + 1] | [., path, line]",
            "[30,[\"b\",2],4]\n",
        ),
        (
            IDX_KEY,
            ".l[1:] | .[] | select(key == 1) | .[(path | length) - 1]",
            "20\n",
        ),
        (
            IDX_KEY,
            ".l[1:] | .[] | select(key == 1) | .[(path | length) - 1] | [., path, line]",
            "[20,[\"b\",1],3]\n",
        ),
        (
            ROOT_SEQ_ARR,
            ".[1:] | .[] | select(key == 0) | .[key] | [., path, line]",
            "[10,[0,0],1]\n[40,[0,0],4]\n",
        ),
        // Duplicate mapping keys and complex mapping keys in plain mode.
        (
            DUP_SHADOW_SAME,
            ".l[1:] | .[0] | .p | [., path, line]",
            "[1,[\"x\",\"p\"],2]\n",
        ),
        (
            DUP_SHADOW_SAME,
            ".l[1] | .p | [., path, line]",
            "[1,[\"x\",\"p\"],2]\n",
        ),
        (
            DUP_SHADOW_DIFF,
            ".l[1:] | .[0] | .p | [., path, line]",
            "[1,[\"x\",\"p\"],2]\n",
        ),
        (
            COMPLEX_SEQ_KEY,
            ".l[1:] | .[0] | .p | [path, line]",
            "[[\"\",\"p\"],3]\n",
        ),
        (
            COMPLEX_MAP_KEY,
            ".l[1:] | .[0] | .p | [path, line]",
            "[[\"\",\"p\"],3]\n",
        ),
    ] {
        let (stdout, stderr, code) = yq_json(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn slice_of_alias_element_of_slice_is_empty_8489() -> Result<()> {
    for (doc, filter, expected) in [
        // Headline #8489 slice-of-alias-element cases and non-slice control.
        (AL, ".l[1:] | .[0][1:]", "[]\n"),
        (AL, ".l[1] | .[1:]", "[]\n"),
        (AL, ".l[1:] | .[0] | .[1:] | [key, length]", "[0,0]\n"),
        (
            AL,
            ".l[1:] | .[0][1:] | [path, key, length]",
            "[[\"l\",0],0,0]\n",
        ),
        // Pipe, chain, optional, computed, and chained-slice spellings.
        (AL, ".l[1:][0][1:]", "[]\n"),
        (AL, ".l[1:] | .[0] | .[1:]", "[]\n"),
        (AL, ".l[1:] | .[0][1:][0]", "null\n"),
        (AL, ".l[1:] | .[0][1:] | .[0]", "null\n"),
        (AL, ".l[1:] | .[0][1:] | length", "0\n"),
        (AL, ".l[1:] | .[0][1:] | .[]", ""),
        (AL, ".l[1:] | .[0][1:][]", ""),
        (AL, ".l[1:] | .[] | .[1:]", "[]\n[]\n"),
        (AL, ".l[1:] | .[][1:]", "[]\n[]\n"),
        (AL, ".l[1:] | .[]?[1:]", "[]\n[]\n"),
        (AL, ".l[0:][1:] | .[][1:]", "[]\n[]\n"),
        (AL, ".l[0:][1:] | .[]?[1:]", "[]\n[]\n"),
        (AL, ".l[1:] | .[0] | length", "0\n"),
        (AL, ".l[1:] | .[0][(1+0):]", "[]\n"),
        (AL, ".l[1:] | .[0] | .[(1+0):]", "[]\n"),
        (AL, ".l[(1+0):] | .[0][1:]", "[]\n"),
        (AL, ".l[1:] | .[(0+0)][1:]", "[]\n"),
        (AL, ".l[1:] | .[(0+0)] | .[1:]", "[]\n"),
        (AL, "0 as $i | .l[1:] | .[$i][1:]", "[]\n"),
        (AL, "0 as $i | .l[1:] | .[$i] | .[1:]", "[]\n"),
        (AL, ".l[0:][1:] | .[0][1:]", "[]\n"),
        (AL, ".l[0:] | .[1:] | .[0][1:]", "[]\n"),
        (AL, ".l[0:] | .[1:] | .[0] | .[1:]", "[]\n"),
        (AL, ".l[0:][1:] | .[0]?[1:]", "[]\n"),
        (AL, ".l[1:] | .[0][1:]?", "[]\n"),
        (AL, ".l[1:]? | .[0][1:]", "[]\n"),
        (AL, ".l[1:] | .[0]?[1:]", "[]\n"),
        (AL, ".l[1:]? | .[][1:]", "[]\n[]\n"),
        (AL, ".l[1:]? | .[] | .[1:]", "[]\n[]\n"),
        (AL, ".l[0:]? | .[1:] | .[0][1:]", "[]\n"),
        (AL, ".l[0:]? | .[1:] | .[][1:]", "[]\n[]\n"),
        (AL, ".l[0:] | .[1:]? | .[0][1:]", "[]\n"),
        (AL, ".l[0:][1:]? | .[0][1:]", "[]\n"),
        (AL, ".l | .[1:]? | .[][1:]", "[]\n[]\n"),
        (AL, ".l | .[1:]? | .[]?[1:]", "[]\n[]\n"),
        (AL, ".l[0:] | .[(1+0):] | .[0][1:]", "[]\n"),
        (AL, ".l[0:] | .[1:] | .[(0+0)][1:]", "[]\n"),
        (AL, ".l[0:] | .[1:]? | .[(0+0)]?[1:]", "[]\n"),
        (AL, ".l[0:]? | .[(1+0):]? | .[(0+0)]?[1:]", "[]\n"),
        (AL, ".l[0:]? | .[(length - 1):] | .[0][1:]", "[]\n"),
        (AL, ".l[0:] | .[1:] | .[\"bad\"]?", ""),
        (AL, ".m[1:]? | .[][1:]", "[]\n\"\"\n"),
        (AL, ".l[1:] | .[-2][1:]", "[]\n"),
        (AL, ".l[1:] | (.[0][1:])", "[]\n"),
        (AL, ".l[1:] | (.[0] | .[1:])", "[]\n"),
        (AL, "(.l[1:]) | .[0][1:]", "[]\n"),
        (AL, "[.l[1:] | .[0][1:]]", "[[]]\n"),
        // String, mapping, and root-sequence alias elements.
        (STR_ALIAS, ".l[1:] | .[0][1:3]", "[]\n"),
        (STR_ALIAS, ".l[1:] | .[0] | .[1:3]", "[]\n"),
        (STR_ALIAS, ".l[1:] | .[0][1:3] | length", "0\n"),
        (
            STR_ALIAS,
            ".l[1:] | .[0] | .[1:3] | [path, key, length]",
            "[[\"l\",0],0,0]\n",
        ),
        (MAP_ALIAS, ".l[1:] | .[0][1:]", "[]\n"),
        (MAP_ALIAS, ".l[1:] | .[0] | .[1:]", "[]\n"),
        (ROOT_SEQ_ARR, ".[1:] | .[0][1:]", "[]\n[]\n"),
        // Controls: non-alias and anchored sequence elements inside a slice keep their elements.
        (NON_ALIAS, ".l[1:] | .[0][1:]", "[2]\n"),
        (NON_ALIAS, ".l[1:][0][1:]", "[2]\n"),
        (NON_ALIAS, ".l[1:] | .[][1:]", "[2]\n[]\n"),
        (ANCHORED_ELEM, ".l[1:] | .[0][1:]", "[2]\n"),
        (ANCHORED_ELEM, ".l[1:][0][1:]", "[2]\n"),
    ] {
        let (stdout, stderr, code) = yq_json(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter}"
        );
    }

    // Negative index on empty alias slice raises against array size 0 (matching yq v4.53.3).
    let (stdout, stderr, code) = yq_json(".l[1:] | .[0][1:][-1]", AL)?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("", "Error: index [-1] out of range, array size is 0\n", 1)
    );

    // Out-of-range negative index on the outer slice still raises against the outer slice length.
    let (stdout, stderr, code) = yq_json(".l[1:] | .[-9][1:]", AL)?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("", "Error: index [-9] out of range, array size is 2\n", 1)
    );

    // `.l[1:] | .[0] | keys` raises on the unexploded alias element just like `.l[1] | keys`.
    let keys_slice = yq_json(".l[1:] | .[0] | keys", AL)?;
    let keys_plain = yq_json(".l[1] | keys", AL)?;
    assert_eq!(keys_slice.2, 1);
    assert_eq!(keys_slice, keys_plain);

    // Erroring slice bound under `?` still raises in yq mode (matching yq v4.53.3).
    let (_, _, bad_bound_code) = yq_json(".l[0:] | .[\"bad\":]? | .[0]", AL)?;
    assert_eq!(bad_bound_code, 1);
    Ok(())
}

#[test]
fn eval_all_slice_alias_element_path_and_slice_8489() -> Result<()> {
    for (doc, filter, expected) in [
        // Path through alias element under `--eval-all` (with and without `line`).
        (
            SEQ,
            ".a[1:] | .[1] | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (SEQ, ".a[1:][1].p | [path, line]", "[[\"a\",0,\"p\"],4]\n"),
        (
            SEQ,
            ".a[1:] | .[1].p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[1] | (.p | [path, line])",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (SEQ, ".a[2] | .p | [path, line]", "[[\"a\",0,\"p\"],4]\n"),
        (SEQ, ".a[1:] | .[1] | .p | path", "[\"a\",0,\"p\"]\n"),
        (SEQ, ".a[1:] | .[1] | .p | parent | path", "[\"a\",0]\n"),
        (
            SEQ,
            ".a[1:] | .[1] | .missing | [path, line]",
            "[[\"a\",0,\"missing\"],0]\n",
        ),
        (
            SEQ,
            ".a[1:] | .[1] | .missing | path",
            "[\"a\",0,\"missing\"]\n",
        ),
        (SEQ, ".a[1:] | .[1] | [path, line]", "[[\"a\",1],7]\n"),
        (
            SEQ,
            ".a[1:] | .[-3] | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        // Nested aliases and root-sequence slices under `--eval-all`.
        (
            NESTED_ALIAS,
            ".l[1:] | .[0] | .q | .p | [path, line]",
            "[[\"a\",\"p\"],2]\n",
        ),
        (
            NESTED_ALIAS,
            ".l[1:] | .[0] | .q | .missing | [path, line]",
            "[[\"a\",\"missing\"],0]\n",
        ),
        (
            ROOT_SEQ,
            ".[1:] | .[1] | .p | [path, line, document_index]",
            "[[0,\"p\"],1,0]\n[[0,\"p\"],5,1]\n",
        ),
        (
            ROOT_SEQ,
            ".[1:] | .[1] | .p | [path, document_index]",
            "[[0,\"p\"],0]\n[[0,\"p\"],1]\n",
        ),
        (
            ROOT_SEQ,
            ".[1:] | .[1] | .missing | [path, line, document_index]",
            "[[0,\"missing\"],0,0]\n[[0,\"missing\"],0,1]\n",
        ),
        (
            ROOT_SEQ_ARR,
            ".[1:] | .[0] | .[0] | [path, line, document_index]",
            "[[0,0],1,0]\n[[0,0],4,1]\n",
        ),
        (
            ROOT_SEQ_ARR,
            ".[1:] | .[0] | .[9] | [path, line, document_index]",
            "[[0,9],0,0]\n[[0,9],0,1]\n",
        ),
        // Slice of an alias element of a slice under `--eval-all`.
        (AL, ".l[1:] | .[0][1:]", "[]\n"),
        (AL, ".l[1:][0][1:]", "[]\n"),
        (AL, ".l[1:] | .[0] | .[1:]", "[]\n"),
        (AL, ".l[1:] | .[0] | .[1:] | [key, length]", "[0,0]\n"),
        (AL, ".l[1:] | .[0][1:][0]", "null\n"),
        (AL, ".l[1:] | .[0][1:] | .[0]", "null\n"),
        (AL, ".l[1:] | .[][1:]", "[]\n[]\n"),
        (AL, ".l[0:][1:] | .[0][1:]", "[]\n"),
        (AL, ".l[0:] | .[1:] | .[0][1:]", "[]\n"),
        (AL, ".l[1:]? | .[][1:]", "[]\n[]\n"),
        (AL, ".l[1:]? | .[] | .[1:]", "[]\n[]\n"),
        (AL, ".l[0:]? | .[1:] | .[0][1:]", "[]\n"),
        (AL, ".l[0:]? | .[1:] | .[][1:]", "[]\n[]\n"),
        (AL, ".l[0:] | .[1:]? | .[0][1:]", "[]\n"),
        (AL, ".l[0:][1:]? | .[0][1:]", "[]\n"),
        (AL, ".l | .[1:]? | .[][1:]", "[]\n[]\n"),
        (AL, ".l | .[1:]? | .[]?[1:]", "[]\n[]\n"),
        (AL, ".l[0:] | .[(1+0):] | .[0][1:]", "[]\n"),
        (AL, ".l[0:] | .[1:] | .[(0+0)][1:]", "[]\n"),
        (AL, ".l[0:] | .[1:]? | .[(0+0)]?[1:]", "[]\n"),
        (AL, ".l[0:]? | .[(1+0):]? | .[(0+0)]?[1:]", "[]\n"),
        (AL, ".l[1:] | .[0][(1+0):]", "[]\n"),
        (AL, ".l[1:] | .[(0+0)][1:]", "[]\n"),
        (AL, ".l[1:] | .[0] | length", "0\n"),
        (STR_ALIAS, ".l[1:] | .[0][1:3]", "[]\n"),
        (MAP_ALIAS, ".l[1:] | .[0][1:]", "[]\n"),
        (ROOT_SEQ_ARR, ".[1:] | .[0][1:]", "[]\n[]\n"),
        // Controls under `--eval-all`.
        (NON_ALIAS, ".l[1:] | .[0][1:]", "[2]\n"),
        (ANCHORED_ELEM, ".l[1:] | .[0][1:]", "[2]\n"),
        // Non-alias element in an alias-bearing document, and `*` inside a string without aliases.
        (
            SEQ,
            ".a[:1] | .[0] | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        (
            "note: \"a * b\"\na:\n  - {p: 1}\n  - {p: 2}\n",
            ".a[1:] | .[0] | .p | [path, line]",
            "[[\"a\",0,\"p\"],4]\n",
        ),
        // Integer key on an aliased mapping under `--eval-all` (keys stringify in the reindexed
        // copy, while the anchor hop still lands on the anchored mapping's entry).
        (
            INT_KEY_ANCHOR,
            ".l[1:] | .[0] | .[2] | [path, line]",
            "[[\"1\",\"2\"],3]\n",
        ),
        // Duplicate mapping keys shadowing the anchor under `--eval-all`: value and line come
        // from the anchored entry while path/key/parent still follow the anchor's path.
        (
            DUP_SHADOW_SAME,
            ".l[1:] | .[0] | .p | [., path, line]",
            "[1,[\"x\",\"p\"],2]\n",
        ),
        (
            DUP_SHADOW_SAME,
            ".l[1] | .p | [., path, line]",
            "[1,[\"x\",\"p\"],2]\n",
        ),
        (
            DUP_SHADOW_SAME,
            ".l[1:] | .[0] | .p | [., parent | path, key]",
            "[1,[\"x\"],\"p\"]\n",
        ),
        (
            DUP_SHADOW_SAME,
            ".l[1:] | .[0] | .p | parent | .p | [., path, line]",
            "[1,[\"x\",\"p\"],2]\n",
        ),
        (
            DUP_SHADOW_SAME,
            ".l[1:] | .[0] | .missing | [., path, line]",
            "[null,[\"x\",\"missing\"],0]\n",
        ),
        (
            DUP_SHADOW_DIFF,
            ".l[1:] | .[0] | .p | [., path, line]",
            "[1,[\"x\",\"p\"],2]\n",
        ),
        (
            DUP_SHADOW_DIFF,
            ".l[1] | .p | [., path, line]",
            "[1,[\"x\",\"p\"],2]\n",
        ),
        (
            DUP_SHADOW_LAST,
            ".l[1:] | .[0] | .p | [., path, line]",
            "[1,[\"x\",\"p\"],4]\n",
        ),
        (
            DUP_SHADOW_NESTED,
            ".l[1:] | .[0] | .a | .b | [., path, line]",
            "[1,[\"x\",\"a\",\"b\"],3]\n",
        ),
        (
            DUP_SHADOW_NESTED,
            ".l[1:] | .[0].a.b | [., path, line]",
            "[1,[\"x\",\"a\",\"b\"],3]\n",
        ),
        (
            DUP_SHADOW_NESTED,
            ".l[1:] | .[0] | .a | .b | parent | [path, key]",
            "[[\"x\",\"a\"],\"a\"]\n",
        ),
        // Dereference steps reading slice position metadata under `--eval-all`.
        (IDX_KEY, ".l[1:] | .[] | select(key == 1) | .[key]", "20\n"),
        (
            IDX_KEY,
            ".l[1:] | .[] | select(key == 1) | .[key] | [., path, line]",
            "[20,[\"b\",1],3]\n",
        ),
        (
            IDX_KEY,
            ".l[1:] | .[] | select(key == 1) | .[key]? | [., path, line]",
            "[20,[\"b\",1],3]\n",
        ),
        (
            IDX_KEY,
            ".l[1:] | .[] | select(key == 1) | .[key + 1] | [., path, line]",
            "[30,[\"b\",2],4]\n",
        ),
        (
            IDX_KEY,
            ".l[1:] | .[] | select(key == 1) | .[(path | length) - 1] | [., path, line]",
            "[20,[\"b\",1],3]\n",
        ),
        (
            IDX_KEY,
            ".l[1:] | .[] | select(key == 1) | .[(parent | length) - 1]",
            "20\n",
        ),
        (
            ROOT_SEQ_ARR,
            ".[1:] | .[] | select(key == 0) | .[key] | [., path, line]",
            "[10,[0,0],1]\n[40,[0,0],4]\n",
        ),
        // Complex (sequence and mapping) YAML keys holding an anchor under `--eval-all`.
        (
            COMPLEX_SEQ_KEY,
            ".l[1:] | .[0] | .p | [path, line]",
            "[[\"\",\"p\"],3]\n",
        ),
        (
            COMPLEX_MAP_KEY,
            ".l[1:] | .[0] | .p | [path, line]",
            "[[\"\",\"p\"],3]\n",
        ),
    ] {
        let (stdout, stderr, code) = ea_json(filter, doc)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "ea: {filter}"
        );
    }

    // Negative index on empty alias slice under `--eval-all`.
    let (stdout, stderr, code) = ea_json(".l[1:] | .[0][1:][-1]", AL)?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("", "Error: index [-1] out of range, array size is 0\n", 1)
    );

    // Multi-file `--eval-all`: file 0 has no aliases, file 1 has an alias element inside a slice.
    let mut f1 = NamedTempFile::new()?;
    write!(f1, "l:\n  - 0\n  - [10, 20]\n  - 3\n")?;
    let mut f2 = NamedTempFile::new()?;
    write!(f2, "{AL}")?;
    let p1 = f1.path().to_str().expect("utf-8 temp path");
    let p2 = f2.path().to_str().expect("utf-8 temp path");
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "ea", "-o=json", "-I=0", ".l[1:] | .[0][1:]", p1, p2])
        .stdin(Stdio::null())
        .output()?;
    assert_eq!(
        (
            String::from_utf8_lossy(&output.stdout).as_ref(),
            String::from_utf8_lossy(&output.stderr).as_ref(),
            output.status.code().unwrap_or(-1),
        ),
        ("[20]\n[]\n", "", 0)
    );
    Ok(())
}
