//! #8139: slice-alias write, update, delete, and key-rename semantics in yq mode.
//!
//! yq builds a slice's result as a copy, but the copy of an alias still points at its anchored
//! node, and a merged member is still the merge source's node. So a write that goes on from an
//! alias member of a slice (`.s[0:1][0].a = 5` over `s: [*x]`) reaches the anchor, and every alias
//! to it sees the change; a write that stays in the copy changes nothing. Every yq row is a live
//! yq v4.53.3 capture, run over a file, over stdin and with `-i`.

use std::io::Write;
use std::process::Command;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};

/// An anchored mapping, an anchored sequence, a sequence holding an alias of each, a plain mapping
/// with an alias inside it and a plain mapping, and a sequence holding a sequence of an alias.
const DOC: &str = "x: &x\n  a: 1\n  n: {m: 2}\nq: &q [1, 2]\ns:\n  - *x\n  - {y: *x}\n  - *q\n  - b: 2\nt: *x\nw: [[*x]]\n";

/// `DOC` with `x` as `x_body` spells it.
fn with_x(x_body: &str) -> String {
    format!(
        "x: &x\n{x_body}q: &q [1, 2]\ns:\n  - *x\n  - {{y: *x}}\n  - *q\n  - b: 2\nt: *x\nw: [[*x]]\n"
    )
}

/// Runs `succinctly yq -i FILTER` over a file holding `input` and returns the file afterwards.
fn in_place(filter: &str, input: &str) -> Result<String> {
    let mut file = NamedTempFile::new()?;
    file.write_all(input.as_bytes())?;
    let status = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", filter])
        .arg(file.path())
        .status()?;
    assert!(status.success(), "-i {filter}");
    Ok(std::fs::read_to_string(file.path())?)
}

/// Every row over a file, over stdin and, where the output is the document, with `-i`.
fn check(rows: &[(&str, &str, &[&str], &str)]) -> Result<()> {
    for (filter, input, args, want) in rows {
        let mut file = NamedTempFile::new()?;
        file.write_all(input.as_bytes())?;
        let path = file.path().to_str().expect("utf-8 temp path");
        let (out, code) = run_yq_file(filter, path, args)?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter} {args:?}");
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(
            (out.as_str(), code),
            (*want, 0),
            "{filter} {args:?} over stdin"
        );
        if args.is_empty() {
            assert_eq!(in_place(filter, input)?, *want, "-i {filter}");
        }
    }
    Ok(())
}

/// A write, an update and a delete that go on from an alias member of a slice land on the anchor,
/// and `s` and `t` keep their `*x`.
#[test]
fn test_write_through_an_alias_member_of_a_slice_reaches_the_anchor_8139() -> Result<()> {
    let a5 = with_x("  a: 5\n  n: {m: 2}\n");
    let a2 = with_x("  a: 2\n  n: {m: 2}\n");
    let a9 = with_x("  a: 9\n  n: {m: 2}\n");
    let z5 = with_x("  a: 1\n  n: {m: 2}\n  z: 5\n");
    let m9 = with_x("  a: 1\n  n: {m: 9}\n");
    let m7 = with_x("  a: 1\n  n: {m: 7}\n");
    let no_a = with_x("  n: {m: 2}\n");
    let q9 = DOC.replace("q: &q [1, 2]", "q: &q [9, 2]");
    check(&[
        (".s[0:1][0].a = 5", DOC, &[], &a5),
        (".s[0:1][0].a |= . + 1", DOC, &[], &a2),
        (".s[0:1][0].a += 1", DOC, &[], &a2),
        // A member the anchor lacks is created in it.
        (".s[0:1][0].z = 5", DOC, &[], &z5),
        // An alias inside a plain member.
        (".s[1:2][0].y.a = 9", DOC, &[], &a9),
        // An alias to a sequence.
        (".s[2:3][0][0] = 9", DOC, &[], &q9),
        // A slice of the slice, a negative index, a bound counted from the back, and `?`.
        (".s[0:1][0:1][0].a = 9", DOC, &[], &a9),
        (".s[0:1][-1].a = 9", DOC, &[], &a9),
        (".s[-4:1][0].n.m = 9", DOC, &[], &m9),
        (".s[0:1]?[0].a = 9", DOC, &[], &a9),
        // An alias one index below a plain member, counted from the back.
        (".w[0:1][0][-1].a = 9", DOC, &[], &a9),
        (".s[0:1][0]?.a = 9", DOC, &[], &a9),
        // An iteration whose every member reaches an anchor.
        (".s[0:1][].a = 5", DOC, &[], &a5),
        (".s[1:2][].y.n.m = 7", DOC, &[], &m7),
        ("del(.s[0:1][0].a)", DOC, &[], &no_a),
        ("del(.s[1:2][0].y.a)", DOC, &[], &no_a),
        // A later stage reads the anchor through another alias.
        (".s[0:1][0].a = 5 | .t.a", DOC, &[], "5\n"),
    ])
}

