//! #9314: metadata writes with a built target under `with`, `|=`, a pipe or a multi-output
//! branch, vivification of a `select`-filtered branch beside a built value, and right-hand side
//! checks on built targets. Every expected output was captured from yq v4.53.3 (except the
//! `--jq-extensions` `halt_error` check).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const INPUT: &str = "n: a\nm: ~\n";

/// (filter, stdout) on `INPUT`.
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    // Issue #9314 repros 1-5
    ("with(.m; (., {\"a\": 1}.a) style=\"double\")", "n: a\nm: \"~\"\n"),
    (".m |= ((., {\"a\": 1}.a) style=\"double\")", "n: a\nm: \"~\"\n"),
    ("(.n, ({\"a\": 1}, {\"a\": 2}).a) style=\"double\"", "n: \"a\"\nm: ~\n"),
    ("((.n, {\"a\": 1}.a) | .) style=\"double\"", "n: \"a\"\nm: ~\n"),
    ("((.zz | select(. == 1)), \"x\") style=\"double\"", "n: a\nm: ~\nzz: null\n"),
    // All metadata slots and `|=` across `with`, `|=`, multi-output built branch, and piped comma
    ("with(.m; (., {\"a\": 1}.a) tag=\"!x\")", "n: a\nm: !x ~\n"),
    ("with(.m; (., {\"a\": 1}.a) anchor=\"q\")", "n: a\nm: &q ~\n"),
    ("with(.m; (., {\"a\": 1}.a) line_comment=\"c\")", "n: a\nm: ~ # c\n"),
    ("with(.m; (., {\"a\": 1}.a) head_comment=\"c\")", "n: a\nm: ~\n# c\n"),
    ("with(.m; (., {\"a\": 1}.a) foot_comment=\"c\")", "n: a\nm: ~\n# c\n"),
    ("with(.m; (., {\"a\": 1}.a) style |= \"double\")", "n: a\nm: \"~\"\n"),
    ("(. | (.m | (., {\"a\": 1}.a))) style=\"double\"", "n: a\nm: \"~\"\n"),
    (".m |= ((., {\"a\": 1}.a) tag=\"!x\")", "n: a\nm: !x ~\n"),
    (".m |= ((., {\"a\": 1}.a) anchor=\"q\")", "n: a\nm: &q ~\n"),
    (".m |= ((., {\"a\": 1}.a) line_comment=\"c\")", "n: a\nm: ~ # c\n"),
    (".m |= ((., {\"a\": 1}.a) style |= \"double\")", "n: a\nm: \"~\"\n"),
    ("(.n, ({\"a\": 1}, {\"a\": 2}).a) tag=\"!x\"", "n: !x a\nm: ~\n"),
    ("(.n, ({\"a\": 1}, {\"a\": 2}).a) anchor=\"q\"", "n: &q a\nm: ~\n"),
    ("(.n, ({\"a\": 1}, {\"a\": 2}).a) line_comment=\"c\"", "n: a # c\nm: ~\n"),
    ("(.n, ({\"a\": 1}, {\"a\": 2}).a) head_comment=\"c\"", "n: a\n# c\nm: ~\n"),
    ("(.n, ({\"a\": 1}, {\"a\": 2}).a) foot_comment=\"c\"", "n: a\n# c\n\nm: ~\n"),
    ("((.n, {\"a\": 1}.a) | .) tag=\"!x\"", "n: !x a\nm: ~\n"),
    ("((.n, {\"a\": 1}.a) | .) anchor=\"q\"", "n: &q a\nm: ~\n"),
    ("((.n, {\"a\": 1}.a) | .) line_comment=\"c\"", "n: a # c\nm: ~\n"),
    ("((.n, {\"a\": 1}.a) | .) head_comment=\"c\"", "n: a\n# c\nm: ~\n"),
    ("((.n, {\"a\": 1}.a) | .) foot_comment=\"c\"", "n: a\n# c\n\nm: ~\n"),
    ("((.n, {\"a\": 1}.a) | .) style |= \"double\"", "n: \"a\"\nm: ~\n"),
    // Vivification, key/root/index targets, built no-ops, and branch-cap fallback
    ("((.zz | select(. == 1)), .n) style=\"double\"", "n: \"a\"\nm: ~\nzz: null\n"),
    ("((.zz | select(. == 1)) | .) style=\"double\"", "n: a\nm: ~\nzz: null\n"),
    ("with(.m; ((.zz | select(. == 1)), \"x\") style=\"double\")", "n: a\nm:\n  zz: null\n"),
    ("with(.zz; {\"a\": 1}.a style=\"double\")", "n: a\nm: ~\nzz: null\n"),
    ("(.zz // {\"a\": 1}.a) style=\"double\"", "n: a\nm: ~\nzz: null\n"),
    ("((.n, {\"a\": 1}.a) | key) line_comment=\"c\"", "n: a # c\nm: ~\n"),
    ("((., \"x\") | .) head_comment=\"c\"", "# c\nn: a\nm: ~\n"),
    ("(.n, ({\"a\": 1} + {\"b\": 2})[.n]) style=\"double\"", "n: \"a\"\nm: ~\n"),
    ("({\"a\": 1}.a) style |= \"double\"", INPUT),
    ("({\"a\": 1}.a) style |= .zz", INPUT),
    ("({\"a\": 1}.a) style = .zz", INPUT),
    ("([][]) style |= \"bogus\"", INPUT),
    ("(select(false) | (., [1][0])) style |= \"bogus\"", INPUT),
    ("explode(((.zz | select(. == 1)), \"x\"))", "n: a\nm: ~\nzz: null\n"),
    ("(.m | ((., .) | (., .) | (., .) | (., .) | (., .) | (., .) | (., .))) style=\"double\"", "n: a\nm: \"~\"\n"),
    ("(.m | (((., .) | (., .) | (., .) | (., .) | (., .) | (., .)), .)) style=\"double\"", "n: a\nm: \"~\"\n"),
];

