//! #8265: yq iterates a key the document does not have as an empty context, so a constant after it
//! still answers once (#6943) and `deleteChildOperator`'s back-to-front walk (#1865) stops there:
//! `del(.a, (.zz[] | 1))` over a document without `zz` keeps it. `succinctly yq` raised
//! `Cannot iterate over null` for such a list (#8264/#8267 covered an empty `.e[]` only).
//!
//! Every yq row is captured from yq v4.53.3.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

const MAP: &str = "a: 1\ne: []\nl: [1, 2]\nm: {}\nb: 2\n";
const KEPT: &str = r#"{"a":1,"e":[],"l":[1,2],"m":{},"b":2}"#;
const NO_A: &str = r#"{"e":[],"l":[1,2],"m":{},"b":2}"#;
const NO_B: &str = r#"{"a":1,"e":[],"l":[1,2],"m":{}}"#;
/// A stored `null`, which yq turns into `[]` when it iterates it.
const NULL_MAP: &str = "a: 1\nn: null\nl: [1]\nb: 2\n";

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
    // The issue's row, and the stop's position in the list.
    ("del(.a, (.zz[] | 1))", KEPT),
    ("del(.a, (.zz[] | 1), .b)", NO_B),
    ("del((.zz[] | 1), .a)", NO_A),
    // Deeper missing keys, a missing key under a present map, `.[]` after a pipe, a leading `.`,
    // and a second iterate, which runs over nothing too.
    (r#"del(.a, (.zz.y[] | {"k": [1, "x"]}))"#, KEPT),
    ("del(.a, (.m.zz[] | 1))", KEPT),
    ("del(.a, (.zz | .[] | 1))", KEPT),
    ("del(.a, (. | .zz[] | 1))", KEPT),
    ("del(.a, (.zz[][] | 1), .b)", NO_B),
    (r#"del(.a, (.zz[] | [1, {"k": null}]), .b)"#, NO_B),
    // No tail: nothing stops the walk, and the other targets go.
    ("del(.a, .zz[][])", NO_A),
    ("del(.zz[][], .b)", NO_B),
    // A nested comma reaches the path walk with its `.zz[]`: no stop at all, every other
    // target goes.
    ("del((.a, .zz[]), .b)", r#"{"e":[],"l":[1,2],"m":{}}"#),
    ("del(.b, (.a, .m.zz[]))", r#"{"e":[],"l":[1,2],"m":{}}"#),
    // A constructor key in parentheses is still a literal.
    (r#"del(.a, (.zz[] | {("k"): 1}))"#, KEPT),
    // Beside #8264's stop over an empty list.
    ("del(.a, (.zz[] | 1), (.e[] | 1), .b)", NO_B),
    ("del(.a, (.zz[] | 1), (.l[] | select(. == 2)))", r#"{"a":1,"e":[],"l":[1],"m":{},"b":2}"#),
];

#[test]
fn test_del_iterating_a_missing_key_is_an_empty_context_8265() -> Result<()> {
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

/// The root after the stop still goes, as in yq (which prints nothing).
#[test]
fn test_del_root_after_a_missing_key_stop_8265() -> Result<()> {
    let (stdout, code) = run(&["yq", "-o=json", "-I0", "del((.zz[] | 1), .)"], MAP)?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    Ok(())
}

/// A field step on a stored `null` makes up a `null` too, which yq leaves out of the document.
#[test]
fn test_del_field_on_a_stored_null_then_iterate_8265() -> Result<()> {
    for filter in ["del(.a, (.zz[] | 1))", "del(.a, (.n.q[] | 1))"] {
        let (stdout, code) = run(&["yq", "-o=json", "-I0", filter], NULL_MAP)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("{\"a\":1,\"n\":null,\"l\":[1],\"b\":2}\n", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Per document, and over `--eval-all`'s list: `zz` is missing in the first document only.
#[test]
fn test_del_missing_key_is_per_document_8265() -> Result<()> {
    let two = "a: 1\ne: []\n---\na: 2\nzz: [1]\n";
    for mode in [&[][..], &["ea"][..]] {
        let mut args = vec!["yq"];
        args.extend_from_slice(mode);
        args.extend_from_slice(&["-o=json", "-I0", "del(.a, (.zz[] | 1))"]);
        let (stdout, code) = run(&args, two)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("{\"a\":1,\"e\":[]}\n{\"a\":2,\"zz\":[1]}\n", 0),
            "{mode:?}"
        );
    }
    Ok(())
}

/// `-i` writes yq's bytes: `.a` stays, `.b` goes.
#[test]
fn test_del_missing_key_in_place_8265() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    write!(file, "{MAP}")?;
    let path = file.path().to_str().expect("utf-8 temp path");
    let (_, code) = run(&["yq", "-i", "del(.a, (.zz[] | 1), .b)", path], "")?;
    assert_eq!(code, 0);
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "a: 1\ne: []\nl: [1, 2]\nm: {}\n"
    );
    Ok(())
}

/// A tail after the missing key that can raise keeps main's error, as yq raises there too: yq runs
/// the tail once over the empty context. (yq's messages differ; the exit code is what is pinned.)
#[test]
fn test_del_missing_key_with_a_raising_tail_keeps_the_error_8265() -> Result<()> {
    for filter in [
        r#"del(.a, (.zz[] | {"a": error("x")}))"#,
        r#"del(.a, (.zz[] | {"a": ("x" | to_number)}))"#,
        r#"del(.a, (.zz[] | {(error("x")): 1}))"#,
        r#"del(.a, (.zz[] | {"a": env(NOPE_8265_X)}))"#,
        r#"del(.a, (.zz[] | error("x")))"#,
        r#"del(.a, (.zz[] | "x" | to_number))"#,
        r#"del((.m.zz[] | (1, error("x"))), .b)"#,
    ] {
        let (stdout, code) = run(&["yq", "-o=json", "-I0", filter], MAP)?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}

/// Lists closed by #8728 and #4476 (now matching yq v4.53.3) and the tail still left with the
/// error (`"x\(.)"`, which is outside `yq_del_walk_admitted`).
#[test]
fn test_del_lists_left_with_the_error_8265() -> Result<()> {
    for (filter, input, want) in [
        (
            "del(.a, (.n[] | 1))",
            NULL_MAP,
            "{\"a\":1,\"n\":[],\"l\":[1],\"b\":2}\n",
        ),
        (
            "del(.a, (.zz[] | 1), (.n[] | 1))",
            NULL_MAP,
            "{\"a\":1,\"n\":[],\"l\":[1],\"b\":2}\n",
        ),
        (
            "del(.a, (.zz[] | 1), .l[0])",
            MAP,
            "{\"a\":1,\"e\":[],\"l\":[2],\"m\":{},\"b\":2}\n",
        ),
        (
            "del(.a, (.zz[] | 1), (.l[] | select(false)))",
            NULL_MAP,
            "{\"a\":1,\"n\":null,\"l\":[1],\"b\":2}\n",
        ),
        (
            "del(.a, (.zz[][] | . as $x | 1), .b)",
            MAP,
            "{\"a\":1,\"e\":[],\"l\":[1,2],\"m\":{}}\n",
        ),
        (
            "del(.a, (.zz[] | 1 | select(false)))",
            MAP,
            "{\"e\":[],\"l\":[1,2],\"m\":{},\"b\":2}\n",
        ),
        (
            "del(.zz[] | select(.n == 1), .b)",
            MAP,
            "{\"a\":1,\"e\":[],\"l\":[1,2],\"m\":{}}\n",
        ),
        (
            "del(.a, (.zz[] | 1 + 1))",
            MAP,
            "{\"a\":1,\"e\":[],\"l\":[1,2],\"m\":{},\"b\":2}\n",
        ),
    ] {
        let (stdout, code) = run(&["yq", "-o=json", "-I0", filter], input)?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter}");
    }
    for (filter, input) in [(r#"del(.a, (.zz.y[] | "x\(.)"))"#, MAP)] {
        let (stdout, code) = run(&["yq", "-o=json", "-I0", filter], input)?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}

/// `succinctly jq` is unchanged: jq raises on iterating `null`.
#[test]
fn test_jq_del_unchanged_8265() -> Result<()> {
    let (stdout, code) = run(&["jq", "-c", "del(.a, (.zz[] | 1))"], r#"{"a":1}"#)?;
    assert_eq!((stdout.as_str(), code), ("", 5));
    Ok(())
}