/// A write that ends at the copy, or stays in a plain member of it, changes nothing.
#[test]
fn test_write_that_stays_in_the_slice_copy_changes_nothing_8139() -> Result<()> {
    check(&[
        (".s[0:1][0] = 5", DOC, &[], DOC),
        (".s[1:2][0].y = 9", DOC, &[], DOC),
        (".s[3:4][0].b = 7", DOC, &[], DOC),
        (".s[0:1][0] |= {\"o\": 1}", DOC, &[], DOC),
        // Past the end of the copy, or of a sequence in it.
        (".s[0:1][5].a = 9", DOC, &[], DOC),
        (".w[0:1][0][3].a = 9", DOC, &[], DOC),
        // An index into a mapping of the copy, an empty slice, and a slice of a mapping.
        (".s[3:4][0][0] = 5", DOC, &[], DOC),
        (".s[0:0][].a = 9", DOC, &[], DOC),
        (".x[0:1][0].a = 5", DOC, &[], DOC),
        // The slice itself.
        (".s[0:1] = 5", DOC, &[], DOC),
    ])
}

/// A merged member of a slice's member is the merge source's node; a member the merge does not
/// bring is created in the copy.
#[test]
fn test_write_through_a_merged_member_of_a_slice_reaches_the_source_8139() -> Result<()> {
    const MERGE: &str = "x: &x\n  a: 1\ns:\n  - *x\nk: [ {<<: *x} ]\n";
    const JSON: &[&str] = &["-o", "json", "-I0"];
    check(&[
        (
            ".k[0:1][0].a = 5",
            MERGE,
            JSON,
            "{\"x\":{\"a\":5},\"s\":[{\"a\":5}],\"k\":[{\"a\":5}]}\n",
        ),
        (
            "del(.k[0:1][0].a)",
            MERGE,
            JSON,
            "{\"x\":{},\"s\":[{}],\"k\":[{}]}\n",
        ),
        (
            ".k[0:1][0].c = 5",
            MERGE,
            JSON,
            "{\"x\":{\"a\":1},\"s\":[{\"a\":1}],\"k\":[{\"a\":1}]}\n",
        ),
        (
            "(.k[0:1][0].a | key) = \"q\"",
            MERGE,
            JSON,
            "{\"x\":{\"q\":1},\"s\":[{\"q\":1}],\"k\":[{\"q\":1}]}\n",
        ),
        (
            "(.k[0:1][0].a | key) |= \"k_\" + .",
            MERGE,
            JSON,
            "{\"x\":{\"k_a\":1},\"s\":[{\"k_a\":1}],\"k\":[{\"k_a\":1}]}\n",
        ),
        (
            "(.k[0:1][0].c | key) = \"q\"",
            MERGE,
            JSON,
            "{\"x\":{\"a\":1},\"s\":[{\"a\":1}],\"k\":[{\"a\":1}]}\n",
        ),
        (
            ".k[0:1][0] |= (.a = 5)",
            MERGE,
            JSON,
            "{\"x\":{\"a\":5},\"s\":[{\"a\":5}],\"k\":[{\"a\":5}]}\n",
        ),
        (
            ".k[0:1] |= (.[0].a = 5)",
            MERGE,
            JSON,
            "{\"x\":{\"a\":5},\"s\":[{\"a\":5}],\"k\":[{\"a\":5}]}\n",
        ),
    ])
}

/// Key renames through an alias member of a slice reach the anchor; copy-only renames do not.
///
/// Covers existing and missing keys, `=` and `|=`, nested aliases, iterations, comments/quoting,
/// and multi-document inputs.
#[test]
fn test_key_rename_through_a_slice_alias_reaches_the_anchor_8139() -> Result<()> {
    let q1 = with_x("  q: 1\n  n: {m: 2}\n");
    let q_null = with_x("  a: 1\n  n: {m: 2}\n  q: null\n");
    let ka1 = with_x("  k_a: 1\n  n: {m: 2}\n");
    let kz_null = with_x("  a: 1\n  n: {m: 2}\n  k_z: null\n");
    let np2 = with_x("  a: 1\n  n: {p: 2}\n");
    let qq = with_x("  q: 1\n  n: {q: 2}\n");
    let k7 = with_x("  7: 1\n  n: {m: 2}\n");
    let k4s = with_x("  \"4\": 1\n  n: {m: 2}\n");
    let commented = "x: &x\n  # c1\n  'a': 1 # c2\ns: [*x]\nt: *x\n";
    let commented_q = "x: &x\n  # c1\n  'q': 1 # c2\ns: [*x]\nt: *x\n";
    let multi = "x: &x {a: 1}\ns: [*x]\nt: *x\n---\nx: &x {a: 10}\ns: [*x]\nt: *x\n";
    let multi_q = "x: &x {q: 1}\ns: [*x]\nt: *x\n---\nx: &x {q: 10}\ns: [*x]\nt: *x\n";
    check(&[
        ("(.s[0:1][0].a | key) = \"q\"", DOC, &[], &q1),
        ("(.s[0:1][0].z | key) = \"q\"", DOC, &[], &q_null),
        ("(.s[0:1][0].a | key) |= \"k_\" + .", DOC, &[], &ka1),
        ("(.s[0:1][0].z | key) |= \"k_\" + .", DOC, &[], &kz_null),
        ("(.s[1:2][0].y.a | key) = \"q\"", DOC, &[], &q1),
        ("(.s[1:2][0].y.z | key) = \"q\"", DOC, &[], &q_null),
        ("(.s[0:1][].a | key) = \"q\"", DOC, &[], &q1),
        ("(.s[0:2][].a | key) = \"q\"", DOC, &[], &q1),
        ("(.s[1:2][0][].a | key) = \"q\"", DOC, &[], &q1),
        ("(.s[0:1][0].n.m | key) = \"p\"", DOC, &[], &np2),
        (
            "((.s[0:1][0].a | key), (.s[0:1][0].n.m | key)) = \"q\"",
            DOC,
            &[],
            &qq,
        ),
        ("(.s[0:1][0].a | key) = 7", DOC, &[], &k7),
        ("(.s[0:1][0].a | key) = \"4\"", DOC, &[], &k4s),
        ("(.s[0:1][0].a | key) = \"q\"", commented, &[], commented_q),
        ("(.s[0:1][0].a | key) = \"q\" | .t.q", DOC, &[], "1\n"),
        ("(.s[0:1][0].a | key) = \"q\"", multi, &[], multi_q),
        // Direct alias rename reaches the anchor; renaming the alias's own key renames only it.
        ("(.t.a | key) = \"q\"", DOC, &[], &q1),
        (
            "(.t | key) = \"u\"",
            DOC,
            &[],
            &DOC.replace("t: *x", "u: *x"),
        ),
        // Renames that stay in the slice copy change nothing.
        ("(.s[3:4][0].b | key) = \"q\"", DOC, &[], DOC),
        ("(.s[3:4][0].z | key) = \"q\"", DOC, &[], DOC),
        ("(.s[0:1][0] | key) = \"q\"", DOC, &[], DOC),
        ("(.s[1:2][0].y | key) = \"q\"", DOC, &[], DOC),
    ])
}

