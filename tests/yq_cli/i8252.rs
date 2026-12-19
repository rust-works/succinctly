//! #8252: yq v4.53.3 runs `-i` over several files as one run and writes no file when any of them
//! fails (exit 1). `succinctly yq -i` without `--eval-all` wrote each file as it finished, so an
//! error in a later file left the earlier ones rewritten. Every file's output now waits until the
//! run is over, and a run with an error writes none. Rows marked yq were captured from yq v4.53.3;
//! the others record succinctly's own answer where yq's differs for another, recorded reason.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

/// The two subcommands: per file, and `--eval-all`.
const MODES: [&[&str]; 2] = [&[], &["ea"]];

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

/// Writes `files` into a directory of their own and runs `succinctly yq MODE ARGS NAMES` there.
fn run(mode: &[&str], args: &[&str], files: &[(&str, &str)], names: &[&str]) -> Result<Run> {
    let dir = TempDir::new()?;
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text)?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(mode)
        .args(args)
        .args(names)
        .current_dir(dir.path())
        .output()?;
    assert!(
        output.stdout.is_empty(),
        "{mode:?} {args:?} printed {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    Ok(Run {
        dir,
        stderr: String::from_utf8(output.stderr)?,
        code: output.status.code(),
    })
}

/// Asserts the run exited 1, printed `stderr` when one is given, and left every file as it was.
fn expect_untouched(
    mode: &[&str],
    args: &[&str],
    files: &[(&str, &str)],
    names: &[&str],
    stderr: Option<&str>,
) -> Result<()> {
    let got = run(mode, args, files, names)?;
    assert_eq!(
        got.code,
        Some(1),
        "{mode:?} {args:?} {names:?}: {}",
        got.stderr
    );
    if let Some(want) = stderr {
        assert_eq!(got.stderr, want, "{mode:?} {args:?} {names:?}");
    }
    for (name, text) in files {
        assert_eq!(
            &got.read(name)?,
            text,
            "{mode:?} {args:?} {names:?}: {name}"
        );
    }
    Ok(())
}

/// yq: the issue's rows. The error comes from the second file, after the first was evaluated.
#[test]
fn the_issue_rows_8252() -> Result<()> {
    let files = [("a0.yml", "x: [1]\n"), ("a1.yml", "x: 5\n")];
    let names = ["a0.yml", "a1.yml"];
    for mode in MODES {
        expect_untouched(
            mode,
            &[
                "-i",
                ".y = 1 | .z = (.x | select(tag == \"!!int\") | error(\"e\"))",
            ],
            &files,
            &names,
            Some("Error: e\n"),
        )?;
    }
    Ok(())
}

/// yq: an error the program raises in the first, a middle or the last of three files writes none.
#[test]
fn an_error_at_any_position_writes_no_file_8252() -> Result<()> {
    let filter = ".x += 1 | with(select(.x == 3); error(\"three\"))";
    for at in 0..3 {
        let texts: Vec<String> = (0..3)
            .map(|i| format!("x: {}\n", if i == at { 2 } else { 5 + i }))
            .collect();
        let names = ["a.yml", "b.yml", "c.yml"];
        let files: Vec<(&str, &str)> = names
            .iter()
            .copied()
            .zip(texts.iter().map(String::as_str))
            .collect();
        for mode in MODES {
            expect_untouched(
                mode,
                &["-i", filter],
                &files,
                &names,
                Some("Error: three\n"),
            )?;
        }
    }
    Ok(())
}

/// yq: a later file that is missing, is not YAML, or holds a value succinctly cannot decode
/// writes none; nor does a type error. The wording of these errors is a separate difference.
#[test]
fn a_later_file_that_fails_to_read_or_evaluate_writes_no_file_8252() -> Result<()> {
    let first = ("a.yml", "x: 1\n");
    let rows: [(&[(&str, &str)], &str); 4] = [
        (&[first], "missing.yml"),
        (&[first, ("b.yml", "x: [\n")], "b.yml"),
        (&[first, ("b.yml", "a: \"bad \\q escape\"\n")], "b.yml"),
        (&[first, ("b.yml", "x: {a: 1}\n")], "b.yml"),
    ];
    for (files, second) in rows {
        for mode in MODES {
            expect_untouched(
                mode,
                &["-i", ".y = .x + 1"],
                files,
                &["a.yml", second],
                None,
            )?;
        }
    }
    Ok(())
}

