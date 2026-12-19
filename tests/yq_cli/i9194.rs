//! #9194: `load` reads a file with yq's YAML reader whatever its name. A `.json` file used to go
//! through the JSON index, which took the first value of `{"a":1}{"a":2}`, read `1 2` as `1` and
//! `,"x` as `x`, and printed a flow mapping in block style. Every row was captured from yq v4.53.3
//! with `yq -n 'load("f.json")'` and with `-o=json -I=0`.

use std::process::{Command, Stdio};

use anyhow::Result;

/// `(stdout, stderr, exit code)` of `succinctly yq -n args... load("...")` over a `.json` file.
fn load_json(contents: &[u8], args: &[&str]) -> Result<(String, String, i32)> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("f.json");
    std::fs::write(&file, contents)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .arg("-n")
        .args(args)
        .arg("load(\"f.json\")")
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code().unwrap_or(-1),
    ))
}

#[test]
fn a_json_file_keeps_its_flow_style_when_loaded_9194() -> Result<()> {
    for (contents, yaml) in [
        (&b"{\"a\":1}"[..], "{\"a\": 1}\n"),
        (b"{\"a\": 1, \"b\": [1, 2]}", "{\"a\": 1, \"b\": [1, 2]}\n"),
        (b"[1,2]\n", "[1, 2]\n"),
        (b"\xef\xbb\xbf{\"a\":1}", "{\"a\": 1}\n"),
        (b"{\n  \"a\": 1\n}\n", "{\"a\": 1}\n"),
        (b"{\"a\":1} # c\n", "{\"a\": 1} # c\n"),
    ] {
        let (stdout, stderr, code) = load_json(contents, &[])?;
        assert_eq!((stdout.as_str(), code), (yaml, 0), "{contents:?}: {stderr}");
    }
    Ok(())
}

#[test]
fn a_json_file_is_read_as_yaml_reads_it_9194() -> Result<()> {
    for (contents, json) in [
        (&b"1 2"[..], "\"1 2\"\n"),
        (b"{\"a\":1,}", "{\"a\":1}\n"),
        (b"{\"a\":True}", "{\"a\":true}\n"),
        (b"{\"a\":0x1F}", "{\"a\":31}\n"),
        (b"{\"<<\":{\"a\":1},\"b\":2}", "{\"b\":2}\n"),
    ] {
        let (stdout, stderr, code) = load_json(contents, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), (json, 0), "{contents:?}: {stderr}");
    }
    Ok(())
}

#[test]
fn what_yaml_refuses_in_a_json_file_is_refused_9194() -> Result<()> {
    for contents in [
        &b"\"a\",\"x"[..],
        b",\"x",
        b"{\"a\":1}{\"a\":2}",
        b"{\"a\":1}\n{\"a\":2}\n",
        b"{\"a\":1}\n\t\n",
        b"\x0b{\"a\":1}",
        b"@\"x",
        b"{\"a\":\"x\\/y\"}",
        b"{\"a\":\"\\ud83d\\ude00\"}",
        b"{\"a\":\"\x01\"}",
        b"[1,2",
    ] {
        let (stdout, stderr, code) = load_json(contents, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{contents:?}: {stderr}");
        assert!(
            stderr.contains("failed to load f.json: bad file 'f.json': "),
            "{contents:?}: {stderr}"
        );
    }
    Ok(())
}
