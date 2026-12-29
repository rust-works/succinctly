//! #8140: yq reads `(.a, .t | key) = "q"` as `.a, (.t | key)` (a pipe binds tighter than `,`) and
//! both writes `.a` and renames `t`. The key branches of such a comma were dropped. Where every
//! branch is a plain chain of fields, indexes and slices and the right side is a string, number or
//! boolean literal, each key branch is now renamed and each value branch written, a branch through
//! a slice changing nothing (yq writes to its copy of the slice). Every yq row is a live yq v4.53.3
//! capture, run over a file and over stdin; the shapes the split is not exact for keep the answer
//! they had before, which writes the value branches only.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};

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

/// Value branches through slices and plain members, the root's own members and items, in either
/// order, with `=` and `|=`, over documents, `eval-all` and comments: each key branch is renamed and
/// each value branch written, as in yq.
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
        ("(.u, .t | key) = 7", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"7\":2,\"u\":7,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .t | key) = true", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"true\":2,\"u\":true,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .t | key) = 1.5", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"1.5\":2,\"u\":1.5,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.t | key, .m.x | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":{\"q\":1,\"y\":2}}\n"),
        ("(.zz, .m.x | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":3,\"m\":{\"q\":1,\"y\":2},\"zz\":\"q\"}\n"),
        ("(.n.s[0:1][0].a, .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2},\"n\":{\"s\":null}}\n"),
        ("(.s[5:6][0].a, .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, (.s[0:1][0].a | key), .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":\"q\",\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.m, .m.x, .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"q\":2,\"u\":3,\"m\":\"q\"}\n"),
        ("(.[0].a, .[1].c | key) = \"q\"", SEQ, JSON, "[{\"a\":\"q\",\"b\":2},{\"q\":3}]\n"),
        ("(.[0:1][0].a, .[1].c | key) = \"q\"", SEQ, JSON, "[{\"a\":1,\"b\":2},{\"q\":3}]\n"),
        ("(.[0], .[1].c | key) = \"q\"", SEQ, JSON, "[\"q\",{\"q\":3}]\n"),
        ("(.[-1:][0].c, .[0].b | key) = \"q\"", SEQ, JSON, "[{\"a\":1,\"q\":2},{\"c\":3}]\n"),
        ("(.s[0:1][0].a, .t | key) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n"),
        ("(.s[0:1][0].a, .t | key) |= \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n"),
        ("(.u, .m.x | key) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nt: 2 # ct\nu: q # cu\nm:\n  q: 1 # cx\n  y: 2\n"),
        ("(.t | key, .s[-1:][0].a) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n"),
        ("(.n.s[0:1][0].a, .t | key) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\nn:\n  s: null\n"),
        ("(.s[0:1][0].a, .t | key) = \"q\"", MULTI, &[], "s:\n  - a: 1\nq: 2\n---\ns:\n  - a: 3\nq: 4\n"),
        ("(.s[0:1][0].a, .t | key) = \"q\"", MULTI, EA, "s:\n  - a: 1\nq: 2\n---\ns:\n  - a: 3\nq: 4\n"),
        ("(.a, .t | key) = \"q\"", "a: 1\nt: 2\n", &[], "a: q\nq: 2\n"),
    ])
}

