//! #6813: the JSON results of `PATH[]` fan-outs (field reads, arrays/objects of reads, and pure
//! value-predicate `select(...)` filters) are written as they are produced instead of being held
//! until the run prints them. What is printed, and in which order, is what it was: every expected
//! output is a live capture from yq v4.53.3 (except `!!bool no` with `select`, which keeps #8181's
//! `YQ_NODE_RULE_OFF` verdict).

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const NAMES: &str = ".users[] | {\"n\": .name}";

#[test]
fn objects_of_reads_print_as_before_6813() -> Result<()> {
    const USERS: &str = "users:\n  - name: ann # c\n    age: 0x1f\n    addr: {city: \"Oslo\", zip: [1, {}]}\n  - {name: \"b\\\"q\", age: 1.0}\n";
    let filter =
        ".users[] | {\"n\": .name, \"a\": .age, \"z\": .addr.zip, \"o\": {\"c\": .addr.city, \"k\": 1}}";
    let (out, err, code) = run_yq_stdin_with_stderr(filter, USERS, &["-o", "json", "-I0"])?;
    assert_eq!(
        (out.as_str(), code),
        (
            "{\"n\":\"ann\",\"a\":31,\"z\":[1,{}],\"o\":{\"c\":\"Oslo\",\"k\":1}}\n\
             {\"n\":\"b\\\"q\",\"a\":1.0,\"z\":null,\"o\":{\"c\":null,\"k\":1}}\n",
            0
        ),
        "{err}"
    );
    let (out, _, code) = run_yq_stdin_with_stderr(NAMES, USERS, &["-o", "json"])?;
    assert_eq!(
        (out.as_str(), code),
        ("{\n  \"n\": \"ann\"\n}\n{\n  \"n\": \"b\\\"q\"\n}\n", 0)
    );
    let json =
        "{\"users\":[{\"name\":\"a\",\"age\":1.0},{\"name\":\"\\u00e9\\u0001\",\"age\":1e2}]}";
    let (out, _, code) = run_yq_stdin_with_stderr(
        ".users[] | {\"n\": .name, \"a\": .age}",
        json,
        &["-p", "json", "-o", "json", "-I0"],
    )?;
    assert_eq!(
        (out.as_str(), code),
        ("{\"n\":\"a\",\"a\":1}\n{\"n\":\"é\\u0001\",\"a\":100}\n", 0)
    );
    Ok(())
}

/// (input, flags, stdout, exit code)
const ROWS: &[(&str, &[&str], &str, i32)] = &[
    // Documents without results, and one between two that have some.
    (
        "users: [{name: a}, {name: b}]\n---\nusers: []\n---\nx: 1\n---\nusers: [{name: d}]\n",
        &["-e"],
        "{\"n\":\"a\"}\n{\"n\":\"b\"}\n{\"n\":\"d\"}\n",
        0,
    ),
    (
        "users: [{name: a}]\n---\nusers: [{name: b}]\n",
        &["-0"],
        "{\"n\":\"a\"}\0{\"n\":\"b\"}\0",
        0,
    ),
    ("users: []\n", &[], "", 0),
    // Nothing of a document whose program fails, and nothing after it (#2392, #2810).
    ("users: [{name: a}, [1]]\n", &[], "", 1),
    (
        "users: [{name: a}]\n---\nusers: [{name: b}, [1]]\n---\nusers: [{name: c}]\n",
        &[],
        "{\"n\":\"a\"}\n",
        1,
    ),
    // A value JSON has no text for fails as it is printed, after the results before it (#6867).
    (
        "users: [{name: 1}, {name: .nan}, {name: 3}]\n",
        &[],
        "{\"n\":1}\n",
        1,
    ),
    // Aliases and merge keys take the other route.
    (
        "users: [&x {name: 1}, *x]\n",
        &[],
        "{\"n\":1}\n{\"n\":1}\n",
        0,
    ),
    (
        "users: [{<<: {name: 2}}, {name: 3}]\n",
        &[],
        "{\"n\":2}\n{\"n\":3}\n",
        0,
    ),
];

#[test]
fn documents_and_errors_keep_their_order_6813() -> Result<()> {
    for &(input, flags, want, want_code) in ROWS {
        let mut args = vec!["-o", "json", "-I0"];
        args.extend_from_slice(flags);
        let (out, err, code) = run_yq_stdin_with_stderr(NAMES, input, &args)?;
        assert_eq!((out.as_str(), code), (want, want_code), "{input}: {err}");
    }
    Ok(())
}

#[test]
fn several_files_print_in_order_6813() -> Result<()> {
    let mut first = NamedTempFile::new()?;
    write!(
        first,
        "users: [{{name: a}}]\n---\nusers: [&x {{name: b}}, *x]\n"
    )?;
    let mut second = NamedTempFile::new()?;
    write!(
        second,
        "users: [{{name: c}}, {{name: d}}]\n---\nusers: [[1]]\n"
    )?;
    let (out, _, code) = run_yq_files(
        NAMES,
        &[first.path(), second.path()],
        &["-o", "json", "-I0"],
    )?;
    assert_eq!(
        (out.as_str(), code),
        (
            "{\"n\":\"a\"}\n{\"n\":\"b\"}\n{\"n\":\"b\"}\n{\"n\":\"c\"}\n{\"n\":\"d\"}\n",
            1
        )
    );
    Ok(())
}