/// yq: an output the encoder refuses for a later file writes none.
#[test]
fn an_output_encoding_error_writes_no_file_8252() -> Result<()> {
    let files = [("c.yml", "x: [1, 2]\n"), ("b.yml", "x: [1, {a: 1}]\n")];
    for mode in MODES {
        expect_untouched(
            mode,
            &["-o=csv", "-i", ".x"],
            &files,
            &["c.yml", "b.yml"],
            Some(
                "Error: csv encoding only works for arrays of scalars (string/numbers/booleans), \
                 child[1] is a !!map\n",
            ),
        )?;
    }
    Ok(())
}

/// yq: `--front-matter=process` over a later file that raises writes none.
#[test]
fn front_matter_writes_no_file_8252() -> Result<()> {
    expect_untouched(
        &[],
        &[
            "--front-matter=process",
            "-i",
            "with(select(.err); error(\"boom\")) | .y = 1",
        ],
        &[
            ("a.md", "---\nx: 1\n---\nbody\n"),
            ("b.md", "---\nerr: true\n---\nbody2\n"),
        ],
        &["a.md", "b.md"],
        Some("Error: boom\n"),
    )
}

/// yq: under `-e` a match in one file does not get the others written when a later one fails.
#[test]
fn a_match_under_e_does_not_write_a_failed_run_8252() -> Result<()> {
    let files = [("a.yml", "x: 1\n"), ("b.yml", "x: 2\n")];
    expect_untouched(
        &[],
        &["-i", "-e", ".x == 2"],
        &files,
        &["a.yml", "b.yml", "c.yml"],
        None,
    )?;
    expect_untouched(
        &[],
        &["-i", "-e", ".y = .x + 1"],
        &[("a.yml", "x: 1\n"), ("b.yml", "x: {a: 1}\n")],
        &["a.yml", "b.yml"],
        None,
    )
}

/// yq reads a file named twice as it was both times (#9042), so its second reading does not see
/// the first one's `x: 2` and nothing raises.
#[test]
fn a_file_named_twice_is_read_as_it_was_both_times_8252() -> Result<()> {
    let got = run(
        &[],
        &["-i", ".x += 1 | with(select(.x == 3); error(\"three\"))"],
        &[("a.yml", "x: 1\n")],
        &["a.yml", "a.yml"],
    )?;
    assert_eq!((got.stderr.as_str(), got.code), ("", Some(0)));
    assert_eq!(got.read("a.yml")?, "x: 2\n---\nx: 2\n");
    Ok(())
}

/// `--on-error` (a succinctly extension) does not change it: a run with an error writes no file.
#[test]
fn on_error_modes_write_no_file_8252() -> Result<()> {
    let files = [
        ("a.yml", "a: 1\n"),
        ("b.yml", "a: x\n"),
        ("c.yml", "a: 2\n"),
    ];
    for flag in ["--on-error=continue", "--on-error=stop"] {
        expect_untouched(
            &[],
            &["-i", flag, ".a |= (tonumber + 1)"],
            &files,
            &["a.yml", "b.yml", "c.yml"],
            None,
        )?;
    }
    Ok(())
}

/// yq: a run with no error writes every result into the first file (#9042).
#[test]
fn a_run_with_no_error_writes_the_first_file_8252() -> Result<()> {
    let second = "x: 2\n---\nx: 3\n";
    let got = run(
        &[],
        &["-i", ".x += 1"],
        &[("a.yml", "x: 1\n"), ("b.yml", second)],
        &["a.yml", "b.yml"],
    )?;
    assert_eq!((got.stderr.as_str(), got.code), ("", Some(0)));
    assert_eq!(got.read("a.yml")?, "x: 2\n---\nx: 3\n---\nx: 4\n");
    assert_eq!(got.read("b.yml")?, second);
    // A file named twice is read as it was both times.
    let got = run(
        &[],
        &["-i", ".x += 1"],
        &[("a.yml", "x: 1\n")],
        &["a.yml", "./a.yml"],
    )?;
    assert_eq!((got.stderr.as_str(), got.code), ("", Some(0)));
    assert_eq!(got.read("a.yml")?, "x: 2\n---\nx: 2\n");
    Ok(())
}

