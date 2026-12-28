//! #5828: yq creates the path a left side reads through even where the value it writes to is no node
//! of the document, so `(.c | line) = 5` over `b: 2` leaves `c: null`. #8199 did that for `=` after
//! `tag`, `kind`, `length` and `to_string`; these rows are the other readers, `|=` and `+=`, all with
//! a literal right side. Every row is captured from yq v4.53.3.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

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
fn every_reader_creates_the_path_it_reads_through_5828() -> Result<()> {
    const TWO: &str = "b: 2\n---\nb: 3\n";
    const CREATED: &str = "b: 2\nc: null\n---\nb: 3\nc: null\n";
    for reader in [
        "tag",
        "kind",
        "type",
        "length",
        "to_string",
        "line",
        "column",
        "style()",
        "anchor()",
        "alias()",
        "line_comment()",
        "head_comment()",
        "foot_comment()",
        "path",
        "filename",
        "file_index",
        "document_index",
        "is_key",
        "not",
        "1",
        "\"k\"",
    ] {
        for write in ["= 5", "|= 5", "= \"x\"", "|= null", "+= 5", "+= \"x\""] {
            // yq raises for a boolean plus a number or a string.
            if write.starts_with('+') && matches!(reader, "is_key" | "not") {
                continue;
            }
            let filter = format!("(.c | {reader}) {write}");
            for args in [&[][..], &["--eval-all"][..]] {
                check(TWO, &filter, args, CREATED)?;
            }
        }
    }
    Ok(())
}

#[test]
fn the_path_is_created_as_a_write_to_it_would_be_5828() -> Result<()> {
    for (input, filter, output) in [
        ("b: 2\n", "(.c.d | line) = 5", "b: 2\nc:\n  d: null\n"),
        (
            "b: 2\n",
            "(.c[1] | tag) |= 5",
            "b: 2\nc:\n  - null\n  - null\n",
        ),
        ("{b: 1}\n", "(.c | tag) |= 5", "{b: 1, c: null}\n"),
        ("b: 2\n", "(.true | line) = 5", "b: 2\n\"true\": null\n"),
        // The other nodes keep their comments and style.
        (
            "# h\nb: 'x' # k\nd: [1, 2]\n",
            "(.c | line) |= 5",
            "# h\nb: 'x' # k\nd: [1, 2]\nc: null\n",
        ),
        // Created on the anchor's node through its alias.
        (
            "x: &x {p: 1}\nc: *x\n",
            "(.c.d | line) = 5",
            "x: &x {p: 1, d: null}\nc: *x\n",
        ),
        // Nothing to create: under a scalar, and where the path is there already.
        ("b: 2\n", "(.b.q | line) = 5", "b: 2\n"),
        ("b: 'x' # k\n", "(.b | line) = 5", "b: 'x' # k\n"),
        (
            "x: &x {p: 1}\nc: *x\n",
            "(.c | tag) |= 5",
            "x: &x {p: 1}\nc: *x\n",
        ),
    ] {
        check(input, filter, &[], output)?;
    }
    check("b: 2\n", "(.c | tag) |= 5", &["-n"], "c: null\n")?;
    check(
        "b: 2\n",
        "(.c | line) = 5",
        &["-o=json", "-I=0"],
        "{\"b\":2,\"c\":null}\n",
    )
}

