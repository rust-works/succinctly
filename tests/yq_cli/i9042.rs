//! #9042: `yq -i` over several files writes every file's results into the first one and leaves the
//! others as they are. `succinctly yq -i` without `--eval-all` edited each file in place. The run is
//! now the stdout one, its output written to the first file once it has succeeded. Rows marked yq
//! were captured from yq v4.53.3; the others record succinctly's own answer.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::TempDir;

struct Run {
    dir: TempDir,
    stderr: String,
    code: Option<i32>,
}

impl Run {
    fn read(&self, name: &str) -> Result<String> {
        Ok(std::fs::read_to_string(self.dir.path().join(name))?)
    }
}

/// Writes `files` into a directory of their own and runs `succinctly yq -i ARGS` there.
fn run(args: &[&str], files: &[(&str, &str)], stdin: &str) -> Result<Run> {
    let dir = TempDir::new()?;
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text)?;
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i"])
        .args(args)
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // A refusal can close the pipe before it is written.
    let _ = child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(stdin.as_bytes());
    let output = child.wait_with_output()?;
    assert!(
        output.stdout.is_empty(),
        "{args:?} printed {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    Ok(Run {
        dir,
        stderr: String::from_utf8(output.stderr)?,
        code: output.status.code(),
    })
}

const P: (&str, &str) = ("p.yaml", "a: 1\n");
const Q: (&str, &str) = ("q.yaml", "b: 2\n");

/// Asserts the run succeeded, wrote `want` to the first of `files` and left the rest as they were.
fn expect_first(args: &[&str], files: &[(&str, &str)], want: &str) -> Result<()> {
    let got = run(args, files, "")?;
    assert_eq!(got.code, Some(0), "{args:?}: {}", got.stderr);
    assert_eq!(got.read(files[0].0)?, want, "{args:?}");
    for (name, text) in &files[1..] {
        assert_eq!(&got.read(name)?, text, "{args:?}: {name}");
    }
    Ok(())
}

/// Asserts the run exited 1 saying `stderr` and left every file as it was.
fn expect_untouched(args: &[&str], files: &[(&str, &str)], stderr: &str) -> Result<()> {
    let got = run(args, files, "")?;
    assert_eq!(got.code, Some(1), "{args:?}: {}", got.stderr);
    assert!(got.stderr.contains(stderr), "{args:?}: {}", got.stderr);
    for (name, text) in files {
        assert_eq!(&got.read(name)?, text, "{args:?}: {name}");
    }
    Ok(())
}

/// yq: the issue's row, and the same filter over other shapes of file list.
#[test]
fn every_result_goes_into_the_first_file_9042() -> Result<()> {
    let both = "a: 1\nx: 1\n---\nb: 2\nx: 1\n";
    expect_first(&[".x = 1", "p.yaml", "q.yaml"], &[P, Q], both)?;
    expect_first(
        &[".x = 1", "p.yaml", "empty.yaml", "q.yaml"],
        &[P, ("empty.yaml", ""), Q],
        both,
    )?;
    expect_first(
        &[".x = 1", "empty.yaml", "q.yaml"],
        &[("empty.yaml", ""), Q],
        "b: 2\nx: 1\n",
    )?;
    // A file named twice is read as it was both times.
    expect_first(
        &[".x = 1", "p.yaml", "p.yaml"],
        &[P],
        "a: 1\nx: 1\n---\na: 1\nx: 1\n",
    )?;
    let multi = ("multi.yaml", "# hi\nd: 4 # x\n---\ne: 5\n");
    expect_first(
        &[".x = 1", "multi.yaml", "q.yaml"],
        &[multi, Q],
        "# hi\nd: 4 # x\nx: 1\n---\ne: 5\nx: 1\n---\nb: 2\nx: 1\n",
    )
}

/// yq: the results are what the run prints, whatever they are and however they are printed.
#[test]
fn the_first_file_holds_what_the_run_prints_9042() -> Result<()> {
    let rows: &[(&[&str], &str)] = &[
        (&[".b"], "null\n---\n2\n"),
        (&["-e", ".b"], "null\n---\n2\n"),
        (&["select(false)"], ""),
        (&["-r", ".a"], "1\n---\nnull\n"),
        // succinctly keeps the `---` yq leaves out between these under `-i` (limitations.md).
        (&["length"], "1\n---\n1\n"),
        (&["file_index"], "0\n---\n1\n"),
        (&["-N", ".x = 1"], "a: 1\nx: 1\nb: 2\nx: 1\n"),
        (&[".a.b = 1"], "a: 1\n---\nb: 2\na:\n  b: 1\n"),
        (
            &["-I=4", ".x.y = 1"],
            "a: 1\nx:\n    y: 1\n---\nb: 2\nx:\n    y: 1\n",
        ),
        (&["-o=props", "."], "a = 1\nb = 2\n"),
        (&["-o=json", "."], "{\n  \"a\": 1\n}\n{\n  \"b\": 2\n}\n"),
    ];
    for (args, want) in rows {
        let mut args = args.to_vec();
        args.extend(["p.yaml", "q.yaml"]);
        expect_first(&args, &[P, Q], want)?;
    }
    Ok(())
}

