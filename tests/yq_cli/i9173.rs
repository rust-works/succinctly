//! #9173: yq prints what the files before a bad or missing file produced and then fails, for
//! every filter. `succinctly yq` collected the results of every file before printing any, so a
//! filter that computes (`.[0]+1`, `length`, a write) lost them all. Every expected output was
//! captured from yq v4.53.3.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

/// Runs `succinctly yq FILTER ARGS FILES` in a directory holding `b.json` (`[2]`), `e.json`
/// (`[2`, a bad document), `b.yaml` (`a: 1`) and `e.yaml` (`a: [1`); `missing.*` does not exist.
fn run(filter: &str, args: &[&str], files: &[&str]) -> Result<(String, String, i32)> {
    let dir = TempDir::new()?;
    for (name, text) in [
        ("b.json", "[2]"),
        ("e.json", "[2"),
        ("b.yaml", "a: 1\n"),
        ("e.yaml", "a: [1"),
    ] {
        std::fs::write(dir.path().join(name), text)?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .current_dir(dir.path())
        .arg("yq")
        .args(args)
        .arg(filter)
        .args(files)
        .stdin(std::process::Stdio::null())
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code().unwrap_or(-1),
    ))
}

const JSON: [&str; 3] = ["-p=json", "-o=json", "-I=0"];

#[test]
fn a_later_file_that_fails_leaves_the_earlier_results_9173() -> Result<()> {
    for (filter, args, files, want) in [
        (".[0]+1", &JSON[..], &["b.json", "e.json"][..], "3\n"),
        ("length", &JSON, &["b.json", "e.json"], "1\n"),
        (".[0] = 5", &JSON, &["b.json", "e.json"], "[5]\n"),
        (".[0]", &JSON, &["b.json", "e.json"], "2\n"),
        (".[0]+1", &JSON, &["b.json", "missing.json"], "3\n"),
        (".", &JSON, &["b.json", "missing.json"], "[2]\n"),
        (".[0]+1", &JSON, &["b.json", "b.json", "e.json"], "3\n3\n"),
        (
            ".[0]+1",
            &JSON,
            &["b.json", "b.json", "e.json", "missing.json"],
            "3\n3\n",
        ),
        (
            ".[0]+1",
            &JSON,
            &["b.json", "missing.json", "b.json"],
            "3\n",
        ),
        (
            ".[0]+1",
            &["-p=json", "-o=yaml"],
            &["b.json", "e.json"],
            "3\n",
        ),
        (".a + 1", &["-o=json", "-I=0"], &["b.yaml", "e.yaml"], "2\n"),
        (
            ".a + 1",
            &["-o=json", "-I=0"],
            &["b.yaml", "missing.yaml"],
            "2\n",
        ),
    ] {
        let (stdout, stderr, code) = run(filter, args, files)?;
        assert_eq!(
            (stdout.as_str(), code),
            (want, 1),
            "{filter} {args:?} {files:?}: {stderr}"
        );
        assert_eq!(
            stderr.matches("Error:").count(),
            1,
            "{filter} {args:?} {files:?}: {stderr}"
        );
    }
    Ok(())
}

#[test]
fn nothing_is_printed_when_the_first_file_fails_9173() -> Result<()> {
    for (filter, args, files) in [
        (".[0]+1", &JSON[..], &["e.json", "b.json"][..]),
        (".[0]+1", &JSON, &["missing.json", "b.json"]),
    ] {
        let (stdout, stderr, code) = run(filter, args, files)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("", 1),
            "{filter} {args:?} {files:?}: {stderr}"
        );
    }
    Ok(())
}

#[test]
fn the_parse_error_names_the_file_9173() -> Result<()> {
    let (_, stderr, _) = run(".[0]+1", &JSON, &["b.json", "e.json"])?;
    assert!(
        stderr.contains("YAML parse error in e.json:"),
        "stderr: {stderr}"
    );
    Ok(())
}

/// `--split-exp` writes the earlier files' results before the failing one, as yq does.
#[test]
fn the_split_exp_route_writes_the_earlier_files_9173() -> Result<()> {
    for later in ["e.json", "missing.json"] {
        let dir = TempDir::new()?;
        std::fs::write(dir.path().join("b.json"), "[2]")?;
        std::fs::write(dir.path().join("e.json"), "[2")?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .current_dir(dir.path())
            .args([
                "yq",
                "-p=json",
                "-o=json",
                "-I=0",
                "--split-exp",
                "\"out\" + $index",
            ])
            .arg(".[0]+1")
            .args(["b.json", later])
            .stdin(std::process::Stdio::null())
            .output()?;
        assert_eq!(output.status.code(), Some(1), "{later}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out0.json"))?.trim_end(),
            "3",
            "{later}"
        );
        assert!(!dir.path().join("out1.json").exists(), "{later}");
    }
    Ok(())
}
