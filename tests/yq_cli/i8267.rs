//! #8267: the rest of #8021. yq answers more than a constant once over an empty context: a string
//! interpolation, `1 + 1`, `1 == 1`, `(1, .x)`, a binding's body and a constant behind a `select`
//! are each still a node with no parent after a stage that matched nothing, so
//! `deleteChildOperator`'s back-to-front walk (#1865) stops there. The path walk yielded no target
//! for them, so `succinctly yq` deleted the targets before them, and `-i` dropped them from the file.
//!
//! Every yq row is captured from yq v4.53.3.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

const MAP: &str = "a: 1\ne: []\no: {}\nc: [1, 2]\nb: 2\n";
const KEPT: &str = r#"{"a":1,"e":[],"o":{},"c":[1,2],"b":2}"#;
const NO_A: &str = r#"{"e":[],"o":{},"c":[1,2],"b":2}"#;
const NO_B: &str = r#"{"a":1,"e":[],"o":{},"c":[1,2]}"#;

/// Runs `succinctly <args>` with `input` on stdin: (stdout, code).
fn run(args: &[&str], input: &str) -> Result<(String, i32)> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(args)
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
    // The issue's rows: an interpolation, and a constant behind a trailing `select`.
    (r#"del(.a, (.e[] | "x\(.)"))"#, KEPT),
    (r#"del(.a, (.e[] | "x\(.)"), .b)"#, NO_B),
    (r#"del((.e[] | "x\(.)"), .a)"#, NO_A),
    (r#"del(.a, (.e[] | "x\(.)" | select(true)))"#, KEPT),
    ("del((.c[-1], (.a | select(false) | 1 | select(true))), .b)", NO_B),
    ("del(.a, (.e[] | 1 | select(true)))", KEPT),
    ("del(.a, (.e[] | 1 | select(. == 1)), .b)", NO_B),
    ("del(.a, ((.e[] | 1) | select(true)))", KEPT),
    // Operators over constants, a comma of a constant and navigation, a binding's body.
    ("del(.a, (.e[] | 1 + 1))", KEPT),
    (r#"del(.a, (.e[] | "a" + "b"), .b)"#, NO_B),
    ("del(.a, (.e[] | 1 == 1))", KEPT),
    ("del(.a, (.e[] | (1, .x)))", KEPT),
    ("del(.a, (.e[] | (.x, 1)), .b)", NO_B),
    ("del(.a, (.e[] | . as $x | 1))", KEPT),
    ("del(.a, (.e[] | 1 as $x | $x))", KEPT),
    ("del(.a, (.e[] | 1 as $x | $x), .b)", NO_B),
    ("del(.c[0], (.e[] | 1 + 1), .c[1])", r#"{"a":1,"e":[],"o":{},"c":[1],"b":2}"#),
    // A target that answers nothing either way may stand in the list.
    (r#"del(.a, (.zz[] | $v), (.e[] | "x\(.)"))"#, KEPT),
    // Look-alikes that answer nothing over the empty list, in yq as here: no stop.
    ("del(.a, (.e[] | 1 | select(false)))", NO_A),
    ("del(.a, (.e[] | 1 | select(. == 2)))", NO_A),
    ("del(.a, (.e[] | 1 + .x))", NO_A),
    ("del(.a, (.e[] | (.x, .y)))", NO_A),
];

#[test]
fn test_del_stops_at_a_once_answered_tail_after_an_empty_stage_8267() -> Result<()> {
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
fn test_del_stop_is_per_document_8267() -> Result<()> {
    let two = "a: 1\ne: []\n---\na: 2\ne: [1]\n";
    for mode in [&[][..], &["ea"][..]] {
        let mut args = vec!["yq"];
        args.extend_from_slice(mode);
        args.extend_from_slice(&["-o=json", "-I0", "del(.a, (.e[] | 1 | select(true)))"]);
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
fn test_del_stop_in_place_keeps_the_file_8267() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    write!(file, "{MAP}")?;
    let path = file.path().to_str().expect("utf-8 temp path");
    let (_, code) = run(&["yq", "-i", "del(.a, (.e[] | 1 + 1), .b)", path], "")?;
    assert_eq!(code, 0);
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "a: 1\ne: []\no: {}\nc: [1, 2]\n"
    );
    Ok(())
}

/// `succinctly jq` is unchanged: jq's pipe yields nothing after an empty stage, so `.a` goes.
#[test]
fn test_jq_del_unchanged_8267() -> Result<()> {
    let (stdout, code) = run(
        &["jq", "-c", r#"del(.a, (.e[] | "x\(.)"))"#],
        r#"{"a":1,"e":[],"b":2}"#,
    )?;
    assert_eq!((stdout.as_str(), code), ("{\"e\":[],\"b\":2}\n", 0));
    Ok(())
}

/// A list with a target that is neither a path nor a parentless value still refuses an untracked
/// branch another target yields (`[.]` over `.c`'s members, which yq builds in each member's slot
/// and deletes: `c: []` there), rather than taking it as a stop.
/// Lists the new stops leave on the old route, pinned at main's output where yq differs.
#[test]
fn test_del_shapes_left_on_the_old_route_8267() -> Result<()> {
    for filter in [
        // A target that is neither a path nor a parentless value and answers something (`"x" |
        // tostring`): yq stops at it and keeps `.a`; here the list keeps main's route and `.a` goes.
        r#"del(.a, (.e[] | "x\(.)" | tostring), (.e[] | "x\(.)"))"#,
        // A target that reads the clock is not evaluated a second time for the stop: yq keeps `.a`;
        // here it goes, as on main.
        r#"del(.a, (.e[] | "x\(now)"))"#,
    ] {
        let (stdout, code) = run(&["yq", "-o=json", "-I0", filter], MAP)?;
        assert_eq!(
            (stdout.as_str(), code),
            (&*format!("{NO_A}\n"), 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn test_del_keeps_the_refusal_beside_a_new_stop_8267() -> Result<()> {
    let (stdout, code) = run(
        &[
            "yq",
            "-o=json",
            "-I0",
            r#"del(.a, (.e[] | "x\(.)"), (.c[] | [.]))"#,
        ],
        MAP,
    )?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    Ok(())
}
