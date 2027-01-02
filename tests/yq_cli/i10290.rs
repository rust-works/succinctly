//! #10290: yq raises for a literal `tz` zone it cannot load, or `eval` text it cannot parse, over an
//! empty stream too. Expected output is captured from yq v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};

const INPUT: &str = "items:\n  - name: a\nq: []\ns: abc\nt: 2021-01-01T00:00:00Z\n";

/// The two calls yq refuses, with what this prints for them (`eval`'s wording differs from yq's).
const REFUSED: [(&str, &str); 2] = [
    (
        r#"tz("Nope/X")"#,
        "could not load tz [Nope/X]: unknown time zone Nope/X",
    ),
    (
        r#"eval(".a +")"#,
        "bad expression, please check expression syntax",
    ),
];

#[test]
fn test_refused_tz_and_eval_raise_over_an_empty_stream_10290() -> Result<()> {
    for (call, message) in REFUSED {
        for shape in [
            ".q[] | CALL",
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
            "del(.q[] | CALL)",
            "del(.q[] | CALL, .s)",
            "del(.s | CALL)",
            ".s | CALL",
        ] {
            let filter = shape.replace("CALL", call);
            let (output, stderr, code) = run_yq_stdin_with_stderr(&filter, INPUT, &[])?;
            assert_eq!((output.as_str(), code), ("", 1), "{filter}");
            assert!(stderr.contains(message), "{filter}: {stderr}");
        }
    }
    for filter in [
        r#".q[] | tz("../x")"#,
        r#".q[] | tz("EST5")"#,
        r#""Nope" as $z | .q[] | tz($z)"#,
        r#".q[] | eval("(.a")"#,
        r#".q[] | eval("| .a")"#,
        r#".q[] | eval(".a +")[0]"#,
        r#"".a +" as $e | .q[] | eval($e)"#,
    ] {
        let (output, code) = run_yq_stdin(filter, INPUT, &[])?;
        assert_eq!((output.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}

#[test]
fn test_call_yq_does_not_run_over_an_empty_stream_10290() -> Result<()> {
    for (call, _) in REFUSED {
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
            let filter = shape.replace("CALL", call);
            let (output, code) = run_yq_stdin(&filter, INPUT, &[])?;
            assert_eq!((output.as_str(), code), (expected, 0), "{filter}");
        }
    }
    // `tz` only: a `del` refuses every selection by `eval` up front (#8020).
    let (output, code) = run_yq_stdin(r#"del(.q[] | select(tz("Nope/X")))"#, INPUT, &[])?;
    assert_eq!((output.as_str(), code), (INPUT, 0));
    Ok(())
}

#[test]
fn test_zone_or_text_yq_accepts_stays_silent_10290() -> Result<()> {
    for filter in [
        r#".q[] | tz("UTC")"#,
        r#".q[] | tz("")"#,
        r#".q[] | tz("Local")"#,
        r#".q[] | tz("Australia/Sydney")"#,
        r#".q[] | tz("Europe//London")"#,
        r#".q[] | tz("XUTC")[1:4]"#,
        r#".q[] | eval("")"#,
        r#".q[] | eval(".a")"#,
        r#".q[] | eval("error(\"x\")")"#,
        r#".q[] | eval("tz(\"Nope\")")"#,
        // This parser refuses these two, and yq does not.
        r#".q[] | eval("1 2 +")"#,
        r#".q[] | eval(".a | min().b")"#,
        ".q[] | eval(.a)",
        ".q[] | eval(5)",
    ] {
        let (output, code) = run_yq_stdin(filter, INPUT, &[])?;
        assert_eq!((output.as_str(), code), ("", 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_in_place_keeps_the_file_10290() -> Result<()> {
    for (call, _) in REFUSED {
        let mut file = NamedTempFile::new()?;
        file.write_all(INPUT.as_bytes())?;
        let path = file.path().to_string_lossy().into_owned();
        let filter = format!(r#".items[] | select(.name == "zz") | .name | {call}"#);
        assert_eq!(run_yq_file(&filter, &path, &["-i"])?.1, 1, "{filter}");
        assert_eq!(std::fs::read_to_string(&path)?, INPUT, "{filter}");
    }
    Ok(())
}
