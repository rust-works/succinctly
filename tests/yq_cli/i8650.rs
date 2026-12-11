//! #8650: widening `expr_is_inert` for jq mode must not treat yq's partial ordering comparisons
//! (`<`, `<=`, `>`, `>=`) as inert, because yq raises on mixed types (#5631, #8649). Equality and
//! `type` are total in yq. Expected results are from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

#[test]
fn yq_ordering_comparisons_under_truncating_map_still_raise_8650() -> Result<()> {
    let doc = "[1, \"x\", 3]\n";
    for filter in [
        "map(. < 2) | .[0]",
        "map(. <= 2) | .[0]",
        "map(. > 0) | .[0]",
        "map(. >= 0) | .[0]",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
        assert!(
            err.contains("not yet supported for comparison"),
            "{filter}: {err}"
        );
    }

    for (filter, expected) in [
        ("map(. == 1) | .[0]", "true\n"),
        ("map(. != 1) | .[0]", "false\n"),
        ("map(type) | .[0]", "\"!!int\"\n"),
        ("map(select(. == 1)) | .[0]", "1\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
