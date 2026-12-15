//! #8742: a later assignment reading a bound variable, or an `as` binding starting part-way
//! through a pipe, copies its source's style, comment, quoting, tag, spelling, and alias as yq
//! v4.53.3 does (#8516 follow-up). Every row is verified live against yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const SMALL: &str = "q: \"s\" # qc\nc: 3\n";

const DOC: &str = "\
k: 1
x: &x [1] # xc
b: *x
q: \"s\" # qc
r: 't' # rc
f: {m: 1} # fc
t: !Ref foo # tc
a: [0, {p: 1}]
c: 3
";

/// (filter, expected full output over `SMALL`).
const ISSUE_ROWS: &[(&str, &str)] = &[
    (
        ".q as $v | .c = .q | .d = $v",
        "q: \"s\" # qc\nc: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    (
        ".c = .q | 1 as $i | .d = .q",
        "q: \"s\" # qc\nc: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    (
        ".c = .q | 1 as $i | .d = $i",
        "q: \"s\" # qc\nc: \"s\" # qc\nd: 1\n",
    ),
    (
        "1 as $i | .c = $i | .d = .q",
        "q: \"s\" # qc\nc: 1\nd: \"s\" # qc\n",
    ),
    (
        "(.c = .q) | (1 as $i | .d = .q)",
        "q: \"s\" # qc\nc: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    (
        ".c = .q | . | 1 as $i | . | .d = .q",
        "q: \"s\" # qc\nc: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    (
        "\"d\" as $k | .c = .q | .[$k] = .q",
        "q: \"s\" # qc\nc: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    (
        ".q as $v | .c = .q | .d += $v",
        "q: \"s\" # qc\nc: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    (
        ".q as $v | .c = .q | del(.c) | .d = $v",
        "q: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    (
        "select(false) as $v | .c = .q",
        "q: \"s\" # qc\nc: \"s\" # qc\n",
    ),
    (
        ".c = .q | select(false) as $v | .d = .q",
        "q: \"s\" # qc\nc: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    (
        ". as $d | .c = .q | .d = $d.q",
        "q: \"s\" # qc\nc: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    (
        ". as $d | $d.q as $v | .c = .q | .d = $v",
        "q: \"s\" # qc\nc: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    (
        ".c = .q | . as $d | .d = $d.c",
        "q: \"s\" # qc\nc: \"s\" # qc\nd: \"s\" # qc\n",
    ),
];

