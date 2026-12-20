//! #9391: `SRC as $z ireduce (INIT; UPDATE)` over a source with no node printed nothing where UPDATE
//! reads the node of `$z` (`$z | tag`, `$z | path`). Such a fold has nothing to fold, so it answers
//! INIT. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = r#"{"a":{"n":1},"b":{"m":2},"l":[5,6]}"#;

#[rustfmt::skip]
const EMPTY: &[(&str, &str)] = &[
    (r#".a | (.zz[] as $z ireduce (0; $z | tag))"#, "0\n"),
    (r#"(.a.zz[] as $z ireduce (0; $z | tag))"#, "0\n"),
    (r#".a | (.zz[] as $z ireduce (0; $z | path))"#, "0\n"),
    (r#"(select(false) as $z ireduce (7; $z | key))"#, "7\n"),
    (r#"([][] as $z ireduce (7; $z | line))"#, "7\n"),
    (r#"((.l[] | select(. == 9)) as $z ireduce (7; $z | path | length))"#, "7\n"),
    (r#"((.zz[] | .k) as $z ireduce (7; $z | key))"#, "7\n"),
    (r#"(.zz[] as $z ireduce (.a; $z | key))"#, "{\"n\":1}\n"),
    (r#"(.zz[] as $z ireduce ({}; . * {"k": ($z | key)}))"#, "{}\n"),
    (r#"((.a | keys | .[5:] | .[]) as $z ireduce (0; $z | key))"#, "0\n"),
];

#[rustfmt::skip]
const PLACES: &[(&str, &str)] = &[
    (r#".q = (.zz[] as $z ireduce (0; $z | tag))"#, "{\"a\":{\"n\":1},\"b\":{\"m\":2},\"l\":[5,6],\"q\":0}\n"),
    (r#".a |= (.zz[] as $z ireduce (0; $z | tag))"#, "{\"a\":0,\"b\":{\"m\":2},\"l\":[5,6]}\n"),
    (r#"[.zz[] as $z ireduce (0; $z | tag)]"#, "[0]\n"),
    (r#"{"k": (.zz[] as $z ireduce (0; $z | tag))}"#, "{\"k\":0}\n"),
    (r#".l[] | (.zz[]? as $z ireduce (0; $z | tag))"#, "0\n0\n"),
    (r#".l | map(.zz[]? as $z ireduce (0; $z | tag))"#, "[0,0]\n"),
    (r#"(.zz[] as $z ireduce (0; $z | tag)) + 1"#, "1\n"),
];

#[rustfmt::skip]
const NOT_EMPTY: &[(&str, &str)] = &[
    (r#"((select(false) | 3) as $z ireduce (7; $z | tag))"#, "\"!!int\"\n"),
    (r#"((select(false) | [3]) as $z ireduce (7; $z | tag))"#, "\"!!seq\"\n"),
    (r#"((select(false) | 3 | select(. == 9)) as $z ireduce (7; $z | tag))"#, "7\n"),
    (r#"((.zz[], 3) as $z ireduce (7; $z | tag))"#, "\"!!int\"\n"),
    (r#"(.l[] as $z ireduce (0; . + ($z | key)))"#, "1\n"),
    (r#"(.zz as $z ireduce (0; $z | path))"#, "[\"zz\"]\n"),
];

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}\n{stderr}"
        );
    }
    Ok(())
}

#[test]
fn a_fold_over_no_node_answers_init_where_it_reads_the_node_9391() -> Result<()> {
    check(EMPTY)
}

#[test]
fn so_does_one_in_a_write_a_collection_or_an_operand_9391() -> Result<()> {
    check(PLACES)
}

/// A source that answers over an empty context, and one with nodes, fold as before.
#[test]
fn a_source_that_answers_something_is_folded_9391() -> Result<()> {
    check(NOT_EMPTY)
}
