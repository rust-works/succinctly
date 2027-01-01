//! #8219: yq's slice of a null is a new sequence node that keeps the target's tag, printed
//! `!!null []`, and `-e` reads a `!!null` node as no match. So `-e '.a[0:]'` over `a: ~` reports
//! `no matches found` and exits 1, and `-i -e` leaves the file. The slice of an alias to a null, of
//! a custom-tagged `~` or of a `false` is a match (`[]`, `!foo []`, `!!bool []`). The rule applies
//! where #8181's node rule does, to a program that only navigates, and only to a slice whose
//! target is a document node (its cursor shows its tag), outside `--eval-all`; elsewhere the slice
//! counts as a match, though `//`, `not` and `== null` read it as a null (#10171). Every exit status and stderr was captured from yq v4.53.3. stdout is
//! this binary's own: it prints the slice as `[]` where yq prints `!!null []` in YAML (`-o json`
//! prints `[]` in both), which this issue leaves as it was.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

const NO_MATCH: &str = "Error: no matches found\n";

/// A command line after `yq`.
type Args = &'static [&'static str];
/// Files by name, with their text.
type Files = &'static [(&'static str, &'static str)];

struct Run {
    dir: TempDir,
    stdout: String,
    stderr: String,
    code: Option<i32>,
}

/// Writes `files` into a directory of their own and runs `succinctly yq ARGS` there.
fn run(args: &[&str], files: &[(&str, &str)]) -> Result<Run> {
    let dir = TempDir::new()?;
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text)?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .current_dir(dir.path())
        .output()?;
    Ok(Run {
        dir,
        stdout: String::from_utf8(output.stdout)?,
        stderr: String::from_utf8(output.stderr)?,
        code: output.status.code(),
    })
}

/// Every row: exit status and stderr as yq's, stdout as this binary prints it.
fn check(rows: &[(Args, Files, i32, &str)]) -> Result<()> {
    for (args, files, code, stdout) in rows {
        let got = run(args, files)?;
        let stderr = if *code == 0 { "" } else { NO_MATCH };
        assert_eq!(
            (got.code, got.stdout.as_str(), got.stderr.as_str()),
            (Some(*code), *stdout, stderr),
            "{args:?} over {files:?}"
        );
    }
    Ok(())
}

const NULL: Files = &[("f.yaml", "a: ~\n")];

/// A slice of a null node in every spelling and of a `!!null` tag is no match, through a key, a pipe,
/// `.[]`, `?`, parentheses, `-p json`, `-n`, `-o json` and `-o props`.
#[test]
fn slice_of_a_null_node_is_no_match_8219() -> Result<()> {
    check(&[
        (&["-e", ".a[0:]", "f.yaml"], NULL, 1, "[]\n"),
        (&["-e", ".a[:]", "f.yaml"], NULL, 1, "[]\n"),
        (&["-e", ".a[1:]", "f.yaml"], NULL, 1, "[]\n"),
        (&["-e", ".a[0:0]", "f.yaml"], NULL, 1, "[]\n"),
        (&["-e", ".a[-1:]", "f.yaml"], NULL, 1, "[]\n"),
        (&["-e", ".a[:-1]", "f.yaml"], NULL, 1, "[]\n"),
        (&["-e", ".a[0:]?", "f.yaml"], NULL, 1, "[]\n"),
        (&["-e", "(.a)[0:]", "f.yaml"], NULL, 1, "[]\n"),
        (&["-e", ".a | .[0:]", "f.yaml"], NULL, 1, "[]\n"),
        (&["-e", ".[] | .[0:]", "f.yaml"], NULL, 1, "[]\n"),
        (
            &["-e", ".a[0:]", "f.yaml"],
            &[("f.yaml", "a: null\n")],
            1,
            "[]\n",
        ),
        (
            &["-e", ".a[0:]", "f.yaml"],
            &[("f.yaml", "a:\n")],
            1,
            "[]\n",
        ),
        (
            &["-e", ".a[0:]", "f.yaml"],
            &[("f.yaml", "a: Null\n")],
            1,
            "[]\n",
        ),
        (
            &["-e", ".a[0:]", "f.yaml"],
            &[("f.yaml", "a: !!null ''\n")],
            1,
            "[]\n",
        ),
        (
            &["-e", ".a[0:]", "f.yaml"],
            &[("f.yaml", "a: !!null x\n")],
            1,
            "[]\n",
        ),
        (&["-e", ".[0:]", "f.yaml"], &[("f.yaml", "~\n")], 1, "[]\n"),
        (&["-n", "-e", ".[0:]"], &[], 1, "[]\n"),
        (&["-n", "-e", ".[0:], .[1:]"], &[], 1, "[]\n[]\n"),
        (&["-n", "-e", "-o=json", ".[0:]"], &[], 1, "[]\n"),
        (
            &["-p=json", "-e", ".a[0:]", "f.json"],
            &[("f.json", "{\"a\": null}\n")],
            1,
            "[]\n",
        ),
        (&["-e", "-o=json", ".a[0:]", "f.yaml"], NULL, 1, "[]\n"),
        (&["-e", "-o=props", ".a[0:]", "f.yaml"], NULL, 1, ""),
        // Two results, neither a match.
        (&["-e", ".a[0:], .b", "f.yaml"], NULL, 1, "[]\nnull\n"),
    ])
}