const I0: &[&str] = &["-I0"];
const P: &[&str] = &["-P"];
const PE: &[&str] = &["-P", "-e"];

/// (filter, input, flags, stdout, exit code) — `-P` without `-I0` bypasses M2 so `ResultTexts`
/// runs on bare reads, `select`, `-e`, and fallbacks too; constructions pass `-I0` (already off M2).
const SLICE2_ROWS: &[(&str, &str, &[&str], &str, i32)] = &[
    (
        ".u[].b.c",
        "u: [{b: {c: 2}}, {b: {c: 4}}]\n",
        P,
        "2\n4\n",
        0,
    ),
    (
        ".u[] | .b",
        "u: [{b: \"x\"}, {b: \"y\"}]\n",
        &["-I0", "-r"],
        "x\ny\n",
        0,
    ),
    (
        ".u[] | .b",
        "u: [{b: \"x\"}]\n",
        &["-P", "-0"],
        "\"x\"\0",
        0,
    ),
    (
        ".u[] | [.a, .b]",
        "u: [{a: 1, b: 2}, {a: 3}]\n",
        I0,
        "[1,2]\n[3,null]\n",
        0,
    ),
    (
        ".u[] | {\"x\": [.a, .b], \"y\": {\"z\": .a}}",
        "u: [{a: 1, b: 2}]\n",
        I0,
        "{\"x\":[1,2],\"y\":{\"z\":1}}\n",
        0,
    ),
    (
        ".u[] | [{\"x\": .a}, .b]",
        "u: [{a: 1, b: 2}]\n",
        I0,
        "[{\"x\":1},2]\n",
        0,
    ),
    (".u[] | [., .a]", "u: [{a: 1}]\n", I0, "[{\"a\":1},1]\n", 0),
    (
        ".u[] | select(.a == 1 or .b == 3) | {\"a\": .a, \"b\": [.b, .a]}",
        "u: [{a: 1, b: 2}, {a: 2, b: 3}]\n",
        I0,
        "{\"a\":1,\"b\":[2,1]}\n{\"a\":2,\"b\":[3,2]}\n",
        0,
    ),
    (
        ".u[] | select(.a | not)",
        "u: [{a: true}, {a: false}, {a: null}]\n",
        P,
        "{\n  \"a\": false\n}\n{\n  \"a\": null\n}\n",
        0,
    ),
    (
        ".u[] | select(.a == null)",
        "u: [{a: 1}, \"s\", null]\n",
        P,
        "\"s\"\nnull\n",
        0,
    ),
    (
        ".u[] | select(.a == -1)",
        "u: [{a: -1}, {a: 1}]\n",
        P,
        "{\n  \"a\": -1\n}\n",
        0,
    ),
    (
        ".u[] | select(.a == 99)",
        "u: [{a: 1}, {a: 2}]\n",
        PE,
        "",
        1,
    ),
    // `-e` follows YQ_NODE_MATCH_RULE (#8181): on for pure navigation, off for `select`.
    (
        ".u[] | .v",
        "u: [{v: false}, {v: null}]\n",
        PE,
        "false\nnull\n",
        1,
    ),
    (
        ".u[] | .v",
        "u: [{v: false}, {v: true}]\n",
        PE,
        "false\ntrue\n",
        0,
    ),
    (".u[] | .v", "u: [{v: False}]\n", PE, "false\n", 0),
    (".u[] | .v", "u: [{v: !foo ~}]\n", PE, "null\n", 0),
    (".u[] | .v", "u: [{v: !!null x}]\n", PE, "null\n", 1),
    (
        ".u[] | select(. == false)",
        "u: [!!bool no]\n",
        PE,
        "false\n",
        1,
    ),
    (
        ".u[] | .v",
        "u: [{v: false}]\n---\nu: [{v: true}]\n",
        PE,
        "false\ntrue\n",
        0,
    ),
    (
        ".u[] | .v",
        "u: [{v: false}]\n---\nu: [{v: null}]\n",
        PE,
        "false\nnull\n",
        1,
    ),
    // Fallbacks preserve exact errors on invalid !!int, out-of-range uint, and .nan.
    (".u[]", "u: [!!int 1.5]\n", P, "", 1),
    (".u[] | .a", "u: [{a: 1}, {a: !!int \"bad\"}]\n", P, "", 1),
    (
        ".u[] | .a",
        "u: [{a: 1}]\n---\nu: [{a: !!int \"bad\"}]\n",
        P,
        "1\n",
        1,
    ),
    (".u[]", "u: [18446744073709551615]\n", P, "", 1),
    (".u[]", "u: [!!str 1, !!int \"2\"]\n", P, "\"1\"\n2\n", 0),
    (".u[]", "u: [1, .nan, 3]\n", P, "1\n", 1),
    // Aliases and merge keys still take the other route.
    (".u[] | [.n]", "u: [&x {n: 1}, *x]\n", I0, "[1]\n[1]\n", 0),
    (".u[] | .n", "u: [{<<: {n: 2}}, {n: 3}]\n", P, "2\n3\n", 0),
];

#[test]
fn streamed_reads_arrays_and_select_match_yq_6813() -> Result<()> {
    for &(filter, input, flags, want, want_code) in SLICE2_ROWS {
        let mut args = vec!["-o", "json"];
        args.extend_from_slice(flags);
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &args)?;
        assert_eq!(
            (out.as_str(), code),
            (want, want_code),
            "{filter} | {input}: {err}"
        );
    }
    Ok(())
}
