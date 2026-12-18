//! #7108: a yq-mode fold whose UPDATE appends a sequence to the sequence a plain field holds
//! (`.z += [$v]`, `.z |= . + [$v]`) grows it on the owned tree and no longer re-indexes the state
//! every step, which made the fold quadratic. The rows are yq v4.53.3's answers, anchors, aliases,
//! comments and styles included.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_stdin;

/// (stdin, extra args, filter, yq's stdout).
type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

const JSON: &[&str] = &["-o=json", "-I0"];

#[rustfmt::skip]
const ROWS: &[Row] = &[
    ("k:\n  x: [1, 2, 3]\n  z: [0]\n", &[], ".k |= (.x[] as $v ireduce (.; .z += [$v]))", "k:\n  x: [1, 2, 3]\n  z: [0, 1, 2, 3]\n"),
    ("k:\n  x: [1, 2, 3]\n  z: [0]\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += [$v]))", "{\"k\":{\"x\":[1,2,3],\"z\":[0,1,2,3]}}\n"),
    ("k:\n  x: [1, 2, 3]\n  z: [0]\n", &[], ".k |= (.x[] as $v ireduce (.; .z |= . + [$v]))", "k:\n  x: [1, 2, 3]\n  z: [0, 1, 2, 3]\n"),
    ("k:\n  x: [1, 2, 3]\n  z: [0]\n", JSON, ".k |= (.x[] as $v ireduce (.; .z |= . + [$v]))", "{\"k\":{\"x\":[1,2,3],\"z\":[0,1,2,3]}}\n"),
    ("k:\n  x: [1, 2]\n  z: []\n", &[], ".k |= (.x[] as $v ireduce (.; .z += [$v]))", "k:\n  x: [1, 2]\n  z:\n    - 1\n    - 2\n"),
    ("k:\n  x: [1, 2]\n  z: []\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += [$v]))", "{\"k\":{\"x\":[1,2],\"z\":[1,2]}}\n"),
    ("k:\n  x: [1, 2]\n  z: []\n", &[], ".k |= (.x[] as $v ireduce (.; .z |= . + [$v]))", "k:\n  x: [1, 2]\n  z:\n    - 1\n    - 2\n"),
    ("k:\n  x: [1, 2]\n  z: []\n", JSON, ".k |= (.x[] as $v ireduce (.; .z |= . + [$v]))", "{\"k\":{\"x\":[1,2],\"z\":[1,2]}}\n"),
    ("k:\n  x: [1, 2]\n  z:\n    - 0 # zero\n  # foot\n", &[], "with(.k; .x[] as $v | .z += [$v])", "k:\n  x: [1, 2]\n  z:\n    - 0 # zero\n    - 1\n    - 2\n  # foot\n"),
    ("k:\n  x: [1, 2]\n  z:\n    - 0 # zero\n  # foot\n", JSON, "with(.k; .x[] as $v | .z += [$v])", "{\"k\":{\"x\":[1,2],\"z\":[0,1,2]}}\n"),
    ("k:\n  x: [1, 2]\n  z:\n    - 0 # zero\n  # foot\n", &[], ".k |= (.x[] as $v ireduce (.; .z += [$v, $v] | .n += 1))", "k:\n  x: [1, 2]\n  z:\n    - 0 # zero\n    - 1\n    - 2\n  # foot\n\n  n: 2\n"),
    ("k:\n  x: [1, 2]\n  z:\n    - 0 # zero\n  # foot\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += [$v, $v] | .n += 1))", "{\"k\":{\"x\":[1,2],\"z\":[0,1,2],\"n\":2}}\n"),
    ("k:\n  x: [a, b]\n  z: ['q'] # c\n", &[], "with(.k; .x[] as $v | .z += [$v])", "k:\n  x: [a, b]\n  z: ['q', a, b] # c\n"),
    ("k:\n  x: [a, b]\n  z: ['q'] # c\n", JSON, "with(.k; .x[] as $v | .z += [$v])", "{\"k\":{\"x\":[\"a\",\"b\"],\"z\":[\"q\",\"a\",\"b\"]}}\n"),
    ("k:\n  x: [a, b]\n  z: ['q'] # c\n", &[], ".k |= (.x[] as $v ireduce (.; .z += [$v, $v] | .n += 1))", "k:\n  x: [a, b]\n  z: ['q', a, b] # c\n  n: 2\n"),
    ("k:\n  x: [a, b]\n  z: ['q'] # c\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += [$v, $v] | .n += 1))", "{\"k\":{\"x\":[\"a\",\"b\"],\"z\":[\"q\",\"a\",\"b\"],\"n\":2}}\n"),
    ("k:\n  x: [\"a b\", 'c']\n  z:\n  - \"d\"\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += $v))", "{\"k\":{\"x\":[\"a b\",\"c\"],\"z\":[\"d\",\"a b\",\"c\"]}}\n"),
    ("k:\n  x: [\"a b\", 'c']\n  z:\n  - \"d\"\n", JSON, ".k |= (.x[] as $v ireduce (.; .z |= . + $v))", "{\"k\":{\"x\":[\"a b\",\"c\"],\"z\":[\"d\",\"a b\",\"c\"]}}\n"),
    ("k:\n  x: [\"a b\", 'c']\n  z:\n  - \"d\"\n", &[], ".k |= (.x[] as $v ireduce (.; .z += [] ))", "k:\n  x: [\"a b\", 'c']\n  z:\n    - \"d\"\n"),
    ("k:\n  x: [1, 2]\n  z: &a [0]\n  y: *a\n", &[], ".k |= (.x[] as $v ireduce (.; .z += $v))", "k:\n  x: [1, 2]\n  z: &a [0, 1, 2]\n  y: *a\n"),
    ("k:\n  x: [1, 2]\n  z: &a [0]\n  y: *a\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += $v))", "{\"k\":{\"x\":[1,2],\"z\":[0,1,2],\"y\":[0,1,2]}}\n"),
    ("k:\n  x: [1, 2]\n  z: &a [0]\n  y: *a\n", &[], ".k |= (.x[] as $v ireduce (.; .z |= . + $v))", "k:\n  x: [1, 2]\n  z: &a [0, 1, 2]\n  y: *a\n"),
    ("k:\n  x: [1, 2]\n  z: &a [0]\n  y: *a\n", JSON, ".k |= (.x[] as $v ireduce (.; .z |= . + $v))", "{\"k\":{\"x\":[1,2],\"z\":[0,1,2],\"y\":[0,1,2]}}\n"),
    ("b: &a [0]\nk:\n  x: [1, 2]\n  z: *a\n", &[], ".k |= (.x[] as $v ireduce (.; .z += [] ))", "b: &a [0]\nk:\n  x: [1, 2]\n  z: *a\n"),
    ("b: &a [0]\nk:\n  x: [1, 2]\n  z: *a\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += [] ))", "{\"b\":[0],\"k\":{\"x\":[1,2],\"z\":[0]}}\n"),
    ("b: &a [0]\nk:\n  x: [1, 2]\n  z: *a\n", &[], ".k.x[] as $v ireduce ({\"z\": []}; .z += [$v])", "z:\n  - 1\n  - 2\n"),
    ("b: &a [0]\nk:\n  x: [1, 2]\n  z: *a\n", JSON, ".k.x[] as $v ireduce ({\"z\": []}; .z += [$v])", "{\"z\":[1,2]}\n"),
    ("k:\n  x: [1, 2]\n  y: &a [0]\n  z: *a\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += [] ))", "{\"k\":{\"x\":[1,2],\"y\":[0],\"z\":[0]}}\n"),
    ("k:\n  x: [1, 2]\n  y: &a [0]\n  z: *a\n", &[], ".k.x[] as $v ireduce ({\"z\": []}; .z += [$v])", "z:\n  - 1\n  - 2\n"),
    ("k:\n  x: [1, 2]\n  y: &a [0]\n  z: *a\n", JSON, ".k.x[] as $v ireduce ({\"z\": []}; .z += [$v])", "{\"z\":[1,2]}\n"),
    ("k:\n  x: [{n: 1}, [2], null, ~, \"\", true, 0x1F, 2001-01-01, !!str 3, !foo bar]\n  z: []\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += [$v] | .z += [$v]))", "{\"k\":{\"x\":[{\"n\":1},[2],null,null,\"\",true,31,\"2001-01-01\",\"3\",\"bar\"],\"z\":[{\"n\":1},{\"n\":1},[2],[2],null,null,null,null,\"\",\"\",true,true,31,31,\"2001-01-01\",\"2001-01-01\",\"3\",\"3\",\"bar\",\"bar\"]}}\n"),
    ("k:\n  x: [{n: 1}, [2], null, ~, \"\", true, 0x1F, 2001-01-01, !!str 3, !foo bar]\n  z: []\n", JSON, ".k |= (.x[] as $v ireduce (.; .[\"z*\"] += [$v]))", "{\"k\":{\"x\":[{\"n\":1},[2],null,null,\"\",true,31,\"2001-01-01\",\"3\",\"bar\"],\"z\":[{\"n\":1},[2],null,null,\"\",true,31,\"2001-01-01\",\"3\",\"bar\"]}}\n"),
    ("k:\n  x:\n    - n: 1 # one\n    - - 2\n  z: []\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += [$v] | .z += [$v]))", "{\"k\":{\"x\":[{\"n\":1},[2]],\"z\":[{\"n\":1},{\"n\":1},[2],[2]]}}\n"),
    ("k:\n  x:\n    - n: 1 # one\n    - - 2\n  z: []\n", JSON, ".k |= (.x[] as $v ireduce (.; .[\"z*\"] += [$v]))", "{\"k\":{\"x\":[{\"n\":1},[2]],\"z\":[{\"n\":1},[2]]}}\n"),
    ("k:\n  x: [[1], [2, 3]]\n  z: [0]\n", &[], ".k |= (.x[] as $v ireduce (.; .z += $v))", "k:\n  x: [[1], [2, 3]]\n  z: [0, 1, 2, 3]\n"),
    ("k:\n  x: [[1], [2, 3]]\n  z: [0]\n", &[], ".k |= (.x[] as $v ireduce (.; .z |= . + $v))", "k:\n  x: [[1], [2, 3]]\n  z: [0, 1, 2, 3]\n"),
    ("k:\n  x: [[1], [2, 3]]\n  z: [0]\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += [$v] | .z anchor = \"new\"))", "{\"k\":{\"x\":[[1],[2,3]],\"z\":[0,[1],[2,3]]}}\n"),
    ("k:\n  x: [[1], [2, 3]]\n  z: [0]\n", JSON, ".k.x[] as $v ireduce (.; .k.z += [$v])", "{\"k\":{\"x\":[[1],[2,3]],\"z\":[0,[1],[2,3]]}}\n"),
    ("k:\n  x: [1, 2]\n  z: null\n", &[], ".k |= (.x[] as $v ireduce (.; .z += [$v] | .z += [$v]))", "k:\n  x: [1, 2]\n  z:\n    - 1\n    - 1\n    - 2\n    - 2\n"),
    ("k:\n  x: [1, 2]\n  z: null\n", &[], ".k |= (.x[] as $v ireduce (.; .[\"z*\"] += [$v]))", "k:\n  x: [1, 2]\n  z:\n    - 1\n    - 2\n"),
    ("k:\n  x: [1, 2]\n  z: null\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += [$v] | .z anchor = \"new\"))", "{\"k\":{\"x\":[1,2],\"z\":[1,2]}}\n"),
    ("k:\n  x: [1, 2]\n  z: null\n", JSON, ".k.x[] as $v ireduce (.; .k.z += [$v])", "{\"k\":{\"x\":[1,2],\"z\":[1,2]}}\n"),
    ("k:\n  x: [1, 2]\n", &[], ".k |= (.x[] as $v ireduce (.; .z += [$v] | .z += [$v]))", "k:\n  x: [1, 2]\n  z:\n    - 1\n    - 1\n    - 2\n    - 2\n"),
    ("k:\n  x: [1, 2]\n", &[], ".k |= (.x[] as $v ireduce (.; .[\"z*\"] += [$v]))", "k:\n  x: [1, 2]\n  z*:\n    - 1\n    - 2\n"),
    ("k:\n  x: [1, 2, 3]\n  z: [0]\n  y: [9]\n", &[], ".k |= (.x[] as $v ireduce (.; .z += .y))", "k:\n  x: [1, 2, 3]\n  z: [0, 9, 9, 9]\n  y: [9]\n"),
    ("k:\n  x: [1, 2, 3]\n  z: [0]\n  y: [9]\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += .y))", "{\"k\":{\"x\":[1,2,3],\"z\":[0,9,9,9],\"y\":[9]}}\n"),
    ("k:\n  x: [1, 2, 3]\n  z: [0]\n  y: [9]\n", &[], ".k |= (.x[] as $v ireduce (.; .z += .z))", "k:\n  x: [1, 2, 3]\n  z: [0, 0, 0, 0, 0, 0, 0, 0]\n  y: [9]\n"),
    ("k:\n  x: [1, 2, 3]\n  z: [0]\n  y: [9]\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += .z))", "{\"k\":{\"x\":[1,2,3],\"z\":[0,0,0,0,0,0,0,0],\"y\":[9]}}\n"),
    ("k:\n  x: [1, 2]\n  z: [] # zc\n  y:\n    - a # ac\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += .y))", "{\"k\":{\"x\":[1,2],\"z\":[\"a\",\"a\"],\"y\":[\"a\"]}}\n"),
    ("k:\n  x: [1, 2]\n  z: [] # zc\n  y:\n    - a # ac\n", &[], ".k |= (.x[] as $v ireduce (.; .z += .z))", "k:\n  x: [1, 2]\n  z: [] # zc\n  y:\n    - a # ac\n"),
    ("k:\n  x: [1, 2]\n  z: [] # zc\n  y:\n    - a # ac\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += .z))", "{\"k\":{\"x\":[1,2],\"z\":[],\"y\":[\"a\"]}}\n"),
    ("k:\n  x: [1, 2]\n  z: [] # zc\n  y:\n    - a # ac\n", &[], ".k |= (.x[] as $v ireduce (.; .z += .x))", "k:\n  x: [1, 2]\n  z:\n    - 1\n    - 2\n    - 1\n    - 2\n  y: # zc\n    - a # ac\n"),
    ("k:\n  x: [1, 2]\n  z: [\"q\"]\n  y: &a ['r']\n  w: *a\n", &[], ".k |= (.x[] as $v ireduce (.; .z += .x))", "k:\n  x: [1, 2]\n  z: [\"q\", 1, 2, 1, 2]\n  y: &a ['r']\n  w: *a\n"),
    ("k:\n  x: [1, 2]\n  z: [\"q\"]\n  y: &a ['r']\n  w: *a\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += .x))", "{\"k\":{\"x\":[1,2],\"z\":[\"q\",1,2,1,2],\"y\":[\"r\"],\"w\":[\"r\"]}}\n"),
    ("k:\n  x: [1, 2]\n  z: [\"q\"]\n  y: &a ['r']\n  w: *a\n", JSON, ".k |= (.x[] as $v ireduce (.; .w = .z | .z += [$v]))", "{\"k\":{\"x\":[1,2],\"z\":[\"q\",1,2],\"y\":[\"r\"],\"w\":[\"q\",1]}}\n"),
    ("k:\n  x: [1, 2]\n  z: [\"q\"]\n  y: &a ['r']\n  w: *a\n", &[], ".k |= (.x[] as $v ireduce (.; .z += [.z | length]))", "k:\n  x: [1, 2]\n  z: [\"q\", 1, 2]\n  y: &a ['r']\n  w: *a\n"),
    ("k:\n  x: [1, 2]\n  z: &a [7]\n  y: *a\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += .x))", "{\"k\":{\"x\":[1,2],\"z\":[7,1,2,1,2],\"y\":[7,1,2,1,2]}}\n"),
    ("k:\n  x: [1, 2]\n  z: &a [7]\n  y: *a\n", JSON, ".k |= (.x[] as $v ireduce (.; .w = .z | .z += [$v]))", "{\"k\":{\"x\":[1,2],\"z\":[7,1,2],\"y\":[7,1,2],\"w\":[7,1]}}\n"),
    ("k:\n  x: [1, 2]\n  z: &a [7]\n  y: *a\n", &[], ".k |= (.x[] as $v ireduce (.; .z += [.z | length]))", "k:\n  x: [1, 2]\n  z: &a [7, 1, 2]\n  y: *a\n"),
    ("k:\n  x: [1, 2]\n  z: &a [7]\n  y: *a\n", &[], ".k |= (.x[] as $v ireduce (.; .[\"z\"] += [$v]))", "k:\n  x: [1, 2]\n  z: &a [7, 1, 2]\n  y: *a\n"),
    ("k:\n  x: [1, 2]\n  z: [0]\n  y: 5\n", &[], ".k |= (.x[] as $v ireduce (.; .z += .y))", "k:\n  x: [1, 2]\n  z: [0, 5, 5]\n  y: 5\n"),
    ("k:\n  x: [1, 2]\n  z: [0]\n  y: 5\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += [$v] | .w = .z))", "{\"k\":{\"x\":[1,2],\"z\":[0,1,2],\"y\":5,\"w\":[0,1,2]}}\n"),
    ("k:\n  x: [1, 2]\n  z: [0]\n  y: 5\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += [.z | length]))", "{\"k\":{\"x\":[1,2],\"z\":[0,1,2],\"y\":5}}\n"),
    ("k:\n  x: [1, 2]\n  z: [0]\n  y: 5\n", &[], ".k |= (.x[] as $v ireduce (.; .[\"z\"] += [$v]))", "k:\n  x: [1, 2]\n  z: [0, 1, 2]\n  y: 5\n"),
    ("k:\n  x: [1, 2]\n  z: [0]\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += [$v] | .w = .z))", "{\"k\":{\"x\":[1,2],\"z\":[0,1,2],\"w\":[0,1,2]}}\n"),
    ("k:\n  x: [1, 2]\n  z: [0]\n", JSON, ".k |= (.x[] as $v ireduce (.; .z += [$v] | .y += .z))", "{\"k\":{\"x\":[1,2],\"z\":[0,1,2],\"y\":[0,1,0,1,2]}}\n"),
    ("k:\n  x: [1, 2]\n  z: [0]\n", &[], ".k |= (.x[] as $v ireduce (.; .z += [$v] | .z[0] = $v))", "k:\n  x: [1, 2]\n  z: [2, 1, 2]\n"),
    ("k:\n  x: [1, 2]\n  z: [0]\n", &[], ".k |= (.x[] as $v ireduce (.; .z += (.y, .x)))", "k:\n  x: [1, 2]\n  z: [0, 1, 2, 1, 2]\n"),
];