/// Mixed iterations, nested slice updates, and post-write stages reach the anchor.
///
/// Covers alias and plain members in one slice, iterations below a slice member, nested updates
/// whose body writes through a slice, and writes after an earlier stage that did not rebuild the
/// sliced sequence, matching yq v4.53.3.
#[test]
fn test_mixed_iteration_nested_updates_and_later_stages_8139() -> Result<()> {
    let a2 = with_x("  a: 2\n  n: {m: 2}\n");
    let a5 = with_x("  a: 5\n  n: {m: 2}\n");
    let a8 = with_x("  a: 8\n  n: {m: 2}\n");
    let a9 = with_x("  a: 9\n  n: {m: 2}\n");
    let a9_z3 = with_x("  a: 9\n  n: {m: 2}\n  z: 3\n");
    let a9_z9 = with_x("  a: 9\n  n: {m: 2}\n  z: 9\n");
    let a9_m7 = with_x("  a: 9\n  n: {m: 7}\n");
    let a5_m7 = with_x("  a: 5\n  n: {m: 7}\n");
    let a5_n1 = with_x("  a: 5\n  n: 1\n");
    let q1_n1 = with_x("  q: 1\n  n: 1\n");
    let q1 = with_x("  q: 1\n  n: {m: 2}\n");
    let no_a = with_x("  n: {m: 2}\n");
    let no_a_n1 = with_x("  n: 1\n");
    let no_a_empty_n = with_x("  n: {}\n");
    let empty_x = DOC.replace("x: &x\n  a: 1\n  n: {m: 2}\n", "x: &x {}\n");
    let a9_ya9 = with_x("  a: 9\n  n: {m: 2}\n  y:\n    a: 9\n");

    let doc_mix = "x: &x {a: 1}\ny: &y {a: 10}\ns: [*x, {b: 2}, *y]\nt: *x\n";
    let doc_dup = "x: &x {a: 1}\ns: [*x, *x, {b: 2}]\nt: *x\n";
    let doc_nest_map = "x: &x {a: 1}\ns: [{y: *x, z: {a: 100}}]\nt: *x\n";
    let doc_nest_arr = "x: &x {a: 1}\ns: [[*x, {a: 100}]]\nt: *x\n";
    let doc_nest_2 = "x: &x {a: 1}\ns: [[*x], [{a: 100}]]\nt: *x\n";
    let doc_plain_seq = "x: &x {a: 1}\ns: [*x, [1, 2]]\nt: *x\n";

    check(&[
        // Mixed iteration right after a slice, and iteration below a slice member.
        (".s[0:2][].a = 9", DOC, &[], &a9),
        (".s[0:2][].a |= . + 1", DOC, &[], &a2),
        (".s[0:2][].a += 1", DOC, &[], &a2),
        (".s[1:2][0][].a = 9", DOC, &[], &a9),
        (".s[1:2][0][].a |= . + 1", DOC, &[], &a2),
        (".s[1:2][0][].a += 1", DOC, &[], &a2),
        (".s[0:2][].y.a = 9", DOC, &[], &a9_ya9),
        (
            ".s[0:3][].a = 9",
            doc_mix,
            &[],
            "x: &x {a: 9}\ny: &y {a: 9}\ns: [*x, {b: 2}, *y]\nt: *x\n",
        ),
        (
            ".s[0:3][].a += 1",
            doc_mix,
            &[],
            "x: &x {a: 2}\ny: &y {a: 11}\ns: [*x, {b: 2}, *y]\nt: *x\n",
        ),
        (
            ".s[0:3][].a += 1",
            doc_dup,
            &[],
            "x: &x {a: 3}\ns: [*x, *x, {b: 2}]\nt: *x\n",
        ),
        (
            ".s[0:1][0][].a = 9",
            doc_nest_map,
            &[],
            "x: &x {a: 9}\ns: [{y: *x, z: {a: 100}}]\nt: *x\n",
        ),
        (
            ".s[0:1][0][].a = 9",
            doc_nest_arr,
            &[],
            "x: &x {a: 9}\ns: [[*x, {a: 100}]]\nt: *x\n",
        ),
        (
            ".s[0:2][][].a = 9",
            doc_nest_2,
            &[],
            "x: &x {a: 9}\ns: [[*x], [{a: 100}]]\nt: *x\n",
        ),
        (
            ".s[0:2][].a? = 9",
            doc_plain_seq,
            &[],
            "x: &x {a: 9}\ns: [*x, [1, 2]]\nt: *x\n",
        ),
        // `del` with an iteration after a slice.
        ("del(.s[0:1][].a)", DOC, &[], &no_a),
        ("del(.s[0:2][].a)", DOC, &[], &no_a),
        ("del(.s[1:2][].y.a)", DOC, &[], &no_a),
        ("del(.s[1:2][0][].a)", DOC, &[], &no_a),
        ("del(.s[3:4][].b)", DOC, &[], DOC),
        // Nested updates (`|=` and `with`) through a slice.
        (".s[0:1] |= (.[0].a = 9)", DOC, &[], &a9),
        (".s[0:1][0] |= (.a = 9)", DOC, &[], &a9),
        (".s[0:1][0].a |= (. = 5)", DOC, &[], &a5),
        (".s[0:1][0] |= (.a = 9 | .z = 3)", DOC, &[], &a9_z3),
        (".s[0:1][0] |= (.a = .n.m)", DOC, &[], &a2),
        (".s[0:1][0] |= (.a = 9 | .z = .a)", DOC, &[], &a9_z9),
        (".s[0:1][0] |= del(.a)", DOC, &[], &no_a),
        (".s[0:1] |= del(.[0].a)", DOC, &[], &no_a),
        (".s[0:1] |= (.[0].a |= . + 1)", DOC, &[], &a2),
        (".s[0:1][0] |= (.a += 1)", DOC, &[], &a2),
        (".s[0:1][0] |= ((.a | key) = \"q\")", DOC, &[], &q1),
        (".s[1:2][0] |= (.y.a = 9)", DOC, &[], &a9),
        (".s[0:1][0] |= (select(.a == 1) |= (.a = 9))", DOC, &[], &a9),
        (".s[0:1][0] |= (select(.a == 2) |= (.a = 9))", DOC, &[], DOC),
        (".s[0:1][0].a |= (select(. == 1) |= 8)", DOC, &[], &a8),
        (".s[0:1][0].a |= (select(. == 2) |= 8)", DOC, &[], DOC),
        (".s[0:2] |= (.[].a = 9)", DOC, &[], &a9),
        (".s[0:2][] |= (.a = 9)", DOC, &[], &a9),
        (".s[0:1] |= (.[0] |= (.a = 9))", DOC, &[], &a9),
        (".s[0:2] |= (.[0].a = 9 | .[1].y.n.m = 7)", DOC, &[], &a9_m7),
        (
            ".s[0:2] |= (del(.[0].a) | del(.[1].y.n.m))",
            DOC,
            &[],
            &no_a_empty_n,
        ),
        (".s[0:1][0] |= (.a = 9 | . = {\"o\": 1})", DOC, &[], &a9),
        (".s[0:1][0] |= (. = {\"a\": 1} | .a = 9)", DOC, &[], DOC),
        (".s[3:4][0] |= (.b = 9)", DOC, &[], DOC),
        (".s[0:1][0] |= (. = 9)", DOC, &[], DOC),
        ("with(.s[0:1][0]; .a = 9)", DOC, &[], &a9),
        ("with(.s[0:1]; .[0].a = 9)", DOC, &[], &a9),
        // Earlier stages that did not rebuild `.s`.
        (".t.n = 1 | .s[0:1][0].a = 5", DOC, &[], &a5_n1),
        (".t.n = 1 | (.s[0:1][0].a | key) = \"q\"", DOC, &[], &q1_n1),
        (".t.n = 1 | del(.s[0:1][0].a)", DOC, &[], &no_a_n1),
        (
            ".s[3].b = 9 | .s[0:1][0].a = 5",
            DOC,
            &[],
            &a5.replace("b: 2", "b: 9"),
        ),
        (".s[0:1][0].a = 5 | .s[0:1][0].n.m = 7", DOC, &[], &a5_m7),
        (
            "del(.s[3]) | .s[0:1][0].a = 5",
            DOC,
            &[],
            &a5.replace("  - b: 2\n", ""),
        ),
        (
            "del(.s[0]) | .s[0:1][0].y.a = 5",
            DOC,
            &[],
            &a5.replace("  - *x\n", ""),
        ),
        ("del(.s[0:1][0].a, .t.n)", DOC, &[], &empty_x),
        ("del(.t.n, .s[0:1][0].a)", DOC, &[], &empty_x),
    ])?;

    // Errors from plain-copy siblings in mixed iterations and nested slice bodies still propagate.
    for (filter, input) in [
        (".s[0:4][].a = 9", DOC),
        (".s[0:2][].a = 9", doc_plain_seq),
        (
            ".s[0:2][].a |= . - 1",
            "x: &x {a: 1}\ns: [*x, {a: \"foo\"}]\nt: *x\n",
        ),
        (".s[0:1][0] |= (.a = error(\"boom\"))", DOC),
        (".s[3:4][0] |= (.b = error(\"boom\"))", DOC),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_ne!(code, 0, "{filter}: stdout={stdout:?} stderr={stderr:?}");
    }
    Ok(())
}

