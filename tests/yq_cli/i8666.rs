//! #8666: node properties before an explicit flow key (`{? &k {x: 1} : 1}`). Expected values
//! are yq v4.53.3's.
//!
//! #8991: where yq writes an untagged empty value inside a flow collection as `''`, a row here
//! holds `null`, on purpose (ADR-0018 rule 4(b)).

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

fn assert_rows(filter: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    for &(input, want) in rows {
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "input {input:?}");
    }
    Ok(())
}

#[test]
fn property_before_a_collection_key_8666() -> Result<()> {
    assert_rows(
        ".a",
        JSON,
        &[
            ("a: {? &k {x: 1} : 1}\n", "{\"\":1}\n"),
            ("a: {? !!map {x: 1} : 1}\n", "{\"\":1}\n"),
            ("a: {? &k [1] : 1}\n", "{\"\":1}\n"),
            ("a: [? &k {x: 1} : 1]\n", "[{\"\":1}]\n"),
            ("a: [? !!seq [1] : 1]\n", "[{\"\":1}]\n"),
            ("a: {? &k\n {x: 1} : 1}\n", "{\"\":1}\n"),
            ("a: {? &k # c\n {x: 1} : 1}\n", "{\"\":1}\n"),
        ],
    )
}

#[test]
fn anchor_on_a_scalar_key_is_registered_8666() -> Result<()> {
    assert_rows(
        ".",
        JSON,
        &[
            (
                "a: {? &k x : 1}\nb: *k\n",
                "{\"a\":{\"x\":1},\"b\":\"x\"}\n",
            ),
            (
                "a: {? &k \"x\" : 1}\nb: *k\n",
                "{\"a\":{\"x\":1},\"b\":\"x\"}\n",
            ),
            (
                "a: [? &k 'x' : 1]\nb: *k\n",
                "{\"a\":[{\"x\":1}],\"b\":\"x\"}\n",
            ),
            (
                "a: {? !!str &k 1 : 2}\nb: *k\n",
                "{\"a\":{\"1\":2},\"b\":\"1\"}\n",
            ),
            (
                "a: {? &k !!str 1 : 2}\nb: *k\n",
                "{\"a\":{\"1\":2},\"b\":\"1\"}\n",
            ),
            (
                "a: {? &k\n x : 1}\nb: *k\n",
                "{\"a\":{\"x\":1},\"b\":\"x\"}\n",
            ),
            // The key is empty: the anchor names a null.
            ("a: {? &k : 1}\nb: *k\n", "{\"a\":{\"\":1},\"b\":null}\n"),
            ("a: [? &k : 1]\nb: *k\n", "{\"a\":[{\"\":1}],\"b\":null}\n"),
            (
                "a: {? &k , z: 1}\nb: *k\n",
                "{\"a\":{\"\":null,\"z\":1},\"b\":null}\n",
            ),
            ("a: {? &k }\nb: *k\n", "{\"a\":{\"\":null},\"b\":null}\n"),
            ("a: [? &k ]\nb: *k\n", "{\"a\":[{\"\":null}],\"b\":null}\n"),
        ],
    )?;
    assert_rows(
        ".",
        &[],
        &[
            ("a: {? &k x : 1}\nb: *k\n", "a: {&k x: 1}\nb: *k\n"),
            (
                "a: {? &k !!str 1 : 2}\nb: *k\n",
                "a: {&k !!str 1: 2}\nb: *k\n",
            ),
        ],
    )
}

#[test]
fn comment_between_a_property_and_its_key_8666() -> Result<()> {
    // The comment is not the key's text, whether or not a key follows it.
    assert_rows(
        ".",
        JSON,
        &[
            (
                "a: {? &k # c\n x : 1}\nb: *k\n",
                "{\"a\":{\"x\":1},\"b\":\"x\"}\n",
            ),
            (
                "a: {? &k # c\n }\nb: *k\n",
                "{\"a\":{\"\":null},\"b\":null}\n",
            ),
            (
                "a: [? &k # c\n : 1]\nb: *k\n",
                "{\"a\":[{\"\":1}],\"b\":null}\n",
            ),
            ("a: {? !!str # c\n }\n", "{\"a\":{\"\":null}}\n"),
        ],
    )?;
    // The default output once carried the comment inside the braces (`{&k # c : ''}`),
    // which does not read back. yq prints the same text followed by `# c`.
    assert_rows(
        ".",
        &[],
        &[
            ("a: {?\n  &k # c\n  }\n", "a: {&k '': null}\n"),
            ("a: [?\n  &k # c\n  ]\n", "a: [{&k '': null}]\n"),
        ],
    )
}

#[test]
fn alias_as_an_explicit_flow_key_8666() -> Result<()> {
    assert_rows(
        ".",
        JSON,
        &[
            ("x: &x 1\na: {? *x : 2}\n", "{\"x\":1,\"a\":{\"1\":2}}\n"),
            ("x: &x 1\na: [? *x : 2]\n", "{\"x\":1,\"a\":[{\"1\":2}]}\n"),
            (
                "x: &x k\na: {? *x , z: 1}\n",
                "{\"x\":\"k\",\"a\":{\"k\":null,\"z\":1}}\n",
            ),
            (
                "x: &x k\na: {? *x }\n",
                "{\"x\":\"k\",\"a\":{\"k\":null}}\n",
            ),
        ],
    )?;
    assert_rows(
        ".",
        &[],
        &[("x: &x 1\na: {? *x : 2}\n", "x: &x 1\na: {*x: 2}\n")],
    )
}

#[test]
fn explicit_flow_key_refusals_8666() -> Result<()> {
    // yq refuses a property on an alias, and an alias that names nothing.
    for input in [
        "x: &x 1\na: {? &k *x : 1}\n",
        "x: &x 1\na: [? !!str *x : 1]\n",
        "a: {? *nope : 1}\n",
    ] {
        let (out, code) = run_yq_stdin(".", input, JSON)?;
        assert_eq!((out.as_str(), code), ("", 1), "input {input:?}");
    }
    Ok(())
}