/// The write keeps the first file's permissions and writes through a symbolic link.
#[cfg(unix)]
#[test]
fn a_run_of_several_files_keeps_modes_and_links_8252() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new()?;
    let a = dir.path().join("a.yml");
    std::fs::write(&a, "x: 1\n")?;
    std::fs::set_permissions(&a, std::fs::Permissions::from_mode(0o600))?;
    std::fs::write(dir.path().join("real.yml"), "x: 2\n")?;
    std::os::unix::fs::symlink("real.yml", dir.path().join("b.yml"))?;
    let write = |names: [&str; 2]| {
        Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-i", ".y = 1"])
            .args(names)
            .current_dir(dir.path())
            .output()
    };
    let output = write(["a.yml", "b.yml"])?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        std::fs::read_to_string(&a)?,
        "x: 1\ny: 1\n---\nx: 2\ny: 1\n"
    );
    assert_eq!(std::fs::metadata(&a)?.permissions().mode() & 0o777, 0o600);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("real.yml"))?,
        "x: 2\n"
    );
    let output = write(["b.yml", "b.yml"])?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let link = std::fs::symlink_metadata(dir.path().join("b.yml"))?;
    assert!(link.file_type().is_symlink());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("real.yml"))?,
        "x: 2\ny: 1\n---\nx: 2\ny: 1\n"
    );
    Ok(())
}

/// The first file is written in place, so a hard link to it changes with it, where yq replaces the
/// file and leaves the link's other name as it was. Both readings are of the file as it was.
#[cfg(unix)]
#[test]
fn a_hard_link_is_read_as_it_was_8252() -> Result<()> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("a.yml"), "x: 1\n")?;
    std::fs::hard_link(dir.path().join("a.yml"), dir.path().join("b.yml"))?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", ".x += 1", "a.yml", "b.yml"])
        .current_dir(dir.path())
        .output()?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    for name in ["a.yml", "b.yml"] {
        assert_eq!(
            std::fs::read_to_string(dir.path().join(name))?,
            "x: 2\n---\nx: 2\n"
        );
    }
    Ok(())
}

/// A file named twice is written once, under the spelling it was first named by, so a write that
/// fails names that spelling.
#[cfg(unix)]
#[test]
fn a_failed_write_names_the_first_spelling_8252() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new()?;
    let a = dir.path().join("a.yml");
    std::fs::write(&a, "x: 1\n")?;
    std::fs::set_permissions(&a, std::fs::Permissions::from_mode(0o444))?;
    // A user who can write it anyway (root) has no failure to look at.
    if std::fs::OpenOptions::new().append(true).open(&a).is_ok() {
        return Ok(());
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", ".x += 1", "a.yml", "./a.yml"])
        .current_dir(dir.path())
        .output()?;
    let stderr = String::from_utf8(output.stderr)?;
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.starts_with("Error: failed to write to file: a.yml\n"),
        "{stderr}"
    );
    assert_eq!(std::fs::read_to_string(&a)?, "x: 1\n");
    Ok(())
}

/// The run stops at the first error, as yq's does (#9042), so a later `halt` (a jq extension) is
/// never reached, and no file is written.
#[test]
fn halt_after_an_error_writes_no_file_8252() -> Result<()> {
    let files = [
        ("a.yml", "err: true\n"),
        ("b.yml", "x: 1\n"),
        ("c.yml", "h: 1\n"),
    ];
    let got = run(
        &[],
        &[
            "--jq-extensions",
            "-i",
            "with(select(.err); error(\"boom\")) | (if .h == 1 then halt else . end) | .y = 1",
        ],
        &files,
        &["a.yml", "b.yml", "c.yml"],
    )?;
    assert_eq!((got.stderr.as_str(), got.code), ("Error: boom\n", Some(1)));
    for (name, text) in files {
        assert_eq!(got.read(name)?, text, "{name}");
    }
    Ok(())
}

/// With nothing written, a file that cannot be written is never reached.
#[cfg(unix)]
#[test]
fn halt_after_an_error_does_not_reach_a_read_only_file_8252() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new()?;
    let a = dir.path().join("a.yml");
    std::fs::write(&a, "x: 0\n")?;
    std::fs::set_permissions(&a, std::fs::Permissions::from_mode(0o444))?;
    std::fs::write(dir.path().join("b.yml"), "x: {a: 1}\n")?;
    std::fs::write(dir.path().join("c.yml"), "h: 1\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args([
            "yq",
            "--jq-extensions",
            "-i",
            ".t = (.x + 1) | (if .h == 1 then halt else . end)",
            "a.yml",
            "b.yml",
            "c.yml",
        ])
        .current_dir(dir.path())
        .output()?;
    let stderr = String::from_utf8(output.stderr)?;
    assert_eq!(
        (stderr.as_str(), output.status.code()),
        ("Error: !!int () cannot be added to a !!map ()\n", Some(1))
    );
    assert_eq!(std::fs::read_to_string(&a)?, "x: 0\n");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("b.yml"))?,
        "x: {a: 1}\n"
    );
    Ok(())
}
