//! #7174: `succinctly yq` ends a flow plain scalar before `?` followed by a blank, line break
//! (ASCII or Unicode: space, tab, LF, CR, CRLF, U+0085 NEL, U+2028 LS, U+2029 PS), or
//! end-of-input — matching `yq` v4.53.3 / go-yaml v3 (`yaml_parser_scan_plain_scalar` for
//! `flow_level > 0`) — so the enclosing flow collection refuses the unexpected `?`.
//!
//! The library loader (`YamlIndex::build`) keeps YAML 1.2's reading (`JR7V`: `[where? what?]`,
//! `[another ? string]`, `{key: value? }`), pinned in `src/yaml/parser.rs`.
//!
//! Every verdict and expected JSON output below was captured live from pinned `yq` v4.53.3
//! (except `yq-locate`, a succinctly-only subcommand that inherits the `yq_mode` refusal via
//! `build_yq_lossy_escapes`).

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::{NamedTempFile, TempDir};

use crate::run_yq_stdin_with_stderr;

const SEQ_ERR: &str = "expected ',' or ']' in flow sequence";
const MAP_VAL_ERR: &str = "expected ',' or '}' in flow mapping";
const MAP_KEY_ERR: &str = "expected ':', ',' or '}' after key in flow mapping";
const JSON: &[&str] = &["-o=json", "-I=0"];

#[test]
fn flow_sequence_plain_scalar_question_blank_is_refused_7174() -> Result<()> {
    for input in [
        "[where? what?]\n",
        "[a ? b]\n",
        "[a? , c]\n",
        "[a? b]\n",
        "[a?\tb]\n",
        "[a?\n  b]\n",
        "[a?\r\n  b]\n",
        "[a?\r  b]\n",
        "[a?\u{0085}b]\n",
        "[a?\u{2028}b]\n",
        "[a?\u{2029}b]\n",
        "[a?\n]\n",
        "[a? # comment\n]\n",
        "[a? ]\n",
        "[a?\t]\n",
        "[a?",
        "[a: b? c]\n",
        "[a: b? ]\n",
        "[a: b? , c]\n",
        "[a? b: 1]\n",
        "[a? : 1]\n",
        "[? a? b]\n",
        "[? a ? b]\n",
        "[? a? : 1]\n",
        "[? a : b? c]\n",
        "[&a ? b]\n",
        "[!!str ? b]\n",
        "[&a ? ]\n",
        "[!!str ? ]\n",
        "[a: &x ? b]\n",
        "[? ? a]\n",
        "[? ? ]\n",
        "[a\n ? b]\n",
        "[a\n\n? b]\n",
        "[[a? b]]\n",
        "{k: [a? b]}\n",
        "k: [where? what?]\n",
        "[a? b]: 1\n",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(".", input, JSON)?;
        assert_ne!(code, 0, "{input:?} must fail");
        assert_eq!(out, "", "{input:?} must print nothing");
        assert!(err.contains(SEQ_ERR), "{input:?}: {err}");
    }
    // In a later document, the earlier one is printed first (#8907).
    let (out, err, code) = run_yq_stdin_with_stderr(".", "a: 1\n---\n[where? what?]\n", JSON)?;
    assert_ne!(code, 0, "{err}");
    assert_eq!(out, "{\"a\":1}\n", "{err}");
    Ok(())
}

#[test]
fn flow_mapping_plain_scalar_question_blank_is_refused_7174() -> Result<()> {
    for (input, expected_err) in [
        ("{a: b? c}\n", MAP_VAL_ERR),
        ("{a: b? }\n", MAP_VAL_ERR),
        ("{a: b? , c: d}\n", MAP_VAL_ERR),
        ("{a: &x ? b}\n", MAP_VAL_ERR),
        ("[{a: b? c}]\n", MAP_VAL_ERR),
        ("{a: b?", MAP_VAL_ERR),
        ("{a? b: 1}\n", MAP_KEY_ERR),
        ("{a ? b: 1}\n", MAP_KEY_ERR),
        ("{a? , b: 1}\n", MAP_KEY_ERR),
        ("{a? : 1}\n", MAP_KEY_ERR),
        ("{a ? : 1}\n", MAP_KEY_ERR),
        ("{a? }\n", MAP_KEY_ERR),
        ("{a ? }\n", MAP_KEY_ERR),
        ("{&a ? b: 1}\n", MAP_KEY_ERR),
        ("{!!str ? b: 1}\n", MAP_KEY_ERR),
        ("{a\n ? b}\n", MAP_KEY_ERR),
        ("{a\n\n? b}\n", MAP_KEY_ERR),
        ("{? a? b: 1}\n", MAP_KEY_ERR),
        ("{? a? : 1}\n", MAP_KEY_ERR),
        ("{? a? }\n", MAP_KEY_ERR),
        ("{? a ? b: 1}\n", MAP_KEY_ERR),
        ("{? a\n ? b}\n", MAP_KEY_ERR),
        ("{? a\n\n? b}\n", MAP_KEY_ERR),
        ("{? ? a}\n", MAP_KEY_ERR),
        ("{? ? }\n", MAP_KEY_ERR),
        ("{a? b: 1}: 2\n", MAP_KEY_ERR),
        ("{a?", MAP_KEY_ERR),
        ("{? a?", MAP_KEY_ERR),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(".", input, JSON)?;
        assert_ne!(code, 0, "{input:?} must fail");
        assert_eq!(out, "", "{input:?} must print nothing");
        assert!(err.contains(expected_err), "{input:?}: {err}");
    }
    Ok(())
}

