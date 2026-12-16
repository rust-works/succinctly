//! #8452: `--eval-all` (`ea`) variable bindings (`as`) cross over the whole document list under
//! `EvaluateTogether` since #8497 (`YqListStage::AsTogether` / `as_together`), resolving the
//! #2427 `. as $x | [$x]` and #7173 `(.a // 5) as $x | $x` binding rows against yq v4.53.3.
//!
//! Two recorded divergences remain inside an `as` body under multi-document `--eval-all`, neither
//! specific to `as`:
//! - Direct static / no-input index keys (`.a[0]`, `.k as $i | .a[$i]`, `.k as $i | .a[0]`,
//!   `0 as $i | .a[$i]`, `(.a | .k) as $i | .b[$i]`) are evaluated once per document rather than
//!   repeated N times via yq's `collectTogether` key evaluation (`docs/compliance/yq/limitations.md`).
//! - Writes across `as` iterations (`.k as $i | .x = $i`) return independent copies rather than
//!   mutating the same shared document nodes in place.
//!
//! Every expected yq v4.53.3 answer below was captured live from pinned `yq` v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const DOC2: &str = "k: 0\na: [1, 2, 3]\n---\nk: 1\na: [4, 5, 6]\n";
const DOC3: &str = "k: 0\na: [1, 2, 3]\n---\nk: 1\na: [4, 5, 6]\n---\nk: 2\na: [7, 8, 9]\n";
const NESTED: &str = "a: {k: 0}\nb: [10, 20]\n---\na: {k: 1}\nb: [30, 40]\n";
const F1: &str = "a: 1\nname: first\n";
const F2: &str = "b: 2\nname: second\n";
const K1: &str = "k: 0\na: [1, 2, 3]\n";
const K2: &str = "k: 1\na: [4, 5, 6]\n";
const ALT_FILES: [&str; 3] = ["a: 1\n", "c: 3\n", "e: 5\n"];

fn check_stdin(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter} with {args:?}"
        );
    }
    Ok(())
}

fn check_files(texts: &[&str], args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    let files: Vec<NamedTempFile> = texts
        .iter()
        .map(|text| {
            let mut file = NamedTempFile::new()?;
            write!(file, "{text}")?;
            Ok(file)
        })
        .collect::<Result<_>>()?;
    let paths: Vec<&std::path::Path> = files.iter().map(NamedTempFile::path).collect();
    for &(filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (expected, "", 0),
            "{filter} over {texts:?} with {args:?}"
        );
    }
    Ok(())
}

/// `--eval-all` `as` bindings cross the full document list, matching pinned yq v4.53.3 across
/// collects, pipes, arithmetic, unions, nested bindings, `select`, `//`, `ireduce`, and missing
/// binding sources.
#[test]
fn eval_all_as_crosses_document_list_matching_yq_8452() -> Result<()> {
    let ea_json = ["ea", "-o=json", "-I0"];

    // The #2427 `as` rows over f1.yaml / f2.yaml now match yq v4.53.3.
    check_files(
        &[F1, F2],
        &ea_json,
        &[
            (
                ". as $x | [$x]",
                "[{\"a\":1,\"name\":\"first\"},{\"a\":1,\"name\":\"first\"}]\n\
                 [{\"b\":2,\"name\":\"second\"},{\"b\":2,\"name\":\"second\"}]\n",
            ),
            (
                ". as $x | $x",
                "{\"a\":1,\"name\":\"first\"}\n{\"b\":2,\"name\":\"second\"}\n",
            ),
            (
                ". as $x | .name",
                "\"first\"\n\"second\"\n\"first\"\n\"second\"\n",
            ),
            (
                ". as $x | [$x.name]",
                "[\"first\",\"first\"]\n[\"second\",\"second\"]\n",
            ),
            (
                ".name as $n | [$n]",
                "[\"first\",\"first\"]\n[\"second\",\"second\"]\n",
            ),
        ],
    )?;

    // Two-document stream (JSON output).
    check_stdin(
        DOC2,
        &ea_json,
        &[
            (".k as $i | [$i]", "[0,0]\n[1,1]\n"),
            (".k as $i | $i", "0\n1\n"),
            (".k as $i | $i | document_index", "0\n1\n"),
            (".k as $i | .a | .[$i]", "1\n4\n2\n5\n"),
            (".k as $i | .a | .[$i] | document_index", "0\n1\n0\n1\n"),
            (".k as $i | .k", "0\n1\n0\n1\n"),
            (".k as $i | .k + $i", "0\n1\n1\n2\n"),
            (".k as $i | $i + .k", "0\n1\n1\n2\n"),
            (".k as $i | $i + $i", "0\n2\n"),
            (".k as $i | $i + 1", "1\n1\n2\n2\n"),
            (".k as $i | ($i, .k)", "0\n0\n1\n1\n0\n1\n"),
            (".k as $i | (.k, $i)", "0\n1\n0\n0\n1\n1\n"),
            (".k as $i | [$i, .k]", "[0,0,0,1]\n[1,0,1,1]\n"),
            (
                ".k as $i | .k as $j | [$i, $j]",
                "[0,0,0,0]\n[0,1,0,1]\n[1,0,1,0]\n[1,1,1,1]\n",
            ),
            (".k as $i | [.a[$i]]", "[1,4]\n[2,5]\n"),
            (".k as $i | select(document_index == 0) | .a[$i]", "1\n2\n"),
            (".k as $i | select(document_index == 1) | .a[$i]", "4\n5\n"),
            (". as $x ireduce ({}; . * $x)", "{\"k\":1,\"a\":[4,5,6]}\n"),
            (".missing as $i | .a[$i]", "1\n2\n3\n4\n5\n6\n"),
            (".missing as $i | [$i]", "[]\n"),
            ("0 as $i | [$i]", "[0,0]\n[0,0]\n"),
            (".a | . as $x | [$x]", "[[1,2,3]]\n[[4,5,6]]\n"),
            (
                ". as $x | $x | [$x]",
                "[{\"k\":0,\"a\":[1,2,3]}]\n[{\"k\":1,\"a\":[4,5,6]}]\n",
            ),
            (
                "(. as $x | .) | [.]",
                "[{\"k\":0,\"a\":[1,2,3]},{\"k\":1,\"a\":[4,5,6]},\
                 {\"k\":0,\"a\":[1,2,3]},{\"k\":1,\"a\":[4,5,6]}]\n",
            ),
        ],
    )?;

    // Two-document stream (default YAML output, verifying `---` document separators).
    check_stdin(
        DOC2,
        &["ea"],
        &[
            (".k as $i | .a | .[$i]", "1\n---\n4\n---\n2\n---\n5\n"),
            (".k as $i | .k", "0\n---\n1\n---\n0\n---\n1\n"),
            (".k as $i | [$i]", "- 0\n- 0\n- 1\n- 1\n"),
        ],
    )?;

    // Three-document stream.
    check_stdin(
        DOC3,
        &ea_json,
        &[
            (".k as $i | [$i]", "[0,0,0]\n[1,1,1]\n[2,2,2]\n"),
            (".k as $i | $i", "0\n1\n2\n"),
            (".k as $i | .a | .[$i]", "1\n4\n7\n2\n5\n8\n3\n6\n9\n"),
        ],
    )?;

    // Multi-file `file_index` selection and cross-file merge.
    check_files(
        &[K1, K2],
        &ea_json,
        &[
            (".k as $i | select(file_index == 0) | .a[$i]", "1\n2\n"),
            (".k as $i | select(file_index == 1) | .a[$i]", "4\n5\n"),
            (
                "select(fi == 0) as $first | select(fi == 1) | . * $first",
                "{\"k\":0,\"a\":[1,2,3]}\n",
            ),
            (".k as $i | .a | .[$i] | file_index", "0\n1\n0\n1\n"),
        ],
    )?;

    // The #7173 `//` + `as` rows now match yq v4.53.3.
    check_files(
        &ALT_FILES,
        &ea_json,
        &[
            ("(.a // 5) as $x | $x", "1\n"),
            ("(.a // 5) as $x | [$x]", "[1,1,1]\n"),
            (". as $d | $d.a // 5", "1\n5\n5\n5\n5\n5\n5\n"),
        ],
    )
}

