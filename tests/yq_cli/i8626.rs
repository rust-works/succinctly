//! An alias written under a bare `-` of a `<<` sequence (on the next line) is a merge source like
//! any other (#8626): it merged nothing, so lookups answered `null`. Output is from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "m: &m {p: 1, q: 2}\nn: &n {r: 3}\na:\n  <<:\n  - *n\n  -\n    *m\n  w: 4\n";

#[test]
fn a_bare_dash_alias_is_merged() -> Result<()> {
    for (filter, want) in [
        (".a", r#"{"p":1,"q":2,"r":3,"w":4}"#),
        (".a.p", "1"),
        (".a | length", "2"),
    ] {
        let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (want, 0), "{filter}");
    }
    let spec = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];
    let (out, code) = run_yq_stdin(".a.p", DOC, spec)?;
    assert_eq!((out.as_str(), code), ("1\n", 0));
    Ok(())
}