#[test]
#[allow(clippy::literal_string_with_formatting_args)] // YAML flow mapping `{a:?}`, not a format string
fn valid_question_mark_shapes_remain_accepted_7174() -> Result<()> {
    for (input, expected) in [
        // Flow sequences: `?` not followed by blank/break/EOI, or explicit `? ` key
        ("[a?]\n", r#"["a?"]"#),
        ("[a?, c]\n", r#"["a?","c"]"#),
        ("[x ?y]\n", r#"["x ?y"]"#),
        ("[? a]\n", r#"[{"a":null}]"#),
        ("[?]\n", r#"["?"]"#),
        ("[? a: b]\n", r#"[{"a":"b"}]"#),
        ("[a, ? b]\n", r#"["a",{"b":null}]"#),
        ("[a: b?]\n", r#"[{"a":"b?"}]"#),
        ("[a: b?, c]\n", r#"[{"a":"b?"},"c"]"#),
        ("[a?: b]\n", r#"[{"a?":"b"}]"#),
        ("[a?:]\n", r#"["a?:"]"#),
        ("[a ?]\n", r#"["a ?"]"#),
        ("[a ?, b]\n", r#"["a ?","b"]"#),
        ("[a ?: b]\n", r#"[{"a ?":"b"}]"#),
        ("[a?#comment]\n", r#"["a?#comment"]"#),
        ("[a ?#comment]\n", r#"["a ?#comment"]"#),
        ("[a?\u{00a0}b]\n", "[\"a?\u{00a0}b\"]"),
        ("[a\n ?]\n", r#"["a ?"]"#),
        ("[a\n ?b]\n", r#"["a ?b"]"#),
        ("[[a?]]\n", r#"[["a?"]]"#),
        ("[a?]: 1\n", r#"{"":1}"#),
        // Flow mappings
        ("{a?: 1}\n", r#"{"a?":1}"#),
        ("{a?: 1, b: 2}\n", r#"{"a?":1,"b":2}"#),
        ("{a?:1}\n", r#"{"a?:1":null}"#),
        ("{a?:}\n", r#"{"a?:":null}"#),
        ("{a:?}\n", r#"{"a:?":null}"#),
        ("{? a: b}\n", r#"{"a":"b"}"#),
        ("{? a?}\n", r#"{"a?":null}"#),
        ("{? a?: 1}\n", r#"{"a?":1}"#),
        ("{? }\n", r#"{"":null}"#),
        ("{? : b}\n", r#"{"":"b"}"#),
        ("{a: b?}\n", r#"{"a":"b?"}"#),
        ("{a: b?, c: d}\n", r#"{"a":"b?","c":"d"}"#),
        ("{a?}\n", r#"{"a?":null}"#),
        ("{a?, b: 1}\n", r#"{"a?":null,"b":1}"#),
        ("{a ?}\n", r#"{"a ?":null}"#),
        ("{a ?: b}\n", r#"{"a ?":"b"}"#),
        // Quoted scalars inside flow collections
        ("[\"where? what?\"]\n", r#"["where? what?"]"#),
        ("['a ? b']\n", r#"["a ? b"]"#),
        // Block plain scalars (`flow_level == 0`)
        ("a: where? what?\n", r#"{"a":"where? what?"}"#),
        ("- a ? b\n", r#"["a ? b"]"#),
        ("a? b: 1\n", r#"{"a? b":1}"#),
        ("a ? b: 1\n", r#"{"a ? b":1}"#),
        ("a? : 1\n", r#"{"a?":1}"#),
        ("where? what?\n", r#""where? what?""#),
        ("where?\nwhat?\n", r#""where? what?""#),
        ("a: hello\n  ? world\n", r#"{"a":"hello ? world"}"#),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(".", input, JSON)?;
        assert_eq!((code, out.trim_end()), (0, expected), "{input:?}: {err}");
    }
    Ok(())
}

#[test]
fn from_yaml_load_eval_all_json_and_locate_routes_7174() -> Result<()> {
    // `from_yaml`
    for (yaml_str, expected_err) in [
        ("\"[where? what?]\"\n", SEQ_ERR),
        ("\"{a: b? c}\"\n", MAP_VAL_ERR),
        ("\"{a? b: 1}\"\n", MAP_KEY_ERR),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr("from_yaml", yaml_str, JSON)?;
        assert_ne!(code, 0, "from_yaml {yaml_str:?}");
        assert_eq!(out, "", "from_yaml {yaml_str:?}");
        assert!(err.contains(expected_err), "from_yaml {yaml_str:?}: {err}");
    }

    for (yaml_str, expected) in [
        ("\"[a?]\"\n", r#"["a?"]"#),
        ("\"a: where? what?\\n\"\n", r#"{"a":"where? what?"}"#),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr("from_yaml", yaml_str, JSON)?;
        assert_eq!(
            (code, out.trim_end()),
            (0, expected),
            "from_yaml {yaml_str:?}: {err}"
        );
    }

    // `load(...)`
    let dir = TempDir::new()?;
    let bad_seq = dir.path().join("bad_seq.yaml");
    let bad_map = dir.path().join("bad_map.yaml");
    let good = dir.path().join("good.yaml");
    std::fs::write(&bad_seq, "[where? what?]\n")?;
    std::fs::write(&bad_map, "{a: b? c}\n")?;
    std::fs::write(&good, "[a?]\n")?;

    for (path, expected_err) in [(&bad_seq, SEQ_ERR), (&bad_map, MAP_VAL_ERR)] {
        let filter = format!("load({:?})", path.to_str().unwrap());
        let (out, err, code) = run_yq_stdin_with_stderr(&filter, "", &["-n", "-o=json", "-I=0"])?;
        assert_ne!(code, 0, "load({path:?})");
        assert_eq!(out, "", "load({path:?})");
        assert!(err.contains(expected_err), "load({path:?}): {err}");
    }

    let ok_filter = format!("load({:?})", good.to_str().unwrap());
    let (out, err, code) = run_yq_stdin_with_stderr(&ok_filter, "", &["-n", "-o=json", "-I=0"])?;
    assert_eq!((code, out.trim_end()), (0, r#"["a?"]"#), "{err}");

    // `--eval-all` with a later file carrying `[where? what?]`
    let eval_all = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "--eval-all", "-o=json", "-I=0", "."])
        .arg(&good)
        .arg(&bad_seq)
        .stdin(Stdio::null())
        .output()?;
    let eval_all_stderr = String::from_utf8_lossy(&eval_all.stderr);
    assert_ne!(eval_all.status.code(), Some(0), "eval-all must fail");
    assert!(
        eval_all_stderr.contains(SEQ_ERR),
        "eval-all stderr: {eval_all_stderr:?}"
    );

    // `-p json`: quoted strings stay accepted, unquoted `[where? what?]` stays refused.
    let (out, err, code) =
        run_yq_stdin_with_stderr(".", "[\"where? what?\"]\n", &["-p=json", "-o=json", "-I=0"])?;
    assert_eq!((code, out.trim_end()), (0, r#"["where? what?"]"#), "{err}");
    let (out, _err, code) =
        run_yq_stdin_with_stderr(".", "[where? what?]\n", &["-p=json", "-o=json", "-I=0"])?;
    assert_ne!(code, 0);
    assert_eq!(out, "");

    // `yq-locate` inherits the `yq_mode` refusal via `build_yq_lossy_escapes`.
    for (content, expected_err) in [
        ("[where? what?]\n", SEQ_ERR),
        ("{a: b? c}\n", MAP_VAL_ERR),
        ("{a? b: 1}\n", MAP_KEY_ERR),
    ] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{content}")?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq-locate", "--offset", "0"])
            .arg(file.path())
            .stdin(Stdio::null())
            .output()?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_ne!(
            output.status.code(),
            Some(0),
            "yq-locate({content:?}): stderr={stderr:?}"
        );
        assert!(
            stderr.contains(expected_err),
            "yq-locate({content:?}): stderr={stderr:?}"
        );
    }

    Ok(())
}
