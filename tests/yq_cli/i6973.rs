//! #6973: under `--eval-all` an arithmetic result is a copy of its left operand's node in yq (`lhs.Copy()`), so it
//! keeps that node's `EvaluateTogether` flag: `. * {"z":1} | [.]` is one array of every result, and a second
//! binary stage over the results crosses the whole list (`(. * {"z":1}) | . + {"w":2}` is 4 x 4 results). A left
//! operand that navigated or built its node has no flag (`.x + 1 | [.]` is one array per result), and a
//! comparison's boolean is a node of its own. `succinctly yq` gave every pairing a fresh tag.
//!
//! Every row was captured from yq v4.53.3 as `ea -o=json -I=0` over one file of two or three documents: `md` is
//! `x: 1`, `y: 2` / `x: 3`, `y: 4`; `ar` is `[1, 2]` / `[3]`; `sc` is `5` / `6`; `st` is `a: x` / `a: y`. Still
//! differing, listed in `limitations.md`: an `as` binding over the list (`. as $d | $d * {"z":1}`).

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_files;

#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    ("md", ". * {\"z\":1} | [.]", "[{\"x\":1,\"y\":2,\"z\":1},{\"x\":1,\"y\":2,\"z\":1},{\"x\":3,\"y\":4,\"z\":1},{\"x\":3,\"y\":4,\"z\":1}]\n"),
    ("md", ". + {\"z\":1} | [.]", "[{\"x\":1,\"y\":2,\"z\":1},{\"x\":1,\"y\":2,\"z\":1},{\"x\":3,\"y\":4,\"z\":1},{\"x\":3,\"y\":4,\"z\":1}]\n"),
    ("md", ". * . | [.]", "[{\"x\":1,\"y\":2},{\"x\":3,\"y\":4},{\"x\":1,\"y\":2},{\"x\":3,\"y\":4}]\n"),
    ("md", ". + . | [.]", "[{\"x\":1,\"y\":2},{\"x\":3,\"y\":4},{\"x\":1,\"y\":2},{\"x\":3,\"y\":4}]\n"),
    ("ar", ". + [9] | [.]", "[[1,2,9,9],[3,9,9]]\n"),
    ("ar", ". * [9] | [.]", "[[9,9],[9,9]]\n"),
    ("ar", ". - [1] | [.]", "[[2],[3]]\n"),
    ("sc", ". + 1 | [.]", "[6,6,7,7]\n"),
    ("sc", ". * 2 | [.]", "[10,10,12,12]\n"),
    ("st", ".a + \"s\" | [.]", "[\"xs\"]\n[\"xs\"]\n[\"ys\"]\n[\"ys\"]\n"),
    ("md", ".x + 1 | [.]", "[2]\n[2]\n[4]\n[4]\n"),
    ("md", ". *+ {\"z\":1} | [.]", "[{\"x\":1,\"y\":2,\"z\":1},{\"x\":1,\"y\":2,\"z\":1},{\"x\":3,\"y\":4,\"z\":1},{\"x\":3,\"y\":4,\"z\":1}]\n"),
    ("md", ". == . | [.]", "[false]\n[false]\n[false]\n[false]\n"),
    ("md", "{\"q\":1} + . | [.]", "[{\"q\":1,\"x\":1,\"y\":2}]\n[{\"q\":1,\"x\":3,\"y\":4}]\n[{\"q\":1,\"x\":1,\"y\":2}]\n[{\"q\":1,\"x\":3,\"y\":4}]\n"),
    ("md", "(. * {\"z\":1}) | . + {\"w\":2}", "{\"x\":1,\"y\":2,\"z\":1,\"w\":2}\n{\"x\":1,\"y\":2,\"z\":1,\"w\":2}\n{\"x\":1,\"y\":2,\"z\":1,\"w\":2}\n{\"x\":1,\"y\":2,\"z\":1,\"w\":2}\n{\"x\":1,\"y\":2,\"z\":1,\"w\":2}\n{\"x\":1,\"y\":2,\"z\":1,\"w\":2}\n{\"x\":1,\"y\":2,\"z\":1,\"w\":2}\n{\"x\":1,\"y\":2,\"z\":1,\"w\":2}\n{\"x\":3,\"y\":4,\"z\":1,\"w\":2}\n{\"x\":3,\"y\":4,\"z\":1,\"w\":2}\n{\"x\":3,\"y\":4,\"z\":1,\"w\":2}\n{\"x\":3,\"y\":4,\"z\":1,\"w\":2}\n{\"x\":3,\"y\":4,\"z\":1,\"w\":2}\n{\"x\":3,\"y\":4,\"z\":1,\"w\":2}\n{\"x\":3,\"y\":4,\"z\":1,\"w\":2}\n{\"x\":3,\"y\":4,\"z\":1,\"w\":2}\n"),
    ("md", ". * {\"z\":1} | . + {\"w\":2} | [.]", "[{\"x\":1,\"y\":2,\"z\":1,\"w\":2},{\"x\":1,\"y\":2,\"z\":1,\"w\":2},{\"x\":1,\"y\":2,\"z\":1,\"w\":2},{\"x\":1,\"y\":2,\"z\":1,\"w\":2},{\"x\":1,\"y\":2,\"z\":1,\"w\":2},{\"x\":1,\"y\":2,\"z\":1,\"w\":2},{\"x\":1,\"y\":2,\"z\":1,\"w\":2},{\"x\":1,\"y\":2,\"z\":1,\"w\":2},{\"x\":3,\"y\":4,\"z\":1,\"w\":2},{\"x\":3,\"y\":4,\"z\":1,\"w\":2},{\"x\":3,\"y\":4,\"z\":1,\"w\":2},{\"x\":3,\"y\":4,\"z\":1,\"w\":2},{\"x\":3,\"y\":4,\"z\":1,\"w\":2},{\"x\":3,\"y\":4,\"z\":1,\"w\":2},{\"x\":3,\"y\":4,\"z\":1,\"w\":2},{\"x\":3,\"y\":4,\"z\":1,\"w\":2}]\n"),
    ("md", "(. + {\"z\":1}) | del(.x) | [.]", "[{\"y\":2,\"z\":1},{\"y\":2,\"z\":1},{\"y\":4,\"z\":1},{\"y\":4,\"z\":1}]\n"),
    ("md", ".x + 1 | . + 1", "3\n3\n5\n5\n"),
    ("sc", ". + 1 | . + 1", "7\n7\n7\n7\n7\n7\n7\n7\n8\n8\n8\n8\n8\n8\n8\n8\n"),
    ("md", "(. | . + {\"z\":1}) | [.]", "[{\"x\":1,\"y\":2,\"z\":1},{\"x\":1,\"y\":2,\"z\":1},{\"x\":3,\"y\":4,\"z\":1},{\"x\":3,\"y\":4,\"z\":1}]\n"),
    ("md", "(.x, 7) + (10,20) | [.]", "[11]\n[11]\n[21]\n[21]\n[13]\n[13]\n[23]\n[23]\n[17]\n[17]\n[27]\n[27]\n[17]\n[17]\n[27]\n[27]\n"),
    ("sc", ". / 2 | [.]", "[2.5,2.5,3.0,3.0]\n"),
    ("sc", ". % 4 | [.]", "[1,1,2,2]\n"),
    ("sc", ". - 1 | [.]", "[4,4,5,5]\n"),
    ("md", "length + 1 | [.]", "[3]\n[3]\n[3]\n[3]\n"),
    ("sc", ". + (1, 2) | [.]", "[6,6,7,7,7,7,8,8]\n"),
    ("sc", "(. + 1) + 1 | [.]", "[7,7,7,7,8,8,8,8]\n"),
];

