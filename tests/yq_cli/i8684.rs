//! #8684: an alias to an anchored flow collection used as a mapping key names that
//! collection, and a flow mapping writes its collection key as one. Expected values are
//! yq v4.53.3's.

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
fn alias_to_a_flow_collection_key_reads_the_collection_8684() -> Result<()> {
    assert_rows(
        ".b",
        JSON,
        &[
            ("a: {&k {x: 1} : 1}\nb: *k\n", "{\"x\":1}\n"),
            ("a: {&k [1] : 1}\nb: *k\n", "[1]\n"),
            ("a: {? &k [1] : 1}\nb: *k\n", "[1]\n"),
            ("a: {? &k [1] }\nb: *k\n", "[1]\n"),
            ("a: [&k [1]: 2]\nb: *k\n", "[1]\n"),
            ("a: [? &k {x: 1} : 2]\nb: *k\n", "{\"x\":1}\n"),
            ("a:\n  ? &k {x: 1}\n  : 1\nb: *k\n", "{\"x\":1}\n"),
            ("a:\n  ? &k [1, 2]\n  : 1\nb: *k\n", "[1,2]\n"),
            ("a:\n  &k [1]: 2\nb: *k\n", "[1]\n"),
            ("a:\n  !!seq &k [1]: 2\nb: *k\n", "[1]\n"),
            ("a:\n  - &k [1]: 2\nb: *k\n", "[1]\n"),
            ("&k [1]: 2\nb: *k\n", "[1]\n"),
            ("a: {&k {x: 1} : 1}\nb: {<<: *k}\n", "{\"x\":1}\n"),
        ],
    )?;
    assert_rows(
        ".b | alias",
        &[],
        &[
            ("a: {&k [1] : 1}\nb: *k\n", "k\n"),
            ("&k [1]: 2\nb: *k\n", "k\n"),
        ],
    )
}

#[test]
fn flow_mapping_writes_a_collection_key_8684() -> Result<()> {
    assert_rows(
        ".",
        &[],
        &[
            ("{[a]: v}\n", "{? [a] : v}\n"),
            ("{{x: 1}: v, b: 2}\n", "{? {x: 1} : v, b: 2}\n"),
            ("{[]: v, {}: w}\n", "{[]: v, {}: w}\n"),
            ("{&k [] : v}\n", "{&k []: v}\n"),
            ("{!t &k [a]: v}\n", "{? &k !t [a] : v}\n"),
            ("a: [{[1, [2]]: v}]\n", "a: [{? [1, [2]] : v}]\n"),
            (
                "a: {&k {x: 1} : 1}\nb: *k\n",
                "a: {? &k {x: 1} : 1}\nb: *k\n",
            ),
            ("a: [&k [1]: 2]\nb: *k\n", "a: [{? &k [1] : 2}]\nb: *k\n"),
        ],
    )
}

// `-S` sorts a mapping used as a key in a flow mapping, as it does in a block one.
#[test]
fn sorted_output_sorts_a_flow_collection_key_8684() -> Result<()> {
    assert_rows(
        ".",
        &["-S"],
        &[("{? {b: 1, a: 2} : v}\n", "{? {a: 2, b: 1} : v}\n")],
    )
}

// A merged collection key and an own alias to its anchor are one key, however the collection
// key was written, and so are an equal flow and block sequence.
#[test]
fn alias_key_overrides_a_merged_collection_key_8684() -> Result<()> {
    assert_rows(
        ".b",
        JSON,
        &[
            (
                "a: &a\n  ? &m {p: 1}\n  : x\nb:\n  <<: *a\n  *m : y\n",
                "{\"\":\"y\"}\n",
            ),
            (
                "a: &a {? &m [1] : x}\nb:\n  <<: *a\n  *m : y\n",
                "{\"\":\"y\"}\n",
            ),
            (
                "a: &a\n  &m [1]: x\nb:\n  <<: *a\n  *m : y\n",
                "{\"\":\"y\"}\n",
            ),
            (
                "a: &a\n  ? [1]\n  : x\nb:\n  <<: *a\n  ? - 1\n  : y\n",
                "{\"\":\"y\"}\n",
            ),
            (
                "a: &a\n  ? [[1]]\n  : x\nb:\n  <<: *a\n  ? - 1\n  : y\n",
                "{\"\":\"x\",\"\":\"y\"}\n",
            ),
        ],
    )
}
