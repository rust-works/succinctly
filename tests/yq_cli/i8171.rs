//! #8171: yq moves what `-i` wrote over the file only when the run succeeded, and under `-e` a run
//! that printed nothing but `null` and `false`, or nothing at all, did not. succinctly wrote the
//! results first and reported `no matches found` after, so `ea -i -e false a.yaml` replaced the
//! file with `false`, and `-i -e 'select(.a == 2)'` emptied it. Every expected exit status and file
//! was captured from yq v4.53.3 unless a test says otherwise.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

const NO_MATCH: &str = "Error: no matches found\n";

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

/// Writes `files` into a directory of their own and runs `succinctly yq ARGS NAMES` there, naming
/// them in the order given.
fn run(mode: &[&str], args: &[&str], files: &[(&str, &str)]) -> Result<Run> {
    let names: Vec<&str> = files.iter().map(|(name, _)| *name).collect();
    run_naming(mode, args, files, &names)
}

/// [`run`], with the file arguments spelled by the caller.
fn run_naming(mode: &[&str], args: &[&str], files: &[(&str, &str)], names: &[&str]) -> Result<Run> {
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

/// Asserts the run found no match and left every file byte for byte as it was.
fn expect_untouched(args: &[&str], files: &[(&str, &str)]) -> Result<()> {
    for mode in MODES {
        let got = run(mode, args, files)?;
        assert_eq!(
            (got.stderr.as_str(), got.code),
            (NO_MATCH, Some(1)),
            "{mode:?} {args:?} {files:?}"
        );
        for (name, text) in files {
            assert_eq!(&got.read(name)?, text, "{mode:?} {args:?} {name}");
        }
    }
    Ok(())
}

/// Asserts the run exited 0 and left each file holding `want`.
fn expect_written(
    mode: &[&str],
    args: &[&str],
    files: &[(&str, &str)],
    want: &[&str],
) -> Result<()> {
    let got = run(mode, args, files)?;
    assert_eq!(
        (got.stderr.as_str(), got.code),
        ("", Some(0)),
        "{mode:?} {args:?} {files:?}"
    );
    for ((name, _), want) in files.iter().zip(want) {
        assert_eq!(&got.read(name)?, want, "{mode:?} {args:?} {name}");
    }
    Ok(())
}

#[test]
fn a_run_with_no_match_leaves_one_file_alone_8171() -> Result<()> {
    // Text that any rewrite would change.
    const DOC: &str = "a:   1 # kept\nb: [x,   y]\n";
    for filter in [
        "false",
        "null",
        "select(false)",
        "select(.a == 2)",
        ".c",
        ".c, false",
        ".[] | select(. == 7)",
        ".a == 2",
        "del(.)",
    ] {
        expect_untouched(&["-i", "-e", filter], &[("f.yaml", DOC)])?;
    }
    expect_untouched(&["--inplace", "--exit-status", "false"], &[("f.yaml", DOC)])?;
    Ok(())
}

#[test]
fn a_run_with_no_match_leaves_every_file_alone_8171() -> Result<()> {
    let files = [("f.yaml", "a:   1\n"), ("g.yaml", "b:   2\n")];
    for filter in ["false", "select(false)", "select(.c == 2)", ".c"] {
        expect_untouched(&["-i", "-e", filter], &files)?;
    }
    let docs = [("f.yaml", "a:   false\n---\na:  ~\n"), ("g.yaml", "c: 3\n")];
    expect_untouched(&["-i", "-e", ".a"], &docs)?;
    Ok(())
}

#[test]
fn the_issues_xml_rows_leave_the_files_alone_8171() -> Result<()> {
    let both = [("a.xml", "<a>1</a>\n"), ("e.xml", "")];
    expect_untouched(&["-i", "-e", "false"], &both)?;
    let reversed = [("e.xml", ""), ("a.xml", "<a>1</a>\n")];
    expect_untouched(&["-i", "-e", "false"], &reversed)?;
    expect_untouched(&["-i", "-e", "false"], &both[..1])?;
    expect_untouched(&["-i", "-e", ".b"], &both[..1])?;
    expect_untouched(&["-i", "-e", "select(false)"], &both[..1])?;
    Ok(())
}

#[test]
fn json_input_and_every_output_route_leave_the_file_alone_8171() -> Result<()> {
    let json = [("f.json", "{\"b\":   false}\n")];
    for filter in [".b", ".c", "false", "select(false)"] {
        expect_untouched(&["-i", "-e", filter], &json)?;
    }
    expect_untouched(&["-i", "-e", ".c"], &[("f.json", "{\"a\":1}\n{\"a\":2}\n")])?;
    let yaml = [("f.yaml", "a:   false\n")];
    // The owned route (`-P`), the JSON writers and an `-o=<format>` encoder.
    for flags in [
        &["-P"][..],
        &["-o=json"],
        &["-o=json", "-I=0"],
        &["-o=props"],
    ] {
        let args: Vec<&str> = ["-i", "-e"].iter().chain(flags).copied().collect();
        let args: Vec<&str> = args.into_iter().chain([".a"]).collect();
        expect_untouched(&args, &yaml)?;
    }
    Ok(())
}

#[test]
fn front_matter_with_no_match_leaves_the_file_alone_8171() -> Result<()> {
    // `ea` refuses `--front-matter`, so only the per-file route reads it.
    const PAGE: &str = "---\nt:   false\n---\nbody\n";
    for filter in [".t", ".u", "false", "select(false)"] {
        let got = run(
            &[],
            &["-i", "-e", "--front-matter=process", filter],
            &[("f.md", PAGE)],
        )?;
        assert_eq!(
            (got.stderr.as_str(), got.code),
            (NO_MATCH, Some(1)),
            "{filter}"
        );
        assert_eq!(got.read("f.md")?, PAGE, "{filter}");
    }
    expect_written(
        &[],
        &["-i", "-e", "--front-matter=process", ".t"],
        &[("f.md", "---\nt:   1\n---\nbody\n")],
        &["1\n---\nbody\n"],
    )
}

#[test]
fn a_run_with_a_match_still_writes_8171() -> Result<()> {
    let one = [("f.yaml", "a:   1\n")];
    for mode in MODES {
        for (filter, want) in [
            ("true", "true\n"),
            (".a", "1\n"),
            ("[]", "[]\n"),
            ("0", "0\n"),
            (".a = false", "a: false\n"),
        ] {
            expect_written(mode, &["-i", "-e", filter], &one, &[want])?;
        }
        // One matching document is enough for the whole file.
        let docs = [("f.yaml", "a: false\n---\na: 1\n")];
        expect_written(mode, &["-i", "-e", ".a"], &docs, &["false\n---\n1\n"])?;
    }
    // One matching result among several is enough too. `ea` puts a `---` between the two, so only
    // the per-file route is pinned.
    expect_written(&[], &["-i", "-e", ".a, false"], &one, &["1\nfalse\n"])?;
    expect_written(&[], &["-i", "-e", "false, .a"], &one, &["false\n1\n"])?;
    Ok(())
}

#[test]
fn without_e_a_falsy_or_empty_result_is_still_written_8171() -> Result<()> {
    let one = [("f.yaml", "a:   1\n")];
    for mode in MODES {
        expect_written(mode, &["-i", "false"], &one, &["false\n"])?;
        expect_written(mode, &["-i", "select(false)"], &one, &[""])?;
    }
    Ok(())
}

/// succinctly's own: without `--eval-all` each file is written back to itself, where yq writes every
/// result into the first. Once a later file matches, the earlier ones are written as they were
/// before #8171.
#[test]
fn a_later_match_writes_the_files_that_came_before_it_8171() -> Result<()> {
    let files = [("f.yaml", "a:   1\n"), ("g.yaml", "b:   2\n")];
    expect_written(
        &[],
        &["-i", "-e", "select(.b == 2)"],
        &files,
        &["", "b: 2\n"],
    )?;
    expect_written(
        &[],
        &["-i", "-e", "select(.a == 1)"],
        &files,
        &["a: 1\n", ""],
    )?;
    let three = [
        ("f.yaml", "a: 1\n"),
        ("g.yaml", "a: 2\n"),
        ("h.yaml", "a: 3\n"),
    ];
    expect_written(
        &[],
        &["-i", "-e", ".a == 2"],
        &three,
        &["false\n", "true\n", "false\n"],
    )?;
    // yq writes the one result, `b:   2` of the second file, into the first: `ea` does too.
    expect_written(
        &["ea"],
        &["-i", "-e", "select(.b == 2)"],
        &files,
        &["b: 2\n", "b:   2\n"],
    )
}

/// A file named twice is read the second time as the run would have written it, so its bytes after a
/// match are the ones written before #8171. yq reads it as it was both times.
#[test]
fn a_file_named_twice_is_read_back_as_written_8171() -> Result<()> {
    // `false` for the first reading; `true` for the second only if it reads that `false` back.
    for second in ["f.yaml", "./f.yaml"] {
        let got = run_naming(
            &[],
            &["-i", "-e", "(fi == 1) and (. == false)"],
            &[("f.yaml", "a:   1\n")],
            &["f.yaml", second],
        )?;
        assert_eq!((got.stderr.as_str(), got.code), ("", Some(0)), "{second}");
        assert_eq!(got.read("f.yaml")?, "true\n", "{second}");
    }
    let got = run_naming(
        &[],
        &["-i", "-e", ".z"],
        &[("f.yaml", "a:   1\n")],
        &["f.yaml", "f.yaml"],
    )?;
    assert_eq!((got.stderr.as_str(), got.code), (NO_MATCH, Some(1)));
    assert_eq!(got.read("f.yaml")?, "a:   1\n");
    Ok(())
}

/// yq writes nothing from a run that failed. The first file, which matched nothing, used to be
/// written before the second was read.
#[test]
fn a_later_failure_leaves_an_unmatched_file_alone_8171() -> Result<()> {
    const UNMATCHED: (&str, &str) = ("f.yaml", "a:   1\n");
    let cases: [(&[(&str, &str)], &str); 2] = [
        (&[UNMATCHED, ("g.yaml", "a: [\n")], "g.yaml"),
        (&[UNMATCHED], "missing.yaml"),
    ];
    for (files, second) in cases {
        for mode in MODES {
            let got = run_naming(mode, &["-i", "-e", ".z"], files, &["f.yaml", second])?;
            assert_eq!(got.code, Some(1), "{mode:?} {second}: {}", got.stderr);
            assert!(!got.stderr.contains("no matches found"), "{}", got.stderr);
            assert_eq!(got.read("f.yaml")?, UNMATCHED.1, "{mode:?} {second}");
        }
    }
    Ok(())
}

/// yq counts `False` and a custom tag over `false` as a match and writes the file; so does this since
/// #8181 (`tests/yq_cli/i8181.rs`), except where noted. succinctly's own, recorded in
/// docs/compliance/yq/limitations.md: under `ea -i`, and for an alias to `false`, `-e` here still
/// reads the value, reports no match and writes nothing, where yq writes `False`, `false` and `*x`.
#[test]
fn a_spelling_yq_alone_counts_as_a_match_is_not_written_8171() -> Result<()> {
    for (doc, want) in [("a: False\n", "False\n"), ("a: !x false\n", "false\n")] {
        expect_written(&[], &["-i", "-e", ".a"], &[("f.yaml", doc)], &[want])?;
        let got = run(&["ea"], &["-i", "-e", ".a"], &[("f.yaml", doc)])?;
        assert_eq!(
            (got.stderr.as_str(), got.code),
            (NO_MATCH, Some(1)),
            "{doc}"
        );
        assert_eq!(got.read("f.yaml")?, doc);
    }
    expect_untouched(&["-i", "-e", ".a"], &[("f.yaml", "b: &x false\na: *x\n")])?;
    Ok(())
}
