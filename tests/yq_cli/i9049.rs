//! `JOIN` with one argument is a parse error in yq mode, not a panic (#9049). yq v4.53.3 has
//! no `JOIN`; `succinctly yq --jq-extensions` parses it, and a call one argument short reached
//! `wrong_arity_or_expect` with the very `)` that was next, so the expected failure succeeded
//! and hit `unreachable!`.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

#[test]
fn join_with_the_wrong_arity_is_a_parse_error() -> Result<()> {
    for (filter, expected) in [
        ("JOIN(.)", "expected ';'"),
        ("JOIN(.;.;.;.;.)", "expected ')'"),
    ] {
        for args in [&["--jq-extensions"][..], &[]] {
            let (out, err, code) = run_yq_stdin_with_stderr(filter, "a: 1\n", args)?;
            assert_eq!((out.as_str(), code), ("", 1), "{filter} {args:?}: {err}");
            assert!(err.contains(expected), "{filter} {args:?}: {err}");
            assert!(!err.contains("panicked"), "{filter} {args:?}: {err}");
        }
    }
    Ok(())
}

#[test]
fn join_with_two_to_four_arguments_still_parses() -> Result<()> {
    for (filter, want) in [
        ("{} as $i | [1] | JOIN($i; tostring)", "[[1,null]]"),
        ("{} as $i | JOIN($i; 1; tostring)", "[1,null]"),
        ("{} as $i | JOIN($i; 1; tostring; length)", "2"),
    ] {
        let (out, err, code) =
            run_yq_stdin_with_stderr(filter, "a: 1\n", &["--jq-extensions", "-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (want, 0), "{filter}: {err}");
    }
    Ok(())
}
