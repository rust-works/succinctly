//! #10137: writes under a binding over several values (`.names[] as $s | .m[$s] = 1 | .m`) land on
//! one document in yq, which prints what they all leave once per value. Here each value wrote a copy
//! of its own. Every expected value was captured from yq v4.53.3, but for the recorded gaps.

use crate::{run_yq_file, run_yq_stdin_with_stderr};
use anyhow::Result;
use std::fs::{read_to_string, write};
use tempfile::NamedTempFile;

const JSON: &[&str] = &["-o", "json", "-I0"];
const A: &str = "# top\nnames: [x, y] # nc\nm:\n  a: 1 # ac\nk: \"q\" # kc\n\n# above l\nl:\n  - 1 # one\nd: {p: 1} # dc\n";
const Q: &str = "names:\n  - \"x\" # xc\n  - 'y' # yc\nm: {x: 0, y: 1}\nk: 'q' # kc\nl: [1]\n";
const P: &str = "p:\n  - {name: ann, age: 3}\n  - {name: bob, age: 0x1F}\nm: {}\nt: 1 # tc\n";
const DOCUMENTS: &str = "# h\nnames: [x, y]\nm: {} # mc\n---\nnames: [x]\nm: {q: 1}\n---\nm: 1\nnames: []\n---\nnames: [z, x]\nm: {}\n";

