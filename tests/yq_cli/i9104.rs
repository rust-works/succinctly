//! #9104: a `setpath` argument that reads where its input sits (`key`, `parent`, `path`, `line`)
//! found nothing on the route that answers a pipe stage by stage, which reads the node as a
//! document of its own: `.a[0] | setpath(["q" + (key | tostring)]; 1)` wrote under `q`, where yq
//! writes under `q0`. Every row was captured from yq v4.53.3 (`-o=json -I=0`).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "a: [{x: 1}, {x: 2}]\nb: 2\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

/// Each row is `(filter, yq's output line)` over [`DOC`].
fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, DOC, JSON)?;
        assert_eq!((stdout, code), (format!("{want}\n"), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_a_setpath_argument_reads_its_input_position_9104() -> Result<()> {
    check(&[
        (
            r#".a[0] | setpath(["q" + (key | tostring)]; 1)"#,
            r#"{"x":1,"q0":1}"#,
        ),
        (r#".a[0] | setpath(["q"]; key)"#, r#"{"x":1,"q":0}"#),
        (r#".a[1] | setpath(["q"]; key)"#, r#"{"x":2,"q":1}"#),
        (
            r#".a[0] | setpath(["q"]; parent | length)"#,
            r#"{"x":1,"q":2}"#,
        ),
        (".a[0] | setpath([key | tostring]; 5)", r#"{"x":1,"0":5}"#),
        (".b | setpath([]; key)", r#""b""#),
        (".a[0].x | setpath([]; key)", r#""x""#),
        (
            r#".a[0] | setpath(["q"]; parent | key)"#,
            r#"{"x":1,"q":"a"}"#,
        ),
        (
            r#".a[0] | setpath(["q"]; parent | parent | .b)"#,
            r#"{"x":1,"q":2}"#,
        ),
        (
            r#".a[0] | setpath(["q"]; parent | parent | keys)"#,
            r#"{"x":1,"q":["a","b"]}"#,
        ),
        (r#".a[0] | setpath(["q"]; path)"#, r#"{"x":1,"q":["a",0]}"#),
        (
            r#".a[0] | setpath(["p"]; path | join("."))"#,
            r#"{"x":1,"p":"a.0"}"#,
        ),
        (r#".a[0] | setpath(["q"]; line)"#, r#"{"x":1,"q":1}"#),
        (r#".a[0] | setpath(["q"]; key) | .q"#, "0"),
        (r#".a[0] | setpath(["q"]; parent | length) | .q + 1"#, "3"),
        (
            r#".a[0] | setpath(["q"]; parent | .[1].x)"#,
            r#"{"x":1,"q":2}"#,
        ),
    ])
}

#[test]
fn test_a_positioned_setpath_argument_keeps_yqs_checks_9104() -> Result<()> {
    // The argument keeps as many outputs as it had, and the path is checked before the value.
    for (filter, want) in [
        (
            r#".a[0] | setpath(["q"]; (key, key))"#,
            "SETPATH: expected single value on RHS but found 2",
        ),
        (
            r#".a[0] | setpath((["q"], [key | tostring]); 1)"#,
            "SETPATH: expected single path but found 2 results instead",
        ),
        (
            r#".a[0] | setpath(key; error("v"))"#,
            "SETPATH: expected path array, but got !!int instead",
        ),
        (r#".a[0] | setpath([key]; error("v"))"#, "v"),
        (
            r#".a[0] | setpath(["q"]; select(false) | key)"#,
            "SETPATH: expected single value on RHS but found 0",
        ),
        // An argument that raises from where it sits raises that, after the path is checked.
        (
            r#".a[0] | setpath(["q"]; (key | select(. == 0) | error("z")), 1)"#,
            "z",
        ),
        (
            r#".a[0] | setpath(["q"]; error("k" + (key | tostring)))"#,
            "k0",
        ),
        (
            r#".a[0] | setpath(["q"]; (1, error("e" + (key | tostring))))"#,
            "e0",
        ),
        (
            r#".a[0] | setpath([error("p" + (key | tostring))]; 1)"#,
            "p0",
        ),
        (
            r#".a[0] | setpath(key; error("k" + (key | tostring)))"#,
            "SETPATH: expected path array, but got !!int instead",
        ),
        // A lookup after `parent` that finds nothing is no value, as in yq's read-only context.
        (
            r#".a[0] | setpath(["q"]; parent | parent | .nope)"#,
            "SETPATH: expected single value on RHS but found 0",
        ),
        (
            r#".a[0] | setpath(["q"]; parent | .[1].nope)"#,
            "SETPATH: expected single value on RHS but found 0",
        ),
        (
            r#"setpath(["q"]; key)"#,
            "SETPATH: expected single value on RHS but found 0",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        assert_ne!(code, 0, "{filter}: {stdout}");
        assert!(stderr.contains(want), "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn test_a_positioned_setpath_argument_that_escapes_ends_the_call_9104() -> Result<()> {
    // `break` and `halt` are `--jq-extensions` in yq mode. A positioned argument that escapes is
    // the answer, as the same argument without a position read is: nothing is written or printed.
    let args = &["-o=json", "-I=0", "--jq-extensions"];
    for filter in [
        r#"label $out | .a[0] | setpath(["q"]; key | break $out)"#,
        r#"label $out | .a[0] | setpath([key | break $out]; 1)"#,
        r#"label $out | .a[0] | setpath(["q"]; break $out)"#,
        r#".a[0] | setpath(["q"]; key | halt)"#,
        r#".a[0] | setpath([key | halt]; 1)"#,
    ] {
        let (stdout, code) = run_yq_stdin(filter, DOC, args)?;
        assert_eq!((stdout.as_str(), code), ("", 0), "{filter}");
    }
    Ok(())
}