/// Shapes the split is not exact for keep the earlier answer, the value branches written and the
/// keys left (yq answers most of them differently): a right side that is not a string, number or
/// boolean literal (`.t`, `"k_" + .`, `null`, `~`), a branch that iterates, selects or has a
/// negative index, a key branch whose path begins a value branch's (`(.t, .t | key)`), a value
/// branch under the new name (`(.q, .t | key) = "q"`), a name another member already has (yq keeps
/// both entries), a slice's own key, a member the document lacks (yq creates it where the comma
/// reaches it), a document with an alias, a target after `.. | select(..)` (written once over the
/// whole list, #6860), and a slice write and a rename written as separate stages, which do not carry
/// the renamed key's comment.
#[test]
fn test_mixed_comma_keeps_the_earlier_answer_where_the_split_is_not_exact_8140() -> Result<()> {
    check(&[
        ("(.t, .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":\"q\",\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.t | key, .t) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":\"q\",\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.m | key, .m.x) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":3,\"m\":{\"x\":\"q\",\"y\":2}}\n"),
        ("(.m.x, .m | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":3,\"m\":{\"x\":\"q\",\"y\":2}}\n"),
        ("(.m, .m.x | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":3,\"m\":\"q\"}\n"),
        ("(.u, .t | key) = null", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":null,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .m.x | key, .m.y | key) |= \"r\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":\"r\",\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .t | key) = .t", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":2,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .t | key) |= \"k_\" + .", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":\"k_3\",\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.m[], .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":3,\"m\":{\"x\":\"q\",\"y\":\"q\"}}\n"),
        ("(.s[-1].a, .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":\"q\"}],\"t\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .t | key) = \"m\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":\"m\",\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.t | key, .u | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":3,\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .s[0:1] | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":\"q\",\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.m.new | key, .u) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":\"q\",\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u, .m.x | key) = \"y\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":\"y\",\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.u | select(. == 3), .t | key) = \"q\"", DOC, JSON, "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3}],\"t\":2,\"u\":\"q\",\"m\":{\"x\":1,\"y\":2}}\n"),
        ("(.s[0:1][0].a, .s[0:1][0].a | key, .t | key) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nt: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n"),
        (".s[0:1][0].a = \"q\" | (.t | key) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n"),
        (".s[0:1] |= \"x\" | (.t | key) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n"),
        (".n.s[0:1] = \"x\" | (.t | key) = \"q\"", COMMENTED, &[], "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\nn:\n  s: null\n"),
        ("(.t, .x.a | key) = \"q\"", ALIAS, &[], "x: &x {a: 1}\nr: *x\nt: q\n"),
        ("(.t, .r.a | key) = \"q\"", ALIAS, &[], "x: &x {a: 1}\nr: *x\nt: q\n"),
        ("(.a, .[] | select(. == \"q\") | key) = \"q\"", "a: 1\nt: 2\n", &[], "a: q\nt: 2\n"),
        ("(.a, (select(.a == \"q\") | .t) | key) = \"q\"", "a: 1\nt: 2\n", &[], "a: q\nt: 2\n"),
        ("((.[] | key), .m.x) |= \"t\"", "{}\n", &[], "m:\n  x: t\n"),
        (".. | select(tag == \"!!map\") | (.a, .t | key) = \"q\"", ALIAS, &[], "x:\n  a: q\nr:\n  a: q\nt: 2\na: q\na: q\n"),
        (".. | select(tag == \"!!map\") | (.a, .t | key) = \"q\"", "m: {a: 1, t: 2}\n", &[], "m:\n  a: q\n  t: 2\na: q\na: q\nt: 2\n"),
        (".. | select(tag == \"!!map\") | (.a, .t) = \"q\"", "m: {a: 1, t: 2}\n", &[], "m:\n  a: q\n  t: q\na: q\nt: q\na: q\nt: q\n"),
        ("((.m[] | key), .zz | key, .m.y) = 1", "m: {x: 1}\nzz: 2\n", &[], "m: {x: 1, y: 1}\nzz: 2\n"),
        ("with(.m; (.[] | key, .m) = \"q\")", "m: {x: 1}\n", &[], "m: {x: 1, m: q}\n"),
        ("(.u, .t | key) = ~", "t: 2\nu: 3\n", &[], "t: 2\nu: null\n"),
        ("(.u, .t | key) = null", "t: 2\nu: 3\n", &[], "t: 2\nu: null\n"),
        ("(.q, .t | key) = \"q\"", "t: 2\nu: 3\n", &[], "t: 2\nu: 3\nq: q\n"),
    ])
}

