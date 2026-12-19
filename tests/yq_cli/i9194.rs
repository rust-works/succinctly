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

/// What `.x = load(name)` rewrites the document `input` to, on stdout and with `-i`.
fn write_load(input: &str, name: &str, contents: &str) -> Result<(String, String)> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join(name), contents)?;
    let target = dir.path().join("t.yaml");
    std::fs::write(&target, input)?;
    let filter = format!(".x = load(\"{name}\")");
    let run = |inplace: bool| -> Result<String> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_succinctly"));
        command
            .arg("yq")
            .current_dir(dir.path())
            .stdin(Stdio::null());
        if inplace {
            command.arg("-i");
        }
        let output = command.arg(&filter).arg("t.yaml").output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?)
    };
    let printed = run(false)?;
    run(true)?;
    Ok((printed, std::fs::read_to_string(&target)?))
}

#[test]
fn a_write_of_a_loaded_node_keeps_the_target_line_comment_9194() -> Result<()> {
    for name in ["f.json", "f.yaml"] {
        for (input, contents, expected) in [
            ("x: 1 # k\ny: 2\n", "{\"a\":1}", "x: {\"a\": 1} # k\ny: 2\n"),
            ("x: 1 # k\ny: 2\n", "[]", "x: [] # k\ny: 2\n"),
            ("x: 1 # k\ny: 2\n", "\"s\"", "x: \"s\" # k\ny: 2\n"),
            (
                "x: 1 # k\ny: 2\n",
                "{\"a\":1} # c",
                "x: {\"a\": 1} # c\ny: 2\n",
            ),
            ("x: |- # k\n  s\ny: 2\n", "\"z\"", "x: |- # k\n  z\ny: 2\n"),
            (
                "x: |- # k\n  s\ny: 2\n",
                "{\"a\":1} # c",
                "x: {\"a\": 1} # c\ny: 2\n",
            ),
        ] {
            let (printed, written) = write_load(input, name, contents)?;
            assert_eq!(printed, expected, "{name} {input:?} {contents:?}");
            assert_eq!(written, expected, "-i {name} {input:?} {contents:?}");
        }
    }
    Ok(())
}

#[test]
fn a_write_over_a_block_scalar_keeps_what_the_loaded_file_says_9194() -> Result<()> {
    for header in ["|", "|-", ">"] {
        let input = format!("x: {header}\n  s\ny: 2\n");
        for (contents, expected) in [
            ("a: 1 # c\nb: 2\n", "x:\n  a: 1 # c\n  b: 2\ny: 2\n"),
            ("{\"a\":1}", "x: {\"a\": 1}\ny: 2\n"),
        ] {
            let (printed, written) = write_load(&input, "f.yaml", contents)?;
            assert_eq!(printed, expected, "{header} {contents:?}");
            assert_eq!(written, expected, "-i {header} {contents:?}");
        }
    }
    Ok(())
}
