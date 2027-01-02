//! #10297: yq raises for an unset `env(..)` or an `error(..)` that is a call's argument over an empty
//! stream too. Expected output is captured from yq v4.53.3, with the variables of [`run`].

use std::process::{Command, Stdio};

use anyhow::Result;

const INPUT: &str = "items:\n  - name: a\nq: []\ns: abc\nt: 2021-01-01T00:00:00Z\n";
const UNSET: &str = "value for env variable 'T10297_UNSET' not provided in env()";
const EMPTY: &str = "value for env variable 'T10297_EMPTY' not provided in env()";

/// Calls whose argument yq evaluates whatever reaches them.
const CALLS: [&str; 24] = [
    "split(ARG)",
    "split((ARG))",
    "join(ARG)",
    "has(ARG)",
    "pick(ARG)",
    "omit(ARG)",
    "del(ARG)",
    "delpaths(ARG)",
    "setpath(ARG; 1)",
    r#"sub(ARG; "x")"#,
    r#"sub("a"; ARG)"#,
    "sub(.b; ARG)",
    r#"sub(ARG; "x"; "g")"#,
    "test(ARG)",
    r#"test("a"; ARG)"#,
    r#"test(ARG; "g")"#,
    "match(ARG)",
    r#"match("a"; ARG)"#,
    "capture(ARG)",
    r#"capture(ARG; "g")"#,
    "tz(ARG)",
    "eval(ARG)",
    "format_datetime(ARG)",
    "with_dtf(ARG; .)",
];

/// `(stdout, stderr, code)` over a copy of `INPUT`, which has to be left as it was.
fn run(filter: &str, args: &[&str]) -> Result<(String, String, i32)> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("in.yaml");
    std::fs::write(&file, INPUT)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .arg(filter)
        .arg(&file)
        .env("T10297_SET", "a")
        .env("T10297_EMPTY", "")
        .env_remove("T10297_UNSET")
        .stdin(Stdio::null())
        .output()?;
    assert_eq!(std::fs::read_to_string(&file)?, INPUT, "{filter}");
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code().unwrap_or(-1),
    ))
}

fn assert_raises(filter: &str, args: &[&str], message: &str) -> Result<()> {
    let (stdout, stderr, code) = run(filter, args)?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    assert!(stderr.trim_end().ends_with(message), "{filter}: {stderr}");
    Ok(())
}

fn assert_prints(filter: &str, expected: &str) -> Result<()> {
    let (stdout, stderr, code) = run(filter, &[])?;
    assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
    Ok(())
}

