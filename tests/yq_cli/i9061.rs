//! #9061: yq has `error(msg)` and `explode(f)` but refuses both names without an argument, so
//! jq's zero-argument builtins need `--jq-extensions`, as bare `env` does (#5444).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

#[test]
fn a_bare_error_or_explode_is_refused_at_parse() -> Result<()> {
    for filter in [
        "error",
        "explode",
        ".a | error",
        ".a | explode",
        ".a // error",
        "[.a | explode]",
        "explode?",
        // A `def` named in a comment or a string is no definition.
        ".a // error # def error",
        ".a // explode # def explode",
        "\"def error\" | error",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "a: x\n", &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(
            err.contains("is not part of yq's syntax"),
            "{filter}: {err}"
        );
    }
    Ok(())
}

#[test]
fn the_extensions_flag_brings_the_zero_argument_forms_back() -> Result<()> {
    let (out, err, code) =
        run_yq_stdin_with_stderr(".a | explode", "a: x\n", &["--jq-extensions"])?;
    assert_eq!((out.as_str(), code), ("- 120\n", 0), "{err}");

    let (_, err, code) = run_yq_stdin_with_stderr(".a | error", "a: x\n", &["--jq-extensions"])?;
    assert_eq!(code, 1);
    assert!(err.contains('x'), "{err}");
    Ok(())
}

#[test]
fn the_forms_with_an_argument_are_still_yqs() -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(".a // error(\"gone\")", "a: x\n", &[])?;
    assert_eq!((out.as_str(), code), ("x\n", 0), "{err}");

    let (out, err, code) = run_yq_stdin_with_stderr("explode(.)", "a: &n 1\nb: *n\n", &[])?;
    assert_eq!((out.as_str(), code), ("a: 1\nb: 1\n", 0), "{err}");
    Ok(())
}
