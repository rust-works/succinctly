//! #6231: a literal-bound slice of an array is read where it stands in yq mode too, and answers
//! as before (captured from yq v4.53.3): the slice is a new block-style sequence, whatever
//! style the source had.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

#[test]
fn test_literal_array_slice_keeps_yq_answers_6231() -> Result<()> {
    for (filter, input, expected) in [
        (".c[0:2]", "c: [1, 2, 3]\n", "- 1\n- 2\n"),
        (".c[1:]", "c: [1, 2, 3]\n", "- 2\n- 3\n"),
        (".c[:-1]", "c:\n  - 1\n  - 2\n  - 3\n", "- 1\n- 2\n"),
        (".c[5:9]", "c: [1, 2, 3]\n", "[]\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

/// #8801: invalid double-quoted YAML escapes are rejected at parse time in yq mode, matching real
/// yq, so every slice over `- a`, `- "bad\x"`, `- 3`, `- 4` now exits 1 with empty stdout.
#[test]
fn test_array_slice_decodes_only_what_it_keeps_in_yq_mode_6231() -> Result<()> {
    let input = "- a\n- \"bad\\x\"\n- 3\n- 4\n";
    for filter in [".[:1]", ".[2:]", ".[1:2]", ".[:2]", ".[1:]"] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
        assert!(
            stderr.contains("found unknown escape character"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
