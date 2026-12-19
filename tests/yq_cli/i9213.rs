//! #9213: a comment under a root key with no value (`a:` / `# c1` / blank / `b: 1`) is read by yq
//! while it looks for the key's value, so it is the next key's head and the blank line under it is
//! dropped. `succinctly yq` kept the blank on `-P` and on every write (and so on `-i`); plain `.`
//! agreed already. Every row was captured from yq v4.53.3 as `yq -P .` and as `yq '.zzkey = 1'`.

use anyhow::Result;

use crate::run_yq_stdin;

fn check(input: &str, expected: &str) -> Result<()> {
    let (stdout, code) = run_yq_stdin(".", input, &["-P"])?;
    assert_eq!((stdout.as_str(), code), (expected, 0), "-P . of {input:?}");
    let (stdout, code) = run_yq_stdin(".zzkey = 1", input, &[])?;
    assert_eq!(
        (stdout.as_str(), code),
        (format!("{expected}zzkey: 1\n").as_str(), 0),
        ".zzkey = 1 of {input:?}"
    );
    Ok(())
}

#[test]
fn the_blank_under_a_comment_after_a_valueless_root_key_is_dropped_9213() -> Result<()> {
    check("a:\n# c1\n\nb: 1\n", "a:\n# c1\nb: 1\n")?;
    check("a:\n# c1\n# c2\n\nb: 1\n", "a:\n# c1\n# c2\nb: 1\n")?;
    check("a:   # lc\n# c1\n\nb: 1\n", "a: # lc\n# c1\nb: 1\n")
}

#[test]
fn a_property_on_the_valueless_key_does_not_change_it_9213() -> Result<()> {
    check("a: &x\n# c1\n\nb: 1\n", "a: &x\n# c1\nb: 1\n")?;
    // `-P` drops the tag with the rest of the presentation; a write keeps it.
    let input = "a: !!null\n# c1\n\nb: 1\n";
    let (stdout, code) = run_yq_stdin(".", input, &["-P"])?;
    assert_eq!((stdout.as_str(), code), ("a:\n# c1\nb: 1\n", 0));
    let (stdout, code) = run_yq_stdin(".zzkey = 1", input, &[])?;
    assert_eq!(
        (stdout.as_str(), code),
        ("a: !!null\n# c1\nb: 1\nzzkey: 1\n", 0)
    );
    Ok(())
}

#[test]
fn every_valueless_key_of_the_mapping_drops_it_9213() -> Result<()> {
    check(
        "x: 1\na:\n# c1\n\nb:\n# c2\n\nc: 3\n",
        "x: 1\na:\n# c1\nb:\n# c2\nc: 3\n",
    )
}

/// A key with a value keeps the blank under its foot, and so does a valueless key that is nested
/// with its comment at the margin.
#[test]
fn a_key_with_a_value_keeps_the_blank_9213() -> Result<()> {
    check("a: 1\n# c1\n\nb: 1\n", "a: 1\n# c1\n\nb: 1\n")?;
    check("a: ~\n# c1\n\nb: 1\n", "a: ~\n# c1\n\nb: 1\n")?;
    check("k:\n  a:\n# c1\n\nz: 1\n", "k:\n  a:\n# c1\n\nz: 1\n")
}
