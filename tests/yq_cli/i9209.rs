//! #9209: yq applies `--front-matter` to the first file only. It reads every later file as plain
//! YAML, and writes the first file's body after the first results it prints. Expected outputs are
//! yq v4.53.3's unless a test says otherwise.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

const FILES: &[(&str, &str)] = &[
    ("fm.md", "---\na: 1\n---\nbody1\n"),
    ("nonl.md", "---\na: 1\n---\nbody1"),
    ("fm2.md", "---\na: 2\n---\nbody2\n"),
    ("bom.md", "\u{feff}---\na: 2\n---\nbody2\n"),
    ("real.md", "---\na: 2\n---\n# Title\n\nSome *text*: here\n"),
    ("empty.md", ""),
    ("plain.yaml", "a: 3\nb: 4\n"),
    ("multi.yaml", "b: 9\n---\nb: 10\n"),
    ("seq.yaml", "- x\n"),
    ("text.yaml", "u: abc\n"),
];

/// Runs `succinctly yq ARGS` among [`FILES`] and returns what it printed, its exit code, and what
/// `fm.md` holds afterwards.
fn run(args: &[&str]) -> Result<(String, i32, String)> {
    let dir = TempDir::new()?;
    for (name, text) in FILES {
        std::fs::write(dir.path().join(name), text)?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .current_dir(dir.path())
        .arg("yq")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        output.status.code().unwrap_or(-1),
        std::fs::read_to_string(dir.path().join("fm.md"))?,
    ))
}

#[test]
fn a_later_file_is_read_as_plain_yaml_9209() -> Result<()> {
    let split = "---\na: 1\n---\na: 2\n---\nbody2\n";
    for (second, want) in [
        ("fm2.md", split),
        ("bom.md", split),
        ("empty.md", "---\na: 1\n"),
    ] {
        let (out, code, _) = run(&["--front-matter=extract", ".", "fm.md", second])?;
        assert_eq!((out.as_str(), code), (want, 0), "{second}");
    }
    let args = ["--front-matter=extract", "-o=json", "-I0", "."];
    let (out, code, _) = run(&[&args[..], &["fm.md", "fm2.md"]].concat())?;
    assert_eq!(
        (out.as_str(), code),
        ("{\"a\":1}\n{\"a\":2}\n\"body2\"\n", 0)
    );
    Ok(())
}

#[test]
fn the_first_body_follows_the_first_results_printed_9209() -> Result<()> {
    for (filter, files, want) in [
        (
            ".",
            &["fm.md", "plain.yaml"][..],
            "---\na: 1\n---\nbody1\n---\na: 3\nb: 4\n",
        ),
        (
            ".",
            &["fm.md", "real.md"],
            "---\na: 1\n---\nbody1\n---\na: 2\n# Title\n---\nSome *text*: here\n",
        ),
        (".a", &["fm.md", "fm2.md"], "1\n---\nbody1\n---\n2\n"),
        (
            "select(.b)",
            &["fm.md", "multi.yaml"],
            "b: 9\n---\nbody1\n---\nb: 10\n",
        ),
        // A body with no final line break is left so when nothing follows it.
        (
            "select(.a)",
            &["nonl.md", "empty.md"],
            "---\na: 1\n---\nbody1",
        ),
        // succinctly: yq glues what follows onto such a body (`body1---`).
        (
            ".",
            &["nonl.md", "plain.yaml"],
            "---\na: 1\n---\nbody1\n---\na: 3\nb: 4\n",
        ),
    ] {
        let mut args = vec!["--front-matter=process", filter];
        args.extend_from_slice(files);
        let (out, code, _) = run(&args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} {files:?}");
    }
    // A later file that raises stops the run after the body.
    let (out, code, _) = run(&["--front-matter=process", ".a", "fm.md", "seq.yaml"])?;
    assert_eq!((out.as_str(), code), ("1\n---\nbody1\n", 1));
    Ok(())
}

#[test]
fn in_place_writes_the_first_body_after_the_first_results_9209() -> Result<()> {
    for (args, want) in [
        (
            &["select(.b)", "fm.md", "multi.yaml"][..],
            "b: 9\n---\nbody1\n---\nb: 10\n",
        ),
        (
            &[".", "fm.md", "fm2.md"],
            "---\na: 1\n---\nbody1\n---\na: 2\n---\nbody2\n",
        ),
        // A result with no line break runs into the body, as yq writes it.
        (
            &["-o=xml", "select(fi == 1) | .u", "fm.md", "text.yaml"],
            "abc---\nbody1\n",
        ),
    ] {
        let (out, code, first) = run(&[&["-i", "--front-matter=process"][..], args].concat())?;
        assert_eq!(
            (out.as_str(), code, first.as_str()),
            ("", 0, want),
            "{args:?}"
        );
    }
    Ok(())
}