fn text(which: &str) -> &'static str {
    match which {
        "md" => "x: 1\ny: 2\n---\nx: 3\ny: 4\n",
        "ar" => "- 1\n- 2\n---\n- 3\n",
        "sc" => "5\n---\n6\n",
        "st" => "a: x\n---\na: y\n",
        other => unreachable!("no file {other}"),
    }
}

#[test]
fn eval_all_arithmetic_keeps_the_left_operands_flag_6973() -> Result<()> {
    let dir = TempDir::new()?;
    for &(which, filter, expected) in ROWS {
        let path = dir.path().join(format!("{which}.yaml"));
        std::fs::write(&path, text(which))?;
        let (stdout, stderr, status) =
            run_yq_files(filter, &[path.as_path()], &["ea", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "{filter} over {which}"
        );
    }
    Ok(())
}

/// The `document_index` and `file_index` of a comparison's boolean (#6973): `createBooleanCandidate` makes it
/// from the left node, so it keeps where that was read, unless the left node is one of the list's own, which
/// gives it none (`. == . | document_index` is all `0`, `.x == 1 | document_index` is each document's own).
/// `md` is the file above, `three` is three files of `x: 1`/`y: 1`, `x: 2`/`y: 3` then `x: 1`/`y: 1`, and `x: 3`.
#[rustfmt::skip]
const COMPARISON_ROWS: &[(&str, &str, &str)] = &[
    ("md", ".x == 1 | di", "0\n0\n1\n1\n"),
    ("md", ". == . | di", "0\n0\n0\n0\n"),
    ("md", ". == 1 | di", "0\n0\n0\n0\n"),
    ("md", "1 == . | di", "0\n0\n0\n0\n"),
    ("md", ".x == .y | di", "0\n0\n1\n1\n"),
    ("md", ".x != 1 | di", "0\n0\n1\n1\n"),
    ("md", ".x < 5 | di", "0\n0\n1\n1\n"),
    ("md", ". != . | di", "0\n0\n0\n0\n"),
    ("md", ".x == 1 | fi", "0\n0\n0\n0\n"),
    ("md", ".x == .y | fi", "0\n0\n0\n0\n"),
    ("md", ".x >= 1 | di", "0\n0\n1\n1\n"),
    ("md", ".zz == 1 | di", "0\n0\n1\n1\n"),
    ("md", ".x == 1 | [.]", "[true]\n[true]\n[false]\n[false]\n"),
    ("md", "(. == .) | [.]", "[false]\n[false]\n[false]\n[false]\n"),
    ("three", ".x == 1 | di", "0\n0\n0\n0\n0\n0\n0\n0\n1\n1\n1\n1\n0\n0\n0\n0\n"),
    ("three", ". == . | di", "0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n"),
    ("three", ". == 1 | di", "0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n"),
    ("three", "1 == . | di", "0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n"),
    ("three", ".x == .y | di", "0\n0\n0\n0\n0\n0\n0\n0\n1\n1\n1\n1\n0\n0\n0\n0\n"),
    ("three", ".x != 1 | di", "0\n0\n0\n0\n0\n0\n0\n0\n1\n1\n1\n1\n0\n0\n0\n0\n"),
    ("three", ".x < 5 | di", "0\n0\n0\n0\n0\n0\n0\n0\n1\n1\n1\n1\n0\n0\n0\n0\n"),
    ("three", ". != . | di", "0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n"),
    ("three", ".x == 1 | fi", "0\n0\n0\n0\n1\n1\n1\n1\n1\n1\n1\n1\n2\n2\n2\n2\n"),
    ("three", ".x == .y | fi", "0\n0\n0\n0\n1\n1\n1\n1\n1\n1\n1\n1\n2\n2\n2\n2\n"),
    ("three", ".x >= 1 | di", "0\n0\n0\n0\n0\n0\n0\n0\n1\n1\n1\n1\n0\n0\n0\n0\n"),
    ("three", ".zz == 1 | di", "0\n0\n0\n0\n0\n0\n0\n0\n1\n1\n1\n1\n0\n0\n0\n0\n"),
    ("three", ".x == 1 | [.]", "[true]\n[true]\n[true]\n[true]\n[false]\n[false]\n[false]\n[false]\n[true]\n[true]\n[true]\n[true]\n[false]\n[false]\n[false]\n[false]\n"),
    ("three", "(. == .) | [.]", "[false]\n[false]\n[false]\n[false]\n[false]\n[false]\n[false]\n[false]\n[false]\n[false]\n[false]\n[false]\n[false]\n[false]\n[false]\n[false]\n"),
];

#[test]
fn eval_all_comparison_keeps_the_left_reads_origin_6973() -> Result<()> {
    let dir = TempDir::new()?;
    let md = dir.path().join("md.yaml");
    std::fs::write(&md, text("md"))?;
    let three: Vec<std::path::PathBuf> =
        ["x: 1\ny: 1\n", "x: 2\ny: 3\n---\nx: 1\ny: 1\n", "x: 3\n"]
            .iter()
            .enumerate()
            .map(|(i, body)| {
                let path = dir.path().join(format!("m{}.yaml", i + 1));
                std::fs::write(&path, body)?;
                Ok(path)
            })
            .collect::<Result<_>>()?;
    for &(which, filter, expected) in COMPARISON_ROWS {
        let paths: Vec<&std::path::Path> = if which == "md" {
            vec![md.as_path()]
        } else {
            three.iter().map(std::path::PathBuf::as_path).collect()
        };
        let (stdout, stderr, status) = run_yq_files(filter, &paths, &["ea", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "{filter} over {which}"
        );
    }
    Ok(())
}

/// #6973 Slice A: under `--eval-all`, binary arithmetic (`+`, `-`, `*`, `/`, `%`) copies its left
/// node (`lhs.Copy()`) and keeps its source `line`, `column`, `key`, `path`, and `parent`, while
/// comparisons (`==`, `!=`, `<`, `<=`, `>`, `>=`) keep `key`, `path`, and `parent` with `line` and
/// `column` zeroed. Every row was captured live from pinned yq v4.53.3 as `ea -o=json -I=0`.
#[rustfmt::skip]
const POS_ROWS: &[(&str, &str, &str)] = &[
    ("md", ".x * 2 | [line, column, key]", "[1,4,\"x\"]\n[1,4,\"x\"]\n[4,4,\"x\"]\n[4,4,\"x\"]\n"),
    ("md", ".x * 2 | [line, column, key, path]", "[1,4,\"x\",[\"x\"]]\n[1,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n"),
    ("md", ".x + 1 | [line, column, key, path]", "[1,4,\"x\",[\"x\"]]\n[1,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n"),
    ("md", ".x - 1 | [line, column, key, path]", "[1,4,\"x\",[\"x\"]]\n[1,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n"),
    ("md", ".x / 2 | [line, column, key, path]", "[1,4,\"x\",[\"x\"]]\n[1,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n"),
    ("md", ".x % 2 | [line, column, key, path]", "[1,4,\"x\",[\"x\"]]\n[1,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n"),
    ("md", ".x + .y | [line, column, key, path]", "[1,4,\"x\",[\"x\"]]\n[1,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n"),
    ("md", "(.x + 1) | path", "[\"x\"]\n[\"x\"]\n[\"x\"]\n[\"x\"]\n"),
    ("md", "(.x + 1) | line", "1\n1\n4\n4\n"),
    ("md", "(.x + 1) | column", "4\n4\n4\n4\n"),
    ("md", "(.x + 1) | key", "\"x\"\n\"x\"\n\"x\"\n\"x\"\n"),
    ("md", "(.x + 1) | [line, column]", "[1,4]\n[1,4]\n[4,4]\n[4,4]\n"),
    ("md", "(.x + 1) | select(line > 1) | [., line, column, key, path]", "[4,4,4,\"x\",[\"x\"]]\n[4,4,4,\"x\",[\"x\"]]\n"),
    ("md", "1 + .x | [line, column, key, path]", "[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n"),
    ("md", "{\"z\":1} * . | [line, column, path]", "[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n"),
    ("md", "{\"z\":1} + . | [line, column, path]", "[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n"),
    ("md", ". * {\"z\":1} | line", "1\n1\n4\n4\n"),
    ("md", ". + {\"z\":1} | line", "1\n1\n4\n4\n"),
    ("md", ". * {\"z\":1} | [line, column, path]", "[1,1,[],1,1,[],4,1,[],4,1,[]]\n"),
    ("md", ". * {\"z\":1} | [line, column]", "[1,1,1,1,4,1,4,1]\n"),
    ("md", "(. * {\"z\":1}) | . + {\"w\":2} | line", "1\n1\n1\n1\n1\n1\n1\n1\n4\n4\n4\n4\n4\n4\n4\n4\n"),
    ("md", "(. * {\"z\":1}) | . + {\"w\":2} | [line, column, path]", "[1,1,[],1,1,[],1,1,[],1,1,[],1,1,[],1,1,[],1,1,[],1,1,[],4,1,[],4,1,[],4,1,[],4,1,[],4,1,[],4,1,[],4,1,[],4,1,[]]\n"),
    ("md", ".x == 1 | [line, column, key, path]", "[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n"),
    ("md", ".x != 1 | [line, column, key, path]", "[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n"),
    ("md", ".x < 5 | [line, column, key, path]", "[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n"),
    ("md", ".x <= 5 | [line, column, key, path]", "[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n"),
    ("md", ".x > 0 | [line, column, key, path]", "[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n"),
    ("md", ".x >= 0 | [line, column, key, path]", "[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n"),
    ("md", ".x == .y | [line, column, key, path]", "[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n"),
    ("md", "1 == .x | [line, column, key, path]", "[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n"),
    ("md", ". == . | [line, column, path]", "[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n"),
    ("md", ". != . | [line, column, path]", "[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n"),
    ("md", ".zz == 1 | [line, column, key, path]", "[0,0,\"zz\",[\"zz\"]]\n[0,0,\"zz\",[\"zz\"]]\n[0,0,\"zz\",[\"zz\"]]\n[0,0,\"zz\",[\"zz\"]]\n"),
    ("md", ".zz != 1 | [line, column, key, path]", "[0,0,[]]\n[0,0,[]]\n"),
    ("md", ".zz + 1 | [line, column, key, path]", "[0,0,[]]\n[0,0,[]]\n"),
    ("md", ".zz + .x | [document_index, file_index, line, column, key, path]", "[0,0,1,4,\"x\",[\"x\"]]\n[1,0,4,4,\"x\",[\"x\"]]\n"),
    ("md", ".zz != .y | [document_index, file_index, line, column, key, path]", "[0,0,0,0,\"y\",[\"y\"]]\n[1,0,0,0,\"y\",[\"y\"]]\n"),
    ("md", "(select(false) | .x) + . | [document_index, file_index, line, column, path]", "[0,0,1,1,[],1,0,4,1,[]]\n"),
    ("md", "(select(false) | .x) == . | [document_index, file_index, line, column, path]", "[0,0,0,0,[]]\n[0,0,0,0,[]]\n"),
    ("md", "(.x + (select(false) | .y)) | [document_index, file_index, line, column, key, path]", "[0,0,1,4,\"x\",[\"x\"]]\n[1,0,4,4,\"x\",[\"x\"]]\n"),
    ("md", "(.x == (select(false) | .y)) | [document_index, file_index, line, column, key, path]", "[0,0,0,0,\"x\",[\"x\"]]\n[1,0,0,0,\"x\",[\"x\"]]\n"),
    ("md", "(.x + 1) * 2 | [line, column, key, path]", "[1,4,\"x\",[\"x\"]]\n[1,4,\"x\",[\"x\"]]\n[1,4,\"x\",[\"x\"]]\n[1,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n"),
    ("md", "(.x + 1) == 2 | [line, column, key, path]", "[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n"),
    ("md", "(.x + 1) | . + 2 | [line, column, key, path]", "[1,4,\"x\",[\"x\"]]\n[1,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n"),
    ("md", "(.x + 1) | tostring | [line, column, key, path]", "[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n"),
    ("md", "(.x + 1) | parent", "{\"x\":1,\"y\":2}\n{\"x\":1,\"y\":2}\n{\"x\":3,\"y\":4}\n{\"x\":3,\"y\":4}\n"),
    ("md", "(.x == 1) | parent", "{\"x\":1,\"y\":2}\n{\"x\":1,\"y\":2}\n{\"x\":3,\"y\":4}\n{\"x\":3,\"y\":4}\n"),
    ("md", "(.x + 1, .y + 2) | [line, column, key, path]", "[1,4,\"x\",[\"x\"]]\n[1,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[2,4,\"y\",[\"y\"]]\n[2,4,\"y\",[\"y\"]]\n[5,4,\"y\",[\"y\"]]\n[5,4,\"y\",[\"y\"]]\n"),
    ("md", "(.x + 1, 7) + 10 | [document_index, file_index, line, column, path]", "[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n"),
    ("ar2", ".a + [1] | [line, column, key, path]", "[2,3,\"a\",[\"a\"]]\n[6,3,\"a\",[\"a\"]]\n"),
    ("ar2", ".a - [1] | [line, column, key, path]", "[2,3,\"a\",[\"a\"]]\n[6,3,\"a\",[\"a\"]]\n"),
    // Note: on a multi-doc stream, yq `ea` doubles `.[0]` (recorded in limitations.md); pin
    // `.a[0]` on single-doc `ar1` and `.a[]` across multi-doc `ar2`.
    ("ar1", ".a[0] + 10 | [line, column, key, path]", "[2,5,0,[\"a\",0]]\n"),
    ("ar1", ".a[0] + 10 | parent", "[1,2]\n"),
    ("ar1", ".a[0] == 1 | [line, column, key, path]", "[0,0,0,[\"a\",0]]\n"),
    ("ar1", ".a[0] == 1 | parent", "[1,2]\n"),
    ("ar2", ".a[] + 10 | [line, column, key, path]", "[2,5,0,[\"a\",0]]\n[2,5,0,[\"a\",0]]\n[3,5,1,[\"a\",1]]\n[3,5,1,[\"a\",1]]\n[6,5,0,[\"a\",0]]\n[6,5,0,[\"a\",0]]\n"),
    ("ar2", ".a[] + 10 | parent", "[1,2]\n[1,2]\n[1,2]\n[1,2]\n[3]\n[3]\n"),
    ("ar2", ".a[] == 1 | [line, column, key, path]", "[0,0,0,[\"a\",0]]\n[0,0,0,[\"a\",0]]\n[0,0,1,[\"a\",1]]\n[0,0,1,[\"a\",1]]\n[0,0,0,[\"a\",0]]\n[0,0,0,[\"a\",0]]\n"),
    ("ar2", ".a[] == 1 | parent", "[1,2]\n[1,2]\n[1,2]\n[1,2]\n[3]\n[3]\n"),
    ("nested", ".a.b + 1 | [line, column, key, path]", "[2,6,\"b\",[\"a\",\"b\"]]\n[2,6,\"b\",[\"a\",\"b\"]]\n[6,6,\"b\",[\"a\",\"b\"]]\n[6,6,\"b\",[\"a\",\"b\"]]\n"),
    ("nested", ".a.b + 1 | parent | [line, column, key, path]", "[2,3,\"a\",[\"a\"]]\n[2,3,\"a\",[\"a\"]]\n[6,3,\"a\",[\"a\"]]\n[6,3,\"a\",[\"a\"]]\n"),
    ("nested", ".a.b == 10 | parent | [line, column, key, path]", "[2,3,\"a\",[\"a\"]]\n[2,3,\"a\",[\"a\"]]\n[6,3,\"a\",[\"a\"]]\n[6,3,\"a\",[\"a\"]]\n"),
    ("nested", "(.a.b + 1) | [line, column, (parent | line), (parent | column), (parent | key)]", "[2,6,2,3,\"a\"]\n[2,6,2,3,\"a\"]\n[6,6,6,3,\"a\"]\n[6,6,6,3,\"a\"]\n"),
    ("nested", "(.a.b == 10) | [line, column, (parent | line), (parent | column), (parent | key)]", "[0,0,2,3,\"a\"]\n[0,0,2,3,\"a\"]\n[0,0,6,3,\"a\"]\n[0,0,6,3,\"a\"]\n"),
    ("nested", "(.a.b + 1) | [tostring | line]", "[0]\n[0]\n[0]\n[0]\n"),
    ("nested", ".a.c[1:][0] + 10 | parent", "[2,3]\n[2,3]\n[5]\n[5]\n"),
    ("nested", ".a.c[1:][0] + 10 | [key, path]", "[0,[\"a\",\"c\",0]]\n[0,[\"a\",\"c\",0]]\n[0,[\"a\",\"c\",0]]\n[0,[\"a\",\"c\",0]]\n"),
    ("sc", ". + 1 | [line, column, path]", "[1,1,[],1,1,[],3,1,[],3,1,[]]\n"),
    ("sc", ". * 2 | [line, column, path]", "[1,1,[],1,1,[],3,1,[],3,1,[]]\n"),
    ("sc", ". == 5 | [line, column, path]", "[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n"),
];

#[test]
fn eval_all_binary_keeps_left_position_and_path_6973() -> Result<()> {
    let dir = TempDir::new()?;
    let fixtures = [
        ("md", text("md")),
        ("ar1", "a:\n  - 1\n  - 2\n"),
        ("ar2", "a:\n  - 1\n  - 2\n---\na:\n  - 3\n"),
        (
            "nested",
            "a:\n  b: 10\n  c: [1, 2, 3]\n---\na:\n  b: 20\n  c: [4, 5]\n",
        ),
        ("sc", text("sc")),
    ];
    for (name, body) in fixtures {
        std::fs::write(dir.path().join(format!("{name}.yaml")), body)?;
    }
    for &(which, filter, expected) in POS_ROWS {
        let path = dir.path().join(format!("{which}.yaml"));
        let (stdout, stderr, status) =
            run_yq_files(filter, &[path.as_path()], &["ea", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "{filter} over {which}"
        );
    }
    Ok(())
}

/// #6973 Slice B: per-left-output origin, position, and path across multi-doc and multi-file
/// unions (`(.x, 7) + (10, 20)`, `(7, .x) + (10, 20)`, `(., .x) == 1`, `(.x, .zz) == 1`, empty
/// left operands). Every row was captured live from pinned yq v4.53.3 as `ea -o=json -I=0`.
#[rustfmt::skip]
const PER_OUTPUT_ORIGIN_ROWS: &[(&str, &str, &str)] = &[
    ("two", "(.x, 7) + (10, 20) | document_index", "0\n0\n0\n0\n0\n0\n0\n0\n1\n1\n1\n1\n1\n1\n1\n1\n0\n0\n0\n0\n0\n0\n0\n0\n1\n1\n1\n1\n1\n1\n1\n1\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n0\n"),
    ("two", "(.x, 7) + (10, 20) | [document_index, file_index, line, column, path]", "[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n"),
    ("two", "(.x, 7) + (10, 20) | key", "\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n"),
    ("two", "(.x, 7) + (10, 20) | filename", "\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f1.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"@DIR@/f2.yaml\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n\"\"\n"),
    ("two", "(7, .x) + (10, 20) | [document_index, file_index, line, column, path]", "[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[0,0,1,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[1,0,4,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[0,1,1,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n[1,1,4,4,[\"x\"]]\n"),
    ("two", "(.x, 7) == 1 | [document_index, file_index, line, column, path]", "[0,0,0,0,[\"x\"]]\n[0,0,0,0,[\"x\"]]\n[0,0,0,0,[\"x\"]]\n[0,0,0,0,[\"x\"]]\n[1,0,0,0,[\"x\"]]\n[1,0,0,0,[\"x\"]]\n[1,0,0,0,[\"x\"]]\n[1,0,0,0,[\"x\"]]\n[0,1,0,0,[\"x\"]]\n[0,1,0,0,[\"x\"]]\n[0,1,0,0,[\"x\"]]\n[0,1,0,0,[\"x\"]]\n[1,1,0,0,[\"x\"]]\n[1,1,0,0,[\"x\"]]\n[1,1,0,0,[\"x\"]]\n[1,1,0,0,[\"x\"]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n"),
    ("two", "(.x, 7) == 1 | key", "\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n\"x\"\n"),
    ("two", "(.x, 7) != 1 | [document_index, file_index, line, column, path]", "[0,0,0,0,[\"x\"]]\n[0,0,0,0,[\"x\"]]\n[0,0,0,0,[\"x\"]]\n[0,0,0,0,[\"x\"]]\n[1,0,0,0,[\"x\"]]\n[1,0,0,0,[\"x\"]]\n[1,0,0,0,[\"x\"]]\n[1,0,0,0,[\"x\"]]\n[0,1,0,0,[\"x\"]]\n[0,1,0,0,[\"x\"]]\n[0,1,0,0,[\"x\"]]\n[0,1,0,0,[\"x\"]]\n[1,1,0,0,[\"x\"]]\n[1,1,0,0,[\"x\"]]\n[1,1,0,0,[\"x\"]]\n[1,1,0,0,[\"x\"]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n"),
    ("two", "(., 7) == 1 | [document_index, file_index, line, column, path]", "[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n"),
    ("two", "(., .x) == 1 | [document_index, file_index, line, column, path]", "[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[\"x\"]]\n[0,0,0,0,[\"x\"]]\n[0,0,0,0,[\"x\"]]\n[0,0,0,0,[\"x\"]]\n[1,0,0,0,[\"x\"]]\n[1,0,0,0,[\"x\"]]\n[1,0,0,0,[\"x\"]]\n[1,0,0,0,[\"x\"]]\n[0,1,0,0,[\"x\"]]\n[0,1,0,0,[\"x\"]]\n[0,1,0,0,[\"x\"]]\n[0,1,0,0,[\"x\"]]\n[1,1,0,0,[\"x\"]]\n[1,1,0,0,[\"x\"]]\n[1,1,0,0,[\"x\"]]\n[1,1,0,0,[\"x\"]]\n"),
    ("two", "(.x, .y) + 1 | [document_index, file_index, line, column, key, path]", "[0,0,1,4,\"x\",[\"x\"]]\n[0,0,1,4,\"x\",[\"x\"]]\n[0,0,1,4,\"x\",[\"x\"]]\n[0,0,1,4,\"x\",[\"x\"]]\n[1,0,4,4,\"x\",[\"x\"]]\n[1,0,4,4,\"x\",[\"x\"]]\n[1,0,4,4,\"x\",[\"x\"]]\n[1,0,4,4,\"x\",[\"x\"]]\n[0,1,1,4,\"x\",[\"x\"]]\n[0,1,1,4,\"x\",[\"x\"]]\n[0,1,1,4,\"x\",[\"x\"]]\n[0,1,1,4,\"x\",[\"x\"]]\n[1,1,4,4,\"x\",[\"x\"]]\n[1,1,4,4,\"x\",[\"x\"]]\n[1,1,4,4,\"x\",[\"x\"]]\n[1,1,4,4,\"x\",[\"x\"]]\n[0,0,2,4,\"y\",[\"y\"]]\n[0,0,2,4,\"y\",[\"y\"]]\n[0,0,2,4,\"y\",[\"y\"]]\n[0,0,2,4,\"y\",[\"y\"]]\n[1,0,5,4,\"y\",[\"y\"]]\n[1,0,5,4,\"y\",[\"y\"]]\n[1,0,5,4,\"y\",[\"y\"]]\n[1,0,5,4,\"y\",[\"y\"]]\n[0,1,2,4,\"y\",[\"y\"]]\n[0,1,2,4,\"y\",[\"y\"]]\n[0,1,2,4,\"y\",[\"y\"]]\n[0,1,2,4,\"y\",[\"y\"]]\n[1,1,5,4,\"y\",[\"y\"]]\n[1,1,5,4,\"y\",[\"y\"]]\n[1,1,5,4,\"y\",[\"y\"]]\n[1,1,5,4,\"y\",[\"y\"]]\n"),
    ("two", "(.x, .y) == 1 | [document_index, file_index, line, column, key, path]", "[0,0,0,0,\"x\",[\"x\"]]\n[0,0,0,0,\"x\",[\"x\"]]\n[0,0,0,0,\"x\",[\"x\"]]\n[0,0,0,0,\"x\",[\"x\"]]\n[1,0,0,0,\"x\",[\"x\"]]\n[1,0,0,0,\"x\",[\"x\"]]\n[1,0,0,0,\"x\",[\"x\"]]\n[1,0,0,0,\"x\",[\"x\"]]\n[0,1,0,0,\"x\",[\"x\"]]\n[0,1,0,0,\"x\",[\"x\"]]\n[0,1,0,0,\"x\",[\"x\"]]\n[0,1,0,0,\"x\",[\"x\"]]\n[1,1,0,0,\"x\",[\"x\"]]\n[1,1,0,0,\"x\",[\"x\"]]\n[1,1,0,0,\"x\",[\"x\"]]\n[1,1,0,0,\"x\",[\"x\"]]\n[0,0,0,0,\"y\",[\"y\"]]\n[0,0,0,0,\"y\",[\"y\"]]\n[0,0,0,0,\"y\",[\"y\"]]\n[0,0,0,0,\"y\",[\"y\"]]\n[1,0,0,0,\"y\",[\"y\"]]\n[1,0,0,0,\"y\",[\"y\"]]\n[1,0,0,0,\"y\",[\"y\"]]\n[1,0,0,0,\"y\",[\"y\"]]\n[0,1,0,0,\"y\",[\"y\"]]\n[0,1,0,0,\"y\",[\"y\"]]\n[0,1,0,0,\"y\",[\"y\"]]\n[0,1,0,0,\"y\",[\"y\"]]\n[1,1,0,0,\"y\",[\"y\"]]\n[1,1,0,0,\"y\",[\"y\"]]\n[1,1,0,0,\"y\",[\"y\"]]\n[1,1,0,0,\"y\",[\"y\"]]\n"),
    ("two", "(.x, .zz) == 1 | [document_index, file_index, line, column, key, path]", "[0,0,0,0,\"x\",[\"x\"]]\n[0,0,0,0,\"x\",[\"x\"]]\n[0,0,0,0,\"x\",[\"x\"]]\n[0,0,0,0,\"x\",[\"x\"]]\n[1,0,0,0,\"x\",[\"x\"]]\n[1,0,0,0,\"x\",[\"x\"]]\n[1,0,0,0,\"x\",[\"x\"]]\n[1,0,0,0,\"x\",[\"x\"]]\n[0,1,0,0,\"x\",[\"x\"]]\n[0,1,0,0,\"x\",[\"x\"]]\n[0,1,0,0,\"x\",[\"x\"]]\n[0,1,0,0,\"x\",[\"x\"]]\n[1,1,0,0,\"x\",[\"x\"]]\n[1,1,0,0,\"x\",[\"x\"]]\n[1,1,0,0,\"x\",[\"x\"]]\n[1,1,0,0,\"x\",[\"x\"]]\n[0,0,0,0,\"zz\",[\"zz\"]]\n[0,0,0,0,\"zz\",[\"zz\"]]\n[0,0,0,0,\"zz\",[\"zz\"]]\n[0,0,0,0,\"zz\",[\"zz\"]]\n[1,0,0,0,\"zz\",[\"zz\"]]\n[1,0,0,0,\"zz\",[\"zz\"]]\n[1,0,0,0,\"zz\",[\"zz\"]]\n[1,0,0,0,\"zz\",[\"zz\"]]\n[0,1,0,0,\"zz\",[\"zz\"]]\n[0,1,0,0,\"zz\",[\"zz\"]]\n[0,1,0,0,\"zz\",[\"zz\"]]\n[0,1,0,0,\"zz\",[\"zz\"]]\n[1,1,0,0,\"zz\",[\"zz\"]]\n[1,1,0,0,\"zz\",[\"zz\"]]\n[1,1,0,0,\"zz\",[\"zz\"]]\n[1,1,0,0,\"zz\",[\"zz\"]]\n"),
    ("two", ".zz != .y | [document_index, file_index, line, column, key, path]", "[0,0,0,0,\"y\",[\"y\"]]\n[1,0,0,0,\"y\",[\"y\"]]\n[0,1,0,0,\"y\",[\"y\"]]\n[1,1,0,0,\"y\",[\"y\"]]\n"),
    ("two", "(select(false) | .x) == .y | [document_index, file_index, line, column, key, path]", "[0,0,0,0,\"y\",[\"y\"]]\n[1,0,0,0,\"y\",[\"y\"]]\n[0,1,0,0,\"y\",[\"y\"]]\n[1,1,0,0,\"y\",[\"y\"]]\n"),
    ("two", "(select(false) | .x) + .y | [document_index, file_index, line, column, key, path]", "[0,0,2,4,\"y\",[\"y\"]]\n[1,0,5,4,\"y\",[\"y\"]]\n[0,1,2,4,\"y\",[\"y\"]]\n[1,1,5,4,\"y\",[\"y\"]]\n"),
    ("sctwo", "(., 7) + 1 | [document_index, file_index, line, column, path]", "[0,0,1,1,[]]\n[0,0,1,1,[]]\n[0,0,1,1,[]]\n[1,0,3,1,[]]\n[1,0,3,1,[]]\n[1,0,3,1,[]]\n[0,1,1,1,[]]\n[0,1,1,1,[]]\n[0,1,1,1,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n"),
    ("sctwo", "(7, .) + 1 | [document_index, file_index, line, column, path]", "[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,1,1,[]]\n[0,0,1,1,[]]\n[0,0,1,1,[]]\n[1,0,3,1,[]]\n[1,0,3,1,[]]\n[1,0,3,1,[]]\n[0,1,1,1,[]]\n[0,1,1,1,[]]\n[0,1,1,1,[]]\n"),
    ("sctwo", "(., 7) + 1 | [.]", "[6]\n[6]\n[6]\n[7]\n[7]\n[7]\n[8]\n[8]\n[8]\n[8]\n[8]\n[8]\n[8]\n[8]\n[8]\n[8]\n[8]\n[8]\n"),
    ("sctwo", "(., 7) == 5 | [document_index, file_index, line, column, path]", "[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n[0,0,0,0,[]]\n"),
    ("sctwo", ". + 1 | [document_index, file_index, line, column, path]", "[0,0,1,1,[],0,0,1,1,[],0,0,1,1,[],1,0,3,1,[],1,0,3,1,[],1,0,3,1,[],0,1,1,1,[],0,1,1,1,[],0,1,1,1,[]]\n"),
];

#[test]
fn eval_all_per_left_output_origin_and_pos_6973() -> Result<()> {
    let dir = TempDir::new()?;
    let f1 = dir.path().join("f1.yaml");
    let f2 = dir.path().join("f2.yaml");
    std::fs::write(&f1, "x: 1\ny: 2\n---\nx: 3\ny: 4\n")?;
    std::fs::write(&f2, "x: 5\ny: 6\n---\nx: 7\ny: 8\n")?;
    let sc1 = dir.path().join("sc1.yaml");
    let sc2 = dir.path().join("sc2.yaml");
    std::fs::write(&sc1, "5\n---\n6\n")?;
    std::fs::write(&sc2, "7\n")?;
    for &(which, filter, expected) in PER_OUTPUT_ORIGIN_ROWS {
        let paths: [&std::path::Path; 2] = if which == "two" {
            [f1.as_path(), f2.as_path()]
        } else {
            [sc1.as_path(), sc2.as_path()]
        };
        let (stdout, stderr, status) = run_yq_files(filter, &paths, &["ea", "-o=json", "-I=0"])?;
        let actual = stdout.replace(&dir.path().display().to_string(), "@DIR@");
        assert_eq!(
            (actual.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "{filter} over {which}"
        );
    }
    Ok(())
}

/// Pinned live yq v4.53.3 regression rows for #6973 review fixes:
/// - `as` bindings whose body reads `line`/`column` inside a prefetch (both `e` and `ea`)
/// - multi-output outer operand paired against an inner operand that sets `together` (`.[] == .`)
/// - write-in-place stages in `eval_yq_context_pipe` clearing `exact` and `META_CHILD` appropriately
/// - slice operand under `!=` (`allow_absent = false`)
#[rustfmt::skip]
const REVIEW_FIX_ROWS: &[(&str, &str, &str, &str)] = &[
    // #1: `as` bindings with `line` in `body` inside `path_context_resolve_constants`
    ("e", "md", "(.x + 1) | [1 as $v | ($v | line), key]", "[0,\"x\"]\n[0,\"x\"]\n"),
    ("e", "md", "(.x + 1) | [. as $v | ($v | line), key]", "[1,\"x\"]\n[4,\"x\"]\n"),
    ("e", "md", "(.x == 1) | [. as $v | ($v | line), key]", "[0,\"x\"]\n[0,\"x\"]\n"),
    ("ea", "md", "(.x + 1) | [1 as $v | ($v | line)]", "[0]\n[0]\n[0]\n[0]\n"),
    ("ea", "md", "(.x + 1) | [. as $v | ($v | line)]", "[1]\n[1]\n[4]\n[4]\n"),
    ("ea", "md", "(.x == 1) | [. as $v | ($v | line)]", "[0]\n[0]\n[0]\n[0]\n"),
    ("ea", "md", "(.x + 1) | . as $v | $v | line", "1\n1\n4\n4\n"),
    ("ea", "md", "(.x + 1) | [1 as $v | (($v | line), (. style = \"\" | select(false)))]", "[0]\n[0]\n[0]\n[0]\n"),
    // #3: inner operand does not clobber `cur.tag`/`cur.item_id` between multi-output outer items
    ("ea", "arr", ".[] == . | document_index", "0\n0\n0\n0\n1\n1\n1\n1\n"),
    ("ea", "arr", ".[] == . | [document_index, file_index, path]", "[0,0,[0]]\n[0,0,[0]]\n[0,0,[1]]\n[0,0,[1]]\n[1,0,[0]]\n[1,0,[0]]\n[1,0,[1]]\n[1,0,[1]]\n"),
    ("ea", "arr2", ".[] == . | document_index", "0\n0\n0\n0\n0\n0\n1\n1\n1\n1\n1\n1\n0\n0\n0\n0\n0\n0\n"),
    ("ea", "arr2", ".[] == . | [document_index, file_index]", "[0,0]\n[0,0]\n[0,0]\n[0,0]\n[0,0]\n[0,0]\n[1,0]\n[1,0]\n[1,0]\n[1,0]\n[1,0]\n[1,0]\n[0,1]\n[0,1]\n[0,1]\n[0,1]\n[0,1]\n[0,1]\n"),
    ("ea", "arr", ".[] + 1 | [document_index, line, path]", "[0,1,[0]]\n[0,1,[0]]\n[0,2,[1]]\n[0,2,[1]]\n[1,4,[0]]\n[1,4,[0]]\n[1,5,[1]]\n[1,5,[1]]\n"),
    // #4: write-in-place stages in `eval_yq_context_pipe` clear `exact` and mask `META_CHILD`
    ("ea", "md", "(. = {\"x\": 99}, {\"x\": 2}) | .x | line", "0\n0\n0\n0\n"),
    ("ea", "md", "(. = {\"x\": 99}, {\"x\": 2}) | line", "1\n4\n0\n0\n"),
    ("ea", "md", "(. = {\"x\": 99}) | (.x, .y) | line", "0\n0\n0\n0\n"),
    ("ea", "md", "(.x = 99, {\"x\": 2}) | .x | line", "1\n4\n0\n0\n"),
    ("ea", "md", "(. = {\"x\": 99}) + {\"z\": 1} | .x | line", "0\n0\n0\n0\n"),
    ("ea", "md", "(. = {\"x\": 99}) + {\"z\": 1} | line", "1\n1\n4\n4\n"),
    // #7: slice left operand under `!=` (`KeepPositions::Slices`)
    ("ea", "ar2", ".a[0:1] != [1] | [line, column, path]", "[0,0,[\"a\"]]\n[0,0,[\"a\"]]\n"),
];

#[test]
fn eval_all_review_fixes_6973() -> Result<()> {
    let dir = TempDir::new()?;
    let md = dir.path().join("md.yaml");
    std::fs::write(&md, "x: 1\ny: 2\n---\nx: 3\ny: 4\n")?;
    let arr = dir.path().join("arr.yaml");
    std::fs::write(&arr, "- 1\n- 2\n---\n- 3\n- 4\n")?;
    let arr2_file = dir.path().join("arr2.yaml");
    std::fs::write(&arr2_file, "- 5\n- 6\n")?;
    let ar2 = dir.path().join("ar2.yaml");
    std::fs::write(&ar2, "a:\n  - 1\n  - 2\n---\na:\n  - 3\n  - 4\n")?;

    for &(mode, which, filter, expected) in REVIEW_FIX_ROWS {
        let paths: Vec<&std::path::Path> = match which {
            "md" => vec![md.as_path()],
            "arr" => vec![arr.as_path()],
            "arr2" => vec![arr.as_path(), arr2_file.as_path()],
            "ar2" => vec![ar2.as_path()],
            other => unreachable!("no fixture {other}"),
        };
        let (stdout, stderr, status) = run_yq_files(filter, &paths, &[mode, "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "{mode} {filter} over {which}"
        );
    }

    // #6: `error(line)` inside `eval_owned_identity_stages` resolves `line` from the kept identity
    // (live yq v4.53.3: `Error: 1` for arithmetic, `Error: 0` for comparison, `Error: 1:x` in `e`).
    for (mode, filter, expected_msg) in [
        ("ea", "(.x + 1) | error(line)", "Error: 1"),
        ("ea", "(.x == 1) | error(line)", "Error: 0"),
        ("e", "(.x + 1) | error(line + \":\" + key)", "Error: 1:x"),
    ] {
        let (stdout, stderr, status) =
            run_yq_files(filter, &[md.as_path()], &[mode, "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), status),
            ("", expected_msg, 1),
            "{mode} {filter}"
        );
    }

    // #1 & #2 (`--jq-extensions`): `AnyCond`/`AllCond`/`AnyF`/`AllF` evaluate `line` at each
    // generated item rather than resolving to the container's position, and an `AsPattern` not
    // admitted by `owned_identity_pipe_supported` never prefetches an unbound `$var` pipe.
    for (filter, expected) in [
        ("(.x = 99, {\"x\": 2}) | any(.[]; line == 2)", "true\nfalse\nfalse\nfalse\n"),
        ("(.x = 99, {\"x\": 2}) | all(.[]; line == 1)", "false\nfalse\nfalse\nfalse\n"),
        (
            "(.x = 99, {\"x\": 2}) | [any(.[]; line == 2), all(.[]; line == 1)]",
            "[true,false]\n[false,false]\n[false,false]\n[false,false]\n",
        ),
        (
            "(.x = 99, {\"x\": 2}) | [any(line == 2), all(line == 1)]",
            "[true,false]\n[false,false]\n[false,false]\n[false,false]\n",
        ),
        ("(. + {\"z\": 1}) | all(.[]; line == 1)", "false\nfalse\nfalse\nfalse\n"),
        ("(. + {\"z\": 1}) | all(line == 1)", "false\nfalse\nfalse\nfalse\n"),
        (
            "(. + {\"z\": 1}) | [any(.[]; line == 0), all(.[]; line == 1)]",
            "[true,false,true,false,true,false,true,false]\n",
        ),
        (
            "(. + {\"z\": 1}) | [any(line == 0), all(line == 1)]",
            "[true,false,true,false,true,false,true,false]\n",
        ),
        (
            "(. + {\"z\": 1}) | [any(.[]; (. style = \"\") | line == 1), all(.[]; (. style = \"\") | line == 1)]",
            "[false,false,false,false,false,false,false,false]\n",
        ),
        (
            "(.x = 99, {\"x\": 2}) | [any(.[]; (. style = \"\") | line == 1), all(.[]; (. style = \"\") | line == 1)]",
            "[false,false]\n[false,false]\n[false,false]\n[false,false]\n",
        ),
    ] {
        let (stdout, stderr, status) = run_yq_files(
            filter,
            &[md.as_path()],
            &["ea", "--jq-extensions", "-o=json", "-I=0"],
        )?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "ea --jq-extensions {filter}"
        );
    }

    Ok(())
}

/// Pinned live yq v4.53.3 regression rows for the 4 advisory review findings on `OwnedWithId`
/// propagation (#6973):
/// 1. `yq_context_item_to_pos` preserves `OwnedIdentity` across downstream positional/slice walks.
/// 2. `update_together`, `as_together`, `YqListStage::BoundVar`, and `collect_together` preserve
///    `OwnedWithId` (including cross-document `$v | line`).
/// 3. Union branches over `OwnedWithId` (`(. + 10, . + 20)`, `(.x, .missing)`, `(. + 10, 99)`)
///    preserve `OwnedIdentity` and never fall back to synthetic `(1, 1)`.
/// 4. Slicing on `OwnedWithId` or in a binary left operand clears `META_POS` (`line = 0, column = 0`)
///    while preserving `key`, `path`, and `parent`.
#[rustfmt::skip]
const ADVISORY_ROWS: &[(&str, &str, &str, &str)] = &[
    // Bug 1: `yq_context_item_to_pos` preserves `OwnedIdentity` (trail/key/path/parent/file_index)
    ("ea", "f1+f2", "(.a.l + [9]) | (.[0:1], .[1:2]) | [key, path, parent, file_index]", "[\"l\",[\"a\",\"l\"],{\"b\":5,\"l\":[10,20,30]},0]\n[\"l\",[\"a\",\"l\"],{\"b\":6,\"l\":[40,50,60]},1]\n[\"l\",[\"a\",\"l\"],{\"b\":5,\"l\":[10,20,30]},0]\n[\"l\",[\"a\",\"l\"],{\"b\":6,\"l\":[40,50,60]},1]\n"),
    ("ea", "f1+f2", "(.a.l + [9]) | (.[0:1], .[1:2]) | . as $v | [$v | path, $v | file_index]", "[[\"a\",\"l\"],0]\n[[\"a\",\"l\"],1]\n[[\"a\",\"l\"],0]\n[[\"a\",\"l\"],1]\n"),
    ("ea", "f1+f2", "(.a.l + [9]) | (.[0:1], .[1:2]) | [line, column, key, path, file_index]", "[0,0,\"l\",[\"a\",\"l\"],0]\n[0,0,\"l\",[\"a\",\"l\"],1]\n[0,0,\"l\",[\"a\",\"l\"],0]\n[0,0,\"l\",[\"a\",\"l\"],1]\n"),
    ("ea", "r1+r2", "(. + [9]) | (.[0:1], .[1:2]) | [document_index, file_index, path]", "[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n[0,0,[]]\n"),
    // Bug 2: `update_together`, `as_together`, `BoundVar`, and `collect_together` preserve `OwnedWithId`
    ("ea", "md", "(. * {\"z\": 1}) | .x |= . + 5 | line", "1\n1\n4\n4\n"),
    ("ea", "md", "(. * {\"z\": 1}) | .x |= . + 5 | [line, column, key, path]", "[1,1,[],1,1,[],4,1,[],4,1,[]]\n"),
    ("ea", "md", "(. * {\"z\": 1}) | . |= . | [line, column, key, path]", "[1,1,[],1,1,[],4,1,[],4,1,[]]\n"),
    ("ea", "md", ". * {\"z\": 1} | . as $v | [$v | line, $v | document_index, $v | file_index]", "[1,0,0,1,0,0,1,0,0,1,0,0]\n[1,0,0,1,0,0,1,0,0,1,0,0]\n[4,1,0,4,1,0,4,1,0,4,1,0]\n[4,1,0,4,1,0,4,1,0,4,1,0]\n"),
    ("ea", "f1+f2", ". * {\"z\": 1} | . as $v | [$v | line, $v | document_index, $v | file_index]", "[1,0,0,1,0,0,1,0,0,1,0,0]\n[1,0,0,1,0,0,1,0,0,1,0,0]\n[1,0,1,1,0,1,1,0,1,1,0,1]\n[1,0,1,1,0,1,1,0,1,1,0,1]\n"),
    ("ea", "md", "(.x + 1) | . as $v | [$v | line, $v | column, $v | key, $v | path, $v | document_index]", "[1,4,\"x\",[\"x\"],0]\n[1,4,\"x\",[\"x\"],0]\n[4,4,\"x\",[\"x\"],1]\n[4,4,\"x\",[\"x\"],1]\n"),
    // Bug 3: union branches over `OwnedWithId` preserve `OwnedIdentity`
    ("ea", "md", "(.x + 1) | (. + 10, . + 20) | [line, column, key, path, document_index]", "[1,4,\"x\",[\"x\"],0]\n[1,4,\"x\",[\"x\"],0]\n[4,4,\"x\",[\"x\"],1]\n[4,4,\"x\",[\"x\"],1]\n[1,4,\"x\",[\"x\"],0]\n[1,4,\"x\",[\"x\"],0]\n[4,4,\"x\",[\"x\"],1]\n[4,4,\"x\",[\"x\"],1]\n"),
    ("ea", "md", "(. * {\"z\": 1}) | (.x, .missing) | [line, column, key, path]", "[1,4,\"x\",[\"x\"]]\n[1,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[0,0,\"missing\",[\"missing\"]]\n[0,0,\"missing\",[\"missing\"]]\n[0,0,\"missing\",[\"missing\"]]\n[0,0,\"missing\",[\"missing\"]]\n"),
    ("ea", "md", "(. * {\"z\": 1}) | (.x, .y) | [line, column, key, path]", "[1,4,\"x\",[\"x\"]]\n[1,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[2,4,\"y\",[\"y\"]]\n[2,4,\"y\",[\"y\"]]\n[5,4,\"y\",[\"y\"]]\n[5,4,\"y\",[\"y\"]]\n"),
    ("ea", "md", "(.x + 1) | (. + 10, 99) | [line, column, key, path, document_index]", "[1,4,\"x\",[\"x\"],0]\n[1,4,\"x\",[\"x\"],0]\n[4,4,\"x\",[\"x\"],1]\n[4,4,\"x\",[\"x\"],1]\n[0,0,[],0]\n[0,0,[],0]\n[0,0,[],0]\n[0,0,[],0]\n"),
    ("ea", "md", "(. = {\"x\": 99}, {\"x\": 2}) | (.x, .missing) | [line, column, key, path]", "[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"x\",[\"x\"]]\n[0,0,\"missing\",[\"missing\"]]\n[0,0,\"missing\",[\"missing\"]]\n[0,0,\"missing\",[\"missing\"]]\n[0,0,\"missing\",[\"missing\"]]\n"),
    ("ea", "md", "(.x + 1) | (select(false) | 9, . + 10) | [line, column, key, path]", "[0,0,[]]\n[1,4,\"x\",[\"x\"]]\n[1,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n[4,4,\"x\",[\"x\"]]\n"),
    // Mixed `OwnedWithId` + live `Cursor`: live cursors stay cursors and keep multi-level `line`/`column`
    ("ea", "ab", "(. + {\"a\": {\"b\": 99}}, .) | .a.b | (line, path)", "0\n0\n0\n0\n2\n5\n[\"a\",\"b\"]\n[\"a\",\"b\"]\n[\"a\",\"b\"]\n[\"a\",\"b\"]\n[\"a\",\"b\"]\n[\"a\",\"b\"]\n"),
    ("ea", "ab", "(. + {\"a\": {\"b\": 99}}, .) | .a.b | [line, column, key, path]", "[0,0,\"b\",[\"a\",\"b\"]]\n[0,0,\"b\",[\"a\",\"b\"]]\n[0,0,\"b\",[\"a\",\"b\"]]\n[0,0,\"b\",[\"a\",\"b\"]]\n[2,6,\"b\",[\"a\",\"b\"]]\n[5,6,\"b\",[\"a\",\"b\"]]\n"),
    ("ea", "ab", "(. * {\"z\": 1}, .) | .a | (line, path)", "2\n2\n5\n5\n2\n5\n[\"a\"]\n[\"a\"]\n[\"a\"]\n[\"a\"]\n[\"a\"]\n[\"a\"]\n"),
    // Bug 4: slicing on `OwnedWithId` or in a binary left operand clears `line`/`column`
    ("ea", "ar", "(.a + [9]) | .[0:2] | line", "0\n0\n"),
    ("ea", "ar", "(.a + [9]) | .[0:2] | column", "0\n0\n"),
    ("ea", "ar", "(.a + [9]) | .[0:2] | [line, column, key, path]", "[0,0,\"a\",[\"a\"]]\n[0,0,\"a\",[\"a\"]]\n"),
    ("ea", "ar", "(.a[0:2] + [9]) | line", "0\n0\n"),
    ("ea", "ar", "(.a[0:2] + [9]) | [line, column, key, path]", "[0,0,\"a\",[\"a\"]]\n[0,0,\"a\",[\"a\"]]\n"),
    ("ea", "ar", "(.a + [9]) | . as $v | $v[0:1] | [line, column, key, path, parent]", "[0,0,\"a\",[\"a\"],{\"a\":[1,2]}]\n[0,0,\"a\",[\"a\"],{\"a\":[3,4]}]\n"),
    ("e", "ar", "(.a + [9]) | .[0:2] | [line, column, key, path]", "[0,0,\"a\",[\"a\"]]\n[0,0,\"a\",[\"a\"]]\n"),
    ("e", "ar", "(.a + [9]) | . as $v | $v[0:1] | [line, column, key, path, parent]", "[0,0,\"a\",[\"a\"],{\"a\":[1,2]}]\n[0,0,\"a\",[\"a\"],{\"a\":[3,4]}]\n"),
];

#[test]
fn eval_all_advisory_owned_with_id_fixes_6973() -> Result<()> {
    let dir = TempDir::new()?;
    let md = dir.path().join("md.yaml");
    std::fs::write(&md, "x: 1\ny: 2\n---\nx: 3\ny: 4\n")?;
    let ar = dir.path().join("ar.yaml");
    std::fs::write(&ar, "a: [1, 2]\n---\na: [3, 4]\n")?;
    let f1 = dir.path().join("f1.yaml");
    std::fs::write(&f1, "a:\n  b: 5\n  l: [10, 20, 30]\n")?;
    let f2 = dir.path().join("f2.yaml");
    std::fs::write(&f2, "a:\n  b: 6\n  l: [40, 50, 60]\n")?;
    let r1 = dir.path().join("r1.yaml");
    std::fs::write(&r1, "- 1\n- 2\n")?;
    let r2 = dir.path().join("r2.yaml");
    std::fs::write(&r2, "- 3\n- 4\n")?;
    let ab = dir.path().join("ab.yaml");
    std::fs::write(&ab, "a:\n  b: 10\n---\na:\n  b: 20\n")?;

    for &(mode, which, filter, expected) in ADVISORY_ROWS {
        let paths: Vec<&std::path::Path> = match which {
            "md" => vec![md.as_path()],
            "ar" => vec![ar.as_path()],
            "f1+f2" => vec![f1.as_path(), f2.as_path()],
            "r1+r2" => vec![r1.as_path(), r2.as_path()],
            "ab" => vec![ab.as_path()],
            other => unreachable!("no fixture {other}"),
        };
        let (stdout, stderr, status) = run_yq_files(filter, &paths, &[mode, "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "{mode} {filter} over {which}"
        );
    }

    Ok(())
}
