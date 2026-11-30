//! #8140: yq reads `(.a, .t | key) = "q"` as `.a, (.t | key)` (a pipe binds tighter than `,`) and
//! both writes `.a` and renames `t`. The key branches of such a comma were dropped. With a scalar
//! literal on the right, each value branch is now written and each key branch renamed, a branch
//! through a slice writing nothing (yq writes to its copy of the slice). Every yq row is a live yq
//! v4.53.3 capture, run over a file and over stdin; the rows yq answers differently keep the
//! answer they had before, which writes the value branches only.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin};

/// Sequences of mappings, two scalars and a flow mapping.
const DOC: &str = "s:\n  - a: 1\n    b: 2\n  - a: 3\nt: 2\nu: 3\nm: {x: 1, y: 2}\n";
/// `DOC` with comments, in block style.
const COMMENTED: &str =
    "# head\ns:\n  - a: 1 # ca\n  - a: 3\nt: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n";
/// An anchored mapping and an alias of it.
const ALIAS: &str = "x: &x {a: 1}\nr: *x\nt: 2\n";
/// A sequence of mappings at the root.
const SEQ: &str = "- a: 1\n  b: 2\n- c: 3\n";
/// Two documents.
const MULTI: &str = "s:\n  - a: 1\nt: 2\n---\ns:\n  - a: 3\nt: 4\n";

const JSON: &[&str] = &["-o", "json", "-I0"];
const EA: &[&str] = &["ea"];

/// Every row over a file and over stdin.
fn check(rows: &[(&str, &str, &[&str], &str)]) -> Result<()> {
    for (filter, input, args, want) in rows {
        let mut file = NamedTempFile::new()?;
        file.write_all(input.as_bytes())?;
        let path = file.path().to_str().expect("utf-8 temp path");
        let (out, code) = run_yq_file(filter, path, args)?;
        assert_eq!(
            (out.as_str(), code),
            (*want, 0),
            "{filter} {args:?} over {input:?}"
        );
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(
            (out.as_str(), code),
            (*want, 0),
            "{filter} {args:?} over stdin {input:?}"
        );
    }
    Ok(())
}

/// Value branches through slices, plain members and the root's own members, in either order, with
/// `=` and `|=` and every kind of scalar literal: the plain value branches are written, the key
/// branches renamed, and a branch through a slice changes nothing, as in yq.
#[test]
fn test_mixed_comma_writes_values_and_renames_keys_8140() -> Result<()> {
    check(&[
        ("(.s[0:1][0].a, .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("((.s[0:1] | .[0]), .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.s[1:][0].a, (.t | key)) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.t | key, .s[-1:][0].a) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.s[0:1][0:1][0].a, .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.s[0:1], .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.s[0:1][0].a, .t | key) |= \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.s[0].a, .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":\"q\",\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.t, .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":\"q\",\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.t | key, .t) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":\"q\",\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.m | key, .m.x) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":3,\"q\":{\"x\":\"q\",\"y\":2}}\n"),
        ("(.m.x, .m | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":3,\"q\":{\"x\":\"q\",\"y\":2}}\n"),
        ("(.m, .m.x | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":3,\"m\":\"q\"}\n"),
        ("(.u, .t | key) = 7", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"7\":2,\"u\":7,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .t | key) = null", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"null\":2,\"u\":null,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .t | key) = true", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"true\":2,\"u\":true,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .t | key) = 1.5", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"1.5\":2,\"u\":1.5,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.t | key, .m.x | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":{\"q\":1,\"y\":2}}\n"),
        ("(.zz, .m.x | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":3,\"m\":{\"q\":1,\"y\":2},\"zz\":\"q\"}\n"),
        ("(.n.s[0:1][0].a, .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2},\"n\":{\"s\":null}}\n"),
        ("(.s[5:6][0].a, .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, (.s[0:1][0].a | key), .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":\"q\",\"m\":{\"x\":1,\"y\":2}}\n"),
    ])
}

/// A sequence at the root: an index names an item, and a key branch a member of one.
#[test]
fn test_mixed_comma_over_a_sequence_8140() -> Result<()> {
    check(&[
        (
            "(.[0].a, .[1].c | key) = \"q\"",
            SEQ,
            JSON,
            "[{\"a\":\"q\",\"b\":2},{\"q\":3}]\n",
        ),
        (
            "(.[0:1][0].a, .[1].c | key) = \"q\"",
            SEQ,
            JSON,
            "[{\"a\":1,\"b\":2},{\"q\":3}]\n",
        ),
        (
            "(.[0], .[1].c | key) = \"q\"",
            SEQ,
            JSON,
            "[\"q\",{\"q\":3}]\n",
        ),
        (
            "(.[-1:][0].c, .[0].b | key) = \"q\"",
            SEQ,
            JSON,
            "[{\"a\":1,\"q\":2},{\"c\":3}]\n",
        ),
    ])
}

