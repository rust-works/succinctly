//! #8370: succinctly's own capacity/OOM-guard refusals in yq mode (`Cannot grow array`,
//! `eval: expressions nest more than 32 deep`, and `combinations` under `--jq-extensions`) are
//! tagged `ErrorKind::ResourceLimit` and uncatchable by `?` and `try ... catch`, while real yq's
//! own 10 MiB string-repeat cap remains catchable under `--jq-extensions`.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

#[test]
fn yq_capacity_refusals_are_uncatchable_8370() -> Result<()> {
    for (label, input, filter, want_err) in [
        (
            "array growth cap under try/catch",
            "a: []\n",
            r#"try (.a[536870912] = 1) catch "c""#,
            "Cannot grow array to 536870913 elements",
        ),
        (
            "array growth cap under inline ?",
            "a: []\n",
            ".a[536870912]? = 1",
            "Cannot grow array to 536870913 elements",
        ),
        (
            "eval nesting cap under try/catch",
            "s: \"eval(.s)\"\n",
            r#"try eval(.s) catch "c""#,
            "eval: expressions nest more than",
        ),
        (
            "eval nesting cap under ?",
            "s: \"eval(.s)\"\n",
            "eval(.s)?",
            "eval: expressions nest more than",
        ),
        (
            "combinations(1000) under try/catch",
            "[1, 2]\n",
            r#"try [combinations(1000)] catch "c""#,
            "Cannot allocate 2^1000 elements for combinations",
        ),
        (
            "combinations(1000) under ?",
            "[1, 2]\n",
            "[[combinations(1000)]?] | length",
            "Cannot allocate 2^1000 elements for combinations",
        ),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, input, &["-o", "json", "--jq-extensions"])?;
        assert_ne!(
            code, 0,
            "[{label}] `{filter}`: stdout={stdout:?} stderr={stderr:?}"
        );
        assert_eq!(stdout, "", "[{label}] `{filter}`");
        assert!(
            stderr.contains(want_err),
            "[{label}] `{filter}`: stderr={stderr:?} lacks {want_err:?}"
        );
    }

    // Real yq v4.53.3's explicit 10 MiB string-repeat cap is a reference runtime error, so it
    // stays catchable under `--jq-extensions`.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        r#"try ("ab" * 5242881) catch "caught""#,
        "null\n",
        &["-o", "json", "--jq-extensions"],
    )?;
    assert_eq!(code, 0, "stderr={stderr:?}");
    assert_eq!(stderr, "");
    assert_eq!(stdout.trim_end(), "\"caught\"");
    Ok(())
}