/// The slice of a node yq does not tag `!!null` is a match: an alias to a null, a custom tag over
/// `~`, a `false`, and a run where another result or document matches.
#[test]
fn slice_of_another_node_is_a_match_8219() -> Result<()> {
    check(&[
        (
            &["-e", ".a[0:]", "f.yaml"],
            &[("f.yaml", "x: &x ~\na: *x\n")],
            0,
            "[]\n",
        ),
        // An alias to a string slices to an empty sequence, which is a match.
        (
            &["-e", ".a[0:]", "f.yaml"],
            &[("f.yaml", "x: &x s\na: *x\n")],
            0,
            "[]\n",
        ),
        (
            &["-e", ".a[0:]", "f.yaml"],
            &[("f.yaml", "a: !foo ~\n")],
            0,
            "[]\n",
        ),
        (
            &["-e", ".a[0:]", "f.yaml"],
            &[("f.yaml", "a: false\n")],
            0,
            "[]\n",
        ),
        (
            &["-e", ".a[0:]", "f.yaml"],
            &[("f.yaml", "a: 0\n")],
            0,
            "[]\n",
        ),
        (
            &["-e", ".a[0:]", "m.yaml"],
            &[("m.yaml", "a: ~\n---\na: [1, 2]\n")],
            0,
            "[]\n---\n- 1\n- 2\n",
        ),
        (
            &["ea", "-e", ".a[0:]", "m.yaml"],
            &[("m.yaml", "a: ~\n---\na: [1, 2]\n")],
            0,
            "[]\n---\n- 1\n- 2\n",
        ),
        (
            &["-e", ".x[0:], .a", "m.yaml"],
            &[("m.yaml", "a: ~\n---\na: [1, 2]\n")],
            0,
            "[]\n~\n---\n[]\n[1, 2]\n",
        ),
    ])
}

/// `-i -e` over a slice of a null leaves the file, as yq does; main wrote `[]` over it.
#[test]
fn in_place_leaves_the_file_8219() -> Result<()> {
    for (args, text) in [
        (&["-i", "-e", ".a[0:]", "f.yaml"][..], "a: ~\n"),
        (&["-i", "-e", ".a[1:]", "f.yaml"][..], "a: ~\n"),
    ] {
        let got = run(args, &[("f.yaml", text)])?;
        assert_eq!(
            (got.code, got.stdout.as_str(), got.stderr.as_str()),
            (Some(1), "", NO_MATCH),
            "{args:?}"
        );
        assert_eq!(
            std::fs::read_to_string(got.dir.path().join("f.yaml"))?,
            text,
            "{args:?}"
        );
    }
    // A match still writes: yq writes `!!null []` here, this binary `[]`, as before.
    let got = run(&["-i", ".a[0:]", "f.yaml"], NULL)?;
    assert_eq!(got.code, Some(0));
    assert_eq!(
        std::fs::read_to_string(got.dir.path().join("f.yaml"))?,
        "[]\n"
    );
    Ok(())
}

/// Left as they were (gaps, pinned): a program that does more than navigate keeps the empty
/// array's truthiness, as do a computed bound, a slice of the slice, `-o shell`, a slice of a
/// missing member (no node to read), and every slice under `--eval-all` (its rebuilt tree keeps no
/// alias or tag). Every row exits 1 in yq v4.53.3.
#[test]
fn gaps_keep_the_value_truthiness_8219() -> Result<()> {
    check(&[
        (&["-e", ".a.b[1:]", "f.yaml"], NULL, 0, "[]\n"),
        (&["-e", ".missing[0:]", "f.yaml"], NULL, 0, "[]\n"),
        (&["-n", "-e", ".a[0:]"], &[], 0, "[]\n"),
        (&["ea", "-e", ".a[0:]", "f.yaml"], NULL, 0, "[]\n"),
        (
            &["-e", ".a[0:]", "f.yaml", "g.yaml"],
            &[("f.yaml", "a: ~\n"), ("g.yaml", "b: 1\n")],
            0,
            "[]\n---\n[]\n",
        ),
        (&["-e", "[.a[0:]][0]", "f.yaml"], NULL, 0, "[]\n"),
        (&["-e", ".a[0:] | select(.)", "f.yaml"], NULL, 0, "[]\n"),
        (&["-n", "-e", "null | .[0:]"], &[], 0, "[]\n"),
        (&["-e", ".a[(1 - 1):]", "f.yaml"], NULL, 0, "[]\n"),
        (&["-e", ".a[0:][1:]", "f.yaml"], NULL, 0, "[]\n"),
        (&["-e", "-o=shell", ".a[0:]", "f.yaml"], NULL, 0, ""),
    ])
}

