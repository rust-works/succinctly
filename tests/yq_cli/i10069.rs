//! #10069: yq's `sort` and `sort_by(f)` on a mapping keep a sequence or mapping key as it is;
//! the sort here wrote `''` in its place, and refused two of them as a repeated `""` key.
//!
//! Every expected output was captured from yq v4.53.3.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

/// (filter, input, yq's stdout).
const ROWS: &[(&str, &str, &str)] = &[
    ("sort", "z: 2\n? [x, y]\n: 1\n", "? [x, y]\n: 1\nz: 2\n"),
    (
        "sort_by(.)",
        "z: 2\n? [x, y]\n: 1\n",
        "? [x, y]\n: 1\nz: 2\n",
    ),
    (
        "sort",
        "z: 3\n? {b: 1}\n: 2\n? [a]\n: 1\n",
        "? [a]\n: 1\n? {b: 1}\n: 2\nz: 3\n",
    ),
    ("sort_by(key)", "z: 1\n? [x]\n: 2\n", "? [x]\n: 2\nz: 1\n"),
    (
        "sort_by(key | length)",
        "long: 1\n? [x, y, w]\n: 2\n? [a]\n: 3\n",
        "? [a]\n: 3\n? [x, y, w]\n: 2\nlong: 1\n",
    ),
    (
        ".m |= sort",
        "m:\n  z: 2\n  ? [x]\n  : 1\n",
        "m:\n  ? [x]\n  : 1\n  z: 2\n",
    ),
    (
        ".m | sort",
        "m:\n  z: 2\n  ? [x]\n  : 1\n",
        "? [x]\n: 1\nz: 2\n",
    ),
    (
        "map(sort)",
        "- z: 2\n  ? [x]\n  : 1\n",
        "- ? [x]\n  : 1\n  z: 2\n",
    ),
    ("sort | keys", "z: 2\n? [x]\n: 1\n", "- [x]\n- z\n"),
    (
        "sort | to_entries",
        "z: 2\n? [x]\n: 1\n",
        "- key: [x]\n  value: 1\n- key: z\n  value: 2\n",
    ),
    ("sort | length", "z: 2\n? [x]\n: 1\n", "2\n"),
];

#[test]
fn a_mapping_sort_keeps_its_collection_keys_10069() -> Result<()> {
    for &(filter, input, expected) in ROWS {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (output.as_str(), exit_code),
            (expected, 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

/// A genuine `""` key beside a collection key is no repeated key either.
#[test]
fn an_empty_string_key_beside_a_collection_key_10069() -> Result<()> {
    let (output, exit_code) =
        run_yq_stdin("sort", "z: 3\n? [p]\n: 2\n\"\": 1\n", &["-o=json", "-I=0"])?;
    assert_eq!(
        (output.as_str(), exit_code),
        ("{\"\":1,\"\":2,\"z\":3}\n", 0)
    );
    Ok(())
}

/// yq keeps `*k : 0` as written. The sorted answer would spell that key `""`, so it is refused
/// (ADR-0018, data loss).
#[test]
fn an_alias_key_naming_a_collection_is_refused_10069() -> Result<()> {
    for input in ["k: &k [q]\n*k : 0\n", "k: &k {q: 1}\n*k : 0\n"] {
        for filter in ["sort", "sort_by(.)"] {
            let (output, stderr, exit_code) = run_yq_stdin_with_stderr(filter, input, &[])?;
            assert_eq!(
                (output.as_str(), exit_code),
                ("", 1),
                "{filter} over {input:?}"
            );
            assert!(
                stderr.contains("alias key naming a sequence or mapping"),
                "{stderr}"
            );
        }
    }
    Ok(())
}