/// Comments stay where they were, the renamed key's with it, as yq keeps them.
#[test]
fn test_mixed_comma_keeps_the_presentation_8140() -> Result<()> {
    check(&[
        ("(.s[0:1][0].a, .t | key) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n"),
        ("(.s[0:1][0].a, .t | key) |= \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n"),
        ("(.u, .m.x | key) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nt: 2 # ct\nu: q # cu\nm:\n  q: 1 # cx\n  y: 2\n"),
        ("(.t | key, .s[-1:][0].a) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n"),
        ("(.n.s[0:1][0].a, .t | key) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\nn:\n  s: null\n"),
        ("(.s[0:1][0].a, .s[0:1][0].a | key, .t | key) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n"),
    ])
}

/// Every document, and `eval-all`, rename each document's member.
#[test]
fn test_mixed_comma_over_documents_8140() -> Result<()> {
    check(&[
        (
            "(.s[0:1][0].a, .t | key) = \"q\"",
            MULTI,
            &[],
            "s:\n  - a: 1\nq: 2\n---\ns:\n  - a: 3\nq: 4\n",
        ),
        (
            "(.s[0:1][0].a, .t | key) = \"q\"",
            MULTI,
            EA,
            "s:\n  - a: 1\nq: 2\n---\ns:\n  - a: 3\nq: 4\n",
        ),
    ])
}

/// Shapes the split cannot make exactly keep the earlier answer, the value branches written and
/// the keys left: a right side that is not a literal (yq evaluates it once per target, against
/// the document the earlier targets left), a value branch that iterates, selects, has a negative
/// index or stands under another, a name another member already has (yq keeps both entries), a
/// slice's own key, and a member the document lacks (yq creates it where the comma reaches it).
/// yq answers each differently.
#[test]
fn test_mixed_comma_keeps_the_earlier_answer_where_the_split_is_not_exact_8140() -> Result<()> {
    check(&[
        ("(.u, .t | key) = .t", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":2,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .t | key) |= \"k_\" + .", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":\"k_3\",\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.m[], .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":3,\"m\":{\"x\":\"q\",\"y\":\"q\"}}\n"),
        ("(.s[-1].a, .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":\"q\"}],\"t\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.m, .m.x, .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":3,\"m\":\"q\"}\n"),
        ("(.u, .t | key) = \"m\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":\"m\",\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.t | key, .u | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .s[0:1] | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":\"q\",\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.m.new | key, .u) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":\"q\",\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .m.x | key) = \"y\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":\"y\",\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u | select(. == 3), .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":\"q\",\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .m.x | key, .m.y | key) |= \"r\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":\"r\",\"m\":{\"x\":1,\"y\":2}}\n"),
    ])
}

/// A document with an alias keeps the earlier answer: a rename here reaches the anchor's member
/// through a copy, where yq renames the anchor's own member (`x: &x {q: 1}`).
#[test]
fn test_mixed_comma_with_an_alias_keeps_the_earlier_answer_8140() -> Result<()> {
    check(&[
        (
            "(.t, .x.a | key) = \"q\"",
            ALIAS,
            &[],
            "x: &x {a: 1}\nr: *x\nt: q\n",
        ),
        (
            "(.t, .r.a | key) = \"q\"",
            ALIAS,
            &[],
            "x: &x {a: 1}\nr: *x\nt: q\n",
        ),
    ])
}

/// A file rewritten in place gets yq's bytes, and one the split leaves gets the earlier bytes.
#[test]
fn test_mixed_comma_in_place_8140() -> Result<()> {
    for (filter, want) in [
        (
            "(.s[0:1][0].a, .t | key) = \"q\"",
            "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n",
        ),
        (
            "(.u, .t | key) = \"m\"",
            "# head\ns:\n  - a: 1 # ca\n  - a: 3\nt: 2 # ct\nu: m # cu\nm:\n  x: 1 # cx\n  y: 2\n",
        ),
    ] {
        let mut file = NamedTempFile::new()?;
        file.write_all(COMMENTED.as_bytes())?;
        let path = file.path().to_str().expect("utf-8 temp path");
        let (out, code) = run_yq_file(filter, path, &["-i"])?;
        assert_eq!((out.as_str(), code), ("", 0), "{filter}");
        assert_eq!(std::fs::read_to_string(path)?, want, "{filter}");
    }
    Ok(())
}

/// A slice write and a rename written as two stages are not a split comma target: the renamed
/// key's comment is not carried, as before (yq keeps `# ct`). Only the stages the split makes
/// are replayed past a slice.
#[test]
fn test_separate_slice_write_and_rename_keep_the_earlier_presentation_8140() -> Result<()> {
    check(&[
        (".s[0:1][0].a = \"q\" | (.t | key) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n"),
        (".s[0:1] |= \"x\" | (.t | key) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n"),
        (".n.s[0:1] = \"x\" | (.t | key) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\nn:\n  s: null\n"),
    ])
}
