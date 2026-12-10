//! #8623: `select(cond)` inside `path(...)` keeps the position it was given, once per truthy
//! output of `cond`. Expected rows are captured from `/usr/bin/jq` 1.7.1 (`-c`).

use anyhow::Result;

use crate::run_jq_full;

const ROWS: &[(&str, &str)] = &[
    ("[path(select(true)|.hit)]", "[[\"hit\"]]\n"),
    ("[path(select((true,true))|.m)]", "[[\"m\"],[\"m\"]]\n"),
    ("[path(select(false)|.m)]", "[]\n"),
    ("path(select(true)|.m)", "[\"m\"]\n"),
    ("[paths(type==\"number\")]", "[[\"z\"],[\"m\",\"q\"]]\n"),
    ("[path(.m|select(has(\"q\"))|.q)]", "[[\"m\",\"q\"]]\n"),
    (
        "[path(.. | select(type==\"number\"))]",
        "[[\"z\"],[\"m\",\"q\"]]\n",
    ),
    ("[path(select(.z==0) | .m, .z)]", "[[\"m\"],[\"z\"]]\n"),
];

#[test]
fn path_through_select_matches_jq_8623() -> Result<()> {
    for (program, expected) in ROWS {
        let (out, _err, code) = run_jq_full(&["-c", program], Some("{\"z\":0,\"m\":{\"q\":1}}"))?;
        assert_eq!((out.as_str(), code), (*expected, 0), "`{program}`");
    }
    Ok(())
}

/// The path produced before the condition's error is printed, then the error exits 5.
#[test]
fn an_error_in_the_condition_follows_the_paths_before_it_8623() -> Result<()> {
    let (out, _err, code) = run_jq_full(
        &["-c", r#"path(select((true, error("x")))|.m)"#],
        Some("{\"z\":0,\"m\":{\"q\":1}}"),
    )?;
    assert_eq!((out.as_str(), code), ("[\"m\"]\n", 5));
    let (out, _err, code) = run_jq_full(
        &["-c", r#"[path(select((false, error("x")))|.m)]"#],
        Some("{\"z\":0,\"m\":{\"q\":1}}"),
    )?;
    assert_eq!((out.as_str(), code), ("", 5));
    Ok(())
}
