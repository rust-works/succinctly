//! #8802: `succinctly yq` refuses `\/` double-quoted escapes in YAML mode, matching `yq` v4.53.3 /
//! go-yaml v3 (`found unknown escape character`).
//!
//! Refused routes: stdin values and keys, `.yaml` files, `from_yaml`, `from_json`,
//! `load("f.yaml")`, `--front-matter`, `env(X)`, and `-p csv` auto-parse (which falls back to a
//! string scalar, matching `yq` v4.53.3).
//!
//! Preserved routes: `-p json` stdin, `.json` file auto-detection, lossy `yq-locate`, `fromjson`
//! (#3032), `load("f.json")`, `\'` (#8759), and `succinctly jq` over JSON.
//!
//! Expected outputs were captured live from pinned `yq` v4.53.3 (and `/usr/bin/jq` 1.7.1 for jq),
//! except `yq-locate` (a succinctly-only subcommand) and `fromjson` / `load("f.json")` (where
//! succinctly intentionally uses JSON parsers, #3032, while `yq` v4.53.3 routes them through
//! go-yaml).

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::{NamedTempFile, TempDir};

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

#[test]
fn refused_escaped_slash_routes_8802() -> Result<()> {
    // Stdin YAML values, keys, flow mappings, and explicit keys reject `\/`.
    for (label, doc, args) in [
        ("stdin value", "a: \"x\\/y\"\n", &[][..]),
        ("stdin key", "\"x\\/y\": 1\n", &[][..]),
        ("stdin flow map", "{\"x\\/y\": 1}\n", &[][..]),
        ("stdin explicit key", "? \"x\\/y\"\n: 1\n", &[][..]),
        ("stdin triple backslash", "a: \"x\\\\\\/y\"\n", &[][..]),
        (
            "stdin value -o=json",
            "a: \"x\\/y\"\n",
            &["-o=json", "-I=0"][..],
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(".", doc, args)?;
        assert_eq!(
            (code, out.as_str()),
            (1, ""),
            "[{label}] {doc:?}: stderr={err:?}"
        );
        assert!(
            err.contains("found unknown escape character"),
            "[{label}] {doc:?}: stderr={err:?}"
        );
    }

    // `.yaml` file and `load("f.yaml")` reject `\/`.
    let dir = TempDir::new()?;
    let yaml_path = dir.path().join("f.yaml");
    std::fs::write(&yaml_path, "a: \"x\\/y\"\n")?;

    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "."])
        .arg(&yaml_path)
        .stdin(Stdio::null())
        .output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        (output.status.code(), output.stdout.is_empty()),
        (Some(1), true),
        ".yaml file: stderr={stderr:?}"
    );
    assert!(
        stderr.contains("found unknown escape character"),
        ".yaml file: stderr={stderr:?}"
    );

    let load_yaml = format!("load({:?})", yaml_path.to_str().unwrap());
    let (out, err, code) = run_yq_stdin_with_stderr(&load_yaml, "", &["-n"])?;
    assert_eq!(
        (code, out.as_str()),
        (1, ""),
        "`{load_yaml}`: stderr={err:?}"
    );
    assert!(
        err.contains("found unknown escape character"),
        "`{load_yaml}`: stderr={err:?}"
    );

    // `from_yaml` and `from_json` go through `build_yq` and reject `\/`.
    for (filter, input) in [
        ("from_yaml", "'a: \"x\\/y\"'\n"),
        ("from_json", "'{\"a\":\"x\\/y\"}'\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (code, out.as_str()),
            (1, ""),
            "`{filter}` on {input:?}: stderr={err:?}"
        );
        assert!(
            err.contains("found unknown escape character"),
            "`{filter}` on {input:?}: stderr={err:?}"
        );
    }

    // `--front-matter=extract` and `--front-matter=process` reject `\/`.
    let fm_doc = "---\na: \"x\\/y\"\n---\nbody\n";
    for mode in ["extract", "process"] {
        let (out, err, code) = run_yq_stdin_with_stderr(".", fm_doc, &["--front-matter", mode])?;
        assert_eq!(
            (code, out.as_str()),
            (1, ""),
            "--front-matter={mode}: stderr={err:?}"
        );
        assert!(
            err.contains("found unknown escape character"),
            "--front-matter={mode}: stderr={err:?}"
        );
    }

    // `env(X)` decodes via `decode_yaml_text` -> `build_yq` and rejects `\/`.
    for val in ["\"x\\/y\"", "{a: \"x\\/y\"}"] {
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-n", "env(X)"])
            .env("X", val)
            .stdin(Stdio::null())
            .output()?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            (output.status.code(), output.stdout.is_empty()),
            (Some(1), true),
            "env(X)={val:?}: stderr={stderr:?}"
        );
        assert!(
            stderr.contains("found unknown escape character"),
            "env(X)={val:?}: stderr={stderr:?}"
        );
    }

    // `-p csv` auto-parse falls back to a literal string when a cell contains `\/`, matching
    // pinned `yq` v4.53.3 (whereas the same cell without `\/` auto-parses as a sequence).
    let (out, err, code) = run_yq_stdin_with_stderr(
        ".",
        "a,b\n1,\"[\"\"a/b\"\"]\"\n",
        &["-p", "csv", "-o=json", "-I=0"],
    )?;
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(out, "[{\"a\":1,\"b\":[\"a/b\"]}]\n");

    let csv_with_slash = "a,b\n1,\"[\"\"a\\/b\"\"]\"\n";
    let (out, err, code) =
        run_yq_stdin_with_stderr(".", csv_with_slash, &["-p", "csv", "-o=json", "-I=0"])?;
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(out, concat!(r#"[{"a":1,"b":"[\"a\\/b\"]"}]"#, "\n"));

    let (out, err, code) = run_yq_stdin_with_stderr(".", csv_with_slash, &["-p", "csv"])?;
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(out, "- a: 1\n  b: '[\"a\\/b\"]'\n");

    Ok(())
}

#[test]
fn preserved_escaped_slash_routes_8802() -> Result<()> {
    // `-p json` stdin accepts `\/` in both values and keys.
    for (input, args, expected) in [
        (r#"{"a":"x\/y"}"#, &["-p", "json"][..], "a: x/y\n"),
        (r#"{"x\/y":1}"#, &["-p", "json"][..], "x/y: 1\n"),
        (
            r#"{"x\/y":"a\/b"}"#,
            &["-p", "json", "-o=json", "-I=0"][..],
            "{\"x/y\":\"a/b\"}\n",
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(".", input, args)?;
        assert_eq!((code, err.as_str()), (0, ""), "input={input}");
        assert_eq!(out, expected, "input={input}");
    }

    // `.json` file auto-detection accepts `\/`.
    let dir = TempDir::new()?;
    let json_path = dir.path().join("f.json");
    std::fs::write(&json_path, r#"{"a": "x\/y"}"#)?;

    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-o=json", "-I=0", "."])
        .arg(&json_path)
        .stdin(Stdio::null())
        .output()?;
    assert_eq!(
        output.status.code(),
        Some(0),
        ".json file failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout)?, "{\"a\":\"x/y\"}\n");

    // `yq-locate` stays lossy and accepts `\/`.
    let mut f = NamedTempFile::new()?;
    write!(f, "a: 1\n\"b\\/c\": 2\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq-locate", "--offset", "13"])
        .arg(f.path())
        .stdin(Stdio::null())
        .output()?;
    assert_eq!(
        output.status.code(),
        Some(0),
        "yq-locate failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout)?.trim(), r#".[0]["b/c"]"#);

    // `fromjson` (#3032) uses a JSON parser and remains out of scope (accepts `\/`).
    let (out, err, code) =
        run_yq_stdin_with_stderr("fromjson", "'{\"a\":\"x\\/y\"}'\n", &["-o=json", "-I=0"])?;
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(out, "{\"a\":\"x/y\"}\n");

    let load_json = format!("load({:?})", json_path.to_str().unwrap());
    // `load` reads every file as YAML (#9194), which refuses it, as yq does.
    let (out, err, code) = run_yq_stdin_with_stderr(&load_json, "", &["-n", "-o=json", "-I=0"])?;
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(err.contains("unknown escape character"), "{err}");

    // `\'` remains accepted in yq YAML mode (#8759).
    let (out, err, code) = run_yq_stdin_with_stderr(".", "\"a\\'b\": \"x\\'y\"\n", &[])?;
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(out, "\"a'b\": \"x'y\"\n");

    // Non-triggering YAML forms with backslash + slash remain accepted in yq YAML mode:
    // escaped backslash followed by literal `/`, single-quoted, plain, and block scalars.
    for (doc, expected) in [
        ("a: \"x\\\\/y\"\n", "{\"a\":\"x\\\\/y\"}\n"),
        ("a: 'x\\/y'\n", "{\"a\":\"x\\\\/y\"}\n"),
        ("a: x\\/y\n", "{\"a\":\"x\\\\/y\"}\n"),
        ("a: |\n  x\\/y\n", "{\"a\":\"x\\\\/y\\n\"}\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(".", doc, &["-o=json", "-I=0"])?;
        assert_eq!((code, err.as_str()), (0, ""), "doc={doc:?}");
        assert_eq!(out, expected, "doc={doc:?}");
    }

    // `succinctly jq` over JSON remains unchanged.
    let (out, err, code) = run_jq_stdin_with_stderr(".", r#"{"a\/b":"x\/y"}"#, &["-c"])?;
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(out, "{\"a/b\":\"x/y\"}\n");

    Ok(())
}
