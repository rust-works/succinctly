//! #5429: yq's `+` over a mapping that repeats a key (ADR-0027) writes the right node over the
//! key's *first* entry and leaves the last one as written. The last entry used to take the right
//! node's tree, so `.a + .b` printed `k: !!str 2 # bee` for an untouched `2`, which reads back as
//! a string. Every output below is captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// Run every `(filter, want)` row over `input`; the row names the filter in its failure message.
fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "`{filter}`");
    }
    Ok(())
}

#[test]
fn test_plus_over_a_repeated_key_keeps_the_last_entry_as_written_5429() -> Result<()> {
    check(
        "a:\n  k: 1 # first\n  k: 2 # second\nb:\n  k: !!str 5 # bee\n",
        &[(".a + .b", "k: !!str 5 # bee\nk: 2 # second\n")],
    )?;
    check(
        "a:\n  k: 1\n  k: !!str 2 # second\nb:\n  k: 7\n",
        &[(".a + .b", "k: 7\nk: !!str 2 # second\n")],
    )?;
    check(
        "a:\n  k: !!str 1 # first\n  k: 2\nb:\n  k: 7 # bee\n",
        &[(".a + .b", "k: 7 # bee\nk: 2\n")],
    )?;
    check(
        "a:\n  k: ~\n  k: 2\nb:\n  k: 7\n",
        &[(".a + .b", "k: 7\nk: 2\n")],
    )?;
    check(
        "k: 1 # first\nj: 0\nk: 2 # second\n",
        &[(". + {\"k\": 5}", "k: 5\nj: 0\nk: 2 # second\n")],
    )?;
    check(
        "k: !!str 1 # first\nj: 0\nk: 2\n",
        &[(". + {\"k\": 5}", "k: 5\nj: 0\nk: 2\n")],
    )
}