/// An error resolving a target is raised, as before the split, and a file rewritten in place is
/// left as it was.
#[test]
fn test_mixed_comma_raises_the_targets_errors_8140() -> Result<()> {
    for (filter, input) in [
        ("(.m[] | key, .a) = \"q\"", "a: 1 # c\nt: 2\n"),
        (".m | (.[] | key, .s[0].a) |= 1", "# keep me\na: 1\nt: 2\n"),
        ("(.t | key, .t | key) = \"q\"", "- 1\n- 2\n"),
        ("(.m[] | key, .m.x | key) = \"t\"", "{}\n"),
        ("(.s.x, .s[0:1] | key) = \"q\"", "s: [1]\nt: 2\n"),
    ] {
        let (out, _, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter} over {input:?}");
    }
    Ok(())
}

/// A file rewritten in place gets yq's bytes where the split renames, keeps the earlier bytes where
/// it does not, and is left as it was where the target raises.
#[test]
fn test_mixed_comma_in_place_8140() -> Result<()> {
    for (filter, input, code_want, want) in [
        (
            "(.s[0:1][0].a, .t | key) = \"q\"",
            "# head\ns:\n  - a: 1 # ca\n  - a: 3\nt: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n",
            0,
            "# head\ns:\n  - a: 1 # ca\n  - a: 3\nq: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n",
        ),
        (
            "(.u, .t | key) = \"m\"",
            "# head\ns:\n  - a: 1 # ca\n  - a: 3\nt: 2 # ct\nu: 3 # cu\nm:\n  x: 1 # cx\n  y: 2\n",
            0,
            "# head\ns:\n  - a: 1 # ca\n  - a: 3\nt: 2 # ct\nu: m # cu\nm:\n  x: 1 # cx\n  y: 2\n",
        ),
        (
            ".m | (.[] | key, .s[0].a) |= 1",
            "# keep me\na: 1\nt: 2\n",
            1,
            "# keep me\na: 1\nt: 2\n",
        ),
        (
            "(.m[] | key, .a) = \"q\"",
            "a: 1 # c\nt: 2\n",
            1,
            "a: 1 # c\nt: 2\n",
        ),
    ] {
        let mut file = NamedTempFile::new()?;
        file.write_all(input.as_bytes())?;
        let path = file.path().to_str().expect("utf-8 temp path");
        let (_, code) = run_yq_file(filter, path, &["-i"])?;
        assert_eq!(code, code_want, "{filter}");
        assert_eq!(std::fs::read_to_string(path)?, want, "{filter}");
    }
    Ok(())
}

