//! #5828: yq writes to the document in place and a union holds a node once, so `.a = 5, .b = 6` is
//! one document with both writes, and `[1 = 5, 2 = 6]` holds one item. Each branch wrote to a copy
//! here and each copy was printed. Every row is captured from yq v4.53.3, but for the last test.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "# h\na: 1 # x\nb: 2\nm: {p: 1}\n";
const BOTH: &str = "# h\na: 5 # x\nb: 6\nm: {p: 1}\n";

fn check(input: &str, filter: &str, args: &[&str], expected: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (expected, "", 0),
        "{filter} {input:?} {args:?}"
    );
    Ok(())
}

#[test]
fn two_writes_in_a_union_are_one_document_5828() -> Result<()> {
    for (filter, expected) in [
        (".a = 5, .b = 6", BOTH),
        ("(.a = 5), (.b = 6)", BOTH),
        // The second write reads what the first one wrote.
        (".a = 5, .b = .a", "# h\na: 5 # x\nb: 5 # x\nm: {p: 1}\n"),
        (".a += 1, .b |= . * 2", "# h\na: 2 # x\nb: 4\nm: {p: 1}\n"),
        ("del(.a), .m.p = 3", "# h\nb: 2\nm: {p: 3}\n"),
        ("del(.a, .b), del(.m[] | select(. == 1))", "# h\nm: {}\n"),
        (".a = 5, .", "# h\na: 5 # x\nb: 2\nm: {p: 1}\n"),
        ("., .a = 5", "# h\na: 5 # x\nb: 2\nm: {p: 1}\n"),
        // The run's reading by stages (`select_bodies`) has the union too.
        (
            ".a line_comment = \"y\", .b style = \"double\"",
            "# h\na: 1 # y\nb: \"2\"\nm: {p: 1}\n",
        ),
        (
            ".a = 5, .b = 6 | .c = 7",
            "# h\na: 5 # x\nb: 6\nm: {p: 1}\nc: 7\n",
        ),
        ("(.a = 5, .b = 6) | .m", "{p: 1}\n"),
        ("[.a = 5, .b = 6]", "- a: 5 # x\n  b: 6\n  m: {p: 1}\n"),
        ("1 = 5, 2 = 6", DOC),
    ] {
        check(DOC, filter, &[], expected)?;
    }
    Ok(())
}

/// Beside `.` the assignment is the whole program, so its key branches rename as they do alone
/// (#8140). They were dropped when the comma was taken down to it after parsing.
#[test]
fn a_key_rename_beside_the_document_5828() -> Result<()> {
    const KEYS: &str = "# head\na: 1 # ca\n# above t\nt: 2 # ct\n# above u\nu: 3\n# foot\n";
    const RENAMED: &str = "# head\na: q # ca\n# above t\nq: 2 # ct\n# above u\nu: 3\n# foot\n";
    for filter in [
        "(.a, .t | key) = \"q\"",
        "(.a, .t | key) = \"q\", .",
        "., (.a, .t | key) = \"q\"",
        "(.a, .t | key) |= \"q\", .",
        "., (.a, .t | key) |= \"q\"",
    ] {
        check(KEYS, filter, &[], RENAMED)?;
    }
    Ok(())
}

#[test]
fn two_writes_in_a_union_on_other_routes_5828() -> Result<()> {
    const TWO: &str = "a: 1\n---\nb: 2\n";
    const TWO_BOTH: &str = "a: 5\nb: 6\n---\nb: 6\na: 5\n";
    check(TWO, ".a = 5, .b = 6", &[], TWO_BOTH)?;
    check(TWO, ".a = 5, .b = 6", &["--eval-all"], TWO_BOTH)?;
    check("", "[1 = 5, 2 = 6]", &["-n"], "-\n")?;
    check("", ".a = 1, .b = 2", &["-n"], "a: 1\nb: 2\n")?;
    check(
        DOC,
        ".a = 5, .b = 6",
        &["-o=json", "-I=0"],
        "{\"a\":5,\"b\":6,\"m\":{\"p\":1}}\n",
    )?;
    check(
        "x: &x {p: 1}\ny: *x\n",
        ".y.p = 2, .z = 3",
        &[],
        "x: &x {p: 2}\ny: *x\nz: 3\n",
    )
}

/// `-i` wrote both copies to the file, one after the other (`a: 5`, `b: 2`, `a: 1`, `b: 6`).
#[test]
fn a_union_of_writes_in_place_5828() -> Result<()> {
    for (filter, after, exit) in [
        (".a = 5, .b = 6", BOTH, 0),
        (".a = 5, .b = error(\"z\")", DOC, 1),
    ] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{DOC}")?;
        let (_stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
        assert_eq!(code, exit, "{filter}: {stderr}");
        assert_eq!(std::fs::read_to_string(file.path())?, after, "{filter}");
    }
    Ok(())
}

/// Not rewritten: these match yq as they are, and `del(.)` would end a pipe.
#[test]
fn a_union_with_another_branch_keeps_its_outputs_5828() -> Result<()> {
    for (filter, expected) in [
        (".a = 5, del(.)", "a: 5\n"),
        (".b = 2, 3", "a: 1\nb: 2\n3\n"),
    ] {
        check("a: 1\n", filter, &[], expected)?;
    }
    Ok(())
}

/// Recorded in `docs/compliance/yq/limitations.md`: `(filter, stdout here, stdout in yq)`.
#[test]
fn what_a_union_of_writes_still_copies_5828() -> Result<()> {
    for (filter, here, yq) in [
        (
            ".a = 5, .b = 6, .c = 7",
            "a: 5\na: 1\nb: 6\na: 1\nc: 7\n",
            "a: 5\nb: 6\nc: 7\na: 5\nb: 6\nc: 7\n",
        ),
        (".a = 5, .a", "a: 5\n1\n", "a: 5\n5\n"),
        ("[.a = 5, .b = 6] | length", "2\n", "1\n"),
    ] {
        assert_ne!(here, yq, "{filter} is a divergence row");
        check("a: 1\n", filter, &[], here)?;
    }
    Ok(())
}