/// Each row prints its expected text `times` times.
fn check(args: &[&str], times: usize, rows: &[(&str, &str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        let want = want.repeat(times);
        if (code, out.as_str(), err.as_str()) != (0, want.as_str(), "") {
            wrong.push(format!("{filter}: {out:?}, expected {want:?} {err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
#[rustfmt::skip]
fn writes_of_every_value_land_on_one_document_10137() -> Result<()> {
    check(&[], 2, &[
        (A, ".names[] as $s | .m[$s] = 1", "# top\nnames: [x, y] # nc\nm:\n  a: 1 # ac\n  x: 1\n  y: 1\nk: \"q\" # kc\n# above l\nl:\n  - 1 # one\nd: {p: 1} # dc\n"),
        (A, ".names[] as $s | .k |= . + $s", "# top\nnames: [x, y] # nc\nm:\n  a: 1 # ac\nk: \"qxy\" # kc\n# above l\nl:\n  - 1 # one\nd: {p: 1} # dc\n"),
        (A, ".names[] as $s | .l += [$s] | .l", "- 1 # one\n- x\n- y\n"),
        (A, ".names[] as $s | .m.a += 1 | .m", "a: 3 # ac\n"),
        (A, "(.names[] as $s | .m[$s] = 1) | .m", "a: 1 # ac\nx: 1\ny: 1\n"),
        (Q, ".names[] as $s | del(.m[$s])", "names:\n  - \"x\" # xc\n  - 'y' # yc\nm: {}\nk: 'q' # kc\nl: [1]\n"),
        (Q, ".names[] as $s | .m[$s] = $s | .m", "{x: \"x\", # xc\n  y: 'y', # yc\n}\n"),
        (P, ".p[] as $p | .m[$p.name] = $p.age", "p:\n  - {name: ann, age: 3}\n  - {name: bob, age: 0x1F}\nm:\n  ann: 3\n  bob: 0x1F\nt: 1 # tc\n"),
        (P, r#".p[] as $p | .r += [{"n": $p.name}] | .r"#, "- n: ann\n- n: bob\n"),
    ])?;
    check(JSON, 2, &[
        (A, r#".names[] as $s | .m[$s] = {"n": $s, "of": [$s, .k]} | .m"#, "{\"a\":1,\"x\":{\"n\":\"x\",\"of\":[\"x\",\"q\"]},\"y\":{\"n\":\"y\",\"of\":[\"y\",\"q\"]}}\n"),
        (A, ".names[] as $s | .m[$s] = .l[0] | .l[0] += 1 | .m", "{\"a\":1,\"x\":1,\"y\":2}\n"),
        (A, ".names[] as $s | .m[$s] = .d | .m[$s].q += $s | .m", "{\"a\":1,\"x\":{\"p\":1,\"q\":\"x\"},\"y\":{\"p\":1,\"q\":\"y\"}}\n"),
    ])
}

/// Answers that list one node twice or differ per value, and writes no later value changes.
#[test]
#[rustfmt::skip]
fn answers_that_differ_or_repeat_are_as_before_10137() -> Result<()> {
    check(JSON, 1, &[
        (A, r#".names[] as $s | .m = {"a": $s} | .m.a"#, "\"x\"\n\"y\"\n"),
        (A, ".names[] as $s | del(.m) | .m[$s] = 1 | .m", "{\"x\":1}\n{\"y\":1}\n"),
        (A, ".names[] as $s | .m[$s] = 1 | .k", "\"q\"\n\"q\"\n"),
        ("names: [x, x]", ".names[] as $s | .n |= [$s, $s] | .n", "[\"x\"]\n[\"x\"]\n"),
        ("names: [x, x]", r#".names[] as $s | .n = {"a": [[$s, $s]]} | .n"#, "{\"a\":[[\"x\"]]}\n{\"a\":[[\"x\"]]}\n"),
        // What is still one copy per value, pinned as it prints; yq's answer is beside each.
        (A, r#".names[] as $s | .k += $s | {"k": .k, "s": $s}"#, "{\"k\":\"qx\",\"s\":\"x\"}\n{\"k\":\"qy\",\"s\":\"y\"}\n"), // yq: {"k":"qx","s":"x"} then {"k":"qxy","s":"y"}
        (A, ".names[] as $s | .names += $s | .names", "[\"x\",\"y\",\"x\"]\n[\"x\",\"y\",\"y\"]\n"), // yq: ["x","y","x","y"] then ["x","y","x","y"]
        (A, "(.names[] as $s | .k += $s) | .m.a += 1 | .m.a", "2\n2\n"), // yq: 3 then 3
        ("names: [x, y]\nz: &z {p: 1}\nw: *z\n", ".names[] as $s | .z[$s] = 1 | .z", "{\"p\":1,\"x\":1}\n{\"p\":1,\"y\":1}\n"), // yq: {"p":1,"x":1,"y":1} then {"p":1,"x":1,"y":1}
    ])
}

/// Each document has values of its own: two, one and none.
#[test]
#[rustfmt::skip]
fn each_document_accumulates_its_own_10137() -> Result<()> {
    check(&[], 1, &[(DOCUMENTS, ".names[] as $s | .m[$s] = 1", "# h\nnames: [x, y]\nm:\n  x: 1\n  y: 1\n# h\nnames: [x, y]\nm:\n  x: 1\n  y: 1\n---\nnames: [x]\nm: {q: 1, x: 1}\n---\nm: 1\nnames: []\n---\nnames: [z, x]\nm:\n  z: 1\n  x: 1\nnames: [z, x]\nm:\n  z: 1\n  x: 1\n")])?;
    check(&["-o", "props"], 1, &[(A, ".names[] as $s | .m[$s] = 1", "# top\nnames.0 = x\nnames.1 = y\n\n# ac\nm.a = 1\nm.x = 1\nm.y = 1\n\n# kc\nk = q\n\n# one\nl.0 = 1\nd.p = 1\n# top\nnames.0 = x\nnames.1 = y\n\n# ac\nm.a = 1\nm.x = 1\nm.y = 1\n\n# kc\nk = q\n\n# one\nl.0 = 1\nd.p = 1\n")])
}

#[test]
fn a_file_is_written_as_printed_10137() -> Result<()> {
    let file = NamedTempFile::new()?;
    let path = file.path().to_str().unwrap();
    write(path, DOCUMENTS)?;
    let filter = ".names[] as $s | .m[$s] = 1";
    let (printed, _) = run_yq_file(filter, path, &[])?;
    assert_eq!(run_yq_file(filter, path, &["-i"])?, (String::new(), 0));
    assert_eq!(read_to_string(path)?, printed);
    Ok(())
}

/// A write that fails is reported once.
#[test]
fn a_failing_write_is_reported_once_10137() -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(".names[] as $s | .l[$s] = 1", A, &[])?;
    let seen = (out.as_str(), code, err.matches("Error").count());
    assert_eq!(seen, ("", 1, 1), "{err}");
    Ok(())
}

/// Over 256 values each still writes a copy of its own; yq prints 257 there.
#[test]
fn many_values_are_as_before_10137() -> Result<()> {
    let (filter, last) = (".names[] as $s | .k += 1 | .k", "x]\nk: 0\n");
    let doc = |values: usize| format!("names: [{}{last}", "x, ".repeat(values - 1));
    check(&[], 256, &[(&doc(256), filter, "256\n")])?;
    check(&[], 257, &[(&doc(257), filter, "1\n")])
}