/// A right side that raises still raises, and `-i` leaves the file.
#[test]
fn a_write_that_raises_creates_nothing_in_place_5828() -> Result<()> {
    for (filter, after, exit) in [
        ("(.c | not) += 5", "b: 2\n", 1),
        ("(.c | line) |= error(\"z\")", "b: 2\n", 1),
        ("(.c | line) |= 5", "b: 2\nc: null\n", 0),
    ] {
        let mut file = NamedTempFile::new()?;
        writeln!(file, "b: 2")?;
        let (_stdout, _stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
        assert_eq!(code, exit, "{filter}");
        assert_eq!(std::fs::read_to_string(file.path())?, after, "{filter}");
    }
    Ok(())
}

/// Beside another stage, in a comma or in a `with`, the path is still not created, where yq creates
/// `c: null` in each.
#[test]
fn what_still_creates_nothing_5828() -> Result<()> {
    for (filter, output) in [
        (".d = 1 | (.c | line) |= 5", "b: 2\nd: 1\n"),
        ("((.c | line), .b) = 5", "b: 5\n"),
        ("with(.c | length; . = 5)", "b: 2\n"),
    ] {
        check("b: 2\n", filter, &[], output)?;
    }
    Ok(())
}

/// Both routes: `= 5` after `line` is a literal write, and `= .b` after `tag` the one of #8199.
const OVER_MERGE: &[&str] = &["| line) |= 5", "| tag) = 5", "| 1) += 5", "| tag) = .b"];

/// A `<<` step reaches a merge, which is no missing key: the write leaves it, as in yq.
#[test]
fn a_merge_is_not_replaced_5828() -> Result<()> {
    const BLOCK: &str = "x: &x {p: 1}\nm:\n  !!merge <<: *x\n  c: 3\n";
    const FLOW: &str = "x: &x {p: 1}\nm: {!!merge <<: *x, c: 3}\n";
    const LIST: &str = "x: &x {p: 1}\ny: &y {q: 2}\nm:\n  !!merge <<: [*x, *y]\n  c: 3\n";
    for write in OVER_MERGE {
        for (output, path) in [
            (BLOCK, ".m[\"<<\"]"),
            (BLOCK, ".m.\"<<\""),
            (BLOCK, ".m[\"<<\"].p"),
            (FLOW, ".m[\"<<\"]"),
            (LIST, ".m[\"<<\"]"),
            (LIST, ".m[\"<<\"][0]"),
        ] {
            let input = output.replace("!!merge ", "");
            check(&input, &format!("({path} {write}"), &[], output)?;
        }
        let filter = format!("(.m[\"<<\"] {write}");
        let input = BLOCK.replace("!!merge ", "");
        check(
            &input,
            &filter,
            &["-P"],
            "x: &x\n  p: 1\nm:\n  !!merge <<: *x\n  c: 3\n",
        )?;
        check(
            &input,
            &filter,
            &["-o=json", "-I=0"],
            "{\"x\":{\"p\":1},\"m\":{\"p\":1,\"c\":3}}\n",
        )?;
        let mut file = NamedTempFile::new()?;
        write!(file, "{input}")?;
        let (_stdout, stderr, code) = run_yq_files(&filter, &[file.path()], &["-i"])?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{filter}");
        assert_eq!(std::fs::read_to_string(file.path())?, BLOCK, "{filter}");
    }
    Ok(())
}

/// A merge at the root, one written in place and `--eval-all` print the members a merge brings in,
/// whatever is written, so these ask only that no `null` is created. yq creates none either.
#[test]
fn no_null_is_created_beside_an_expanded_merge_5828() -> Result<()> {
    const ROOT: &str = "x: &x {p: 1}\n<<: *x\nc: 3\n";
    const INLINE: &str = "m:\n  <<: {a: 1}\n  c: 3\n";
    const BLOCK: &str = "x: &x {p: 1}\nm:\n  <<: *x\n  c: 3\n";
    for write in OVER_MERGE {
        for (input, path) in [
            (ROOT, ".[\"<<\"]"),
            (ROOT, ".\"<<\""),
            (INLINE, ".m[\"<<\"]"),
            (INLINE, ".m[\"<<\"].a"),
            (BLOCK, ".m[\"<<\"]"),
        ] {
            let filter = format!("({path} {write}");
            for args in [&[][..], &["--eval-all"][..]] {
                let (stdout, stderr, code) = run_yq_stdin_with_stderr(&filter, input, args)?;
                assert_eq!((stderr.as_str(), code), ("", 0), "{filter} {args:?}");
                assert!(
                    stdout.contains("c: 3") && !stdout.contains("null"),
                    "{filter} {args:?}: {stdout}"
                );
            }
        }
    }
    Ok(())
}

/// What yq creates below or beside a merge is not created here: `q: null` in `x`, and a
/// `"<<": null` where nothing is merged.
#[test]
fn a_missing_key_at_a_merge_step_is_not_created_5828() -> Result<()> {
    const MERGED: &str = "x: &x {p: 1}\nm:\n  !!merge <<: *x\n  c: 3\n";
    let input = MERGED.replace("!!merge ", "");
    for write in OVER_MERGE {
        check(&input, &format!("(.m[\"<<\"].q {write}"), &[], MERGED)?;
        check("b: 2\n", &format!("(.[\"<<\"] {write}"), &[], "b: 2\n")?;
    }
    Ok(())
}
