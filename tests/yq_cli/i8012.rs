//! #8012: a write through a computed container with a computed key (`(.a + .b)[.k] = 9`) finds no
//! node to write through in yq, which leaves the document alone, as it does for a static key
//! (#4742). yq still walks every step of such a target, so a step into an array refuses a key that
//! is not an integer's text or a negative index before its start, and an update's right side
//! still runs on the value the target reads. Every expected document and every refusal was
//! captured from yq v4.53.3; the refusals keep succinctly's own wording.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const DOC: &str = r#"{"a":{"x":1},"b":{"y":2},"k":"x","l":[1,2],"m":[3],"i":0,"s":"xyz","neg":-1,"f":1.5,"t":true,"nul":null}"#;

const JSON: &[&str] = &["-o=json", "-I0"];

/// Runs `succinctly yq -o=json -I0 FILTER` over [`DOC`]: stdout, stderr and the exit code.
fn run(filter: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, DOC, JSON)
}

/// Targets yq finds no node for: the document comes back unchanged.
const NO_OPS: &[&str] = &[
    "(.a + .b)[.k] = 9",
    "(.a * .b)[.k] = 9",
    "(.a + .b)[.k] |= 9",
    "(.a + .b)[.k] += 9",
    "(.a + .b)[.k] |= . + 1",
    "del((.a + .b)[.k])",
    // A bound variable may name the key.
    ".k as $x | (.a + .b)[$x] = 9",
    ".i as $x | (.l + .m)[$x] = 9",
    "(.a + .b)[.k].z = 9",
    "((.a + .b)[.k]) = 9",
    "([.l] | .[0])[.i] = 9",
    // An integer key on an array, in range, past the end or from the end.
    "(.l + .m)[.i] = 9",
    "(.l + .m)[.i] |= 9",
    "(.l + .m)[.neg] = 9",
    "(.l + .m)[(.f * 2)] = 9",
    "(.l + .m)[99] = 9",
    // A mapping takes any key, and a scalar has nothing to index.
    "(.a + .b)[.i] = 9",
    "(.a + .b)[.t] = 9",
    "del({\"x\": 1}[.k])",
    "(.i + 1)[.k] = 9",
    "(.a + .b)[.k][-5] = 9",
    // `del()` stops at a key its mapping does not hold.
    "del((.a + .b).nokey[-5])",
];

#[test]
fn computed_key_write_is_a_noop_8012() -> Result<()> {
    for filter in NO_OPS {
        let (out, err, code) = run(filter)?;
        assert_eq!((code, out.as_str(), err.as_str()), (0, "{\"a\":{\"x\":1},\"b\":{\"y\":2},\"k\":\"x\",\"l\":[1,2],\"m\":[3],\"i\":0,\"s\":\"xyz\",\"neg\":-1,\"f\":1.5,\"t\":true,\"nul\":null}\n", ""), "{filter}");
    }
    Ok(())
}

/// The other targets of a comma are still written, and a read of the target still reads.
#[test]
fn computed_key_beside_a_real_target_8012() -> Result<()> {
    let written = "{\"a\":{\"x\":1},\"b\":{\"y\":9},\"k\":\"x\",\"l\":[1,2],\"m\":[3],\"i\":0,\"s\":\"xyz\",\"neg\":-1,\"f\":1.5,\"t\":true,\"nul\":null}\n";
    for filter in ["((.a + .b)[.k], .b.y) = 9", "(.b.y, (.a + .b)[.k]) = 9"] {
        let (out, _, code) = run(filter)?;
        assert_eq!((code, out.as_str()), (0, written), "{filter}");
    }
    let (out, _, code) = run("del((.a + .b)[.k], .b)")?;
    assert_eq!(
        (code, out.as_str()),
        (0, "{\"a\":{\"x\":1},\"k\":\"x\",\"l\":[1,2],\"m\":[3],\"i\":0,\"s\":\"xyz\",\"neg\":-1,\"f\":1.5,\"t\":true,\"nul\":null}\n")
    );
    let (out, _, code) = run(".r = ((.a + .b)[.k])")?;
    assert_eq!(
        (code, out.as_str()),
        (0, "{\"a\":{\"x\":1},\"b\":{\"y\":2},\"k\":\"x\",\"l\":[1,2],\"m\":[3],\"i\":0,\"s\":\"xyz\",\"neg\":-1,\"f\":1.5,\"t\":true,\"nul\":null,\"r\":1}\n")
    );
    Ok(())
}

