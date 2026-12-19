//! #8511 / #8801: `succinctly yq` rejects undecodable double-quoted escapes and undecodable
//! mapping keys on every route rather than falling back to an empty `""` key.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::{NamedTempFile, TempDir};

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_bytes_with_stderr, run_yq_stdin_with_stderr};

/// Every YAML shape and query route rejects an undecodable escape at parse time with exit 1 and
/// empty stdout, never falling back to `""`.
#[test]
fn yaml_routes_never_emit_empty_fallback_key_8511() -> Result<()> {
    let docs: &[(&str, &str)] = &[
        ("block mapping bad key", "\"a\\qb\": 1\nb: 2\n"),
        ("flow mapping bad key", "{\"a\\qb\": 1, \"b\": 2}\n"),
        ("explicit key bad escape", "? \"a\\qb\"\n: 1\nb: 2\n"),
        ("bad escape in value", "a: \"x\\qy\"\nb: 2\n"),
        ("lone surrogate key", "\"\\uD800\": 1\nb: 2\n"),
        ("surrogate pair key", "\"\\uD83D\\uDE00\": 1\nb: 2\n"),
        ("bad \\u hex key", "\"\\u00zz\": 1\nb: 2\n"),
        ("bad \\x hex key", "\"\\xzz\": 1\nb: 2\n"),
        ("out-of-range \\U key", "\"\\U00110000\": 1\nb: 2\n"),
        ("multi-doc bad key", "a: 1\n---\n\"a\\qb\": 2\n---\nc: 3\n"),
    ];

    let queries: &[(&str, &[&str])] = &[
        (".", &[]),
        (".", &["-o=json", "-I=0"]),
        (".", &["-P"]),
        (".", &["--arg", "z", "y"]),
        ("length", &[]),
        ("has(\"b\")", &[]),
        (".b", &[]),
        ("keys", &[]),
        ("to_entries", &[]),
        (".b = 9", &[]),
        ("del(.b)", &[]),
        ("sort_keys(.)", &[]),
        ("select(.) | 1", &[]),
        ("1 + 1", &[]),
    ];

    for (label, doc) in docs {
        for (filter, args) in queries {
            let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
            assert_eq!(
                (code, out.as_str()),
                (1, ""),
                "[{label}] `{filter}` {args:?}: stderr={err:?}"
            );
            assert!(
                err.contains("found unknown escape character"),
                "[{label}] `{filter}` {args:?}: stderr={err:?}"
            );
        }
    }
    Ok(())
}

