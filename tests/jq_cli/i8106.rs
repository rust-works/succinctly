//! #8106: yq key renames no longer resolve slice descriptors, so jq's `?//` update over a slice is
//! what still spells a slice followed by more steps as plain paths (#3747, #3756). These pin that
//! route, past the slice, through a key the element has and through one it lacks. Every row is a
//! live jq 1.7.1 capture.

use anyhow::Result;

use crate::run_jq_full;

/// A key after a slice element names the element's member: it is updated in place.
#[test]
fn test_pattern_update_through_a_slice_then_a_key_8106() -> Result<()> {
    for (input, filter, want) in [
        (
            "[{\"a\":1},{\"a\":2}]",
            ".[0:1][].a |= (. as [$x] ?// $x | $x + 10)",
            "[{\"a\":11},{\"a\":2}]\n",
        ),
        (
            "[{\"a\":{\"b\":\"s\"}},{\"a\":1}]",
            ".[0:1][].a.b |= (. as [$x] ?// $x | $x + \"!\")",
            "[{\"a\":{\"b\":\"s!\"}},{\"a\":1}]\n",
        ),
    ] {
        let (out, _, code) = run_jq_full(&["-c", filter], Some(input))?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {input}");
    }
    Ok(())
}

/// A key the element lacks leaves the rest of the path with nothing under it. jq 1.7.1 raises
/// for both rows (the first with its own `?//` update message), and so does succinctly.
#[test]
fn test_pattern_update_through_a_slice_then_a_missing_key_8106() -> Result<()> {
    for (filter, want) in [
        (
            ".[0:1][].a.b.c |= (. as [$x] ?// $x | 9)",
            "Paths must be specified as an array",
        ),
        (
            ".[0:1][].a.b.c |= (. as [$x] ?// $x | if $x == null then error(\"e\") else 9 end)",
            "): e\n",
        ),
    ] {
        let (out, err, code) = run_jq_full(&["-c", filter], Some("[{\"a\":{}}]"))?;
        assert_eq!((out.as_str(), code), ("", 5), "{filter}");
        assert!(err.contains(want), "{filter}: {err}");
    }
    Ok(())
}
