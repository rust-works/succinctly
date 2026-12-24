//! #9701: `--front-matter=process` accepts `-o=json`, as yq does: the results print as JSON and the
//! body follows them. Expected outputs are yq v4.53.3's unless a test says otherwise.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

const FM: &str = "---\na: 1\nb: [x, y]\n---\nbody\n";

const FILES: &[(&str, &str)] = &[
    ("fm.md", FM),
    ("fm2.md", "---\na: 1\n---\nbody2\n"),
    ("nonl.md", "---\na: 1\n---\nbody"),
    ("nofence.md", "a: 1\n---\nbody\n"),
    ("nobody.md", "---\na: 1\n---\n"),
    ("unclosed.md", "---\na: 1\n"),
    ("empty.md", "---\n---\nbody\n"),
    ("str.md", "---\n\"str\"\n---\nbody\n"),
    ("crlf.md", "---\r\na: 1\r\n---\r\nbody\r\n"),
    ("bom.md", "\u{feff}---\na: 1\n---\nbody\n"),
    (
        "alias.md",
        "---\na: &x 1\nb: *x\nc: !!str 2 # c\n---\nbody\n",
    ),
    ("plain.yaml", "c: 3\n---\nd: 4\n"),
];

/// Runs `succinctly yq --front-matter=process -o=json ARGS` among [`FILES`] and returns what it
/// printed, its exit code, and what `fm.md` and `fm2.md` hold afterwards.
fn run(args: &[&str]) -> Result<(String, i32, String, String)> {
    let dir = TempDir::new()?;
    for (name, text) in FILES {
        std::fs::write(dir.path().join(name), text)?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .current_dir(dir.path())
        .args(["yq", "--front-matter=process", "-o=json"])
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        output.status.code().unwrap_or(-1),
        std::fs::read_to_string(dir.path().join("fm.md"))?,
        std::fs::read_to_string(dir.path().join("fm2.md"))?,
    ))
}

const PRETTY: &str = "{\n  \"a\": 1,\n  \"b\": [\n    \"x\",\n    \"y\"\n  ]\n}\n";

#[test]
fn json_results_are_followed_by_the_body_9701() -> Result<()> {
    let pretty = format!("{PRETTY}---\nbody\n");
    for (args, want) in [
        (&[".", "fm.md"][..], pretty.as_str()),
        (
            &["-I0", ".", "fm.md"],
            "{\"a\":1,\"b\":[\"x\",\"y\"]}\n---\nbody\n",
        ),
        (&[".a", "fm.md"], "1\n---\nbody\n"),
        (&[".b[]", "fm.md"], "\"x\"\n\"y\"\n---\nbody\n"),
        (&["-r", ".b[0]", "fm.md"], "x\n---\nbody\n"),
        (&["select(false)", "fm.md"], ""),
        (&["-I0", ".", "nofence.md"], "{\"a\":1}\n---\nbody\n"),
        (&["-I0", ".", "nobody.md"], "{\"a\":1}\n---\n"),
        (&["-I0", ".", "unclosed.md"], "{\"a\":1}\n"),
        (&[".", "empty.md"], "null\n---\nbody\n"),
        (&[".", "str.md"], "\"str\"\n---\nbody\n"),
        (&["-I0", ".", "crlf.md"], "{\"a\":1}\n---\r\nbody\r\n"),
        (&["-I0", ".", "bom.md"], "{\"a\":1}\n---\nbody\n"),
        (
            &["-I0", ".", "alias.md"],
            "{\"a\":1,\"b\":1,\"c\":\"2\"}\n---\nbody\n",
        ),
        (&["-0", "-I0", ".a", "fm.md"], "1\0---\nbody\n"),
    ] {
        let (out, code, ..) = run(args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{args:?}");
    }
    Ok(())
}

#[test]
fn later_files_are_plain_yaml_under_json_9701() -> Result<()> {
    for (args, want) in [
        (
            &["fm.md", "fm2.md"][..],
            "{\"a\":1,\"b\":[\"x\",\"y\"]}\n---\nbody\n{\"a\":1}\n\"body2\"\n",
        ),
        (
            &["fm.md", "plain.yaml"],
            "{\"a\":1,\"b\":[\"x\",\"y\"]}\n---\nbody\n{\"c\":3}\n{\"d\":4}\n",
        ),
        (
            &["plain.yaml", "fm2.md"],
            "{\"c\":3}\n---\nd: 4\n{\"a\":1}\n\"body2\"\n",
        ),
        // yq glues the body to what follows (`body{"a":1}`); the line break is deliberate (#6910).
        (
            &["nonl.md", "fm2.md"],
            "{\"a\":1}\n---\nbody\n{\"a\":1}\n\"body2\"\n",
        ),
    ] {
        let (out, code, ..) = run(&[&["-I0", "."][..], args].concat())?;
        assert_eq!((out.as_str(), code), (want, 0), "{args:?}");
    }
    Ok(())
}

#[test]
fn a_failing_filter_prints_no_body_under_json_9701() -> Result<()> {
    let (out, code, ..) = run(&["error(\"x\")", "fm.md", "fm2.md"])?;
    assert_eq!((out.as_str(), code), ("", 1));
    let (out, code, ..) = run(&["-e", ".zz", "fm.md"])?;
    assert_eq!((out.as_str(), code), ("null\n---\nbody\n", 1));
    Ok(())
}

#[test]
fn in_place_writes_json_and_keeps_the_body_9701() -> Result<()> {
    let (out, code, first, _) = run(&["-i", ".", "fm.md"])?;
    assert_eq!((out.as_str(), code), ("", 0));
    assert_eq!(first, format!("{PRETTY}---\nbody\n"));

    let (_, code, first, _) = run(&["-i", "-I0", ".a = 5", "fm.md"])?;
    assert_eq!(code, 0);
    assert_eq!(first, "{\"a\":5,\"b\":[\"x\",\"y\"]}\n---\nbody\n");

    // Over several files yq writes every result into the first and leaves the others.
    let (out, code, first, second) = run(&["-i", "-I0", ".", "fm.md", "fm2.md"])?;
    assert_eq!((out.as_str(), code), ("", 0));
    assert_eq!(
        first,
        "{\"a\":1,\"b\":[\"x\",\"y\"]}\n---\nbody\n{\"a\":1}\n\"body2\"\n"
    );
    assert_eq!(second, "---\na: 1\n---\nbody2\n");

    let (_, code, first, _) = run(&["-i", "error(\"x\")", "fm.md"])?;
    assert_eq!((first.as_str(), code), (FM, 1));
    Ok(())
}
