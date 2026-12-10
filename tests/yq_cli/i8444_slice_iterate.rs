//! #8444 (part C2, step 2a): yq's slice is a new sequence of the original element nodes, so `.[]`
//! over it yields those nodes, as `.a | .[]` does, and each prints with its comments, tag, anchor,
//! quoting and flow style. The slice used to be built as a copy and each element printed as a
//! plain value (`{k: v}` as a block mapping, `!custom {k: v}` without its tag, `~` as `null`).
//! The rows of the first test were captured from yq v4.53.3 (Homebrew); `-o=json` rows are the
//! output main already printed.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// Comments, an anchor and its alias, flow collections, a tag and a block scalar under `a`.
const RICH: &str = "a:\n  - id: 0 # c0\n    b: \"x0\"\n  # head of 1\n  - id: &one 1 # c1\n    b: 'x1'\n  - {id: 2, b: x2} # c2\n  - *one\n  - [5, 6] # c4\n  - !!str 7 # tagged\n  - |\n    literal\n    block\n  - \"quoted\" # dq\n  # foot of a\n";
/// A flow sequence holding a quoted string, a flow mapping and a flow sequence.
const FLOW: &str = "a: [1, \"two\", {k: v}, [3], 'four'] # flow\nb: 2\n";
/// Explicit and custom tags and scalars whose spelling yq keeps.
const TAGS: &str = "a:\n  - !!int 1\n  - !custom {k: v}\n  - !!binary aGVsbG8=\n  - 0x10\n  - 1e3\n  - .inf\n  - ~\n  - 2001-12-14\n  - \"007\"\n  - yes\n";
/// A block mapping with a line comment, a flow mapping and a nested block sequence.
const KEYED: &str = "a:\n  - k: v\n    k2: v2 # kc\n  - {p: [1, 2], q: {r: s}}\n  - - x\n    - y\n";
/// A top-level sequence of nested sequences.
const NESTED: &str =
    "- [1, 2] # one\n- - 3\n  - 4 # four\n- k: v # three\n- - - 5\n    - 6\n  - [7, [8, 9]]\n";
/// Alias elements whose anchors are declared outside the slice, and a merge key.
const ANCHORS: &str = "base: &b {x: 1, y: 2}\na: &arr\n  - &e0 {p: 0}\n  - *b\n  - <<: *b\n    z: 3\n  - *e0\n  - &e4 [1, 2]\n  - *e4\n  - &e6 scalar\n  - *e6\nc: *arr\n";

#[test]
fn iterating_a_slice_prints_each_element_node_as_yq_does_8444() -> Result<()> {
    let rows: [(&str, &str, &[&str], &str); 16] = [
        (FLOW, ".a[1:] | .[]", &[], "two\n{k: v}\n[3]\nfour\n"),
        (FLOW, ".a[1:3] | .[]", &[], "two\n{k: v}\n"),
        (FLOW, ".a[1:][] // 0", &[], "two\n{k: v}\n[3]\nfour\n"),
        (TAGS, ".a[1:] | .[]", &[], "!custom {k: v}\naGVsbG8=\n0x10\n1e3\n.inf\n~\n2001-12-14\n007\nyes\n"),
        (TAGS, "1 as $i | .a[$i:][]", &[], "!custom {k: v}\naGVsbG8=\n0x10\n1e3\n.inf\n~\n2001-12-14\n007\nyes\n"),
        (TAGS, ".a[1:] | .[]", &["-P"], "!custom\nk: v\naGVsbG8=\n0x10\n1e3\n.inf\n~\n2001-12-14\n007\nyes\n"),
        (KEYED, ".a[1:] | .[]", &[], "{p: [1, 2], q: {r: s}}\n- x\n- y\n"),
        (KEYED, "1 as $i | .a[1:][]", &[], "{p: [1, 2], q: {r: s}}\n- x\n- y\n"),
        (RICH, ".a[1:3] | .[]", &["-P"], "# head of 1\nid: &one 1 # c1\nb: x1\nid: 2\nb: x2\n"),
        (FLOW, ".a[1:][] | . style=\"double\"", &[], "two\nk: v\n- 3\nfour\n"),
        (KEYED, ".a[1:][] | explode(.)", &[], "{p: [1, 2], q: {r: s}}\n- x\n- y\n"),
        (NESTED, ".[1:][]", &[], "- 3\n- 4 # four\nk: v # three\n- - 5\n  - 6\n- [7, [8, 9]]\n"),
        (NESTED, ".[1:] | .[]", &[], "- 3\n- 4 # four\nk: v # three\n- - 5\n  - 6\n- [7, [8, 9]]\n"),
        (FLOW, ".a[1:] | .[]", &["-o=json", "-I=0"], "\"two\"\n{\"k\":\"v\"}\n[3]\n\"four\"\n"),
        (RICH, ".a[1:] | .[]", &["-o=json", "-I=0"], "{\"id\":1,\"b\":\"x1\"}\n{\"id\":2,\"b\":\"x2\"}\n1\n[5,6]\n\"7\"\n\"literal\\nblock\\n\"\n\"quoted\"\n"),
        (ANCHORS, ".a[1:] | .[]", &["-o=json", "-I=0"], "{\"x\":1,\"y\":2}\n{\"x\":1,\"y\":2,\"z\":3}\n{\"p\":0}\n[1,2]\n[1,2]\n\"scalar\"\n\"scalar\"\n"),
    ];
    for (doc, filter, args, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, "", 0),
            "{filter} {args:?}"
        );
    }
    Ok(())
}

/// An alias element prints as the node it names, where yq prints `*one`/`*b`: the result holds no
/// `&one`, and `succinctly yq` never writes an alias it could not read back (rule 4(a) in
/// `docs/compliance/yq/limitations.md`). A merge of an anchor outside the element is written
/// resolved, where yq prints `!!merge <<: *b` (#8492). The elements print as `.a | .[]` prints
/// them, with a mapping element's head comment (`# head of 1`, #8498), which drops an anchor on a
/// scalar element (`&e6`). Everything else in the rows is yq's output.
#[test]
fn an_alias_element_of_an_iterated_slice_prints_its_value_8444() -> Result<()> {
    for (doc, filter, out) in [
        (RICH, ".a[1:] | .[]", "# head of 1\nid: &one 1 # c1\nb: 'x1'\n{id: 2, b: x2} # c2\n1\n[5, 6] # c4\n7\nliteral\nblock\n\nquoted\n"),
        (RICH, ".a[1:3] | .[]", "# head of 1\nid: &one 1 # c1\nb: 'x1'\n{id: 2, b: x2} # c2\n"),
        (ANCHORS, ".a[1:] | .[]", "{x: 1, y: 2}\nx: 1\ny: 2\nz: 3\n{p: 0}\n&e4 [1, 2]\n[1, 2]\nscalar\nscalar\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), stderr.as_str(), code), (out, "", 0), "{filter}");
    }
    Ok(())
}