#[test]
fn a_fold_appending_to_a_field_matches_yq_7108() -> Result<()> {
    for &(input, args, filter, expected) in ROWS {
        let got = run_yq_stdin(filter, input, args)?;
        assert_eq!(
            got,
            (expected.to_string(), 0),
            "{filter} over {input:?} {args:?}"
        );
    }
    Ok(())
}

/// The same fold written back to the file.
#[test]
fn a_fold_appending_in_place_matches_yq_7108() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    write!(file, "k:\n  x: [1, 2] # xc\n  z: &a [0]\n  y: *a\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", ".k |= (.x[] as $v ireduce (.; .z += [$v]))"])
        .arg(file.path())
        .stdin(Stdio::null())
        .output()?;
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "k:\n  x: [1, 2] # xc\n  z: &a [0, 1, 2]\n  y: *a\n"
    );
    Ok(())
}

/// Quadratic before the fix: minutes at this size in a debug build.
#[test]
fn a_long_fold_appending_to_a_field_finishes_7108() -> Result<()> {
    let numbers: Vec<String> = (0..20_000).map(|n| n.to_string()).collect();
    let input = format!("k:\n  z: []\n  x: [{}]\n", numbers.join(", "));
    for filter in [
        ".k |= (.x[] as $v ireduce (.; .z += [$v])) | .k.z | length",
        ".k |= (.x[] as $v ireduce (.; .z |= . + [$v])) | .k.z | length",
    ] {
        let got = run_yq_stdin(filter, &input, &[])?;
        assert_eq!(got, ("20000\n".to_string(), 0), "{filter}");
    }
    Ok(())
}
