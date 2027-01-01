//! #10078: a write through an `ireduce` path was dropped, and a `del` of one refused, when it was
//! not the first stage of its pipe. Every expected value was captured from yq v4.53.3, but for those
//! of `still_runs_as_written_10078`.

use crate::{run_yq_file, run_yq_stdin_with_stderr};
use anyhow::Result;
use std::fs::{read_to_string, write};
use tempfile::NamedTempFile;

fn check(args: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        if (code, out.trim_end(), err.as_str()) != (0, *want, "") {
            wrong.push(format!("{filter}: {out:?}, expected {want:?} {err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
#[rustfmt::skip]
fn after_a_write_10078() -> Result<()> {
    check(&[], &[
        ("a: x\nk: 0\n", ".z = 1 | (.a as $x ireduce (.; .k)) = 5", "a: x\nk: 5\nz: 1"),
        ("a: x\nk: 0\n", ".z = 1 | (.a as $x ireduce (.; .k)) |= . + 1", "a: x\nk: 1\nz: 1"),
        ("a: x\nk: 0\n", ".z = 1 | (.a as $x ireduce (.; .k)) += 3", "a: x\nk: 3\nz: 1"),
        ("a: x\nk: 0\n", ".z = 1 | with((.a as $x ireduce (.; .k)); . = 7)", "a: x\nk: 7\nz: 1"),
        ("a: x\nk: 0\n", ".z = 1 | del((.a as $x ireduce (.; .k)))", "a: x\nz: 1"),
        ("a: x\nk: 0\n", ".z = 1 | (.a as $x ireduce (.; .k)) = .a", "a: x\nk: x\nz: 1"),
        ("a: x\nk: 0\n", ".z = 1 | (.a as $x ireduce (.; .k)) = null", "a: x\nk: null\nz: 1"),
        ("a: x\nk: 0\n", ".z = 1 | ((.a as $x ireduce (.; .k)), .a) = 5", "a: 5\nk: 5\nz: 1"),
        ("a: x\nk: 0\n", ".z = 1 | [(.a as $x ireduce (.; .k)) = 5]", "- a: x\n  k: 5\n  z: 1"),
        ("a: x\nk: 0\n", ".z = 1 | (.q = 2 | (.a as $x ireduce (.; .k)) = 5)", "a: x\nk: 5\nz: 1\nq: 2"),
        ("a: x\nk: 0\n", ".z = 1 | (.a as $x ireduce (.; .k)) = 5 | .z", "1"),
        ("a: x\nk: 0\n", r#".z = 1 | (.a as $x ireduce (.; .k)) style = "double""#, "a: x\nk: \"0\"\nz: 1"),
        ("a: x\nk: 0\n", r#".z = 1 | (.a as $x ireduce (.; .k)) line_comment = "hi""#, "a: x\nk: 0 # hi\nz: 1"),
        ("a: x\nk: 0\n", r#".a = "y" | .q = 2 | (.a as $x ireduce (.; .k)) = 5"#, "a: y\nk: 5\nq: 2"),
        ("a: x\nk: 0\n", "(.a as $x ireduce (.; .k)) = 5 | (.a as $x ireduce (.; .k)) += 1 | (.a as $x ireduce (.; .k)) += 1", "a: x\nk: 7"),
        ("a: x\nk: 0\n", "del(.z) | (.a as $x ireduce (.; .k)) = 5", "a: x\nk: 5"),
        ("a: x\nk: 0\n---\na: y\nk: 1\n", ".z = 1 | (.a as $x ireduce (.; .k)) = 5", "a: x\nk: 5\nz: 1\n---\na: y\nk: 5\nz: 1"),
    ])
}

#[test]
#[rustfmt::skip]
fn after_a_navigation_10078() -> Result<()> {
    check(&[], &[
        ("k:\n  a: 1\n  b: 2\nz: 0\n", ".k | (.a as $x ireduce (.; .b)) = 5", "a: 1\nb: 5"),
        ("k:\n  a: 1\n  b: 2\nz: 0\n", ".k | (.a as $x ireduce (.; .b)) |= . + 1", "a: 1\nb: 3"),
        ("k:\n  a: 1\n  b: 2\nz: 0\n", ".k | del((.a as $x ireduce (.; .b)))", "a: 1"),
        ("k:\n  a: 1\n  b: 2\nz: 0\n", ".z = 1 | .k | (.a as $x ireduce (.; .b)) = 5", "a: 1\nb: 5"),
        ("k:\n  a: 1\n  b: 2\nz: 0\n", ".k | (.a as $x ireduce (.; $x | parent | .b)) = 5", "a: 1\nb: 5"),
        ("k: [1, 2]\n", ".k | del((.[] as $x ireduce (0; $x)))", "[1]"),
        ("a: x\nk: 0\n---\na: y\nk: 1\n", r#"select(.a == "x") | (.a as $x ireduce (.; .k)) = 5"#, "a: x\nk: 5"),
        ("l:\n  - a: 1 # c\n    b: 2 # d\n  - a: 2\n    b: 3\n", ".l[] | select(.a == 1) | (.a as $x ireduce (.; .b)) = 5", "a: 1 # c\nb: 5 # d"),
        ("m:\n  a: x\n  31: 7\n", ".m | (.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n31: 5"),
        ("m:\n  a: x\n  ~: 7\n", ".m | (.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n~: 5"),
    ])
}

#[test]
#[rustfmt::skip]
fn after_a_reorder_or_a_construction_10078() -> Result<()> {
    check(&[], &[
        ("l:\n  - 3\n  - 1\n  - 2\n", ".l | sort | (.[0] as $x ireduce (.; .[0])) = 5", "- 5\n- 2\n- 3"),
        ("l:\n  - 3\n  - 1\n  - 2\n", ".l | sort | del((.[0] as $x ireduce (.; .[0])))", "- 2\n- 3"),
        ("l:\n  - 3\n  - 1\n  - 2\n", ".l | map(. + 1) | (.[0] as $x ireduce (.; .[0])) = 5", "- 5\n- 2\n- 3"),
        ("l:\n  - 3\n  - 1\n  - 2\n", ".l | map(. + 1) | del((.[0] as $x ireduce (.; .[0])))", "- 2\n- 3"),
        ("l:\n  - 3\n  - 1\n  - 2\n", ".l | del(.[0]) | (.[0] as $x ireduce (.; .[0])) = 5", "- 5\n- 2"),
        ("l:\n  - 3\n  - 1\n  - 2\n", ".l | del(.[0]) | del((.[0] as $x ireduce (.; .[0])))", "- 2"),
        ("a: x\nk: 0\n", r#"{"a": .k, "b": 1} | (.a as $x ireduce (.; .b)) = 5"#, "a: 0\nb: 5"),
    ])
}

#[test]
#[rustfmt::skip]
fn which_node_10078() -> Result<()> {
    check(&[], &[
        ("a: x\nk: 0\n", ".z = 1 | (.[] as $x ireduce (.a; $x)) = 5", "a: x\nk: 0\nz: 5"),
        ("a: x\nk: 0\n", ".z = 1 | (.a as $x ireduce (.; .new)) = 5", "a: x\nk: 0\nz: 1\nnew: 5"),
        ("a: x\nk: 0\n", r#".z = 1 | (.[] as $x ireduce (.a; $x | select(key == "k"))) = 5"#, "a: x\nk: 0\nz: 1"),
        ("a: x\nk: 0\n", ".z = 1 | (.a as $x ireduce (.; $x | parent | .k)) = 5", "a: x\nk: 5\nz: 1"),
        ("a: x\n0x1F: 7\n", ".z = 1 | (.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n0x1F: 5\nz: 1"),
    ])
}

#[test]
#[rustfmt::skip]
fn presentation_and_aliases_10078() -> Result<()> {
    check(&[], &[
        ("# h\na: x # c\nk: 0 # d\n", ".z = 1 | (.a as $x ireduce (.; .k)) = 5", "# h\na: x # c\nk: 5 # d\nz: 1"),
        ("a: &p x # c\nk: *p # d\n", ".z = 1 | (.a as $x ireduce (.; .k)) = 5", "a: &p x # c\nk: 5 # d\nz: 1"),
        ("a: x\nm: &p {p: 1}\nk: *p\n", ".z = 1 | (.a as $x ireduce (.; .k.p)) = 5", "a: x\nm: &p {p: 5}\nk: *p\nz: 1"),
        ("a: x\nm: &p {p: 1}\nk: *p\n", ".z = 1 | del((.a as $x ireduce (.; .k)))", "a: x\nm: &p {p: 1}\nz: 1"),
    ])
}

#[test]
fn json_input_and_in_place_10078() -> Result<()> {
    let json = &["-p=json", "-o=json", "-I0"];
    let filter = ".z = 1 | (.a as $x ireduce (.; .k)) = 5";
    let (doc, want) = (r#"{"a":"x","k":0}"#, r#"{"a":"x","k":5,"z":1}"#);
    check(json, &[(doc, filter, want)])?;
    let file = NamedTempFile::new()?;
    let path = file.path().to_str().unwrap();
    write(path, doc)?;
    let in_place = &["-p=json", "-o=json", "-I0", "-i"];
    assert_eq!(run_yq_file(filter, path, in_place)?.1, 0);
    assert_eq!(read_to_string(path)?.trim_end(), want);
    write(path, "a: x # c\nk: 0\n")?;
    assert_eq!(run_yq_file(filter, path, &["-i"])?.1, 0);
    assert_eq!(read_to_string(path)?, "a: x # c\nk: 5\nz: 1\n");
    Ok(())
}

/// The writes that are still dropped, which yq makes: none of them may go to another node, or add
/// the key `31` beside `0x1F`. In the last two yq changes nothing that is printed either.
#[test]
#[rustfmt::skip]
fn still_runs_as_written_10078() -> Result<()> {
    check(&[], &[
        ("l:\n  - a: 1\n    b: 2\n  - a: 2\n    b: 3\n", ".l[] | (.a as $x ireduce (.; .b)) = 5", "a: 1\nb: 2\na: 2\nb: 3"),
        ("m:\n  a: x\n  0x1F: 7\n", ".m | (.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n0x1F: 7"),
        ("m:\n  a: x\n  \"a*b\": 7\n", ".m | (.a as $x ireduce (.; .[] | select(. == 7))) = 5", "a: x\n\"a*b\": 7"),
        ("a: x\nk: 0\n", ".z = now | (.a as $x ireduce (.; .k)) = 5 | .k", "0"),
        ("k:\n  a: 1\n  b: 2\nz: 0\n", ".k | (.a as $x ireduce (.; parent | .z)) = 5", "a: 1\nb: 2"),
        ("a: x\nk: 0\n", ".z = 1 | (.[] as $x ireduce (.a; $x | select(line == 2))) = 5", "a: x\nk: 0\nz: 1"),
    ])
}
