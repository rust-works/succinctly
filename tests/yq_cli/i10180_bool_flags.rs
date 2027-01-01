//! #10180: yq's boolean flags take a value after `=`, as Go's `strconv.ParseBool` reads it.
//! Every expected output was captured from yq v4.53.3; the exit code of a refused value is
//! clap's 2 where yq's is 1, as for the flags that already took one.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_stdin_with_stderr;

const DOCS: &str = "a: \"x\"\n---\nb: {c: 1}\n";
const AS_IS: &str = DOCS;
const PRETTY: &str = "a: x\n---\nb:\n  c: 1\n";
const NO_SEPARATOR: &str = "a: \"x\"\nb: {c: 1}\n";
const A: &str = "x\n---\nnull\n";
const WARNING: &str = "Flag --tojson has been deprecated, please use -o=json instead\n";

fn assert_out(input: &str, args: &[&str], filter: &str, want: &str) -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(filter, input, args)?;
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        (want, "", 0),
        "{args:?} {filter}"
    );
    Ok(())
}

#[test]
fn test_value_of_a_boolean_flag_10180() -> Result<()> {
    for (flag, want) in [
        ("-P=false", AS_IS),
        ("-P=0", AS_IS),
        ("--prettyPrint=false", AS_IS),
        ("-P=true", PRETTY),
        ("-N=F", AS_IS),
        ("-N=T", NO_SEPARATOR),
        ("--no-doc=false", AS_IS),
        // In a short cluster the value belongs to the last letter.
        ("-PN=false", PRETTY),
        ("-NP=false", NO_SEPARATOR),
    ] {
        assert_out(DOCS, &[flag], ".", want)?;
    }
    for flag in [
        "-n=false",
        "--null-input=false",
        "-0=false",
        "--nul-output=false",
        "-C=false",
        "--colors=false",
        "-M=false",
        "--no-colors=false",
    ] {
        assert_out(DOCS, &[flag], ".a", A)?;
    }
    assert_out("", &["-n=true"], "1", "1\n")
}

#[test]
fn test_the_last_occurrence_wins_10180() -> Result<()> {
    assert_out(DOCS, &["-N", "-N=false"], ".", AS_IS)?;
    assert_out(DOCS, &["-N=false", "-N"], ".", NO_SEPARATOR)?;
    assert_out(DOCS, &["-e", "-e=false"], "select(false)", "")?;
    assert_out(DOCS, &["-e=false"], "select(false)", "")?;
    let (out, _, code) = run_yq_stdin_with_stderr("select(false)", DOCS, &["-e=false", "-e"])?;
    assert_eq!((out.as_str(), code), ("", 1));
    Ok(())
}

#[test]
fn test_tojson_warns_whatever_its_value_10180() -> Result<()> {
    for (args, want) in [
        (&["-j=false"][..], A),
        (&["--tojson=false"][..], A),
        (&["-j=true", "-j=false"][..], A),
        (&["-j=false", "-j=true"][..], "\"x\"\nnull\n"),
        (&["-j=true"][..], "\"x\"\nnull\n"),
        // `=false` leaves `-o` as it was given.
        (&["-j=false", "-o=json"][..], "\"x\"\nnull\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(".a", DOCS, args)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, WARNING, 0),
            "{args:?}"
        );
    }
    Ok(())
}

#[test]
fn test_format_flags_take_a_value_10180() -> Result<()> {
    const MAP: &str = "a: {b: 1}\n";
    const LUA: &str = "return {\n\t[\"a\"] = {\n\t\t[\"b\"] = 1;\n\t};\n};\n";
    for (input, args, want) in [
        (
            "a: [1]\n",
            &["-o=props", "--properties-array-brackets=false"][..],
            "a.0 = 1\n",
        ),
        (
            "a: [1]\n",
            &["-o=props", "--properties-array-brackets=true"][..],
            "a[0] = 1\n",
        ),
        (MAP, &["-o=lua", "--lua-globals=false"][..], LUA),
        (
            MAP,
            &["-o=lua", "--lua-globals=true"][..],
            "a = {\n\t[\"b\"] = 1;\n};\n",
        ),
        (MAP, &["-o=lua", "--lua-unquoted=false"][..], LUA),
        (
            MAP,
            &["-o=lua", "--lua-unquoted=true"][..],
            "return {\n\ta = {\n\t\tb = 1;\n\t};\n};\n",
        ),
        (
            "a=\"x\"\n",
            &["-p=ini", "-o=ini", "--ini-preserve-quotes=false"][..],
            "a = x\n",
        ),
        (
            "a=\"x\"\n",
            &["-p=ini", "-o=ini", "--ini-preserve-quotes=true"][..],
            "a = \"x\"\n",
        ),
    ] {
        assert_out(input, args, ".", want)?;
    }
    Ok(())
}

#[test]
fn test_security_flags_take_a_value_10180() -> Result<()> {
    assert_out(
        "",
        &["-n", "--security-disable-env-ops=false"],
        "env(PATH) | tag",
        "!!str\n",
    )?;
    let dir = TempDir::new()?;
    let file = dir.path().join("l.yaml");
    std::fs::write(&file, "k: 1\n")?;
    // A yq string reads the backslashes of a Windows path as escapes.
    let load = format!(
        "load(\"{}\")",
        file.display().to_string().replace('\\', "/")
    );
    assert_out(
        "",
        &["-n", "--security-disable-file-ops=false"],
        &load,
        "k: 1\n",
    )?;
    for (flag, filter, message) in [
        (
            "--security-disable-env-ops=true",
            "env(PATH)",
            "env operations have been disabled",
        ),
        (
            "--security-disable-file-ops=true",
            load.as_str(),
            "file operations have been disabled",
        ),
        (
            "--security-enable-system-operator=false",
            "system(\"echo\")",
            "system operations are disabled",
        ),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "", &["-n", flag])?;
        assert_eq!((out.as_str(), code), ("", 1), "{flag}");
        assert!(err.contains(message), "{flag}: {err}");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn test_system_operator_enabled_by_value_10180() -> Result<()> {
    assert_out(
        "",
        &["-n", "--security-enable-system-operator=true"],
        "system(\"echo\"; \"hi\")",
        "hi\n",
    )
}

#[test]
fn test_inplace_takes_a_value_10180() -> Result<()> {
    let dir = TempDir::new()?;
    let file = dir.path().join("f.yaml");
    for (flags, printed, after) in [
        (&["-i=false"][..], "a: 2\n", "a: 1\n"),
        (&["-i", "-i=false"][..], "a: 2\n", "a: 1\n"),
        (&["-i=true"][..], "", "a: 2\n"),
        (&["-i=false", "-i"][..], "", "a: 2\n"),
    ] {
        std::fs::write(&file, "a: 1\n")?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .arg("yq")
            .args(flags)
            .arg(".a = 2")
            .arg(&file)
            .output()?;
        assert_eq!(output.status.code(), Some(0), "{flags:?}");
        assert_eq!(String::from_utf8(output.stdout)?, printed, "{flags:?}");
        assert_eq!(std::fs::read_to_string(&file)?, after, "{flags:?}");
    }
    Ok(())
}

#[test]
fn test_a_value_that_is_no_boolean_is_refused_10180() -> Result<()> {
    for flag in ["-N=maybe", "-P=", "--inplace=yes", "-n=false=true"] {
        let (out, err, code) = run_yq_stdin_with_stderr(".", DOCS, &[flag])?;
        assert_eq!((out.as_str(), code), ("", 2), "{flag}: {err}");
    }
    Ok(())
}