/// yq: under `-e` a `False` is a match over several files too, now that they are written as one
/// run writes (#8181).
#[test]
fn a_capitalised_false_is_a_match_9042() -> Result<()> {
    expect_first(
        &["-e", ".a", "f.yaml", "g.yaml"],
        &[("f.yaml", "a: False\n"), ("g.yaml", "a: false\n")],
        "False\n---\nfalse\n",
    )
}

/// yq: nothing is written when a later file fails, or under `-e` when nothing matches.
#[test]
fn a_failed_run_writes_nothing_9042() -> Result<()> {
    let bad = ("bad.yaml", "c: [\n");
    expect_untouched(&[".x = 1", "p.yaml", "bad.yaml"], &[P, bad], "bad.yaml")?;
    expect_untouched(
        &[".x = 1", "p.yaml", "q.yaml", "bad.yaml"],
        &[P, Q, bad],
        "bad.yaml",
    )?;
    expect_untouched(&[".x = 1", "p.yaml", "gone.yaml"], &[P], "gone.yaml")?;
    expect_untouched(
        &["-e", ".zz", "p.yaml", "q.yaml"],
        &[P, Q],
        "no matches found",
    )?;
    // succinctly: a complex mapping key would be written back as `""` (#3463).
    let key = ("key.yaml", "? [1]\n: 2\n");
    for files in [[P, key], [key, P]] {
        expect_untouched(
            &[".x = 1", files[0].0, files[1].0],
            &files,
            "complex mapping key",
        )?;
    }
    Ok(())
}

/// yq: `-` after a file is standard input, read into the first file; `-` first names no file.
#[test]
fn standard_input_beside_a_file_9042() -> Result<()> {
    let got = run(&[".x = 1", "p.yaml", "-"], &[P], "s: 9\n")?;
    assert_eq!(got.code, Some(0), "{}", got.stderr);
    assert_eq!(got.read("p.yaml")?, "a: 1\nx: 1\n---\ns: 9\nx: 1\n");
    expect_untouched(
        &[".x = 1", "-", "p.yaml"],
        &[P],
        "write in place flag only applicable",
    )
}

/// succinctly: `--doc` counts documents across the files, and a first file holding none of them
/// keeps its bytes (#8172), as under `--eval-all`.
#[test]
fn doc_selects_across_the_files_9042() -> Result<()> {
    expect_first(
        &["--doc", "0", ".x = 1", "p.yaml", "q.yaml"],
        &[P, Q],
        "a: 1\nx: 1\n",
    )?;
    let got = run(&["--doc", "1", ".x = 1", "p.yaml", "q.yaml"], &[P, Q], "")?;
    assert_eq!(got.code, Some(0), "{}", got.stderr);
    assert_eq!(got.read("p.yaml")?, P.1);
    assert_eq!(got.read("q.yaml")?, Q.1);
    Ok(())
}

/// yq: the first file's front matter and body, then the later files. A body is free text, which
/// the read-back check leaves alone.
#[test]
fn front_matter_keeps_the_first_files_body_9042() -> Result<()> {
    let f = ("f.md", "---\nt: 1\n---\n# Title\n\nnot: yaml: here\n");
    let g = ("g.md", "---\nu: 1\n---\nbody2\n");
    expect_first(
        &["--front-matter=process", ".x = 1", "f.md", "g.md"],
        &[f, g],
        "---\nt: 1\nx: 1\n---\n# Title\n\nnot: yaml: here\n---\nu: 1\nx: 1\n---\nbody2\n",
    )?;
    // A file with no front matter after one with a body is separated from it.
    let f = ("f.md", "---\nt: 1\n---\nbody\n");
    expect_first(
        &["--front-matter=process", ".", "f.md", "q.yaml", "g.md"],
        &[f, Q, g],
        "---\nt: 1\n---\nbody\n---\nb: 2\n---\nu: 1\n---\nbody2\n",
    )
}

