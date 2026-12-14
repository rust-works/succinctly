//! #8462: yq writes and path reads below a slice of an alias node, and `with`/`|=` `del` of a
//! slice.
//!
//! 1. In yq, slicing an unexploded alias produces a detached empty sequence `[]` while keeping the
//!    alias's own slot. Writes (`=`, `|=`, `+=`, `-=`, `del`) targeting or descending below that
//!    slice evaluate against that empty sequence without touching the alias or its anchor:
//!    negative indexing raises `index [-1] out of range, array size is 0`, field indexing raises
//!    `Cannot index array with string`, and compound updates on map/string/null aliases run
//!    against `[]` (or its `null` slot) rather than the anchor's value.
//! 2. `with(.x; del(.[1:]))` and `.x |= del(.[1:])` (and `del(.)`, `with(.x[1:]; del(.))`, etc.)
//!    delete the target slot from its enclosing container in yq mode, while preserving comments and
//!    leaving root-level `del(.[1:])` / `with(.; del(.[1:]))` unchanged.
//! 3. Path reads below an empty or short slice (`.a[1:][0] | parent` on an alias or owned array)
//!    pad the owned sequence parent with `null` (`[null]`) while preserving `path`, `key`, and
//!    `parent(2)`.
//!
//! Every row was captured live from `/Users/jky/.local/bin/yq` v4.53.3 (and `/usr/bin/jq` 1.7.1
//! for jq-mode controls).

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_files, run_yq_stdin_with_stderr};

const AL: &str = "x: &s [1, 2, 3]\na: *s\nk: 1\n";
const AL_MAP: &str = "x: &m {b: 0, c: 1}\na: *m\nk: 1\n";
const AL_MAP_SEQ: &str = "x: &s [{x: 1}, {x: 2}]\na: *s\nk: 1\n";
const AL_STR: &str = "t: &t hello\ns: *t\n";
const AL_NULL: &str = "n: &n null\ns: *n\n";
const AL_NESTED: &str = "x: &s [1, 2, 3]\nm: &m {sub: *s}\np: *m\n";
const AL_SEQ: &str = "x: &s [1, 2, 3]\nl: [*s, 5]\n";
const PLAIN: &str = "x: [1, 2, 3]\nk: 1\n";
const PLAIN_STR: &str = "t: hello\nk: 1\n";
const NESTED_MAP: &str = "m:\n  x: [1, 2, 3]\n  y: 2\nk: 1\n";
const COMMENTED_MAP: &str = "# top\nx: [1, 2, 3] # xline\n# before k\nk: 1 # kline\n";
const COMMENTED_SEQ: &str = "# top\n- [1, 2, 3] # a\n- 9 # b\n";

fn check_ok(rows: &[(&str, &str, &str)], args: &[&str]) -> Result<()> {
    for (filter, doc, want) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want, "", 0),
            "{filter:?} on {doc:?}"
        );
    }
    Ok(())
}

fn check_err(rows: &[(&str, &str, &str)], args: &[&str]) -> Result<()> {
    for (filter, doc, needle) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("", 1),
            "{filter:?} on {doc:?}: stderr={stderr:?}"
        );
        assert!(
            stderr.contains(needle),
            "{filter:?} on {doc:?}: expected stderr containing {needle:?}, got {stderr:?}"
        );
    }
    Ok(())
}

