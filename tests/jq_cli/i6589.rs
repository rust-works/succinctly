//! #6589: `--seq -s` beside a file that does not open. jq's reader opens the files in order and
//! reports a failure when it reaches that file, so a warning met in a file before it comes first.
//! Its main loop reads the whole slurp in one call, and stops at the first warning met once a file
//! has failed: the array is then lost, and nothing after that warning is read or reported. A
//! warning before every failure keeps the array. jq 1.7.1 also kept it when the only warning was
//! the EOF report it deferred past the array; jq 1.8.2 reports that warning while it reads, so the
//! array is lost there too. `succinctly jq` followed 1.8.2 from #7718 until #7987's step 10a read
//! `--seq -s` through the reader model, whose slurp loop is jq 1.7.1's. `-s` with a program that
//! reads `input` tripped a debug assertion over a lost array. Every row was captured from jq 1.7.1;
//! jq 1.8.2 agrees but for the two `gone`, `defer` rows.

use anyhow::Result;

use crate::run_jq_full;

#[test]
fn a_seq_slurp_reports_an_unopened_file_where_its_reader_reaches_it_6589() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let d = dir.path().to_string_lossy().into_owned();
    for (name, text) in [
        ("bad", "\u{1e}1\n\u{1e}{\"a\n\u{1e}2\n"),
        ("norsend", "\u{1e}7"),
        ("defer", "\u{1e}1{"),
        ("s2", "\u{1e}[1]\n\u{1e}[2]\n"),
        ("trunc", "\u{1e}{\"a\n"),
        ("endrs", "\u{1e}1\n\u{1e}{\"a\n\u{1e}"),
    ] {
        std::fs::write(dir.path().join(format!("{name}.json")), text)?;
    }
    std::fs::create_dir(dir.path().join("adir.json"))?;
    for (program, names, stdout, stderr, status) in [
        (".", &["bad", "gone"][..], "\u{1e}[1,2]\n", "jq: ignoring parse error: Truncated value at line 3, column 1\njq: error: Could not open file @DIR@/gone.json: No such file or directory\n", 2),
        (".", &["gone", "bad"][..], "", "jq: error: Could not open file @DIR@/gone.json: No such file or directory\njq: ignoring parse error: Truncated value at line 3, column 1\n", 2),
        (".", &["bad", "norsend", "gone"][..], "", "jq: ignoring parse error: Truncated value at line 3, column 1\njq: error: Could not open file @DIR@/gone.json: No such file or directory\njq: ignoring parse error: Potentially truncated top-level numeric value at EOF at line 4, column 2\n", 2),
        (".", &["gone", "bad", "gone2"][..], "", "jq: error: Could not open file @DIR@/gone.json: No such file or directory\njq: ignoring parse error: Truncated value at line 3, column 1\n", 2),
        (".", &["bad", "gone", "s2"][..], "\u{1e}[1,2,[1],[2]]\n", "jq: ignoring parse error: Truncated value at line 3, column 1\njq: error: Could not open file @DIR@/gone.json: No such file or directory\n", 2),
        ("input", &["bad", "gone"][..], "", "jq: ignoring parse error: Truncated value at line 3, column 1\njq: error: Could not open file @DIR@/gone.json: No such file or directory\njq: error (at @DIR@/gone.json:0): break\n", 2),
        ("[inputs]", &["bad", "gone"][..], "\u{1e}[]\n", "jq: ignoring parse error: Truncated value at line 3, column 1\njq: error: Could not open file @DIR@/gone.json: No such file or directory\n", 2),
        ("input_filename", &["bad", "gone"][..], "\u{1e}\"@DIR@/gone.json\"\n", "jq: ignoring parse error: Truncated value at line 3, column 1\njq: error: Could not open file @DIR@/gone.json: No such file or directory\n", 2),
        ("input", &["gone", "bad"][..], "", "jq: error: Could not open file @DIR@/gone.json: No such file or directory\njq: ignoring parse error: Truncated value at line 3, column 1\n", 2),
        (".", &["defer", "gone"][..], "", "jq: error: Could not open file @DIR@/gone.json: No such file or directory\njq: ignoring parse error: Unfinished JSON term at EOF at line 1, column 3\n", 2),
        // #7987 step 10a: the reader model's slurp loop returns the array before the end-of-input
        // check of the value the last byte completed, as jq 1.7.1's does, so the loop prints it and
        // stops (the failure is counted) before it would read the warning, and the program's `input`
        // raises it with the position lost. jq 1.8.2 meets the warning first and loses the array.
        (".", &["gone", "defer"][..], "\u{1e}[1]\n", "jq: error: Could not open file @DIR@/gone.json: No such file or directory\n", 2),
        ("input", &["gone", "defer"][..], "", "jq: error: Could not open file @DIR@/gone.json: No such file or directory\njq: error (at <unknown>): Unfinished JSON term at EOF at line 1, column 3\n", 2),
        // A fault met at the first byte of the file after the missing one comes after its failure,
        // and one met at the last byte of the file before it comes first.
        (".", &["trunc", "gone", "s2"][..], "", "jq: error: Could not open file @DIR@/gone.json: No such file or directory\njq: ignoring parse error: Truncated value at line 2, column 1\n", 2),
        (".", &["endrs", "gone", "s2"][..], "\u{1e}[1,[1],[2]]\n", "jq: ignoring parse error: Truncated value at line 3, column 1\njq: error: Could not open file @DIR@/gone.json: No such file or directory\n", 2),
        (".", &["bad", "adir", "s2"][..], "\u{1e}[1,2,[1],[2]]\n", "jq: ignoring parse error: Truncated value at line 3, column 1\njq: error: Is a directory\n", 2),
        // A last directory is read by the extra `input` a slurp makes, after the warnings and
        // the failures before it (#6604).
        ("input", &["bad", "gone", "adir"][..], "", "jq: ignoring parse error: Truncated value at line 3, column 1\njq: error: Could not open file @DIR@/gone.json: No such file or directory\njq: error: Is a directory\njq: error (at <unknown>): break\n", 2),
        ("[inputs]", &["bad", "gone", "adir"][..], "\u{1e}[]\n", "jq: ignoring parse error: Truncated value at line 3, column 1\njq: error: Could not open file @DIR@/gone.json: No such file or directory\njq: error: Is a directory\n", 2),
        ("input", &["s2", "adir"][..], "", "jq: error: Is a directory\njq: error (at <unknown>): break\n", 2),
        (".", &["bad", "gone", "adir"][..], "\u{1e}[1,2]\n", "jq: ignoring parse error: Truncated value at line 3, column 1\njq: error: Could not open file @DIR@/gone.json: No such file or directory\n", 2),
        (".", &["defer"][..], "\u{1e}[1]\n", "jq: ignoring parse error: Unfinished JSON term at EOF at line 1, column 3\n", 0),
    ] {
        let files: Vec<String> = names.iter().map(|name| format!("{d}/{name}.json")).collect();
        let mut args = vec!["--seq", "-c", "-s", program];
        args.extend(files.iter().map(String::as_str));
        let (out, err, code) = run_jq_full(&args, None)?;
        let expected = (stdout.replace("@DIR@", &d), stderr.replace("@DIR@", &d));
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected.0.as_str(), expected.1.as_str(), status),
            "{program} {names:?}"
        );
    }
    Ok(())
}