/// `(filter, the error succinctly raises)`: yq raises at the same step (`cannot index array with
/// 'x'`, `index [-5] out of range, array size is 3`, `!!int () cannot be added to a !!map`).
const REFUSALS: &[(&str, &str)] = &[
    // An array's key must be an integer's text.
    (
        "(.l + .m)[.k] = 9",
        "Error: Cannot index array with string \"x\"\n",
    ),
    (
        ".k as $x | (.l + .m)[$x] = 9",
        "Error: Cannot index array with string \"x\"\n",
    ),
    (
        "(.l + .m)[.k] |= 9",
        "Error: Cannot index array with string \"x\"\n",
    ),
    (
        "del((.l + .m)[.k])",
        "Error: Cannot index array with string \"x\"\n",
    ),
    (
        "(.l + .m)[.s] = 9",
        "Error: Cannot index array with string \"xyz\"\n",
    ),
    (
        "(.l + .m)[.f] = 9",
        "Error: Cannot index array with number\n",
    ),
    (
        "(.l + .m)[(.f * 1)] = 9",
        "Error: Cannot index array with number\n",
    ),
    (
        "(.l + .m)[.t] = 9",
        "Error: Cannot index array with boolean\n",
    ),
    (
        "(.l + .m)[.nul] = 9",
        "Error: Cannot index array with null\n",
    ),
    (
        "(.l + .m)[.a] = 9",
        "Error: Cannot index array with object\n",
    ),
    (
        "(.l + .m)[.l] = 9",
        "Error: Cannot index array with array\n",
    ),
    (
        "(.l + .m)[1.0] = 9",
        "Error: Cannot index array with number\n",
    ),
    (
        "(.l + .m).x = 9",
        "Error: Cannot index array with string \"x\"\n",
    ),
    // At any step of the target, static or computed.
    (
        "([.l] | .[0])[.k] = 9",
        "Error: Cannot index array with string \"x\"\n",
    ),
    (
        "[.a][\"x\"] = 9",
        "Error: Cannot index array with string \"x\"\n",
    ),
    ("[.a][1.0] = 9", "Error: Cannot index array with number\n"),
    // A negative index before the start, `null` read as an empty array.
    (
        "(.l + .m)[-5] = 9",
        "Error: index [-5] out of range, array size is 3\n",
    ),
    (
        "(.l + .m)[(.neg * 5)] = 9",
        "Error: index [-5] out of range, array size is 3\n",
    ),
    (
        "(.a | keys)[-5] = 9",
        "Error: index [-5] out of range, array size is 1\n",
    ),
    (
        "(.nul + null)[-1] = 9",
        "Error: index [-1] out of range, array size is 0\n",
    ),
    (
        "del((.l + .m)[-5])",
        "Error: index [-5] out of range, array size is 3\n",
    ),
    // Beside a real target.
    (
        "((.l + .m)[.k], .b.y) = 9",
        "Error: Cannot index array with string \"x\"\n",
    ),
    (
        "del(.b, (.l + .m)[.k])",
        "Error: Cannot index array with string \"x\"\n",
    ),
    // An update's right side runs on what the target reads.
    (
        "(.a | to_entries)[.i] += 9",
        "Error: !!int () cannot be added to a !!map ()\n",
    ),
    (
        "(.a | to_entries)[.i] |= . + 9",
        "Error: !!int () cannot be added to a !!map ()\n",
    ),
    (
        "(.a + .b)[.k] |= . + {}",
        "Error: !!map () cannot be added to a !!int ()\n",
    ),
];

#[test]
fn computed_key_write_keeps_yq_refusals_8012() -> Result<()> {
    for (filter, message) in REFUSALS {
        let (out, err, code) = run(filter)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (1, "", *message),
            "{filter}"
        );
    }
    Ok(())
}

/// Shapes yq answers with the unchanged document that still refuse here: a `?` on the step, a key
/// that fans out, a literal array as the container (as its static form does), a `null` key on a
/// mapping (yq reads a missing key's `null` as every value), and `--eval-all`, where yq reads a
/// computed container across the documents.
#[test]
fn computed_key_write_still_refused_8012() -> Result<()> {
    for filter in [
        "(.a + .b)[.k]? = 9",
        "(.l + .m)[.k]? = 9",
        "(.a + .b)[.k, .i] = 9",
        "[1,2][.i] = 9",
        "(.a + .b)[.nul] = 9",
    ] {
        let (out, err, code) = run(filter)?;
        assert_eq!(code, 1, "{filter}");
        assert!(out.is_empty(), "{filter}");
        assert!(
            err.starts_with("Error: Invalid path expression"),
            "{filter}: {err}"
        );
    }
    let dir = TempDir::new()?;
    let path = dir.path().join("e1.yaml");
    std::fs::write(&path, "a: {x: 1}\nb: {y: 2}\nk: x\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "ea", "(.a + .b)[.k] = 9"])
        .arg(&path)
        .output()?;
    assert_eq!(output.status.code(), Some(1));
    Ok(())
}

/// `-i` leaves the file's bytes alone.
#[test]
fn computed_key_write_in_place_keeps_the_file_8012() -> Result<()> {
    let dir = TempDir::new()?;
    let path = dir.path().join("f.yaml");
    let text = "a: {x: 1} # c\nb: {y: 2}\nk: x\n";
    std::fs::write(&path, text)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", "(.a + .b)[.k] = 9"])
        .arg(&path)
        .output()?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(std::fs::read_to_string(&path)?, text);
    Ok(())
}

/// jq mode keeps jq's refusal.
#[test]
fn computed_key_write_jq_unchanged_8012() -> Result<()> {
    let (out, err, code) = run_jq_stdin_with_stderr("(.a + .b)[.k] = 9", DOC, &["-c"])?;
    assert_eq!(code, 5);
    assert!(out.is_empty());
    assert!(
        err.ends_with(
            "Invalid path expression near attempt to access element \"x\" of {\"x\":1,\"y\":2}\n"
        ),
        "{err}"
    );
    Ok(())
}