/// succinctly: YAML that would not read back is refused over several files, where one file renders
/// it again (#8520); `--unwrapScalar=false` writes it. The rows that read the filter or a loaded
/// file from a pipe are the ones a second run would get wrong.
#[test]
fn what_is_written_reads_back_9042() -> Result<()> {
    let p = ("p.yaml", "a: \"*e0\"\n");
    let refusal = "does not read back";
    expect_untouched(&["\"[a\"", "p.yaml", "q.yaml"], &[P, Q], refusal)?;
    expect_untouched(&[".a", "p.yaml", "q.yaml"], &[p, Q], refusal)?;
    expect_untouched(&["-N", "\"*e0\"", "p.yaml", "q.yaml"], &[P, Q], refusal)?;
    expect_first(
        &["--unwrapScalar=false", "\"[a\"", "p.yaml", "q.yaml"],
        &[P, Q],
        "'[a'\n---\n'[a'\n",
    )?;
    for (args, stdin) in [
        (&["--from-file", "/dev/stdin", "p.yaml", "q.yaml"][..], ".a"),
        (
            &[
                "eval(\"load(\\\"/dev/stdin\\\")\") | .a",
                "p.yaml",
                "q.yaml",
            ],
            "a: \"*e0\"\n",
        ),
    ] {
        if cfg!(unix) {
            let got = run(args, &[p, Q], stdin)?;
            assert_eq!(got.code, Some(1), "{args:?}: {}", got.stderr);
            assert!(got.stderr.contains(refusal), "{args:?}: {}", got.stderr);
            assert_eq!(got.read("p.yaml")?, p.1, "{args:?}");
        }
    }
    Ok(())
}

/// succinctly: `halt` is a `--jq-extensions` program ending the run, which writes nothing.
#[test]
fn a_halted_run_writes_nothing_9042() -> Result<()> {
    let got = run(
        &["--jq-extensions", "., halt", "p.yaml", "q.yaml"],
        &[P, Q],
        "",
    )?;
    assert_eq!(got.code, Some(0), "{}", got.stderr);
    assert_eq!(got.read("p.yaml")?, P.1);
    Ok(())
}

/// succinctly: standard input is read once, and what it held is what the complex-key check
/// reads.
#[test]
fn standard_input_is_checked_as_it_was_read_9042() -> Result<()> {
    let got = run(&[".a // .s", "p.yaml", "-"], &[P], "s: 5\n")?;
    assert_eq!(got.code, Some(0), "{}", got.stderr);
    assert_eq!(got.read("p.yaml")?, "1\n---\n5\n");
    let got = run(&[".x = 1", "p.yaml", "-"], &[P], "? [1]\n: 2\n")?;
    assert_eq!(got.code, Some(1), "{}", got.stderr);
    assert!(got.stderr.contains("complex mapping key"), "{}", got.stderr);
    assert_eq!(got.read("p.yaml")?, P.1);
    Ok(())
}

/// The same for a pipe named as a file.
#[cfg(unix)]
#[test]
fn a_pipe_is_checked_as_it_was_read_9042() -> Result<()> {
    let got = run(&[".a // .s", "p.yaml", "/dev/stdin"], &[P], "s: 5\n")?;
    assert_eq!(got.code, Some(0), "{}", got.stderr);
    assert_eq!(got.read("p.yaml")?, "1\n---\n5\n");
    let got = run(&[".x = 1", "p.yaml", "/dev/stdin"], &[P], "? [1]\n: 2\n")?;
    assert_eq!(got.code, Some(1), "{}", got.stderr);
    assert!(got.stderr.contains("complex mapping key"), "{}", got.stderr);
    assert_eq!(got.read("p.yaml")?, P.1);
    Ok(())
}

/// A short body is not taken for one a later file happens to print.
#[test]
fn a_short_first_body_is_kept_9042() -> Result<()> {
    let f = ("f.md", "---\nt: 1\n---\ny\n");
    let text = ("t.yaml", "text: only\n");
    let args = [
        "--front-matter=process",
        "select(has(\"text\"))",
        "f.md",
        "t.yaml",
    ];
    expect_first(&args, &[f, text], "text: only\n---\ny\n")
}

/// The first file's body is written whatever was selected, and a first file that is all front
/// matter reads back beside later files.
#[test]
fn the_first_files_body_is_never_lost_9042() -> Result<()> {
    let f = ("f.md", "---\nt: 1\n---\nbody\n");
    let flags = "--front-matter=process";
    expect_first(
        &[flags, "select(false)", "f.md", "q.yaml"],
        &[f, Q],
        "---\nbody\n",
    )?;
    expect_first(
        &[flags, "select(.b == 2)", "f.md", "q.yaml"],
        &[f, Q],
        "b: 2\n---\nbody\n",
    )?;
    let bare = ("bare.md", "---\nt: 1\n---\n");
    let g = ("g.md", "---\nu: 1\n---\n");
    expect_first(
        &[flags, ".x = \"a: b\" | .x", "bare.md", "g.md"],
        &[bare, g],
        "a: b\n---\n---\na: b\n---\na: b\n",
    )
}