/// Pins the two recorded divergences inside an `--eval-all` `as` body (#8452):
/// 1. Direct static / no-input index keys under `EvaluateTogether` (`.a[0]`, `.k as $i | .a[$i]`,
///    `.k as $i | .a[0]`, `0 as $i | .a[$i]`, `(.a | .k) as $i | .b[$i]`) cross `$i` over every
///    document without yq v4.53.3's per-document key multiplication (`collectTogether`).
/// 2. Writes across `as` iterations (`.k as $i | .x = $i`) return independent copies instead of
///    mutating shared document nodes in place.
#[test]
fn eval_all_as_recorded_static_key_and_inplace_write_divergences_8452() -> Result<()> {
    let ea_json = ["ea", "-o=json", "-I0"];

    check_stdin(
        DOC2,
        &ea_json,
        &[
            // yq v4.53.3: "1\n1\n4\n4\n" (no `as` at all -- same static-key rule)
            (".a[0]", "1\n4\n"),
            // yq v4.53.3: "1\n1\n4\n4\n2\n2\n5\n5\n"
            (".k as $i | .a[$i]", "1\n4\n2\n5\n"),
            // yq v4.53.3: "1\n1\n4\n4\n1\n1\n4\n4\n"
            (".k as $i | .a[0]", "1\n4\n1\n4\n"),
            // yq v4.53.3: "1\n1\n4\n4\n1\n1\n4\n4\n"
            ("0 as $i | .a[$i]", "1\n4\n1\n4\n"),
            // yq v4.53.3: "0\n0\n1\n1\n0\n0\n1\n1\n"
            (".k as $i | .a[$i] | document_index", "0\n1\n0\n1\n"),
            // yq v4.53.3 mutates both documents in place so all four outputs show `"x":1`.
            (
                ".k as $i | .x = $i",
                "{\"k\":0,\"a\":[1,2,3],\"x\":0}\n\
                 {\"k\":1,\"a\":[4,5,6],\"x\":0}\n\
                 {\"k\":0,\"a\":[1,2,3],\"x\":1}\n\
                 {\"k\":1,\"a\":[4,5,6],\"x\":1}\n",
            ),
        ],
    )?;

    check_stdin(
        DOC3,
        &ea_json,
        &[
            // yq v4.53.3 repeats each of these 9 values 3 times (27 lines).
            (".k as $i | .a[$i]", "1\n4\n7\n2\n5\n8\n3\n6\n9\n"),
        ],
    )?;

    check_stdin(
        NESTED,
        &ea_json,
        &[
            // yq v4.53.3: "10\n10\n30\n30\n20\n20\n40\n40\n"
            ("(.a | .k) as $i | .b[$i]", "10\n30\n20\n40\n"),
        ],
    )?;

    check_files(
        &[K1, K2],
        &ea_json,
        &[
            // yq v4.53.3: "0\n0\n1\n1\n0\n0\n1\n1\n"
            (".k as $i | .a[$i] | file_index", "0\n1\n0\n1\n"),
        ],
    )
}