/// `-p json` rejects invalid escapes and invalid `\u` hex digits across plain, `--slurp`,
/// `--eval-all`, and `--inplace`, while keeping lone surrogates (`\uD800` -> U+FFFD, #3589) and
/// invalid UTF-8 keys (#4536) working as in yq.
#[test]
fn pjson_routes_reject_bad_escapes_and_preserve_surrogates_and_4536_8511() -> Result<()> {
    let bad_inputs = [
        r#"{"\q": 1, "b": 2}"#,
        r#"{"\u00zz": 1, "b": 2}"#,
        r#"{"\u12": 1, "b": 2}"#,
        r#"{"a": "\u00zz"}"#,
        r#"{"a": "\u12"}"#,
    ];

    for input in bad_inputs {
        for (filter, extra) in [
            (".", &["-p", "json"][..]),
            (".", &["-p", "json", "-o=json", "-I=0"][..]),
            ("keys", &["-p", "json"][..]),
            (".b", &["-p", "json"][..]),
            (".[0]", &["-p", "json", "--slurp"][..]),
            (".[0] | keys", &["-p", "json", "--slurp"][..]),
            (".", &["-p", "json", "--eval-all"][..]),
            ("keys", &["-p", "json", "--eval-all"][..]),
        ] {
            let (out, err, code) = run_yq_stdin_with_stderr(filter, input, extra)?;
            assert_eq!(
                (code, out.as_str()),
                (1, ""),
                "input={input} `{filter}` {extra:?}: stderr={err:?}"
            );
            assert!(
                !err.is_empty(),
                "input={input} `{filter}` {extra:?}: empty stderr"
            );
        }

        // `--inplace` fails and leaves the file byte-identical.
        let mut f = NamedTempFile::new()?;
        write!(f, "{input}")?;
        for extra in [&["-i", "-p", "json"][..], &["-i", "-P", "-p", "json"][..]] {
            let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
                .arg("yq")
                .args(extra)
                .arg(".")
                .arg(f.path())
                .stdin(Stdio::null())
                .output()?;
            assert_eq!(
                output.status.code(),
                Some(1),
                "inplace {extra:?} on {input}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(std::fs::read_to_string(f.path())?, input);
        }
    }

    // Lone surrogates (`\uD800`, `\uDC00`) and surrogate pairs still decode as yq v4.53.3 does
    // on `-p json`.
    for (input, expected) in [
        (r#"{"\uD800": 1}"#, "\u{fffd}: 1\n"),
        (r#"{"\uDC00": 1}"#, "\u{fffd}: 1\n"),
        (r#"{"a": "\uD800"}"#, "a: \u{fffd}\n"),
        (r#"{"\uD83D\uDE00": 1}"#, "\"\\U0001F600\": 1\n"),
        (r#"{"\u0041": 1}"#, "A: 1\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(".", input, &["-p", "json"])?;
        assert_eq!((code, err.as_str()), (0, ""), "input={input}");
        assert_eq!(out, expected, "input={input}");
    }

    // #4536 & #3589: invalid UTF-8 keys and lone-high-surrogate keys in `-p json` still decode to
    // U+FFFD across plain `-p json`, `--slurp`, `--eval-all` and `--inplace`.
    let (out, err, code) =
        run_yq_stdin_bytes_with_stderr(".", b"{\"x\xe4y\": 1, \"b\": 2}", &["-p", "json"])?;
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(out, "x\u{fffd}y: 1\nb: 2\n");
    let (out, err, code) = run_yq_stdin_bytes_with_stderr(
        ".",
        b"{\"x\xe4y\": 1, \"b\": 2}",
        &["-p", "json", "-o=json", "-I=0"],
    )?;
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(out, "{\"x\u{fffd}y\":1,\"b\":2}\n");

    for (raw_bytes, want_key) in [
        (&b"{\"x\xe4y\": 1}\n"[..], "x\u{fffd}y"),
        (&b"{\"\\uD800\": 1}\n"[..], "\u{fffd}"),
        (&b"{\"\\uD83D\\u0041\": 1}\n"[..], "\u{fffd}A"),
    ] {
        let (out, err, code) =
            run_yq_stdin_bytes_with_stderr(".", raw_bytes, &["-p", "json", "--slurp"])?;
        assert_eq!((code, err.as_str()), (0, ""), "slurp {raw_bytes:?}");
        assert_eq!(out, format!("- {want_key}: 1\n"), "slurp {raw_bytes:?}");

        let (out, err, code) =
            run_yq_stdin_bytes_with_stderr(".", raw_bytes, &["-p", "json", "--eval-all"])?;
        assert_eq!((code, err.as_str()), (0, ""), "eval-all {raw_bytes:?}");
        assert_eq!(out, format!("{want_key}: 1\n"), "eval-all {raw_bytes:?}");

        let mut f = NamedTempFile::new()?;
        f.write_all(raw_bytes)?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .arg("yq")
            .args(["-i", "-p", "json", "-o", "yaml", "."])
            .arg(f.path())
            .stdin(Stdio::null())
            .output()?;
        assert_eq!(
            output.status.code(),
            Some(0),
            "inplace {raw_bytes:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(f.path())?,
            format!("{want_key}: 1\n"),
            "inplace {raw_bytes:?}"
        );

        let dir = tempfile::tempdir()?;
        let p = dir.path().join("k.json");
        std::fs::write(&p, raw_bytes)?;
        let query = format!("load({:?})", p.to_str().unwrap());
        // `load` reads the file as YAML (#9194), which refuses the surrogate escape or the bad
        // byte where `-p json` above decodes it to U+FFFD, as yq does.
        let (out, err, code) = run_yq_stdin_with_stderr(&query, "", &["-n"])?;
        assert_eq!((code, out.as_str()), (1, ""), "load {raw_bytes:?}: {err}");
    }

    Ok(())
}

/// Every `-p` input format supported by `succinctly yq`, plus `load("f.yaml")`, `load("f.json")`,
/// `from_yaml`, `fromjson`, and `--front-matter`, never reaches an empty `""` key fallback.
#[test]
fn all_input_formats_load_decoders_and_front_matter_8511() -> Result<()> {
    // Rejecting formats: malformed escape / syntax must exit 1 with empty stdout.
    for (format, input) in [
        ("auto", "\"a\\qb\": 1\n"),
        ("yaml", "\"a\\qb\": 1\n"),
        ("kyaml", "{\"a\\qb\": 1}\n"),
        ("json", "{\"\\u00zz\": 1}\n"),
        ("toml", "\"a\\qb\" = 1\n"),
        ("props", "k=\\u00zz\n"),
        ("xml", "<a\\qb>1</a\\qb>\n"),
        ("base64", "!!!\n"),
        ("uri", "%zz\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(".", input, &["-p", format])?;
        assert_eq!(
            (code, out.as_str()),
            (1, ""),
            "-p {format} on {input:?}: stderr={err:?}"
        );
        assert!(!err.is_empty(), "-p {format}: expected stderr");
    }

    // Literal-key formats (CSV, TSV, INI): backslashes are ordinary characters, never `""`.
    for (format, input, expected) in [
        ("csv", "\"a\\qb\",b\n1,2\n", "[{\"a\\\\qb\":1,\"b\":2}]\n"),
        ("tsv", "a\\qb\tb\n1\t2\n", "[{\"a\\\\qb\":1,\"b\":2}]\n"),
        ("ini", "a\\qb = 1\n", "{\"a\\\\qb\":\"1\"}\n"),
    ] {
        let (out, err, code) =
            run_yq_stdin_with_stderr(".", input, &["-p", format, "-o=json", "-I=0"])?;
        assert_eq!((code, err.as_str()), (0, ""), "-p {format}");
        assert_eq!(out, expected, "-p {format}");
    }

    // `load("f.yaml")` and `load("f.json")` both reject undecodable keys in yq mode.
    let dir = TempDir::new()?;
    let bad_yaml = dir.path().join("bad.yaml");
    let bad_json = dir.path().join("bad.json");
    let bad_json_u = dir.path().join("bad_u.json");
    std::fs::write(&bad_yaml, "\"a\\qb\": 1\nb: 2\n")?;
    std::fs::write(&bad_json, r#"{"a\q": 1, "b": 2}"#)?;
    std::fs::write(&bad_json_u, r#"{"\u00zz": 1, "b": 2}"#)?;
    for path in [&bad_yaml, &bad_json, &bad_json_u] {
        let filter = format!("load(\"{}\")", path.display());
        let (out, err, code) = run_yq_stdin_with_stderr(&filter, "", &["-n"])?;
        assert_eq!((code, out.as_str()), (1, ""), "`{filter}`: stderr={err:?}");
        assert!(!err.is_empty(), "`{filter}`: expected stderr");
    }

    // `from_yaml` and `fromjson` reject undecodable keys in yq mode.
    for (filter, input) in [
        ("from_yaml", "'\"a\\qb\": 1'\n"),
        ("fromjson", "'{\"\\u00zz\": 1}'\n"),
        ("fromjson", "'{\"\\q\": 1}'\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (code, out.as_str()),
            (1, ""),
            "`{filter}` on {input:?}: stderr={err:?}"
        );
        assert!(!err.is_empty(), "`{filter}`: expected stderr");
    }

    // `--front-matter` (extract and process) rejects undecodable keys in front matter.
    let fm_doc = "---\n\"a\\qb\": 1\nb: 2\n---\nbody text\n";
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

    Ok(())
}

/// Preserved behaviors: `yq-locate` stays lossy (#1759), `\'` (#8759) stays accepted in yq mode
/// (while `\/` is now refused, #8802), and `succinctly jq` keeps its existing lossy fallback
/// behavior.
#[test]
fn preserved_escape_and_locate_and_jq_behaviors_8511() -> Result<()> {
    // `yq-locate` opts out of yq's escape rejection so diagnostic locate still answers (#1759).
    let mut f = NamedTempFile::new()?;
    write!(f, "a: 1\n\"b\\qc\": 2\n")?;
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
    assert_eq!(String::from_utf8(output.stdout)?.trim(), r#".[0]["b\\qc"]"#);

    // `\/` (#8802) is now refused in yq YAML mode, matching `yq` v4.53.3 / go-yaml v3.
    let (out, err, code) = run_yq_stdin_with_stderr(".", "\"a\\/b\": 1\n", &[])?;
    assert_eq!((code, out.as_str()), (1, ""), "stderr={err:?}");
    assert!(
        err.contains("found unknown escape character"),
        "stderr={err:?}"
    );

    // `\'` (#8759) and valid YAML escapes stay accepted in yq mode.
    for (input, expected) in [
        ("\"a\\'b\": 1\n", "\"a'b\": 1\n"),
        ("a: \"x\\\t y\"\n", "a: \"x\\t y\"\n"),
        ("a: \"x\\\u{0085}y\"\n", "a: \"xy\"\n"),
        ("a: \"x\\\u{2028}y\"\n", "a: \"xy\"\n"),
        ("a: \"x\\\u{2029}y\"\n", "a: \"xy\"\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(".", input, &[])?;
        assert_eq!((code, err.as_str()), (0, ""), "input={input:?}");
        assert_eq!(out, expected, "input={input:?}");
    }

    // `succinctly jq` is unchanged (still uses lossy fallback for undecodable JSON keys).
    let (out, err, code) = run_jq_stdin_with_stderr("keys", r#"{"a\q":1,"b":2}"#, &["-c"])?;
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(out, "[\"a\\\\q\",\"b\"]\n");

    Ok(())
}
