//! #8139: yq builds a slice's result as a copy, but the copy of an alias still points at its
//! anchored node, and a merged member is still the merge source's node. So a write that goes on
//! from an alias member of a slice (`.s[0:1][0].a = 5` over `s: [*x]`) reaches the anchor, and
//! every alias to it sees the change; a write that stays in the copy changes nothing. Every yq row
//! is a live yq v4.53.3 capture, run over a file, over stdin and with `-i`.

use std::io::Write;
use std::process::Command;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin};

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
    ])
}

/// Kept as before, recorded in `docs/compliance/yq/limitations.md`: a key rename through a slice
/// renames and creates nothing, where yq renames (or creates and renames) the anchor's member; an
/// iteration that is not right after the slice, or takes a member that stays in the copy, writes
/// nothing, where yq writes the members that reach an anchor; and an update whose body itself
/// writes, and a write after an earlier stage wrote to the document, write nothing through the
/// slice. A `del` of a comma of paths through a slice (#8728) and a `del` with an iteration after
/// the slice (#8824) now reach the anchor, matching yq.
#[test]
fn test_rename_mixed_iteration_and_comma_delete_keep_their_answer_8139() -> Result<()> {
    let no_a = with_x("  n: {m: 2}\n");
    let empty_x = DOC.replace("x: &x\n  a: 1\n  n: {m: 2}\n", "x: &x {}\n");
    check(&[
        // yq: `x` holds `q: 1`.
        ("(.s[0:1][0].a | key) = \"q\"", DOC, &[], DOC),
        // yq: `x` holds `q: null`.
        ("(.s[0:1][0].z | key) = \"q\"", DOC, &[], DOC),
        // yq: `x` holds `a: 9`.
        (".s[0:2][].a = 9", DOC, &[], DOC),
        (".s[1:2][0][].a = 9", DOC, &[], DOC),
        // #8824: `del` with an iteration after a slice now reaches the anchor, matching yq.
        ("del(.s[0:1][].a)", DOC, &[], &no_a),
        ("del(.s[0:2][].a)", DOC, &[], &no_a),
        ("del(.s[1:2][].y.a)", DOC, &[], &no_a),
        ("del(.s[3:4][].b)", DOC, &[], DOC),
        // yq: `x` holds `a: 9`.
        (".s[0:1] |= (.[0].a = 9)", DOC, &[], DOC),
        (".s[0:1][0] |= (.a = 9)", DOC, &[], DOC),
        // yq: `x` holds `a: 5`.
        (".s[0:1][0].a |= (. = 5)", DOC, &[], DOC),
        (
            ".t.n = 1 | .s[0:1][0].a = 5",
            DOC,
            &[],
            &with_x("  a: 1\n  n: 1\n"),
        ),
        ("del(.s[0:1][0].a, .t.n)", DOC, &[], &empty_x),
        ("del(.t.n, .s[0:1][0].a)", DOC, &[], &empty_x),
    ])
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

/// Where yq writes nothing through the slice, as here: a slice taken through an alias of a
/// sequence, a slice in a document an earlier stage rebuilt, and an update whose body writes again
/// (#8208 review rows).
#[test]
fn test_writes_yq_does_not_carry_to_the_anchor_change_nothing_8139() -> Result<()> {
    const D11: &str = "x: &x {a: {b: 1}}\ns: [*x]\nr: &r [*x]\nv: *r\n";
    const D13: &str = "x: &x {a: 1}\ns: &s [*x, {a: 5}]\nw: *s\nt: {n: 1}\n";
    const D7: &str = "s: [&x {a: 1}, *x, {a: 2}]\nt: *x\n";
    const D7_ADDED: &str = "s: [&x {a: 1}, *x, {a: 2}, {a: 0}]\nt: *x\n";
    const D6: &str = "x: &x 1\ns: [*x, 2, *x]\nt: {n: 1}\n";
    check(&[
        (".v[0:1][0].a.b = 5", D11, &[], D11),
        // Kept: yq writes `x.a.b: 5` through the anchored sequence itself.
        (".r[0:1][0].a.b = 5", D11, &[], D11),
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
        // An earlier stage that keeps the values but rebuilds the sequence.
        (".s += [] | .s[1:][0].a = 5", D7, &[], D7),
    ])
}

/// A slice whose target is not a sequence (a mapping, a scalar, a missing member), or whose path
/// reaches it through a field of a scalar, writes nothing through the slice, as in yq, in a
/// document with an alias.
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