/// (filter, substring of stderr) on `INPUT`.
#[rustfmt::skip]
const ERRORS: &[(&str, &str)] = &[
    // Issue #9314 repros 6-7
    ("({\"a\": 1}.a) style |= \"bogus\"", "unknown style bogus"),
    ("({\"a\": 1}.a) style = .n", "unknown style a"),
    // Built-target RHS validation and branch error propagation
    ("({\"a\": 1}.a) style |= .", "unknown style 1"),
    ("({\"a\": 1}.a) style |= tag", "unknown style !!int"),
    ("({\"a\": 1}.a) line_comment |= (select(tag == \"!!int\") | error(.))", "1"),
    ("({\"a\": 1}.a | key) line_comment = error(\"boom\")", "boom"),
    ("({\"a\": 1}.a | key) line_comment |= error(\"boom\")", "boom"),
    ("({\"a\": 1}.a) line_comment |= error(\"boom\")", "boom"),
    ("({\"a\": 1}.a) line_comment = error(\"boom\")", "boom"),
    ("((.zz | select(. == 1)), \"x\") style |= \"bogus\"", "unknown style bogus"),
    ("((.zz | select(. == 1)), \"x\") style = .n", "unknown style a"),
    ("([][]) style = .n", "unknown style a"),
    ("([] | .[]) style = .n", "unknown style a"),
    ("with(.n; ({\"a\": 1}.a) style = .)", "unknown style a"),
    (".n |= (({\"a\": 1}.a) style = .)", "unknown style a"),
    ("((.n, {\"a\": 1}.a) | .) style |= \"bogus\"", "unknown style bogus"),
    ("((.n, {\"a\": 1}.a) | .) style = .n", "unknown style a"),
    ("(.n, {\"a\": 1}.a) style |= .", "unknown style a"),
    ("(.n, {\"a\": 1}.a) line_comment |= (select(. == 1) | error(\"boom\"))", "boom"),
    ("((.n, {\"a\": 1}.a, error(\"boom\")) | .) style=\"double\"", "boom"),
    ("((.n, [1].x) | .) style=\"double\"", "Cannot index array with string \"x\""),
];

#[test]
fn metadata_writes_with_built_targets_9314() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    for (filter, message) in ERRORS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, INPUT, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(stderr.contains(message), "{filter}: {stderr}");
    }
    // Clearing comments under `with` / `|=` / piped comma beside a built target.
    let commented = "n: a # old\nm: ~ # oldm\n";
    #[rustfmt::skip]
    let clear_rows = [
        ("with(.m; (., {\"a\": 1}.a) comments=\"\")", "n: a # old\nm: ~\n"),
        (".m |= ((., {\"a\": 1}.a) comments=\"\")", "n: a # old\nm: ~\n"),
        ("((.n, {\"a\": 1}.a) | .) comments=\"\"", "n: a\nm: ~ # oldm\n"),
    ];
    for (filter, expected) in clear_rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, commented, &[])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
    }
    // A `|=` fails when a built target fails style validation even if the real target passes.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "(.n, {\"a\": \"bogus\"}.a) style |= .",
        "n: double\nm: ~\n",
        &[],
    )?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{stderr}");
    assert!(stderr.contains("unknown style bogus"), "{stderr}");
    // `explode` with built targets under `with`, pipes, and multi-output branches.
    let aliased = "a: &x 1\nn: *x\nm: *x\n";
    #[rustfmt::skip]
    let explode_rows = [
        ("with(.m; explode((., {\"a\": 1}.a)))", "a: &x 1\nn: *x\nm: 1\n"),
        ("explode(((.n, {\"a\": 1}.a) | .))", "a: &x 1\nn: 1\nm: *x\n"),
        ("explode((.n, ({\"a\": 1}, {\"a\": 2}).a))", "a: &x 1\nn: 1\nm: *x\n"),
        ("explode((.n, \"x\"))", "a: &x 1\nn: 1\nm: *x\n"),
    ];
    for (filter, expected) in explode_rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, aliased, &[])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
    }
    // Non-error escapes (`halt_error`) propagate out of branch-by-branch metadata evaluation.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "((.zz | select(. == 1)), halt_error(3)) style=\"double\"",
        INPUT,
        &["--jq-extensions"],
    )?;
    assert_eq!((stdout.as_str(), code), ("", 3), "{stderr}");
    Ok(())
}