/// Writes and deletes below a slice of an alias evaluate against yq's detached empty sequence.
#[test]
fn writes_below_a_slice_of_an_alias_match_yq_8462() -> Result<()> {
    let al_gone = "x: &s [1, 2, 3]\nk: 1\n";
    check_ok(
        &[
            // Sequence alias: in-bounds/padded indices and slice writes are no-ops.
            (".a[1:][0] = 9", AL, AL),
            (".a[1:][0] |= 9", AL, AL),
            (".a[1:][0] |= . + 1", AL, AL),
            ("del(.a[1:][0])", AL, AL),
            (".a[1:] = [9]", AL, AL),
            (".a[1:] |= [9]", AL, AL),
            (".a[1:] += [9]", AL, AL),
            (".a[1:].x? = 9", AL, AL),
            ("del(.a[1:].x?)", AL, AL),
            // Sequence-of-maps alias: `[0]` pads `[]` to `[null]`, so `+= 9` does not fail on a map.
            (".a[1:][0] += 9", AL_MAP_SEQ, AL_MAP_SEQ),
            (".k as $i | .a[$i:][0] += 9", AL_MAP_SEQ, AL_MAP_SEQ),
            (".a[1:][0].x = 9", AL_MAP_SEQ, AL_MAP_SEQ),
            (".a[1:][0].x += 9", AL_MAP_SEQ, AL_MAP_SEQ),
            ("del(.a[1:][0].x)", AL_MAP_SEQ, AL_MAP_SEQ),
            // String alias: slice is `[]`, so `+= [9]` does not fail adding seq to str.
            (".s[1:] += [9]", AL_STR, AL_STR),
            ("1 as $i | .s[$i:] += [9]", AL_STR, AL_STR),
            (".s[1:][0] = 9", AL_STR, AL_STR),
            // Null alias: slice is `[]`, not null.
            (".s[1:] += [9]", AL_NULL, AL_NULL),
            (".s[1:][0] = 9", AL_NULL, AL_NULL),
            ("1 as $i | .s[$i:] = [9]", AL_NULL, AL_NULL),
            // Self-deleting slice updates on an alias remove the alias slot, leaving the anchor.
            ("with(.a[1:]; del(.))", AL, al_gone),
            (".a[1:] |= del(.)", AL, al_gone),
            ("with(.a; del(.[1:]))", AL, al_gone),
            (".a |= del(.[1:])", AL, al_gone),
            ("with(.a; .[1:] |= del(.))", AL, al_gone),
            (
                "del(.p.sub[1:])",
                AL_NESTED,
                "x: &s [1, 2, 3]\nm: &m {}\np: *m\n",
            ),
            // Mapping alias: slice is `[]`, not the map.
            (".a[1:][0] = 9", AL_MAP, AL_MAP),
            (".a[1:] += [9]", AL_MAP, AL_MAP),
            ("del(.a[1:])", AL_MAP, "x: &m {b: 0, c: 1}\nk: 1\n"),
            ("with(.a; del(.[1:]))", AL_MAP, "x: &m {b: 0, c: 1}\nk: 1\n"),
            // #8462: alias-target tracking stays armed across non-replacing stages, sees `.` as
            // the alias on the RHS, and disarms after value construction or root replacement.
            ("with(.a; .[1:][0] = ([1, 2, 3] | .[1:][-1] = 8))", AL, AL),
            ("with(.a; .[1:] = [9] | [1, 2, 3] | .[1:][-1] = 8)", AL, AL),
            (
                "with(.a; (. = [7, 8, 9]) | .[1:][-1] = 8)",
                AL,
                "x: &s [1, 2, 3]\na:\n  - 7\n  - 8\n  - 9\nk: 1\n",
            ),
            (
                ".a |= (.[1:] = [9] | [7, 8, 9] | .[1:][-1] = 8)",
                AL,
                "x: &s [1, 2, 3]\na:\n  - 7\n  - 8\n  - 9\nk: 1\n",
            ),
            ("with(.a; select(false) | .[1:][-1] = 9)", AL, AL),
            (
                "with(.a; .[0] = 9 | .[1:][0] = 8)",
                AL,
                "x: &s [9, 2, 3]\na: *s\nk: 1\n",
            ),
            (
                "with(.a; (.b = 1) | .[1:][0] = 8)",
                AL_MAP,
                "x: &m {b: 1, c: 1}\na: *m\nk: 1\n",
            ),
            (
                "with(.a; .[0] = (.[1:] | length))",
                AL,
                "x: &s [0, 2, 3]\na: *s\nk: 1\n",
            ),
            // Non-alias controls keep reading their real slices.
            (".x[1:][-1] = 9", PLAIN, PLAIN),
            (".k as $i | del(.x[$i:][-1])", PLAIN, PLAIN),
            (".t[1:].x = 9", PLAIN_STR, PLAIN_STR),
        ],
        &[],
    )?;

    check_ok(
        &[
            (
                ".a |= (.[1:] = [9] | [1, 2, 3] | .[1:][-1] = 8)",
                AL,
                "{\"x\":[1,2,3],\"a\":[1,2,3],\"k\":1}\n",
            ),
            (
                "with(.a; (. = [1, 2, 3]) | .[1:][-1] = 8)",
                AL,
                "{\"x\":[1,2,3],\"a\":[1,2,3],\"k\":1}\n",
            ),
            (
                ".a |= ((. = [1, 2, 3]) | .[1:][-1] = 8)",
                AL,
                "{\"x\":[1,2,3],\"a\":[1,2,3],\"k\":1}\n",
            ),
        ],
        &["-o=json", "-I=0"],
    )?;

    check_err(
        &[
            // Negative index below an alias slice sees empty `[]` (array size is 0).
            (
                ".a[1:][-1] = 9",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".k as $i | del(.a[$i:][-1])",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                "del(.a[1:][-1])",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".k as $i | .a[$i:][-1] = 9",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".k as $i | .a[$i:][-1] += 9",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".k as $i | .a[$i:][-1] |= 9",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".a[1:][-1]? = 9",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                "del(.a[1:][-1]?)",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            // Target path failure precedes RHS evaluation; valid target evaluates RHS.
            (
                ".a[1:][-1] = error(\"rhs\")",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (".a[1:][0] = error(\"rhs\")", AL, "rhs"),
            (".a[1:] = error(\"rhs\")", AL, "rhs"),
            // Nested inside `with` / `|=` on the alias target.
            (
                "with(.a; .[1:][-1] = 9)",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".a |= (.[1:][-1] = 9)",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                "with(.a; del(.[1:][-1]))",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".a |= del(.[1:][-1])",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            // Piped non-replacing stages and RHS reads of `.` stay armed on the alias target.
            (
                "with(.a; select(true) | .[1:][-1] = 9)",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".a |= (select(true) | .[1:][-1] = 9)",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                "with(.a; .[0] = 9 | .[1:][-1] = 8)",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".a |= (.[0] = 9 | .[1:][-1] = 8)",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                "with(.a; .[0] = (.[1:][-1] = 9))",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                "with(.a; (.b = 1) | .[1:][-1] = 9)",
                AL_MAP,
                "index [-1] out of range, array size is 0",
            ),
            (
                "with(.a; (.b = 1) | del(.[1:][-1]))",
                AL_MAP,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".a[1:][-1] = 9",
                AL_MAP,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".a[1:].x = 9",
                AL_MAP,
                "Cannot index array with string \"x\"",
            ),
            // Field indexing below an alias slice sees an array, even for string/null aliases.
            (".a[1:].x = 9", AL, "Cannot index array with string \"x\""),
            (".a[1:].x |= 9", AL, "Cannot index array with string \"x\""),
            (
                ".a[1:].x = error(\"rhs\")",
                AL,
                "Cannot index array with string \"x\"",
            ),
            (".a[1:] |= error(length | tostring)", AL, "0"),
            (".a[1:] -= 1", AL, "cannot be subtracted"),
            (
                ".a[1:][-1].x = 9",
                AL_MAP_SEQ,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".s[1:].x = 9",
                AL_STR,
                "Cannot index array with string \"x\"",
            ),
            (
                "1 as $i | .s[$i:].x = 9",
                AL_STR,
                "Cannot index array with string \"x\"",
            ),
            (
                "del(.s[1:].x)",
                AL_STR,
                "Cannot index array with string \"x\"",
            ),
            (
                ".s[1:].x = error(\"rhs\")",
                AL_STR,
                "Cannot index array with string \"x\"",
            ),
            (
                ".s[1:][-1] = 9",
                AL_STR,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".s[1:].x = 9",
                AL_NULL,
                "Cannot index array with string \"x\"",
            ),
            (
                ".s[1:].x |= 9",
                AL_NULL,
                "Cannot index array with string \"x\"",
            ),
            (
                "del(.s[1:].x)",
                AL_NULL,
                "Cannot index array with string \"x\"",
            ),
            (
                "\"x\" as $i | .s[$i:] = [9]",
                AL_NULL,
                "Array/string slice indices must be integers",
            ),
            // Nested aliases inside a mapping or sequence.
            (
                ".p.sub[1:][-1] = 9",
                AL_NESTED,
                "index [-1] out of range, array size is 0",
            ),
            (
                "del(.p.sub[1:][-1])",
                AL_NESTED,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".l[0][1:][-1] = 9",
                AL_SEQ,
                "index [-1] out of range, array size is 0",
            ),
        ],
        &[],
    )
}

/// `with(.x; del(.[1:]))` and `.x |= del(.[1:])` remove the target slot from its parent in yq.
#[test]
fn with_and_update_del_of_slice_removes_target_8462() -> Result<()> {
    let gone = "{\"k\":1}\n";
    let same = "{\"x\":[1,2,3],\"k\":1}\n";
    let nested_gone = "{\"m\":{\"y\":2},\"k\":1}\n";
    check_ok(
        &[
            ("with(.x; del(.[1:]))", PLAIN, gone),
            (".x |= del(.[1:])", PLAIN, gone),
            ("with(.x; del(.[1:2]))", PLAIN, gone),
            (".x |= del(.[1:2])", PLAIN, gone),
            ("with(.x; del(.[:]))", PLAIN, gone),
            (".x |= del(.[:])", PLAIN, gone),
            ("with(.x; del(.))", PLAIN, gone),
            (".x |= del(.)", PLAIN, gone),
            ("with(.x; del(.[1:][0:]))", PLAIN, gone),
            (".x |= del(.[1:][0:])", PLAIN, gone),
            ("with(.x; del(.[1:]?))", PLAIN, gone),
            (".x |= del(.[1:]?)", PLAIN, gone),
            ("with(.x; 1 as $i | del(.[$i:]))", PLAIN, gone),
            (".x |= (1 as $i | del(.[$i:]))", PLAIN, gone),
            ("with(.x; del(.[1:], .[0]))", PLAIN, gone),
            ("with(.x; del(.[0], .[1:]))", PLAIN, gone),
            ("with(.x; del(.[1:]) | length)", PLAIN, gone),
            ("with(.x; del(.[1:]) | . = 9)", PLAIN, gone),
            (".x |= (del(.[1:]) | 9)", PLAIN, gone),
            ("with(.x; . as $v | del($v))", PLAIN, gone),
            ("with(.x; 1 as $v | del($v))", PLAIN, same),
            (
                "with(.x; del(.k))",
                "x: {k: 1, m: 2}\nk: 9\n",
                "{\"x\":{\"m\":2},\"k\":9}\n",
            ),
            ("with(.x; del(5, .[1:]))", PLAIN, gone),
            ("with(.x; del(.[1:], 5))", PLAIN, same),
            ("with(.x; del(.[1:][0]))", PLAIN, same),
            (".x |= del(.[1:][0])", PLAIN, same),
            ("with(.x; select(false) | del(.[1:]))", PLAIN, same),
            (".x |= (select(false) | del(.[1:]))", PLAIN, same),
            ("with(.x[1:]; del(.))", PLAIN, gone),
            (".x[1:] |= del(.)", PLAIN, gone),
            ("with(.x[1:][0]; del(.))", PLAIN, same),
            ("del(.x | .[1:])", PLAIN, gone),
            ("(.x | .) |= del(.[1:])", PLAIN, gone),
            // Nested mapping and sequence targets.
            ("with(.m.x; del(.[1:]))", NESTED_MAP, nested_gone),
            (".m.x |= del(.[1:])", NESTED_MAP, nested_gone),
            ("with(.m; with(.x; del(.[1:])))", NESTED_MAP, nested_gone),
            (
                "with(.m; with(.x; del(.[1:])) | .y = 20)",
                NESTED_MAP,
                "{\"m\":{\"y\":20},\"k\":1}\n",
            ),
            ("with(.m.x[1:]; del(.))", NESTED_MAP, nested_gone),
            ("with(.[0]; del(.[1:]))", "[[1, 2, 3], 9]\n", "[9]\n"),
            (".[0] |= del(.[1:])", "[[1, 2, 3], 9]\n", "[9]\n"),
            // Multi-path comma self-deletions rebase remaining array indices.
            (
                "with((.[0], .[1]); del(.[1:]))",
                "[[1, 2], [3, 4], [5, 6]]\n",
                "[[5,6]]\n",
            ),
            (
                "with((.[1], .[0]); del(.[1:]))",
                "[[1, 2], [3, 4], [5, 6]]\n",
                "[[5,6]]\n",
            ),
            (
                "with((.[0], .[2]); del(.[1:]))",
                "[[1, 2], [3, 4], [5, 6]]\n",
                "[[3,4]]\n",
            ),
            (
                "with((.[0], .[0]); del(.[1:]))",
                "[[1, 2], [3, 4], [5, 6]]\n",
                "[[5,6]]\n",
            ),
            (
                "with((.[0], .[1]); select(.[0] == 1) | del(.[1:]))",
                "[[1, 2], [3, 4], [5, 6]]\n",
                "[[3,4],[5,6]]\n",
            ),
            (
                "with((.[0], .[1]); select(.[0] == 3) | del(.[1:]))",
                "[[1, 2], [3, 4], [5, 6]]\n",
                "[[1,2],[5,6]]\n",
            ),
            ("with(.[]; del(.[1:]))", "[[1, 2, 3], [4, 5]]\n", "[]\n"),
            (
                "with(.[]; select(length == 3) | del(.[1:]))",
                "[[1, 2, 3], [4, 5]]\n",
                "[[4,5]]\n",
            ),
            (
                "with(.x[][1:]; del(.))",
                "x: [[1, 2], [3, 4]]\nk: 1\n",
                "{\"x\":[],\"k\":1}\n",
            ),
            // Vivification before self-delete.
            ("with(.m.z; del(.[1:]))", "k: 1\n", "{\"k\":1,\"m\":{}}\n"),
            ("with(.[2]; del(.[1:]))", "[1]\n", "[1,null]\n"),
            // Root-level slice deletes remain no-ops.
            ("del(.[1:])", "[1, 2, 3]\n", "[1,2,3]\n"),
            ("with(.; del(.[1:]))", "[1, 2, 3]\n", "[1,2,3]\n"),
            (". |= del(.[1:])", "[1, 2, 3]\n", "[1,2,3]\n"),
            ("with(.[1:]; del(.))", "[1, 2, 3]\n", "[1,2,3]\n"),
        ],
        &["-o=json", "-I=0"],
    )?;

    // Downstream error in the filter still propagates.
    check_err(
        &[
            ("with(.x; del(.[1:]) | error(\"boom\"))", PLAIN, "boom"),
            (".x |= (del(.[1:]) | error(\"boom\"))", PLAIN, "boom"),
            (
                "with(.x; del(.k))",
                PLAIN,
                "Cannot index array with string \"k\"",
            ),
        ],
        &[],
    )?;

    // YAML comments, presentation, and alias rebasing on conditional/partial self-deletes.
    check_ok(
        &[
            (
                "with(.x; del(.[1:]))",
                COMMENTED_MAP,
                "# top\n# before k\nk: 1 # kline\n",
            ),
            (
                ".x |= del(.[1:])",
                COMMENTED_MAP,
                "# top\n# before k\nk: 1 # kline\n",
            ),
            ("with(.[0]; del(.[1:]))", COMMENTED_SEQ, "# top\n- 9 # b\n"),
            (".[0] |= del(.[1:])", COMMENTED_SEQ, "# top\n- 9 # b\n"),
            // Non-unconditional and root-level self-deletes must not strip comments or mis-rebase.
            (
                "with(.[0]; .[] | del(.))",
                "# top\n- [] # a\n",
                "# top\n- [] # a\n",
            ),
            (
                "with(.[0]; (select(false) | .) | del(.[1:])) | del(.[1])",
                "# top\n- [1, 2] # a\n- 9 # b\n",
                "# top\n- [1, 2] # a\n",
            ),
            (
                "with(.; del(.[1:]))",
                "# top\n- 1 # a\n- 2 # b\n",
                "# top\n- 1 # a\n- 2 # b\n",
            ),
            (
                "with(.[1:]; del(.))",
                "# top\n- 1 # a\n- 2 # b\n",
                "# top\n- 1 # a\n- 2 # b\n",
            ),
            (
                "with(.l[0]; (select(false) | .) | del(.[1:])) | .l[1] = .b",
                "a: &a [9]\nb: *a\nl:\n  - [1, 2]\n  - 0\n",
                "a: &a [9]\nb: *a\nl:\n  - [1, 2]\n  - *a\n",
            ),
            // Commented selective fan-out self-deletes preserve surviving elements' comments.
            (
                "with(.l[]; select(length == 3) | del(.[1:]))",
                "l:\n  - [1, 2, 3] # first\n  - [4, 5] # second\n",
                "l:\n  - [4, 5] # second\n",
            ),
            (
                "with(.l[]; select(length == 3) | del(.[1:]))",
                "l:\n  - [1, 2, 3] # first\n  - [4, 5] # second\n  - [6, 7, 8] # third\n  - [9] # fourth\n",
                "l:\n  - [4, 5] # second\n  - [9] # fourth\n",
            ),
            (
                "with(.l[]; select(length == 3) | del(.[1:])) | .l[0][0] = 99",
                "l:\n  - [1, 2, 3] # first\n  - [4, 5] # second\n",
                "l:\n  - [99, 5] # second\n",
            ),
            (
                "with(.m[]; select(length == 3) | del(.[1:]))",
                "# top\nm:\n  x: [1, 2, 3] # xline\n  # before y\n  y: [4, 5] # yline\n",
                "# top\nm:\n  # before y\n  y: [4, 5] # yline\n",
            ),
            // Partial fan-out and multi-path self-deletes record exact removals and rebase aliases.
            (
                "with(.l[]; select(length == 3) | del(.[1:])) | .l[0][0] = 99",
                "b: &t [4, 5]\nl:\n  - [1, 2, 3]\n  - *t\n",
                "b: &t [99, 5]\nl:\n  - *t\n",
            ),
            (
                "with(.l[]; select(length == 3) | del(.[1:]))",
                "b: &t [4, 5]\nl:\n  - [1, 2, 3]\n  - *t\n",
                "b: &t [4, 5]\nl:\n  - *t\n",
            ),
            (
                "with(.l[]; select(length == 3) | del(.[1:])) | .l[0] = [4, 5]",
                "b: &t [4, 5]\nl:\n  - [1, 2, 3]\n  - *t\n",
                "b: &t [4, 5]\nl:\n  - - 4\n    - 5\n",
            ),
            (
                "with(.l[]; select(length == 3) | del(.[1:])) | .l[1][0] = 99",
                "l:\n  - [1, 2, 3]\n  - &t [4, 5]\n  - *t\n",
                "l:\n  - &t [99, 5]\n  - *t\n",
            ),
            (
                "with(.l[]; select(.[0] == 1) | del(.[1:])) | .l[0][0] = 99",
                "a: &a [1, 2]\nb: &t [4, 5]\nl:\n  - *a\n  - *t\n",
                "a: &a [1, 2]\nb: &t [99, 5]\nl:\n  - *t\n",
            ),
            (
                "with((.l[0], .l[1]); del(.[1:])) | .l[0][0] = 99",
                "b: &t [4, 5]\nl:\n  - [1, 2]\n  - [3, 4]\n  - *t\n",
                "b: &t [99, 5]\nl:\n  - *t\n",
            ),
            (
                "with(.m[]; select(length == 3) | del(.[1:])) | .m.y[0] = 99",
                "b: &t [4, 5]\nm:\n  x: [1, 2, 3]\n  y: *t\n",
                "b: &t [99, 5]\nm:\n  y: *t\n",
            ),
        ],
        &[],
    )?;

    for filter in ["with(.x; del(.[1:]))", ".x |= del(.[1:])"] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{COMMENTED_MAP}")?;
        let (_, stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
        assert_eq!(code, 0, "{filter}: {stderr}");
        assert_eq!(
            std::fs::read_to_string(file.path())?,
            "# top\n# before k\nk: 1 # kline\n",
            "{filter}"
        );
    }

    Ok(())
}

/// Path reads below a slice of an alias pad the owned sequence parent with `null` as yq does.
#[test]
fn path_reads_below_a_slice_of_an_alias_match_yq_8462() -> Result<()> {
    // YAML output format (`- null`).
    check_ok(&[(".a[1:][0] | parent", AL, "- null\n")], &[])?;

    check_ok(
        &[
            (".a[1:][0] | parent", AL, "[null]\n"),
            (".a[1:][1] | parent", AL, "[null,null]\n"),
            (".a[1:][0] | path", AL, "[\"a\",0]\n"),
            (".a[1:][0] | key", AL, "0\n"),
            (".k as $i | .a[$i:][0] | parent", AL, "[null]\n"),
            (".k as $i | .a[$i:][$i] | parent", AL, "[null,null]\n"),
            (
                ".k as $i | .a[$i:][0] | [parent, path, key]",
                AL,
                "[[null],[\"a\",0],0]\n",
            ),
            (".a[1:][0] | [., parent]", AL, "[null,[null]]\n"),
            (".a[1:][0] | parent | [key, path]", AL, "[\"a\",[\"a\"]]\n"),
            (
                ".a[1:][0] | parent(2)",
                AL,
                "{\"x\":[1,2,3],\"a\":[1,2,3],\"k\":1}\n",
            ),
            // Non-alias short/empty slices and constructed arrays pad their owned parent too.
            (".x[5:][0] | parent", AL, "[null]\n"),
            (".x[1:][5] | parent", AL, "[2,3,null,null,null,null]\n"),
            ("([] | .[0] | parent)", AL, "[null]\n"),
            (
                "([1, 2] | .[5] | parent)",
                AL,
                "[1,2,null,null,null,null]\n",
            ),
            // Computed indices on owned arrays pad their parent on the owned-identity route too.
            ("([] | 0 as $i | .[$i] | parent)", AL, "[null]\n"),
            (
                "([1, 2] | 5 as $i | .[$i] | parent)",
                AL,
                "[1,2,null,null,null,null]\n",
            ),
            (
                "([] | \"2\" as $i | .[$i] | parent)",
                AL,
                "[null,null,null]\n",
            ),
            (".a[1:] | 0 as $i | .[$i] | parent", AL, "[null]\n"),
        ],
        &["-o=json", "-I=0"],
    )?;

    check_err(
        &[
            (
                ".a[1:][-1] | parent",
                AL,
                "index [-1] out of range, array size is 0",
            ),
            (
                ".a[1:][1000000000] | parent",
                AL,
                "Cannot grow array to 1000000001 elements",
            ),
            (
                "([] | 1000000000 as $i | .[$i] | parent)",
                AL,
                "Cannot grow array to 1000000001 elements",
            ),
        ],
        &["-o=json", "-I=0"],
    )?;

    // `--eval-all` (`ea`) keeps both literal and computed alias-slice parent padding.
    let mut file = NamedTempFile::new()?;
    write!(file, "{AL}")?;
    for (filter, want) in [
        (".a[1:][0] | [parent, path, key]", "[[null],[\"a\",0],0]\n"),
        (".k as $i | .a[$i:][$i] | parent", "[null,null]\n"),
    ] {
        let (stdout, stderr, code) =
            run_yq_files(filter, &[file.path()], &["ea", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "ea {filter:?}"
        );
    }
    Ok(())
}

/// jq mode is unaffected by yq's self-deleting `|=` slice rules.
#[test]
fn jq_mode_update_del_of_slice_is_unchanged_8462() -> Result<()> {
    let doc = "{\"x\":[1,2,3],\"k\":1}\n";
    for (filter, want) in [
        (".x |= del(.[1:])", "{\"x\":[1],\"k\":1}\n"),
        (".x |= del(.)", "{\"x\":null,\"k\":1}\n"),
        ("del(.x[1:])", "{\"x\":[1],\"k\":1}\n"),
        (".x[1:] |= [9]", "{\"x\":[1,9],\"k\":1}\n"),
    ] {
        let (stdout, code) = run_jq_stdin(filter, doc, &["-c"])?;
        assert_eq!(code, 0, "{filter:?}: {stdout:?}");
        assert_eq!(stdout, want, "{filter:?}");
    }
    Ok(())
}
