//! #9190: a repeated mapping key keeps its earlier entries (ADR-0027), and yq prints everything
//! under each of them as written. On the routes that hold a `CommentTree` (`-P`, a write and so
//! `-i`) `succinctly yq` kept only the earlier entry's own spelling, and printed its members
//! plain: a comment, a quote style or a block-sequence item's trailing comment under it was
//! dropped. Every row below was captured from yq v4.53.3, as `yq -P .` and as `yq '.zzkey = 1'`.

use anyhow::Result;

use crate::run_yq_stdin;

/// `-P .` prints the document as it came, and a write adds `zzkey: 1` after it.
fn check_unchanged(input: &str) -> Result<()> {
    let (stdout, code) = run_yq_stdin(".", input, &["-P"])?;
    assert_eq!((stdout.as_str(), code), (input, 0), "-P . of {input:?}");
    let (stdout, code) = run_yq_stdin(".zzkey = 1", input, &[])?;
    assert_eq!(
        (stdout.as_str(), code),
        (format!("{input}zzkey: 1\n").as_str(), 0),
        ".zzkey = 1 of {input:?}"
    );
    Ok(())
}

#[test]
fn a_comment_between_the_members_of_a_shadow_is_kept_9190() -> Result<()> {
    check_unchanged("t:\n  p: x\n  # c1\n  image: y\nt: 5\n")
}

#[test]
fn a_members_trailing_comment_in_a_shadow_is_kept_9190() -> Result<()> {
    check_unchanged("t:\n  b: 1 # lc\nt: 2\n")?;
    check_unchanged("t:\n  - 1 # one\n  - 2\nt: 2\n")
}

#[test]
fn a_members_quote_style_in_a_shadow_is_kept_9190() -> Result<()> {
    check_unchanged("t:\n  a: \"q\"\n  b: 's'\nt: 2\n")
}

#[test]
fn presentation_deep_in_a_shadow_is_kept_9190() -> Result<()> {
    check_unchanged("t:\n  a:\n    # deep\n    b: 1 # d2\n    c: \"z\"\nt: 2\nu: 1\n")
}

/// The live entry and a shadow each print their own presentation.
#[test]
fn the_live_entry_and_its_shadow_keep_their_own_9190() -> Result<()> {
    check_unchanged("t:\n  a: 'x' # one\nt:\n  a: \"y\" # two\n")
}

/// Three entries of one key, each with a different member comment.
#[test]
fn every_shadow_of_a_key_prints_its_own_9190() -> Result<()> {
    check_unchanged("t:\n  a: 1 # first\nt:\n  b: 2 # second\nt:\n  c: 3 # third\n")
}

/// Since #5426, an anchor and its alias inside a shadow are kept and checked by the soundness
/// pass in printed order, matching yq v4.53.3.
#[test]
fn an_anchor_in_a_shadow_is_kept_9190() -> Result<()> {
    check_unchanged("t:\n  a: &x 1 # c\n  b: *x\nt: 2\n")
}
