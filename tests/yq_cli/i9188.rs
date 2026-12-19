//! #9188: a `-p json` input that is one string with no closing quote, or that opens with a byte no
//! JSON value starts with, is refused on every route.
//! `-i`, `--eval-all`, `--slurp` and `load()` read it as the string's text, and `-i` wrote that text
//! over the file and exited 0, where yq v4.53.3 exits 1 with `json: value of string unexpected end of
//! JSON input` and leaves the file alone. The plain route already refused it (`unclosed double quote
//! starting at offset 0`).

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

/// `(stdout, stderr, exit code, the file's contents afterwards)` of `succinctly yq args... file`.
fn run_on_file(contents: &str, args: &[&str]) -> Result<(String, String, i32, String)> {
    let mut file = NamedTempFile::new()?;
    write!(file, "{contents}")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .arg(file.path())
        .stdin(Stdio::null())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code().unwrap_or(-1),
        std::fs::read_to_string(file.path())?,
    ))
}

const UNCLOSED: &[&str] = &["\"x", "\"abc def", "\"", "\"x\\"];

#[test]
fn an_in_place_edit_of_an_unclosed_string_leaves_the_file_alone_9188() -> Result<()> {
    for contents in UNCLOSED {
        for filter in [".", ". | length"] {
            for flags in [
                &["-i", "-p", "json"][..],
                &["-i", "-p", "json", "-o", "json"],
            ] {
                let args = [flags, &[filter]].concat();
                let (stdout, stderr, code, after) = run_on_file(contents, &args)?;
                assert_eq!(
                    (code, stdout.as_str(), after.as_str()),
                    (1, "", *contents),
                    "{contents:?} {args:?}: {stderr}"
                );
                assert!(stderr.contains("unclosed double quote"), "{stderr}");
            }
        }
    }
    Ok(())
}

#[test]
fn eval_all_and_slurp_refuse_an_unclosed_string_9188() -> Result<()> {
    for contents in UNCLOSED {
        for flags in [
            &["--eval-all", "-p", "json", "-o", "json", "-I0"][..],
            &["--slurp", "-p", "json", "-o", "json", "-I0"],
            &["-p", "json", "-o", "json", "-I0"],
        ] {
            let args = [flags, &["."]].concat();
            let (stdout, stderr, code, _) = run_on_file(contents, &args)?;
            assert_eq!(
                (code, stdout.as_str()),
                (1, ""),
                "{contents:?} {args:?}: {stderr}"
            );
        }
    }
    Ok(())
}

#[test]
fn load_refuses_an_unclosed_string_9188() -> Result<()> {
    // `.json` takes the JSON reader of `load_file`, any other name the YAML one.
    for suffix in [".json", ".yaml", ""] {
        let mut file = tempfile::Builder::new().suffix(suffix).tempfile()?;
        write!(file, "\"x")?;
        let filter = format!("load(\"{}\")", file.path().display());
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-n", "-p", "json", "-o", "json", "-I0", &filter])
            .stdin(Stdio::null())
            .output()?;
        assert_eq!(
            (output.status.code(), output.stdout.as_slice()),
            (Some(1), &b""[..]),
            "{suffix:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

#[test]
fn load_of_a_closed_json_string_is_unchanged_9188() -> Result<()> {
    let mut file = tempfile::Builder::new().suffix(".json").tempfile()?;
    write!(file, " \"x\" ")?;
    let filter = format!("load(\"{}\")", file.path().display());
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-n", "-o", "json", "-I0", &filter])
        .stdin(Stdio::null())
        .output()?;
    assert_eq!(
        (
            output.status.code(),
            String::from_utf8(output.stdout)?.as_str()
        ),
        (Some(0), "\"x\"\n"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn an_in_place_edit_after_a_byte_no_value_starts_with_leaves_the_file_alone_9188() -> Result<()> {
    // Each stops the cut with no value in front of it and was read as the string or value behind it.
    let inputs: &[&[u8]] = &[
        b"\x0b\"x",
        b"\x0c\"x",
        b"\xff\"x",
        b"\xc2\xa0\"x",
        b"(\"x",
        b"@\"x",
        b"/\"x",
        b"\\\"x",
        b"]]\nnull",
    ];
    for contents in inputs {
        let mut file = NamedTempFile::new()?;
        file.write_all(contents)?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-i", "-p", "json", "-o", "json", "-I0", "."])
            .arg(file.path())
            .stdin(Stdio::null())
            .output()?;
        assert_eq!(
            (output.status.code(), std::fs::read(file.path())?.as_slice()),
            (Some(1), *contents),
            "{contents:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

#[test]
fn a_closed_string_and_an_unclosed_one_inside_a_container_keep_their_answers_9188() -> Result<()> {
    let (stdout, _, code, after) =
        run_on_file("\"x\"", &["-i", "-p", "json", "-o", "json", "-I0", "."])?;
    assert_eq!((code, stdout.as_str(), after.as_str()), (0, "", "\"x\"\n"));
    for contents in ["[\"x", "{\"a\":\"x", "{\"a\":1}\"x"] {
        let (stdout, _, code, after) =
            run_on_file(contents, &["-i", "-p", "json", "-o", "json", "-I0", "."])?;
        assert_eq!(
            (code, stdout.as_str(), after.as_str()),
            (1, "", contents),
            "{contents:?}"
        );
    }
    Ok(())
}