/// jq has no aliases: a write through a slice of a JSON input is unchanged.
#[test]
fn test_jq_write_through_a_slice_is_unchanged_8139() -> Result<()> {
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["jq", "-c", ".s[0:1][0].a = 5"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            child
                .stdin
                .take()
                .expect("piped stdin")
                .write_all(b"{\"s\":[{\"a\":1}]}")?;
            child.wait_with_output()
        })?;
    assert_eq!(String::from_utf8(output.stdout)?, "{\"s\":[{\"a\":5}]}\n");
    Ok(())
}

/// Anchored sequences vs slices yq does not carry to any anchor (#8208 review rows).
///
/// Covers writes through an anchored sequence (`.r[0:1]...`) or a sequence reached through an
/// alias field (`.n.r[0:1]...`), and writes yq discards: a slice taken directly on an alias of a
/// sequence (`.v[0:1]...`), a slice of a rebuilt sequence, a rebound slot, or a scalar-alias
/// update that replaces the copy itself.
#[test]
fn test_anchored_sequence_and_writes_yq_does_not_carry_8139() -> Result<()> {
    const D11: &str = "x: &x {a: {b: 1}}\ns: [*x]\nr: &r [*x]\nv: *r\n";
    const D11_B5: &str = "x: &x {a: {b: 5}}\ns: [*x]\nr: &r [*x]\nv: *r\n";
    const D11_B2: &str = "x: &x {a: {b: 2}}\ns: [*x]\nr: &r [*x]\nv: *r\n";
    const D11_Q1: &str = "x: &x {a: {q: 1}}\ns: [*x]\nr: &r [*x]\nv: *r\n";
    const D11_DEL: &str = "x: &x {a: {}}\ns: [*x]\nr: &r [*x]\nv: *r\n";
    const D_IN_ANCHOR: &str = "x: &x {a: {b: 1}}\nm: &m {r: [*x]}\nn: *m\n";
    const D_IN_ANCHOR_B5: &str = "x: &x {a: {b: 5}}\nm: &m {r: [*x]}\nn: *m\n";
    const D_PLAIN_IN_ANCHOR: &str = "r: &r [{a: 1}]\nv: *r\n";
    const D_MSEQ: &str = "x: &x {a: 1}\nm: &m {s: [*x]}\nk: {<<: *m}\n";
    const D_MALIAS: &str = "x: &x {a: 1}\nr: &r [*x]\nm: &m {s: *r}\nk: {<<: *m}\n";
    const D13: &str = "x: &x {a: 1}\ns: &s [*x, {a: 5}]\nw: *s\nt: {n: 1}\n";
    const D7: &str = "s: [&x {a: 1}, *x, {a: 2}]\nt: *x\n";
    const D7_ADDED: &str = "s: [&x {a: 1}, *x, {a: 2}, {a: 0}]\nt: *x\n";
    const D6: &str = "x: &x 1\ns: [*x, 2, *x]\nt: {n: 1}\n";
    const REBIND: &str = "x: &x {a: 1}\ns: [*x]\nt: *x\n";
    const JSON: &[&str] = &["-o", "json", "-I0"];
    check(&[
        (".v[0:1][0].a.b = 5", D11, &[], D11),
        ("(.v[0:1][0].a.b | key) = \"q\"", D11, &[], D11),
        (".v[0:1] |= (.[0].a.b = 5)", D11, &[], D11),
        // Writing, updating, deleting, or renaming through the anchored sequence itself reaches `x`.
        (".r[0:1][0].a.b = 5", D11, &[], D11_B5),
        (".r[0:1][0].a.b |= . + 1", D11, &[], D11_B2),
        ("del(.r[0:1][0].a.b)", D11, &[], D11_DEL),
        ("(.r[0:1][0].a.b | key) = \"q\"", D11, &[], D11_Q1),
        (".r[0:1] |= (.[0].a.b = 5)", D11, &[], D11_B5),
        (".r[0:1][0] = 5", D11, &[], D11),
        (".r[0:1][0].a = 5", D_PLAIN_IN_ANCHOR, &[], D_PLAIN_IN_ANCHOR),
        // A sequence inside an anchored mapping reached directly or through its alias.
        (".m.r[0:1][0].a.b = 5", D_IN_ANCHOR, &[], D_IN_ANCHOR_B5),
        (".n.r[0:1][0].a.b = 5", D_IN_ANCHOR, &[], D_IN_ANCHOR_B5),
        // A merged sequence vs a merged alias to a sequence.
        (
            ".k.s[0:1][0].a = 5",
            D_MSEQ,
            JSON,
            "{\"x\":{\"a\":5},\"m\":{\"s\":[{\"a\":5}]},\"k\":{\"s\":[{\"a\":5}]}}\n",
        ),
        (
            ".k.s[0:1][0].a = 5",
            D_MALIAS,
            JSON,
            "{\"x\":{\"a\":1},\"r\":[{\"a\":1}],\"m\":{\"s\":[{\"a\":1}]},\"k\":{\"s\":[{\"a\":1}]}}\n",
        ),
        (".v[0:1][0].a.b |= . + 1", D11, &[], D11),
        ("del(.v[0:1][0].a.b)", D11, &[], D11),
        (".w[0:1][0].a = 5", D13, &[], D13),
        (".w[0:1][0].a = .x.a + 10", D13, &[], D13),
        ("del(.w[0:1][0].a)", D13, &[], D13),
        (
            "(.w[0:1][0].a, .x.a) |= . + 1",
            D13,
            &[],
            "x: &x {a: 2}\ns: &s [*x, {a: 5}]\nw: *s\nt: {n: 1}\n",
        ),
        (".s += [{\"a\": 0}] | .s[1:][0].a = 5", D7, &[], D7_ADDED),
        (".s += [{\"a\": 0}] | del(.s[1:][0].a)", D7, &[], D7_ADDED),
        (".s += [{\"a\": 0}] | .s[1:2][0].y.a = 5", D7, &[], D7_ADDED),
        (".s[0:1][0] |= select(. == 1) |= 8", D6, &[], D6),
        // An earlier stage that keeps the values but rebuilds the sequence or rebinds the slot.
        (".s += [] | .s[1:][0].a = 5", D7, &[], D7),
        (".s += [] | (.s[1:][0].a | key) = \"q\"", D7, &[], D7),
        (
            ".s[0] = {\"a\": 1} | .s[0:1][0].a = 5",
            REBIND,
            JSON,
            "{\"x\":{\"a\":1},\"s\":[{\"a\":1}],\"t\":{\"a\":1}}\n",
        ),
    ])
}

