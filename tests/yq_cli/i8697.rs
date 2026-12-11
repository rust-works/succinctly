//! An alias used as a key, naming a collection whose anchor is not in the result, is written as the
//! collection key it names (#8697). yq writes `*k` there, which cannot be read back.

use crate::run_yq_stdin;
use anyhow::Result;

#[test]
fn an_alias_key_naming_a_collection_outside_the_result_is_that_collection_key_8697() -> Result<()> {
    for (input, want) in [
        ("a: &k [x]\nb: {*k : 2}\n", "{? [x] : 2}\n"),
        ("a: &k [x]\nb:\n  *k : 2\n  z: 3\n", "? [x]\n: 2\nz: 3\n"),
        ("a: &k\n  - x\n  - y\nb: {*k : 2}\n", "{? [x, y] : 2}\n"),
        ("a: &k\n  m: 1\nb:\n  *k : 2\n", "? m: 1\n: 2\n"),
        ("a: &k\n  m: 1\nb:\n- *k : 2\n", "- ? m: 1\n  : 2\n"),
        ("a: &k !!seq [x]\nb:\n  *k : 2\n", "? !!seq [x]\n: 2\n"),
        ("a: &k []\nb:\n  *k : 2\n", "[]: 2\n"),
    ] {
        let (out, code) = run_yq_stdin(".b", input, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn an_alias_key_whose_anchor_is_in_the_result_stays_an_alias_8697() -> Result<()> {
    for input in ["a: &k [x]\nb: {*k: 2}\n", "a: &k [x]\nb:\n  *k : 2\n"] {
        let (out, code) = run_yq_stdin(".", input, &[])?;
        assert_eq!((out.as_str(), code), (input, 0), "{input:?}");
    }
    Ok(())
}
