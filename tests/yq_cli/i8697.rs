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
fn a_collection_reached_through_chained_alias_keys_is_written_once_per_link_8697() -> Result<()> {
    let mut input = String::from("x1: &x1 [a]\n");
    for i in 2..=12 {
        input.push_str(&format!(
            "x{i}: &x{i} {{*x{p} : 1, z: {{*x{p} : 2}}}}\n",
            p = i - 1
        ));
    }
    input.push_str("b: {*x12 : 1}\n");
    let (out, code) = run_yq_stdin(".b", &input, &[])?;
    assert_eq!(code, 0, "{out}");
    // Written once per link, not 2^12 times over. `x1` holds no alias, so it is copied for both of
    // `x2`'s keys, and `x2` itself is written once.
    assert_eq!(out.matches("[a]").count(), 2, "{out}");
    assert!(out.len() < 600, "{} bytes: {out}", out.len());
    // And what it names reads back.
    let (back, code) = run_yq_stdin(".", &out, &["-o=json", "-I=0"])?;
    assert_eq!((back.trim_end(), code), (r#"{"":1}"#, 0), "{out}");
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
