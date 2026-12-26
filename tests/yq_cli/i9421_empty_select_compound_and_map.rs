//! #9421: compound assignments, later stages, and dotless indexes on empty-stage position reads
//! in tail writes (`with`, `|=`), `map_values`, `with_entries`, `map`, and positioned pipe stages.
//! Every row was captured live from pinned yq v4.53.3 (and `/usr/bin/jq` 1.7.1 for jq controls).

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};
use anyhow::Result;

const ONE: &str = r#"{"a":1}"#;
const TWO: &str = r#"{"a":1,"b":2}"#;
const JSON: &[&str] = &["-o=json", "-I=0"];

fn assert_writes(filter: &str, doc: &str, args: &[&str], expected: &str) -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
    assert_eq!(
        (out.trim_end(), err.as_str(), code),
        (expected, "", 0),
        "{filter}"
    );
    Ok(())
}

fn assert_raises(filter: &str, doc: &str, message: Option<&str>) -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, JSON)?;
    assert_eq!((out.as_str(), code), ("", 1), "{filter}\n{err}");
    if let Some(msg) = message {
        assert_eq!(err.trim_end(), format!("Error: {msg}"), "{filter}");
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
fn tail_write_compound_later_stage_and_index_9421() -> Result<()> {
    let rows: &[(&str, &str, &str)] = &[
        ("with(.a; . += (select(false) | key))", ONE, ONE),
        ("with(.a; . -= (select(false) | key))", ONE, ONE),
        ("with(.a; . *= (select(false) | key))", ONE, ONE),
        ("with(.a; . += (select(false) | key | .))", ONE, ONE),
        ("with(.a; . += (select(false) | [key][0]))", ONE, ONE),
        ("with(.a; . += (select(false) | [key] | length))", ONE, ONE),
        ("with(.a; . *= (select(false) | [key] | length))", ONE, r#"{"a":0}"#),
        (".a |= (. += (select(false) | key))", ONE, ONE),
        ("with(.a; with(.b; . += (select(false) | key)))", r#"{"a":{"b":1}}"#, r#"{"a":{"b":1}}"#),
        ("with(.a; . += (select(false) | 2))", ONE, r#"{"a":3}"#),
        ("with(.a; . = (select(false) | key | .))", ONE, ONE),
        ("with(.a; . = (select(false) | path | .))", ONE, ONE),
        ("with(.a; . = (select(false) | parent | .))", ONE, ONE),
        ("with(.a; . = (select(false) | parent(1) | .))", ONE, ONE),
        ("with(.a; . = (select(false) | key | length))", ONE, ONE),
        ("with(.a; . = (select(false) | key | upcase))", ONE, ONE),
        ("with(.a; . = (select(false) | 1 | key))", ONE, ONE),
        ("with(.a; . = (1 | select(false) | key))", ONE, ONE),
        (r#"with(.a; . = (select(false) | key + "x"))"#, ONE, ONE),
        (r#"with(.a; . = (select(false) | "x" + key))"#, ONE, ONE),
        (r#"with(.a; . = (select(false) | key == "a"))"#, ONE, ONE),
        (r#"with(.a; . = (select(false) | "a" == key))"#, ONE, r#"{"a":false}"#),
        (r#"with(.a; . = (select(false) | "k=\(key)"))"#, ONE, r#"{"a":"k="}"#),
        (r#"with(.a; . = (select(false) | key | "x"))"#, ONE, r#"{"a":"x"}"#),
        (".a |= (. = (select(false) | key | .))", ONE, ONE),
        ("with(.a; . = (select(false) | [key][0]))", ONE, ONE),
        ("with(.a; . = (select(false) | [key, path][0]))", ONE, ONE),
        ("with(.a; . = (select(false) | [parent][0]))", ONE, ONE),
        ("with(.a; . = (select(false) | path[0]))", ONE, ONE),
        (r#"with(.a; . = (select(false) | {"k": key}["k"]))"#, ONE, ONE),
        ("with(.a; . = (select(false) | [key][0] | 5))", ONE, r#"{"a":5}"#),
        ("with(.a; . = (select(false) | [key][1:]))", ONE, r#"{"a":[]}"#),
        ("with(.a; . = (select(false) | [key] | .[0]))", ONE, r#"{"a":null}"#),
        ("with(.a; . = [key][0])", ONE, r#"{"a":"a"}"#),
        (".a |= (. = (select(false) | [key][0]))", ONE, ONE),
        (r#"with(.a; . = (select(false) | (key // error("boom"))))"#, ONE, ONE),
        (r#"with(.a; . += (select(false) | (key // error("boom"))))"#, ONE, ONE),
        (r#"with(.a; . = (select(false) | [key, error("boom")][0]))"#, ONE, ONE),
        (r#"with(.a; . = (select(false) | (false and error("boom")) | key))"#, ONE, ONE),
    ];
    for (filter, doc, expected) in rows {
        assert_writes(filter, doc, JSON, expected)?;
    }
    assert_writes("with(.a; . += (select(false) | key))", "b: 1\n", &[], "b: 1\na: null")?;
    assert_writes("with(.a; . += (select(false) | key))", "a: 1 # keep\n", &[], "a: 1 # keep")?;
    assert_raises("with(.a; . = (select(false) | [key].a))", ONE, None)?;
    // Exits 1 in both succinctly and yq v4.53.3 (error text tracked separately under #8059).
    assert_raises("with(.a; . = (select(false) | key | error(.)))", ONE, None)
}

#[test]
#[rustfmt::skip]
fn map_values_and_with_entries_empty_select_writes_9421() -> Result<()> {
    let nested = r#"{"m":{"a":1,"b":2}}"#;
    let rows: &[(&str, &str, &str)] = &[
        ("map_values(. = (select(false) | key))", TWO, TWO),
        ("map_values(. += (select(false) | key))", TWO, TWO),
        ("map_values(. = (select(false) | key | .))", TWO, TWO),
        ("map_values(. = (select(false) | [key][0]))", TWO, TWO),
        ("map_values(. = (select(false) | [path][0]))", TWO, TWO),
        ("map_values(. = (select(false) | [key]))", TWO, r#"{"a":[],"b":[]}"#),
        ("map_values(. = (select(false) | [key] | .[0]))", TWO, r#"{"a":null,"b":null}"#),
        ("map_values(. = (select(false) | [key][0] | 5))", TWO, r#"{"a":5,"b":5}"#),
        ("map_values(. = (select(false) | (3 == key)))", TWO, r#"{"a":false,"b":false}"#),
        (r#"map_values(. = (select(false) | key + "x"))"#, TWO, TWO),
        (r#"map_values(. = (select(false) | "k=\(key)"))"#, TWO, r#"{"a":"k=","b":"k="}"#),
        ("map_values(. = (.yy // (select(false) | key)))", TWO, TWO),
        ("map_values(. = (.yy // (select(false) | 5)))", TWO, r#"{"a":5,"b":5}"#),
        ("map_values(. = (select(false) | key) | .)", TWO, TWO),
        (r#"map_values(. = (select(key == "a") | key))"#, TWO, r#"{"a":"a","b":2}"#),
        ("map_values(. = [key][0])", TWO, r#"{"a":"a","b":"b"}"#),
        (r#"map_values(. = (select(false) | (key // error("boom"))))"#, TWO, TWO),
        ("map_values(. += key)", TWO, r#"{"a":"1a","b":"2b"}"#),
        ("map_values(. = (select(false) | key))", "[1,2]", "[1,2]"),
        ("map_values(. += (select(false) | key))", "[1,2]", "[1,2]"),
        (".m |= map_values(. = (select(false) | key))", nested, nested),
        (".m |= map_values(. += (select(false) | key))", nested, nested),
        ("with_entries(.value = (select(false) | key))", TWO, TWO),
        ("with_entries(.value += (select(false) | key))", TWO, TWO),
        ("with_entries(.value = (select(false) | key | .))", TWO, TWO),
        ("with_entries(.value = (select(false) | [key][0]))", TWO, TWO),
        ("with_entries(.value = (select(false) | [path][0]))", TWO, TWO),
        ("with_entries(.value = (select(false) | [key]))", TWO, r#"{"a":[],"b":[]}"#),
        ("with_entries(.value = (select(false) | [key] | .[0]))", TWO, r#"{"a":null,"b":null}"#),
        ("with_entries(.value = (select(false) | (3 == key)))", TWO, r#"{"a":false,"b":false}"#),
        ("with_entries(.value = (.yy // (select(false) | key)))", TWO, TWO),
        ("with_entries(.key = (select(false) | key))", TWO, TWO),
        ("with_entries(.value = key)", TWO, r#"{"a":0,"b":1}"#),
        (".m |= with_entries(.value = (select(false) | key))", nested, nested),
        ("map(. = (select(false) | key))", TWO, "[1,2]"),
        ("map(. += (select(false) | key))", TWO, "[1,2]"),
        (".a | . = (select(false) | key)", ONE, "1"),
        (".a | . += (select(false) | key)", ONE, "1"),
    ];
    for (filter, doc, expected) in rows {
        assert_writes(filter, doc, JSON, expected)?;
    }
    for filter in [
        "map_values(. = (select(false) | error(key)))",
        "map_values(. = [select(false) | error(key) | 1])",
        r#"map_values(. = (select(false) | error(key + "x")))"#,
        "with_entries(.value = (select(false) | error(key)))",
        "with_entries(.value = [select(false) | error(key) | 1])",
    ] {
        assert_raises(filter, TWO, Some("aborted"))?;
    }
    assert_raises("map_values(. += (select(false) | (3 == key)))", TWO, None)
}

#[test]
#[rustfmt::skip]
fn jq_mode_controls_9421() -> Result<()> {
    for (filter, doc, expected) in [
        (".a |= (. += (select(false) | 1))", ONE, "{}"),
        (".a |= (. = (select(false) | [1][0]))", ONE, "{}"),
        (".a |= (. = [1][0])", ONE, ONE),
        (r#"map_values(. = (select(false) | "k"))"#, TWO, "{}"),
        ("map_values(. += (select(false) | 1))", TWO, "{}"),
        (r#"with_entries(.value = (select(false) | "k"))"#, TWO, "{}"),
    ] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, doc, &["-c"])?;
        assert_eq!((out.trim_end(), err.as_str(), code), (expected, "", 0), "{filter}");
    }
    Ok(())
}