/// `succinctly jq` is unchanged: jq 1.7.1 answers `null` for a slice of a null, and `-e` exits 1.
#[test]
fn jq_slice_of_null_is_null_8219() -> Result<()> {
    for filter in [".[0:]", ".[1:2]", ".[(0):]", ".a[0:]"] {
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["jq", "-e", filter])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                child
                    .stdin
                    .take()
                    .expect("piped stdin")
                    .write_all(b"null")?;
                child.wait_with_output()
            })?;
        assert_eq!(
            (
                output.status.code(),
                String::from_utf8(output.stdout)?.as_str()
            ),
            (Some(1), "null\n"),
            "{filter}"
        );
    }
    Ok(())
}

/// A `!!str` scalar spelled like a null is a string, sliced as text, with or without `-e` (review of
/// #8228): `.a[0:]` over `a: !!str ~` is `~`, and `-e -i '.a[0:] | reverse'` fails and leaves the
/// file, as in yq.
#[test]
fn str_tagged_null_spelling_slices_as_text_8219() -> Result<()> {
    check(&[
        (
            &[".a[0:]", "f.yaml"],
            &[("f.yaml", "a: !!str ~\n")],
            0,
            "~\n",
        ),
        (
            &["-e", ".a[0:]", "f.yaml"],
            &[("f.yaml", "a: !!str ~\n")],
            0,
            "~\n",
        ),
        (
            &[".a[1:]", "f.yaml"],
            &[("f.yaml", "a: !!str null\n")],
            0,
            "ull\n",
        ),
    ])?;
    let got = run(
        &["-e", "-i", ".a[0:] | reverse", "f.yaml"],
        &[("f.yaml", "a: !!str ~\n")],
    )?;
    assert_eq!(got.code, Some(1));
    assert_eq!(
        std::fs::read_to_string(got.dir.path().join("f.yaml"))?,
        "a: !!str ~\n"
    );
    Ok(())
}

/// Under `--eval-all` a slice of an alias to a null or of a custom-tagged `~` stays a match, and
/// `-i` writes, as in yq (review of #8228): yq writes `[]` then `!!null []`, this binary `[]` twice,
/// as main did.
#[test]
fn eval_all_keeps_the_match_8219() -> Result<()> {
    check(&[
        (
            &["ea", "-e", ".a[0:], .b", "f.yaml"],
            &[("f.yaml", "a: !foo ~\nb: ~\n")],
            0,
            "[]\n~\n",
        ),
        (
            &["ea", "-o=csv", "-e", ".a[:0]", "f.yaml"],
            &[("f.yaml", "a: !foo ~\nb: ~\n")],
            0,
            "",
        ),
    ])?;
    let got = run(
        &["ea", "-e", "-i", ".y[0:]", "f.yaml", "g.yaml"],
        &[("f.yaml", "x: &n ~\na: ~\ny: *n\n"), ("g.yaml", "b: 1\n")],
    )?;
    assert_eq!((got.code, got.stderr.as_str()), (Some(0), ""));
    assert_eq!(
        std::fs::read_to_string(got.dir.path().join("f.yaml"))?,
        "[]\n---\n[]\n"
    );
    assert_eq!(
        std::fs::read_to_string(got.dir.path().join("g.yaml"))?,
        "b: 1\n"
    );
    Ok(())
}

/// `--split-exp` over `-n`: the slice is still no match, and the file is written, as yq writes it
/// (yq's text is `!!null []`, this binary's `[]`).
#[test]
fn null_input_split_exp_is_no_match_8219() -> Result<()> {
    let got = run(&["-n", "-e", "--split-exp", "\"out\"", ".[0:]"], &[])?;
    assert_eq!(
        (got.code, got.stdout.as_str(), got.stderr.as_str()),
        (Some(1), "", NO_MATCH)
    );
    assert_eq!(
        std::fs::read_to_string(got.dir.path().join("out.yml"))?,
        "[]\n"
    );
    Ok(())
}

/// `-p=json -e -i` over a bare JSON `null` document: literal slices (including `?` and parens)
/// must still route through the cursor null-slice marker rather than `eval_owned_scalar_fast`,
/// exiting 1 with `no matches found` and leaving the file untouched (#8219, #8598).
#[test]
fn json_null_slice_in_place_is_no_match_8219() -> Result<()> {
    for expr in [".[0:]", ".[0:]?", "(.[0:])", ".[1:2]"] {
        let got = run(
            &["-p=json", "-e", "-i", expr, "f.json"],
            &[("f.json", "null\n")],
        )?;
        assert_eq!(
            (got.code, got.stdout.as_str(), got.stderr.as_str()),
            (Some(1), "", NO_MATCH),
            "{expr}"
        );
        assert_eq!(
            std::fs::read_to_string(got.dir.path().join("f.json"))?,
            "null\n",
            "{expr}"
        );
    }
    Ok(())
}
