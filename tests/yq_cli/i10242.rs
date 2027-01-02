//! #10242: yq evaluates `contains`'s argument read-only, so a path to a key that is not there
//! yields no result. succinctly read it as `null`, and raised or answered `true`. Every expected
//! output was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "m: {x: {p: 1}, z: null, s: abc}\nn: null\n";

#[test]
fn contains_of_a_missing_key_yields_nothing_10242() -> Result<()> {
    for (filter, want) in [
        (".m | contains(.q)", ""),
        (".n | contains(.q)", ""),
        (".m | contains(.q?)", ""),
        (".m | contains(.s.q)", ""),
        (".m | contains(.x | .q)", ""),
        ("[.m | contains(.q)]", "[]\n"),
        (".m | contains(.x, .q)", "false\n"),
        (".m | contains(.q, .x)", "false\n"),
        (".m | contains(.x, .x.q)", "false\n"),
        (".n | contains(null)", "true\n"),
        (".m | contains({\"q\": 1})", "false\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn contains_of_an_explicit_null_still_errors_10242() -> Result<()> {
    for filter in [".m | contains(.z)", ".m | contains(.q, .z)"] {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}
