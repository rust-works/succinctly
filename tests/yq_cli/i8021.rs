//! #8021: yq answers a constant once even when the stage before it matched nothing (#6943), so in
//! `del(.a, (.e[] | 1))` with `e: []` the second target is still one node with no parent, and
//! `deleteChildOperator`'s back-to-front walk (#1865) stops there: nothing is deleted. The path walk
//! yielded no target for it, so `succinctly yq` deleted `.a`, and `-i` dropped it from the file.
//!
//! Every yq row is captured from yq v4.53.3 with `I8021_X=hi` in the environment.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

const MAP: &str = "a: 1\ne: []\no: {}\nc: [1, 2]\nb: 2\n";
const KEPT: &str = r#"{"a":1,"e":[],"o":{},"c":[1,2],"b":2}"#;

/// Runs `succinctly <args>` with `I8021_X=hi` set and `input` on stdin: (stdout, code).
fn run(args: &[&str], input: &str) -> Result<(String, i32)> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(args)
        .env("I8021_X", "hi")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // A small input; a write error (the child exited early) shows in the status below.
    let _ = child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(input.as_bytes());
    let output = child.wait_with_output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        output.status.code().unwrap_or(-1),
    ))
}

/// (filter, yq's `-o=json -I0` output) over [`MAP`].
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    // The issue's rows, and every last stage the rule takes.
    ("del(.a, (.e[] | 1))", KEPT),
    (r#"del(.a, (.e[] | "x"))"#, KEPT),
    ("del(.a, (.e[] | {}))", KEPT),
    ("del(.a, (.e[] | []))", KEPT),
    ("del(.a, (.e[] | [1]))", KEPT),
    (r#"del(.a, (.e[] | {"k": 1}))"#, KEPT),
    ("del(.a, (.e[] | null))", KEPT),
    ("del(.a, (.e[] | env(I8021_X)))", KEPT),
    ("del(.a, (.e[] | strenv(I8021_X)))", KEPT),
    ("del(.a, (.e[] | now))", KEPT),
    // Other empty stages, and the constant inside parentheses or a nested pipe.
    ("del(.a, (.c[] | select(false) | 1))", KEPT),
    ("del(.a, (.o[] | 1))", KEPT),
    ("del(.a, (.zz[] | 1))", KEPT),
    ("del(.a, (select(false) | 1))", KEPT),
    ("del(.a, (.e[] | .x | 1))", KEPT),
    ("del(.a, ((.e[]) | (1)))", KEPT),
    ("del(.a, (.e[] | (.x | 1)))", KEPT),
    // Only the targets after the stop go.
    ("del(.a, (.e[] | 1), .b)", r#"{"a":1,"e":[],"o":{},"c":[1,2]}"#),
    ("del(.a, (.e[] | 1), (.o[] | 2), .b)", r#"{"a":1,"e":[],"o":{},"c":[1,2]}"#),
    ("del((.a, (.e[] | 1)), .b)", r#"{"a":1,"e":[],"o":{},"c":[1,2]}"#),
    ("del((.e[] | 1), .a)", r#"{"e":[],"o":{},"c":[1,2],"b":2}"#),
    ("del(.c[], (.e[] | 1))", KEPT),
    ("del(.c[0], (.e[] | 1), .c[1])", r#"{"a":1,"e":[],"o":{},"c":[1],"b":2}"#),
    // A stage that matched some members still yields their constants, as before.
    ("del(.a, (.c[] | select(. > 1) | 1), .b)", r#"{"a":1,"e":[],"o":{},"c":[1,2]}"#),
    // An object that reads its input answers nothing over the empty list in yq either.
    (r#"del(.a, (.e[] | {"k": .}))"#, r#"{"e":[],"o":{},"c":[1,2],"b":2}"#),
];

#[test]
fn test_del_stops_at_a_constant_after_an_empty_stage_8021() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, code) = run(&["yq", "-o=json", "-I0", filter], MAP)?;
        assert_eq!(
            (stdout.as_str(), code),
            (&*format!("{expected}\n"), 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Per document, and over `--eval-all`'s list: `.e` is empty in the first document only.
#[test]
fn test_del_stop_is_per_document_8021() -> Result<()> {
    let two = "a: 1\ne: []\n---\na: 2\ne: [1]\n";
    for mode in [&[][..], &["ea"][..]] {
        let mut args = vec!["yq"];
        args.extend_from_slice(mode);
        args.extend_from_slice(&["-o=json", "-I0", "del(.a, (.e[] | 1))"]);
        let (stdout, code) = run(&args, two)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("{\"a\":1,\"e\":[]}\n{\"a\":2,\"e\":[1]}\n", 0),
            "{mode:?}"
        );
    }
    Ok(())
}

/// `-i` keeps `.a` in the file, byte for byte as yq writes it.
#[test]
fn test_del_stop_in_place_keeps_the_file_8021() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    write!(file, "{MAP}")?;
    let path = file.path().to_str().expect("utf-8 temp path");
    let (_, code) = run(&["yq", "-i", "del(.a, (.e[] | 1), .b)", path], "")?;
    assert_eq!(code, 0);
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "a: 1\ne: []\no: {}\nc: [1, 2]\n"
    );
    Ok(())
}

/// Shapes the rule leaves alone. A target that is not a path or a parentless value keeps its
/// refusal (yq deletes `.b` there, as its derived value keeps the slot). `succinctly jq` is
/// unchanged: jq's pipe yields nothing after an empty stage, so `.a` goes.
#[test]
fn test_del_shapes_left_alone_8021() -> Result<()> {
    let (stdout, code) = run(
        &["yq", "-o=json", "-I0", "del(.a, (.e[] | 1), (.b + 1))"],
        MAP,
    )?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    let (stdout, code) = run(
        &["jq", "-c", "del(.a, (.e[] | 1))"],
        r#"{"a":1,"e":[],"b":2}"#,
    )?;
    assert_eq!((stdout.as_str(), code), ("{\"e\":[],\"b\":2}\n", 0));
    Ok(())
}