/// Mutation ordering relative to `as` bindings over `SMALL`.
const MUTATION_ROWS: &[(&str, &str)] = &[
    // Binding after mutation reads the mutated node.
    (
        ".q = \"new\" | .q as $v | .d = $v",
        "q: \"new\" # qc\nc: 3\nd: \"new\" # qc\n",
    ),
    (
        ".q = 99 | .q as $v | .d = $v",
        "q: 99 # qc\nc: 3\nd: 99 # qc\n",
    ),
    (
        ".c = .q | .c as $v | .d = $v",
        "q: \"s\" # qc\nc: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    // Binding before mutation keeps the pristine node's presentation.
    (
        ".q as $v | .q = \"new\" | .d = $v",
        "q: \"new\" # qc\nc: 3\nd: \"s\" # qc\n",
    ),
    (
        ". as $d | .q = \"new\" | .d = $d.q",
        "q: \"new\" # qc\nc: 3\nd: \"s\" # qc\n",
    ),
    (
        ".q as $v | .q = 99 | .d = $v",
        "q: 99 # qc\nc: 3\nd: \"s\" # qc\n",
    ),
    (".q as $v | del(.q) | .d = $v", "c: 3\nd: \"s\" # qc\n"),
    (
        ".q as $v | .c = .q | .q = 5 | .d = $v",
        "q: 5 # qc\nc: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    (".q as $v | .q = 5 | .q = $v", "q: \"s\" # qc\nc: 3\n"),
    // Chained read / rebind of a deferred pristine copy.
    (
        ".q as $v | .q = \"new\" | .d = $v | .e = .d",
        "q: \"new\" # qc\nc: 3\nd: \"s\" # qc\ne: \"s\" # qc\n",
    ),
    (
        ".q as $v | .q = \"new\" | .d = $v | .d as $w | .e = $w",
        "q: \"new\" # qc\nc: 3\nd: \"s\" # qc\ne: \"s\" # qc\n",
    ),
    // Staged overwrite / source overwrite with mid-pipe or leading `as`.
    (".c = .q | 1 as $i | .c = 5", "q: \"s\" # qc\nc: 5 # qc\n"),
    (".c = .q | 1 as $i | .q = 5", "q: 5 # qc\nc: \"s\" # qc\n"),
    (".q as $v | .c = $v | .c = 5", "q: \"s\" # qc\nc: 5 # qc\n"),
];

/// (filter, tail replacing `c: 3\n` at the end of `DOC`).
const DOC_TAIL_ROWS: &[(&str, &str)] = &[
    (
        ".c = .q | .r as $v | .d = $v",
        "c: \"s\" # qc\nd: 't' # rc\n",
    ),
    (
        ".c = .q | .q as $v | .d = $v",
        "c: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    (
        ".q as $v | .c = $v | .r as $v | .d = $v",
        "c: \"s\" # qc\nd: 't' # rc\n",
    ),
    (".q as $v | .r as $v | .c = $v", "c: 't' # rc\n"),
    (
        ".q as $v | (.r as $v | .c = $v) | .d = $v",
        "c: 't' # rc\nd: \"s\" # qc\n",
    ),
    (
        ".q as $v | .c = .x | $v as $w | .d = $w",
        "c: [1] # xc\nd: \"s\" # qc\n",
    ),
    (
        ".k as $i | .c = .q | .d = .a[$i]",
        "c: \"s\" # qc\nd: {p: 1}\n",
    ),
    (
        ".c = .q | .k as $i | .d = .a[$i]",
        "c: \"s\" # qc\nd: {p: 1}\n",
    ),
    (
        ".c = .q | \"q\" as $k | .d = .[$k]",
        "c: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    (
        ".k as $i | .a[$i] as $elem | .c = .q | .d = $elem",
        "c: \"s\" # qc\nd: {p: 1}\n",
    ),
    (
        ".q as $v | .c = .x | .r as $w | .d = $v | .e = $w",
        "c: [1] # xc\nd: \"s\" # qc\ne: 't' # rc\n",
    ),
    (
        ".c = .q | 1 as $a | .d = .r | 2 as $b | .e = .f",
        "c: \"s\" # qc\nd: 't' # rc\ne: {m: 1} # fc\n",
    ),
    (
        ".q as $v | (.c = .r | .d = $v)",
        "c: 't' # rc\nd: \"s\" # qc\n",
    ),
    (
        ".t as $v | .c = .q | .d = $v",
        "c: \"s\" # qc\nd: !Ref foo # tc\n",
    ),
    (
        ".f as $v | .c = .q | .d = $v",
        "c: \"s\" # qc\nd: {m: 1} # fc\n",
    ),
    (
        ".x as $v | .c = .q | .d = $v",
        "c: \"s\" # qc\nd: [1] # xc\n",
    ),
    (".b as $v | .c = .q | .d = $v", "c: \"s\" # qc\nd: *x\n"),
    (
        ".b as $v | .c = .q | .d = [$v]",
        "c: \"s\" # qc\nd:\n  - *x\n",
    ),
    (".b as $v | .c = .q | .d += $v", "c: \"s\" # qc\nd: *x\n"),
    (".c = .b | .c as $v | .d = $v", "c: *x\nd: *x\n"),
    (
        ".nope as $v | .c = .q | .d = $v",
        "c: \"s\" # qc\nd: null\n",
    ),
    (".nope as $v | .c = .q | .b = $v", "c: \"s\" # qc\n"),
    (".nope as $v | .b = $v | .c = .q", "c: \"s\" # qc\n"),
    (
        ".q as $v | .c = .r | (.d, .e) = $v",
        "c: 't' # rc\nd: \"s\" # qc\ne: \"s\" # qc\n",
    ),
    (".q as $v | .c = (.r, $v)", "c: 's' # qc\n"),
    (".q as $v | .r as $w | .c = ($v, $w)", "c: \"t\" # rc\n"),
];

/// Full-document assertions for cases that mutate keys earlier in the document or use custom inputs.
const FULL_DOC_ROWS: &[(&str, &str, &str)] = &[
    // Computed expression binding over non-alias targets in an aliased document still copies `.q`.
    (
        "k: 1\nq: \"s\" # qc\nc: 3\n",
        ".c = .q | (.k + 1) as $n | .d = $n",
        "k: 1\nq: \"s\" # qc\nc: \"s\" # qc\nd: 2\n",
    ),
    (
        "k: 1\nx: &x [1] # xc\nb: *x\nq: \"s\" # qc\nc: 3\n",
        "1 as $i | .k = $i | .c = .q",
        "k: 1\nx: &x [1] # xc\nb: *x\nq: \"s\" # qc\nc: \"s\" # qc\n",
    ),
    (
        "k: 1\nx: &x [1] # xc\nb: *x\nq: \"s\" # qc\nc: 3\n",
        ".c = .q | 1 as $i | .k = $i",
        "k: 1\nx: &x [1] # xc\nb: *x\nq: \"s\" # qc\nc: \"s\" # qc\n",
    ),
    (
        "k: 1\nx: &x [1] # xc\nb: *x\nq: \"s\" # qc\nc: 3\n",
        "(.k + 1) as $n | .c = .q | .k = $n",
        "k: 2\nx: &x [1] # xc\nb: *x\nq: \"s\" # qc\nc: \"s\" # qc\n",
    ),
    // Same value, different presentation: pre-mutation `$v` keeps original `# qc`.
    (
        "q: \"s\" # qc\nr: 's' # rc\n",
        ".q as $v | .q = .r | .d = $v",
        "q: \"s\" # rc\nr: 's' # rc\nd: \"s\" # qc\n",
    ),
    // Mutating a descendant of a bound container keeps the original container's presentation.
    (
        "a: [1, 2] # ac\nc: 3\n",
        ".a as $v | .a[0] = 9 | .d = $v",
        "a: [9, 2] # ac\nc: 3\nd: [1, 2] # ac\n",
    ),
    // Mutating a sibling field of a bound container that holds `*x` preserves `*x` in the copy.
    (
        "x: &x [1] # xc\nm:\n  a: *x\n  b: 1\nc: 3\n",
        ".m as $v | .m.b = 2 | .d = $v",
        "x: &x [1] # xc\nm:\n  a: *x\n  b: 2\nc: 3\nd:\n  a: *x\n  b: 1\n",
    ),
    // Overwriting and restoring an anchored node preserves `&x` without duplicating it.
    (
        "x: &x [1] # xc\nb: *x\nc: 3\n",
        ".x as $v | .x = 5 | .x = $v",
        "x: &x [1] # xc\nb: *x\nc: 3\n",
    ),
    // Custom tag and flow container bound before source overwrite.
    (
        "t: !Ref foo # tc\nc: 3\n",
        ".t as $v | .t = 5 | .d = $v",
        "t: !Ref 5 # tc\nc: 3\nd: !Ref foo # tc\n",
    ),
    (
        "f: {m: 1} # fc\nc: 3\n",
        ".f as $v | .f = 5 | .d = $v",
        "f: 5 # fc\nc: 3\nd: {m: 1} # fc\n",
    ),
    // Scalar spelling (`~`) through leading/mid-pipe `as` and after source overwrite.
    (
        "n: ~ # nc\nc: 3\n",
        ".n as $v | .c = .n | .d = $v",
        "n: ~ # nc\nc: ~ # nc\nd: ~ # nc\n",
    ),
    (
        "n: ~ # nc\nc: 3\n",
        ".c = .n | 1 as $i | .d = .n",
        "n: ~ # nc\nc: ~ # nc\nd: ~ # nc\n",
    ),
    (
        "n: ~ # nc\nc: 3\n",
        ".n as $v | .n = 5 | .d = $v",
        "n: 5 # nc\nc: 3\nd: ~ # nc\n",
    ),
    (
        "m:\n  a: ~ # ac\nc: 3\n",
        ".m as $v | .m = 5 | .d = $v",
        "m: 5\nc: 3\nd:\n  a: ~ # ac\n",
    ),
    // Appended copies through `as` bindings (`+= [$v]` and `+= $v`).
    (
        "q: \"s\" # qc\narr:\n  - a\n",
        ".q as $v | .arr += [$v]",
        "q: \"s\" # qc\narr:\n  - a\n  - \"s\" # qc\n",
    ),
    (
        "q: \"s\" # qc\narr:\n  - a\n",
        ".q as $v | .arr += $v",
        "q: \"s\" # qc\narr:\n  - a\n  - s # qc\n",
    ),
    // Integer-keyed `del(.["1"])` under `as` leaves integer key `1` intact.
    (
        "1: x\nq: \"s\" # qc\nc: 3\n",
        "1 as $i | del(.[\"1\"]) | .c = .q",
        "1: x\nq: \"s\" # qc\nc: \"s\" # qc\n",
    ),
    // `+=`, `-=`, and `del` mixed with mid-pipe `as`.
    (
        "q: \"s\" # qc\nr: 't' # rc\n",
        ".c += .q | 1 as $i | .d += .r",
        "q: \"s\" # qc\nr: 't' # rc\nc: \"s\" # qc\nd: 't' # rc\n",
    ),
    (
        "q: \"s\" # qc\nr: 't' # rc\n",
        ".r as $v | .c = .q | .d -= $v",
        "q: \"s\" # qc\nr: 't' # rc\nc: \"s\" # qc\nd: 't' # rc\n",
    ),
    (
        "k: 1\nq: \"s\" # qc\nr: 't' # rc\nc: 3\n",
        ".c = .q | 1 as $i | del(.k) | .d = .r",
        "q: \"s\" # qc\nr: 't' # rc\nc: \"s\" # qc\nd: 't' # rc\n",
    ),
    // Navigation through a bound container or root binding with index variable.
    (
        "m:\n  a: \"inner\" # ac\nq: \"s\" # qc\nc: 3\n",
        ".m as $v | .c = .q | .d = $v.a",
        "m:\n  a: \"inner\" # ac\nq: \"s\" # qc\nc: \"s\" # qc\nd: \"inner\" # ac\n",
    ),
    (
        "m:\n  a: \"inner\" # ac\nc: 3\n",
        ".m as $v | .m.a = 9 | .d = $v.a",
        "m:\n  a: 9 # ac\nc: 3\nd: \"inner\" # ac\n",
    ),
    (
        "k: 1\na: [0, {p: 1}]\nq: \"s\" # qc\nc: 3\n",
        ". as $d | .k as $i | .c = .q | .d = $d.a[$i]",
        "k: 1\na: [0, {p: 1}]\nq: \"s\" # qc\nc: \"s\" # qc\nd: {p: 1}\n",
    ),
    // Computed index binding before vs after mutating the index key.
    (
        "k: 1\na: [\"zero\", {p: 1}]\nc: 3\n",
        ".k as $i | .k = 0 | .d = .a[$i]",
        "k: 0\na: [\"zero\", {p: 1}]\nc: 3\nd: {p: 1}\n",
    ),
    (
        "k: 1\na: [\"zero\", \"one\"]\nq: \"s\" # qc\nc: 3\n",
        ".k = 0 | .k as $i | .c = .q | .d = .a[$i]",
        "k: 0\na: [\"zero\", \"one\"]\nq: \"s\" # qc\nc: \"s\" # qc\nd: \"zero\"\n",
    ),
    (
        "k: 1\na: [0, \"one\"]\nq: \"s\" # qc\nc: 3\n",
        ".k as $i | .c = .q | .d = (.a[$i] // 0)",
        "k: 1\na: [0, \"one\"]\nq: \"s\" # qc\nc: \"s\" # qc\nd: \"one\"\n",
    ),
    // Head/foot comments survive around the document.
    (
        "# head\nq: \"s\" # qc\n# foot\nc: 3\n",
        ".q as $v | .c = .q | .d = $v",
        "# head\nq: \"s\" # qc\n# foot\nc: \"s\" # qc\nd: \"s\" # qc\n",
    ),
    // Block source over non-empty flow vs empty flow target (silent subtree must not collapse).
    (
        "p:\n  - 1\nq: \"s\" # qc\nd: [9]\n",
        ".p as $v | .c = .q | .d = $v",
        "p:\n  - 1\nq: \"s\" # qc\nd: [1]\nc: \"s\" # qc\n",
    ),
    (
        "p:\n  - 1\nq: \"s\" # qc\nd: []\n",
        ".p as $v | .c = .q | .d = $v",
        "p:\n  - 1\nq: \"s\" # qc\nd:\n  - 1\nc: \"s\" # qc\n",
    ),
    // Leading sequence slice followed by a bound assignment chain (#8484 + #8742).
    (
        "a:\n  - 0\n  - \"s\" # qc\n  - 3\n",
        ".a[1:] | .[0] as $v | .[0] = 5 | .[1] = $v",
        "- 5 # qc\n- \"s\" # qc\n",
    ),
];

#[test]
fn later_var_assign_and_mid_pipe_as_copy_presentation() -> Result<()> {
    for &(filter, expected) in ISSUE_ROWS {
        let (out, code) = run_yq_stdin(filter, SMALL, &[])?;
        assert_eq!((out, code), (expected.to_string(), 0), "{filter}");
    }
    for &(filter, expected) in MUTATION_ROWS {
        let (out, code) = run_yq_stdin(filter, SMALL, &[])?;
        assert_eq!((out, code), (expected.to_string(), 0), "{filter}");
    }
    let prefix = DOC.strip_suffix("c: 3\n").unwrap_or(DOC);
    for &(filter, tail) in DOC_TAIL_ROWS {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        let expected = format!("{prefix}{tail}");
        assert_eq!((out, code), (expected, 0), "{filter}");
    }
    for &(doc, filter, expected) in FULL_DOC_ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out, code), (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn flags_and_multi_doc_with_bound_assign_chains() -> Result<()> {
    // `-P` strips scalar quoting while keeping the copied line comments.
    let (out, code) = run_yq_stdin(".q as $v | .c = .q | .d = $v", SMALL, &["-P"])?;
    assert_eq!((out, code), ("q: s # qc\nc: s # qc\nd: s # qc\n".into(), 0));

    let (out, code) = run_yq_stdin(".c = .q | 1 as $i | .d = .q", SMALL, &["-P"])?;
    assert_eq!((out, code), ("q: s # qc\nc: s # qc\nd: s # qc\n".into(), 0));

    // `-o=json` emits pure JSON values.
    let (out, code) = run_yq_stdin(".q as $v | .c = .q | .d = $v", SMALL, &["-o=json", "-I=0"])?;
    assert_eq!(
        (out, code),
        ("{\"q\":\"s\",\"c\":\"s\",\"d\":\"s\"}\n".into(), 0)
    );

    // Multi-document stream preserves each document's own quoting and comments.
    let stream = "q: \"s\" # qc\nc: 3\n---\nq: 't' # tc\nc: 4\n";
    let expected_stream = "\
q: \"s\" # qc
c: \"s\" # qc
d: \"s\" # qc
---
q: 't' # tc
c: 't' # tc
d: 't' # tc
";
    let (out, code) = run_yq_stdin(".q as $v | .c = .q | .d = $v", stream, &[])?;
    assert_eq!((out, code), (expected_stream.into(), 0));

    let (out, code) = run_yq_stdin(".c = .q | 1 as $i | .d = .q", stream, &[])?;
    assert_eq!((out, code), (expected_stream.into(), 0));
    Ok(())
}

/// Mutating an alias-group member or any node in a merge-key document before a later `as` binding
/// must bail out of `unbound_assign_chain` rather than reading a stale peer and copying the wrong
/// node's tag, quoting, or comment (#8742 review). JSON values are pinned against yq v4.53.3.
#[test]
fn alias_and_merge_mutations_bail_out_without_stale_presentation_8742() -> Result<()> {
    let doc1 = "x: &x\n  p: \"s\" # pc\nb: *x\nq: \"qq\" # qc\n";
    let doc2 = "x: &x\n  k: 1\nb: *x\na:\n  - \"same\" # c0\n  - !Danger \"same\" # c1\n";
    let doc2c = "x: &x\n  k: 1\nb: *x\nc: *x\na:\n  - \"same\" # c0\n  - !Danger \"same\" # c1\n";
    let doc3 =
        "base: &m\n  k: 1\nderived:\n  <<: *m\na:\n  - \"same\" # c0\n  - !Danger \"same\" # c1\n";
    let doc_b = "k: 1\nx: &x [1] # xc\nb: *x\nq: \"s\" # qc\nc: 3\n";

    let doc2_k0 =
        "x: &x\n  k: 0\nb: *x\na:\n  - \"same\" # c0\n  - !Danger \"same\" # c1\nd: same\n";
    let doc2_k0_json =
        "{\"x\":{\"k\":0},\"b\":{\"k\":0},\"a\":[\"same\",\"same\"],\"d\":\"same\"}\n";
    let doc2_del = "x: &x {}\nb: *x\na:\n  - \"same\" # c0\n  - !Danger \"same\" # c1\nd: same\n";
    let doc2_del_json = "{\"x\":{},\"b\":{},\"a\":[\"same\",\"same\"],\"d\":\"same\"}\n";

    let cases: &[(&str, &str, &str, &str)] = &[
        (
            doc1,
            ".x.p = .q | .b.p as $v | .d = $v",
            "x: &x\n  p: \"qq\" # pc\nb: *x\nq: \"qq\" # qc\nd: qq\n",
            "{\"x\":{\"p\":\"qq\"},\"b\":{\"p\":\"qq\"},\"q\":\"qq\",\"d\":\"qq\"}\n",
        ),
        (doc2, ".x.k = 0 | .b.k as $i | .d = .a[$i]", doc2_k0, doc2_k0_json),
        (doc2, ".b.k = 0 | .x.k as $i | .d = .a[$i]", doc2_k0, doc2_k0_json),
        (doc2, ".x = {\"k\": 0} | .b.k as $i | .d = .a[$i]", doc2_k0, doc2_k0_json),
        (doc2, ".x.k -= 1 | .b.k as $i | .d = .a[$i]", doc2_k0, doc2_k0_json),
        (doc2, ".x.k += -1 | .b.k as $i | .d = .a[$i]", doc2_k0, doc2_k0_json),
        (doc2, ".b.k -= 1 | .x.k as $i | .d = .a[$i]", doc2_k0, doc2_k0_json),
        (doc2, ".b.k += -1 | .x.k as $i | .d = .a[$i]", doc2_k0, doc2_k0_json),
        (doc2, "del(.x.k) | (.b.k // 0) as $i | .d = .a[$i]", doc2_del, doc2_del_json),
        (doc2, "del(.b.k) | (.x.k // 0) as $i | .d = .a[$i]", doc2_del, doc2_del_json),
        (
            doc2c,
            ".x.k = 0 | .c.k as $i | .d = .a[$i]",
            "x: &x\n  k: 0\nb: *x\nc: *x\na:\n  - \"same\" # c0\n  - !Danger \"same\" # c1\nd: same\n",
            "{\"x\":{\"k\":0},\"b\":{\"k\":0},\"c\":{\"k\":0},\"a\":[\"same\",\"same\"],\"d\":\"same\"}\n",
        ),
        (
            doc3,
            ".base.k = 0 | .derived.k as $i | .d = .a[$i]",
            "base: &m\n  k: 0\nderived:\n  !!merge <<: *m\na:\n  - \"same\" # c0\n  - !Danger \"same\" # c1\nd: same\n",
            "{\"base\":{\"k\":0},\"derived\":{\"k\":0},\"a\":[\"same\",\"same\"],\"d\":\"same\"}\n",
        ),
        (
            doc_b,
            "1 as $i | .b = $i | .c = .q",
            "k: 1\nx: &x [1] # xc\nb: 1\nq: \"s\" # qc\nc: s\n",
            "{\"k\":1,\"x\":[1],\"b\":1,\"q\":\"s\",\"c\":\"s\"}\n",
        ),
    ];

    for &(doc, filter, want_yaml, want_json) in cases {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want_yaml, 0), "yaml: {filter}");
        let (json, jcode) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((json.as_str(), jcode), (want_json, 0), "json: {filter}");
    }
    Ok(())
}