/// Non-sequence slices write nothing through the slice in a document with an alias.
///
/// Covers mappings, scalars, missing members, and field steps over scalars before the slice.
#[test]
fn test_slice_of_a_non_sequence_writes_nothing_through_it_8139() -> Result<()> {
    const COV: &str = "x: &x {a: 1}\ns: [*x]\np: {a: 1}\nstr: hello\n";
    check(&[
        (".p[0:1][0].a = 5", COV, &[], COV),
        (".str[0:1][0].a = 5", COV, &[], COV),
        (".p.a[0:1][0].b = 5", COV, &[], COV),
        // yq creates the missing member as `null`.
        (".zz[0:1][0].a = 5", COV, &[], &format!("{COV}zz: null\n")),
        // A field step over a scalar before the slice.
        (".p.a.q[0:1][0].b = 5", COV, &[], COV),
        (".str.q[0:1][0].b = 5", COV, &[], COV),
    ])
}

/// Regression rows for copy-local rebinds/deletes, multi-target updates, duplicate aliases, and
/// comma bodies (#8139 review).
#[test]
fn test_slice_alias_review_regressions_8139() -> Result<()> {
    const D1: &str = "x: &x {a: 1}\ns: [*x]\nt: *x\n";
    const D2: &str = "x: &x {a: 1}\ns: [{y: *x}]\nt: *x\n";
    const D3: &str = "x: &x {a: 1}\ny: &y {a: 2}\ns: [*x, *y]\n";
    const D3Z: &str = "x: &x {a: 1}\ny: &y {a: 2}\nz: &z {a: 3}\ns: [*x, *y, *z]\n";
    const D4: &str = "x: &x {a: 1}\ns: [*x, *x]\nt: *x\n";
    const D5: &str = "x: &x {a: 1}\ns: [*x]\nt: *x\nk: 0\n";
    const D_ARR: &str = "x: &x {a: 1}\ny: &y {a: 2}\ns: [{arr: [*x, *y]}]\n";
    const D_PLAIN: &str = "x: &x {a: 1}\ns: [*x, {p: 1}]\nt: *x\n";
    const D_MIX_Y: &str = "x: &x {a: 1}\ns: [*x, {y: *x}]\nt: *x\n";
    const JSON: &[&str] = &["-o", "json", "-I0"];
    check(&[
        // Copy-local child rebind/delete inside a slice update body must not mutate the detached
        // anchor; copy-local array deletes shift subsequent indices onto the remaining live slots.
        (".s[0:1] |= (.[0] = {\"a\": 1} | .[0].a = 9)", D1, &[], D1),
        (".s[0:1][0] |= (.y = {\"a\": 1} | .y.a = 9)", D2, &[], D2),
        (
            ".s[0:2] |= (del(.[0]) | .[0].a = 9)",
            D3,
            &[],
            "x: &x {a: 1}\ny: &y {a: 9}\ns: [*x, *y]\n",
        ),
        (
            ".s[0:1] |= (.[0] |= (. = {\"a\": 1}) | .[0].a = 9)",
            D1,
            &[],
            D1,
        ),
        (
            ".s[0:3] |= (del(.[0]) | .[1].a = 9)",
            D3Z,
            &[],
            "x: &x {a: 1}\ny: &y {a: 2}\nz: &z {a: 9}\ns: [*x, *y, *z]\n",
        ),
        (".s[0:1][0] |= (del(.y) | .y.a = 9)", D2, &[], D2),
        (
            ".s[0:1] |= (.[0] += {\"b\": 2} | .[0].a = 9)",
            D1,
            &[],
            "x: &x {a: 9}\ns: [*x]\nt: *x\n",
        ),
        (
            ".s[0:1][0] |= (del(.arr[0]) | .arr[0].a = 9)",
            D_ARR,
            &[],
            "x: &x {a: 1}\ny: &y {a: 9}\ns: [{arr: [*x, *y]}]\n",
        ),
        (
            ".s[0:1] |= (.[0] |= (.a = 2) | .[0].a = 9)",
            D1,
            &[],
            "x: &x {a: 9}\ns: [*x]\nt: *x\n",
        ),
        (
            ".s[0:1][0] |= (.a = 1 | .a = 9)",
            D1,
            &[],
            "x: &x {a: 9}\ns: [*x]\nt: *x\n",
        ),
        (
            ".s[0:2] |= (.[0] = {\"a\": 1} | del(.[0]) | .[0].a = 9)",
            D3,
            &[],
            "x: &x {a: 1}\ny: &y {a: 9}\ns: [*x, *y]\n",
        ),
        (
            ".s[0:3] |= (del(.[0], .[1]) | .[0].a = 9)",
            D3Z,
            &[],
            "x: &x {a: 1}\ny: &y {a: 2}\nz: &z {a: 9}\ns: [*x, *y, *z]\n",
        ),
        (
            ".s[0:2] |= (.[1] = {\"a\": 2} | del(.[0]) | .[0].a = 9)",
            D3,
            &[],
            D3,
        ),
        (
            ".s[0:2] |= (.[].y = {\"a\": 1} | .[1].y.a = 9)",
            D_MIX_Y,
            JSON,
            "{\"x\":{\"a\":1,\"y\":{\"a\":1}},\"s\":[{\"a\":1,\"y\":{\"a\":1}},{\"y\":{\"a\":1,\"y\":{\"a\":1}}}],\"t\":{\"a\":1,\"y\":{\"a\":1}}}\n",
        ),
        // Multi-target updates mixing direct alias and slice targets stay in sync.
        (
            "(.t, .s[0:1][0]) |= (.a += 1)",
            D1,
            &[],
            "x: &x {a: 3}\ns: [*x]\nt: *x\n",
        ),
        (
            ".k = 1 | (.t, .s[0:1][0]) |= (.a += 1)",
            D5,
            &[],
            "x: &x {a: 3}\ns: [*x]\nt: *x\nk: 1\n",
        ),
        (
            "(.s[0:1][0], .t) |= (.a += 1)",
            D1,
            &[],
            "x: &x {a: 3}\ns: [*x]\nt: *x\n",
        ),
        // Rebinding a slot via `=` or nested `|=` detaches subsequent slice writes and deletes.
        (
            ".s[0] = {\"a\": 1} | del(.s[0:1][0].a)",
            D1,
            JSON,
            "{\"x\":{\"a\":1},\"s\":[{\"a\":1}],\"t\":{\"a\":1}}\n",
        ),
        (
            ".s |= (.[0] = {\"a\": 1}) | .s[0:1][0].a = 5",
            D1,
            JSON,
            "{\"x\":{\"a\":1},\"s\":[{\"a\":1}],\"t\":{\"a\":1}}\n",
        ),
        (
            ". |= (.s = [{\"a\": 1}]) | .s[0:1][0].a = 5",
            D1,
            JSON,
            "{\"x\":{\"a\":1},\"s\":[{\"a\":1}],\"t\":{\"a\":1}}\n",
        ),
        (
            ".s |= (.[0] = {\"a\": 1}) | del(.s[0:1][0].a)",
            D1,
            JSON,
            "{\"x\":{\"a\":1},\"s\":[{\"a\":1}],\"t\":{\"a\":1}}\n",
        ),
        (
            ".s |= del(.[0]) | .s[0:1][0].a = 5",
            D3,
            JSON,
            "{\"x\":{\"a\":1},\"y\":{\"a\":5},\"s\":[{\"a\":5}]}\n",
        ),
        (
            ".s |= (. = [{\"a\": 1}]) | .s[0:1][0].a = 5",
            D1,
            JSON,
            "{\"x\":{\"a\":1},\"s\":[{\"a\":1}],\"t\":{\"a\":1}}\n",
        ),
        (
            ".s[0] |= (.a = 2) | del(.s[0:1][0].a)",
            D1,
            JSON,
            "{\"x\":{},\"s\":[{}],\"t\":{}}\n",
        ),
        (
            ".s[0].a = 2 | del(.s[0:1][0].a)",
            D1,
            JSON,
            "{\"x\":{},\"s\":[{}],\"t\":{}}\n",
        ),
        (
            ".s[0] |= (.a = 2) | .s[0:1][0].a = 5",
            D1,
            JSON,
            "{\"x\":{\"a\":5},\"s\":[{\"a\":5}],\"t\":{\"a\":5}}\n",
        ),
        (
            ".s[0] |= (. = {\"a\": 1}) | del(.s[0:1][0].a)",
            D1,
            JSON,
            "{\"x\":{\"a\":1},\"s\":[{\"a\":1}],\"t\":{\"a\":1}}\n",
        ),
        // Duplicate aliases across targets and within one slice refresh from live doc.
        (
            ".s[0:2][] |= (.a = .a + 1)",
            D4,
            &[],
            "x: &x {a: 3}\ns: [*x, *x]\nt: *x\n",
        ),
        (
            ".s[0:2] |= (.[0].a = 9 | .[1].z = .[1].a)",
            D4,
            &[],
            "x: &x {a: 9, z: 9}\ns: [*x, *x]\nt: *x\n",
        ),
        (
            ".s[0:2] |= ((.[0].a = 9), (.[1].z = .[1].a))",
            D4,
            &[],
            "x: &x {a: 9, z: 9}\ns: [*x, *x]\nt: *x\n",
        ),
        (
            ".s[0:2] |= (.[0].a = 9 | .[1].p = 7 | .[0].b = 8)",
            D_PLAIN,
            &[],
            "x: &x {a: 9, b: 8}\ns: [*x, {p: 1}]\nt: *x\n",
        ),
        // Comma bodies inside a slice update.
        (
            ".s[0:1][0] |= ((.a = 9), (.z = 3))",
            D1,
            &[],
            "x: &x {a: 9, z: 3}\ns: [*x]\nt: *x\n",
        ),
        (
            ".s[0:1][0] |= ((.a = 9), (.a = 2))",
            D1,
            &[],
            "x: &x {a: 2}\ns: [*x]\nt: *x\n",
        ),
        (
            ".s[0:1][0] |= ((.a = 9 | .b = 2), (.c = 3))",
            D1,
            &[],
            "x: &x {a: 9, b: 2, c: 3}\ns: [*x]\nt: *x\n",
        ),
        (
            ".s[0:1] |= ((.[0] = {\"a\": 1}), (.[0].a = 9))",
            D1,
            &[],
            D1,
        ),
        (
            ".s[0:1][0] |= ((. = {\"a\": 1}), (.a = 9))",
            D1,
            &[],
            D1,
        ),
        (
            ".s[0:2] |= ((del(.[0])), (.[0].a = 9))",
            D3,
            &[],
            "x: &x {a: 1}\ny: &y {a: 9}\ns: [*x, *y]\n",
        ),
        (".s[0:1] |= ((del(.[0])), (.[0].a = 9))", D1, &[], D1),
        (
            ".s[0:1][0] |= ((select(false) | .a = 9), (.z = 3))",
            D1,
            &[],
            "x: &x {a: 1, z: 3}\ns: [*x]\nt: *x\n",
        ),
        (
            ".s[0:1][0] |= ((.z = 3), (select(false) | .a = 9))",
            D1,
            &[],
            "x: &x {a: 1, z: 3}\ns: [*x]\nt: *x\n",
        ),
        (".s[0:1][0] |= (select(false), select(false))", D1, &[], D1),
        (
            ".s[0:1][0] |= ((select(false) | .a = 9), (.z = 3), (.w = 4))",
            D1,
            &[],
            "x: &x {a: 1, z: 3, w: 4}\ns: [*x]\nt: *x\n",
        ),
        (
            ".s[0:1][0] |= ((select(true) | .a = 9), (.z = 3))",
            D1,
            &[],
            "x: &x {a: 9, z: 3}\ns: [*x]\nt: *x\n",
        ),
    ])
}