#[test]
fn test_raising_argument_raises_over_an_empty_stream_10297() -> Result<()> {
    for call in CALLS {
        for (arg, message) in [
            ("env(T10297_UNSET)", UNSET),
            ("env(T10297_EMPTY)", EMPTY),
            (r#"error("m")"#, "Error: m"),
        ] {
            // yq puts a layout's error behind `could not get date time format: `.
            let message = if call.starts_with("with_dtf") {
                message.trim_start_matches("Error: ")
            } else {
                message
            };
            assert_raises(
                &format!(".q[] | {}", call.replace("ARG", arg)),
                &[],
                message,
            )?;
        }
    }
    for (filter, message) in [
        (".q[] | has(error(.x))", "Error: aborted"),
        // `sub` reads its pattern first, the others their flags.
        (r#".q[] | sub(error("m"); env(T10297_UNSET))"#, "Error: m"),
        (r#".q[] | sub(env(T10297_UNSET); error("m"))"#, UNSET),
        (r#".q[] | test(env(T10297_UNSET); error("m"))"#, "Error: m"),
        (
            ".q[] | with_dtf(env(T10297_UNSET); .)",
            "could not get date time format: value for env variable 'T10297_UNSET' not provided in env()",
        ),
        // A bracket after a call of one argument, or outside parentheses, hides nothing.
        (".q[] | split(env(T10297_UNSET))[0]", UNSET),
        (r#".q[] | (sub(env(T10297_UNSET); "x"))[0]"#, UNSET),
    ] {
        assert_raises(filter, &[], message)?;
    }
    Ok(())
}

#[test]
fn test_raising_argument_raises_wherever_the_call_stands_10297() -> Result<()> {
    for call in [
        "split(env(T10297_UNSET))",
        "del(env(T10297_UNSET))",
        r#"sub("a"; env(T10297_UNSET))"#,
        "with_dtf(env(T10297_UNSET); .)",
    ] {
        for shape in [
            r#".items[] | select(.name == "zz") | .name | CALL"#,
            ".q[] | .x | CALL | not",
            ".q[] | (1, CALL)",
            ".q[] | (1 == CALL)",
            ".q[] | (CALL + 1)",
            r#".q[] | {"a": CALL}"#,
            ".q[] | {(CALL): 1}",
            ".q[] | (1 as $x | CALL)",
            r#".q[] | with_dtf("2006"; CALL)"#,
            "1 + (.q[] | CALL)",
            "[.q[] | CALL]",
            r#".s |= (select(. == "zz") | CALL)"#,
            ".s = (.q[] | CALL)",
        ] {
            assert_raises(&shape.replace("CALL", call), &[], UNSET)?;
        }
    }
    for call in [
        "split(ARG)",
        "has(ARG)",
        r#"sub("a"; ARG)"#,
        "tz(ARG)",
        "format_datetime(ARG)",
        "eval(ARG)",
    ] {
        for (arg, message) in [("env(T10297_UNSET)", UNSET), (r#"error("m")"#, "Error: m")] {
            let call = call.replace("ARG", arg);
            for shape in ["del(.q[] | CALL)", "del(.q[] | CALL, .s)", "del(.s | CALL)"] {
                assert_raises(&shape.replace("CALL", &call), &[], message)?;
            }
        }
    }
    Ok(())
}

#[test]
fn test_argument_yq_does_not_evaluate_stays_silent_10297() -> Result<()> {
    for call in [
        "contains(ARG)",
        "map(ARG)",
        "map_values(ARG)",
        "select(ARG)",
        "sort_by(ARG)",
        "unique_by(ARG)",
        "group_by(ARG)",
        "load(ARG)",
        "with_entries(ARG)",
        "filter(ARG)",
        "with(.x; ARG)",
        r#"setpath(["a"]; ARG)"#,
        r#"sub("a"; ARG; "g")"#,
        r#"sub("a"; "b"; ARG)"#,
        // yq's lexer joins the bracket to the arguments, which it then does not read.
        r#"sub(ARG; "x")[0]"#,
        r#"sub("a"; ARG)[0]"#,
        r#"sub(ARG; "x"; "g")[0]"#,
        r#"test("a"; ARG)[0]"#,
        r#"match((ARG); "g")[0]"#,
        r#"capture(ARG; "g")[0]"#,
    ] {
        for arg in ["env(T10297_UNSET)", r#"error("m")"#] {
            assert_prints(&format!(".q[] | {}", call.replace("ARG", arg)), "")?;
        }
    }
    for call in ["split(env(T10297_UNSET))", r#"has(error("m"))"#] {
        for (shape, expected) in [
            (".q[] | [CALL]", "[]\n"),
            (".q[] | select(CALL)", ""),
            (".q[] | with(.q; CALL)", ""),
            ("with(.q[]; CALL)", INPUT),
            (".q[] | (false and CALL)", "false\n"),
            (".q[] | (true or CALL)", "true\n"),
            (".q[] | (1 // CALL)", "1\n"),
            (".q[] | (. + CALL)", ""),
            (".q | map(CALL)", "[]\n"),
            (".q | sort_by(CALL)", "[]\n"),
            (".q[] |= CALL", INPUT),
        ] {
            assert_prints(&shape.replace("CALL", call), expected)?;
        }
    }
    Ok(())
}

#[test]
fn test_argument_yq_accepts_stays_silent_10297() -> Result<()> {
    for filter in [
        ".q[] | split(env(T10297_SET))",
        ".q[] | split(strenv(T10297_UNSET))",
        ".q[] | has(env(T10297_SET))",
        ".q[] | pick(env(T10297_SET))",
        ".q[] | omit(env(T10297_SET))",
        ".q[] | del(env(T10297_SET))",
        ".q[] | test(env(T10297_SET))",
        r#".q[] | sub(env(T10297_SET); "x")"#,
        ".q[] | tz(strenv(T10297_UNSET))",
        ".q[] | eval(strenv(T10297_UNSET))",
        ".q[] | format_datetime(env(T10297_SET))",
        ".q[] | with_dtf(env(T10297_SET); .)",
    ] {
        assert_prints(filter, "")?;
    }
    assert_prints(".q[] | with_dtf(env(T10297_SET); 1)", "1\n")
}

#[test]
fn test_disabled_env_operations_raise_over_an_empty_stream_10297() -> Result<()> {
    let args = ["--security-disable-env-ops"];
    for filter in [
        ".q[] | split(env(T10297_SET))",
        ".q[] | split(strenv(T10297_SET))",
    ] {
        assert_raises(filter, &args, "env operations have been disabled")?;
    }
    Ok(())
}

#[test]
fn test_in_place_keeps_the_file_10297() -> Result<()> {
    for call in [
        r#"sub("a"; env(T10297_UNSET))"#,
        "has(env(T10297_UNSET))",
        "with_dtf(env(T10297_UNSET); .)",
    ] {
        let filter = format!(r#".items[] | select(.name == "zz") | .name | {call}"#);
        assert_raises(&filter, &["-i"], UNSET)?;
    }
    Ok(())
}
