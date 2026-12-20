//! #9391: `SRC as $z ireduce (INIT; UPDATE)` over a source with no node printed nothing where UPDATE
//! reads the node of `$z` (`$z | tag`, `$z | path`). Such a fold has nothing to fold, so it answers
//! INIT. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = r#"{"a":{"n":1},"b":{"m":2},"l":[5,6]}"#;

#[rustfmt::skip]
const EMPTY: &[(&str, &str)] = &[
    (".a | (.zz[] as $z ireduce (0; $z | tag))", "0\n"),
    ("(.a.zz[] as $z ireduce (0; $z | tag))", "0\n"),
    (".a | (.zz[] as $z ireduce (0; $z | path))", "0\n"),
    ("(select(false) as $z ireduce (7; $z | key))", "7\n"),
    ("([][] as $z ireduce (7; $z | line))", "7\n"),
    ("((.l[] | select(. == 9)) as $z ireduce (7; $z | path | length))", "7\n"),
    ("((.zz[] | .k) as $z ireduce (7; $z | key))", "7\n"),
    ("(.zz[] as $z ireduce (.a; $z | key))", "{\"n\":1}\n"),
    (r#"(.zz[] as $z ireduce ({}; . * {"k": ($z | key)}))"#, "{}\n"),
    ("((.a | keys | .[5:] | .[]) as $z ireduce (0; $z | key))", "0\n"),
];

#[rustfmt::skip]
const PLACES: &[(&str, &str)] = &[
    (".q = (.zz[] as $z ireduce (0; $z | tag))", "{\"a\":{\"n\":1},\"b\":{\"m\":2},\"l\":[5,6],\"q\":0}\n"),
    (".a |= (.zz[] as $z ireduce (0; $z | tag))", "{\"a\":0,\"b\":{\"m\":2},\"l\":[5,6]}\n"),
    ("[.zz[] as $z ireduce (0; $z | tag)]", "[0]\n"),
    (r#"{"k": (.zz[] as $z ireduce (0; $z | tag))}"#, "{\"k\":0}\n"),
    (".l[] | (.zz[]? as $z ireduce (0; $z | tag))", "0\n0\n"),
    (".l | map(.zz[]? as $z ireduce (0; $z | tag))", "[0,0]\n"),
    ("(.zz[] as $z ireduce (0; $z | tag)) + 1", "1\n"),
];

#[rustfmt::skip]
const NOT_EMPTY: &[(&str, &str)] = &[
    ("((select(false) | 3) as $z ireduce (7; $z | tag))", "\"!!int\"\n"),
    ("((select(false) | [3]) as $z ireduce (7; $z | tag))", "\"!!seq\"\n"),
    ("((select(false) | 3 | select(. == 9)) as $z ireduce (7; $z | tag))", "7\n"),
    ("((.zz[] | 1 | select(false) | 2) as $z ireduce ([]; . + [$z | tag]))", "[\"!!int\"]\n"),
    ("((select(false) | 1 | select(. == 9) | [2]) as $z ireduce ([]; $z | tag))", "\"!!seq\"\n"),
    ("((.zz[] | [.] | select(false) | 2) as $z ireduce ([]; $z | tag))", "\"!!int\"\n"),
    ("((.zz[] | 1 | select(false) | 2 | select(false) | \"x\") as $z ireduce ([]; $z | tag))", "\"!!str\"\n"),
    ("((.zz[] | 1 | select(false) | 2 | select(false)) as $z ireduce (7; $z | tag))", "7\n"),
    ("((.zz[] | 1 | select(false) | 2 | . + 1) as $z ireduce (0; . + $z + ($z | tag | length)))", "8\n"),
    ("(.a | ((.zz[] | 1 | select(false) | [3, 4] | .[]) as $z ireduce ([]; . + [$z | tag])))", "[]\n"),
    ("((.zz[], 3) as $z ireduce (7; $z | tag))", "\"!!int\"\n"),
    ("(.l[] as $z ireduce (0; . + ($z | key)))", "1\n"),
    ("(.zz as $z ireduce (0; $z | path))", "[\"zz\"]\n"),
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