/// An update whose body writes changes nothing through a slice's plain members, as in yq: those
/// writes stay in the slice's copy, beside an alias member whose write reaches the anchor. Plain
/// members skip the slice-body route's whole-document passes, which made these updates quadratic
/// in the sequence's length.
#[test]
fn test_update_of_a_slice_of_plain_members_changes_nothing_8139() -> Result<()> {
    const PLAIN: &str =
        "x: &x {a: 0}\nr: *x\ns:\n  - {a: 0, b: v0}\n  - {a: 1, b: v1}\n  - {a: 2, b: v2}\n";
    const MIXED: &str = "x: &x {a: 0}\ns: [*x, {a: 5}, {a: 6}]\n";
    const MIXED_A1: &str = "x: &x {a: 1}\ns: [*x, {a: 5}, {a: 6}]\n";
    const SCALAR: &str = "x: &x {a: 0}\ns: [*x, 5]\n";
    const SCALAR_A1: &str = "x: &x {a: 1}\ns: [*x, 5]\n";
    check(&[
        (".s[1:][] |= (.a = 1)", PLAIN, &[], PLAIN),
        (".s[1:] |= (.[0].a = 1)", PLAIN, &[], PLAIN),
        (".s[1:][].a = 1", PLAIN, &[], PLAIN),
        (".s[0:][] |= (.a = 1)", MIXED, &[], MIXED_A1),
        (".s[0:] |= (.[].a = 1)", MIXED, &[], MIXED_A1),
        (".s[0:][] |= (.a = 1)", SCALAR, &[], SCALAR_A1),
        (".s[1:][] |= (.a = 1)", SCALAR, &[], SCALAR),
    ])
}

/// Not yq's answers, recorded in docs/compliance/yq/limitations.md: a slice-update body stage that
/// is not a write, `select`, `if` or comma runs on the slice's copy only, where yq writes `x.a: 9`
/// through the alias member for both. Pinned, so a change shows.
#[test]
fn test_unmodelled_slice_update_body_writes_nothing_through_the_alias_8139() -> Result<()> {
    const M: &str = "x: &x {a: 1}\ns: [*x]\n";
    for filter in [
        ".s[0:1] |= map(.a = 9)",
        ".s[0:1] |= (. as $v | .[0].a = 9)",
    ] {
        let (out, code) = run_yq_stdin(filter, M, &[])?;
        assert_eq!((out.as_str(), code), (M, 0), "{filter}");
    }
    Ok(())
}