/// A split comma target inside a larger filter keeps the earlier answer: the presentation replay
/// may not follow the filter there, and the renamed key would lose a comment yq keeps. A file
/// rewritten in place gets the earlier bytes. A comma with `.` beside the assignment is no larger
/// filter since #5828: it runs as the assignment alone, so those rows are yq's own output, but for
/// the document with an alias, where yq renames `t` to `q` and the split declines.
#[test]
fn test_mixed_comma_inside_a_larger_filter_keeps_the_earlier_bytes_8140() -> Result<()> {
    for (filter, input, want) in [
        (
            ".m | (.s[0].a | key, .str | key) = \"q\" | .",
            "a: \"x\"\nt: |\n  block\nm: {x: 'y'}\n",
            "x: y\n",
        ),
        (
            "[(.x.a, .m | key) = true]",
            "a: \"x\"\nt: |\n  block\nm: {x: 'y'}\n",
            "- a: \"x\"\n  t: |\n    block\n  m: {x: 'y'}\n  x:\n    a: true\n",
        ),
        (
            ".m | (.x.a, .str | key) |= \"q z\"",
            "a: \"x\"\nt: |\n  block\nm: {x: 'y'}\n",
            "x: y\n",
        ),
        (
            ".m | (.m.c, .t | key, (.t | key)) = \"q z\"",
            "a: \"x\"\nt: |\n  block\nm: {x: 'y'}\n",
            "x: y\nm:\n  c: q z\n",
        ),
        (
            ".m | (.base.a | key, .zz) |= \"q z\"",
            "a: \"x\"\nt: |\n  block\nm: {x: 'y'}\n",
            "x: y\nzz: q z\n",
        ),
        (
            "(.a, .t | key) = \"q\" , .",
            "# head\na: 1 # ca\n# above t\nt: 2 # ct\n# above u\nu: 3\n# foot\n",
            "# head\na: q # ca\n# above t\nq: 2 # ct\n# above u\nu: 3\n# foot\n",
        ),
        (
            "(.a, .t | key) = \"q\" , .",
            "x: &x {a: 1}\nr: *x\nt: 2\na: 0\n",
            "x: &x {a: 1}\nr: *x\nt: 2\na: q\n",
        ),
        (
            "(.a, .t | key) = \"q\" , .",
            "a: \"x\"\nt: |\n  block\nm: {x: 'y'}\n",
            "a: \"q\"\nq: |\n  block\nm: {x: 'y'}\n",
        ),
        (
            ".m | (.key | key, .zz) = \"t\"",
            "a: \"x\"\nt: |\n  block\nm: {x: 'y'}\n",
            "x: y\nzz: t\n",
        ),
    ] {
        let mut file = NamedTempFile::new()?;
        file.write_all(input.as_bytes())?;
        let path = file.path().to_str().expect("utf-8 temp path");
        let (_, code) = run_yq_file(filter, path, &["-i"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(std::fs::read_to_string(path)?, want, "{filter}");
    }
    Ok(())
}

/// A key branch whose parent the document lacks keeps the earlier answer (#8140 review): resolving
/// the branches together would create `.[0]` as a sequence for one branch and then fail on a later
/// `.m.y`, where yq, which resolves each branch against its own nodes, and the unsplit target both
/// answer. yq answers each differently again (it creates the members).
#[test]
fn test_mixed_comma_with_a_missing_key_parent_keeps_the_earlier_answer_8140() -> Result<()> {
    for (filter, input, want) in [
        (
            "(.m.n.o, .[0].t | key, .str | key) |= \"- x\"",
            "null\n",
            "m:\n  n:\n    o: '- x'\n",
        ),
        (
            "(.m.new, .[0].t | key, .m.y | key) |= \"q z\"",
            "",
            "m:\n  new: q z\n",
        ),
        (
            "(.m.y, .[0].t | key, .[\"t x\"] | key) = 1.50",
            "",
            "m:\n  y: 1.50\n",
        ),
        (
            "(.m.y, .s[1].a, .m[1] | key, .m.n.o | key) |= -1",
            "x: &x {a: 1}\nt: 2\na: 0\n",
            "x: &x {a: 1}\nt: 2\na: 0\nm:\n  y: -1\ns:\n  - null\n  - a: -1\n",
        ),
        (
            "(.m.y, .s[1].a, .m[1] | key, .m.n.o | key) |= -1",
            "\"a\": 1\n't': 2\n\"t x\": 3\nq: 4\n",
            "\"a\": 1\n't': 2\n\"t x\": 3\nq: 4\nm:\n  y: -1\ns:\n  - null\n  - a: -1\n",
        ),
        (
            "(.s[1].a, .[0].t | key, .m.y | key) |= 1e3",
            "",
            "s:\n  - null\n  - a: 1e3\n",
        ),
        (
            "(.s[5].a, .[0].t | key, .m | key) = 1e3",
            "null\n",
            "s:\n  - null\n  - null\n  - null\n  - null\n  - null\n  - a: 1e3\n",
        ),
        (
            "(.zz.y, .[0].t | key, .t | key, .[\"t x\"]) = \"a: b\"",
            "null\n",
            "zz:\n  y: 'a: b'\nt x: 'a: b'\n",
        ),
    ] {
        let mut file = NamedTempFile::new()?;
        file.write_all(input.as_bytes())?;
        let path = file.path().to_str().expect("utf-8 temp path");
        let (out, code) = run_yq_file(filter, path, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {input:?}");
    }
    let mut file = NamedTempFile::new()?;
    file.write_all(b"a: 1\n")?;
    let path = file.path().to_str().expect("utf-8 temp path");
    let (out, code) = run_yq_file("(.m.x, .m[0] | key, .m.y | key) = \"q\"", path, &["-i"])?;
    assert_eq!((out.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(path)?, "a: 1\nm:\n  x: q\n");
    Ok(())
}

/// Shapes that reach the less common steps of the split (#8140), over a commented document, both
/// printed and rewritten in place: a parenthesised step in a key branch, a key branch under an index
/// the sequence lacks (the earlier answer: yq pads the sequence and creates `q: null`), a slice write
/// followed by a parenthesised pipe (no split), a value branch through a slice that creates its
/// parenthesised prefix, and negative number names. Every row but the second is yq's answer.
#[test]
fn test_mixed_comma_less_common_steps_8140() -> Result<()> {
    let doc = "# head\na: 1 # ca\nt: 2 # ct\nm:\n  x: 1 # cx\ns:\n  - a: 1 # sa\n  - a: 3\n";
    for (filter, printed, in_place) in [
        ("(.a, (.m) | .x | key) = \"q\"", "# head\na: q # ca\nt: 2 # ct\nm:\n  q: 1 # cx\ns:\n  - a: 1 # sa\n  - a: 3\n", "# head\na: q # ca\nt: 2 # ct\nm:\n  q: 1 # cx\ns:\n  - a: 1 # sa\n  - a: 3\n"),
        ("(.a, .s[5].a | key) = \"q\"", "# head\na: q # ca\nt: 2 # ct\nm:\n  x: 1 # cx\ns:\n  - a: 1 # sa\n  - a: 3\n", "# head\na: q # ca\nt: 2 # ct\nm:\n  x: 1 # cx\ns:\n  - a: 1 # sa\n  - a: 3\n"),
        (".s[0:1][0].a = 1 | (.m | .x)", "1\n", "1\n"),
        ("((.n) | .s[0:1][0].a, .t | key) = \"q\"", "# head\na: 1 # ca\nq: 2 # ct\nm:\n  x: 1 # cx\ns:\n  - a: 1 # sa\n  - a: 3\nn:\n  s: null\n", "# head\na: 1 # ca\nq: 2 # ct\nm:\n  x: 1 # cx\ns:\n  - a: 1 # sa\n  - a: 3\nn:\n  s: null\n"),
        ("(.a, .t | key) = -1", "# head\na: -1 # ca\n-1: 2 # ct\nm:\n  x: 1 # cx\ns:\n  - a: 1 # sa\n  - a: 3\n", "# head\na: -1 # ca\n-1: 2 # ct\nm:\n  x: 1 # cx\ns:\n  - a: 1 # sa\n  - a: 3\n"),
        ("(.a, .t | key) = -01", "# head\na: -01 # ca\n-01: 2 # ct\nm:\n  x: 1 # cx\ns:\n  - a: 1 # sa\n  - a: 3\n", "# head\na: -01 # ca\n-01: 2 # ct\nm:\n  x: 1 # cx\ns:\n  - a: 1 # sa\n  - a: 3\n"),
        ("(.a, .t | key) |= -1", "# head\na: -1 # ca\n-1: 2 # ct\nm:\n  x: 1 # cx\ns:\n  - a: 1 # sa\n  - a: 3\n", "# head\na: -1 # ca\n-1: 2 # ct\nm:\n  x: 1 # cx\ns:\n  - a: 1 # sa\n  - a: 3\n"),
    ] {
        let mut file = NamedTempFile::new()?;
        file.write_all(doc.as_bytes())?;
        let path = file.path().to_str().expect("utf-8 temp path");
        let (out, code) = run_yq_file(filter, path, &[])?;
        assert_eq!((out.as_str(), code), (printed, 0), "{filter}");
        let (out, code) = run_yq_file(filter, path, &["-i"])?;
        assert_eq!((out.as_str(), code), ("", 0), "{filter} -i");
        assert_eq!(std::fs::read_to_string(path)?, in_place, "{filter} -i");
    }
    Ok(())
}
