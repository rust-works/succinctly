//! #9419: `ireduce` over an empty source whose later stage reads `key`, `path`, or `parent` folds
//! what that stage answers instead of returning INIT. Every expected output was captured live from
//! yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = r#"{"a":{"n":1},"b":{"c":2},"l":[5,6]}"#;

#[rustfmt::skip]
const REPRO: &[(&str, &str)] = &[
    ("(.zz[] | 1 | [key]) as $z ireduce ([]; $z | tag)", "\"!!seq\""),
    (r#"(.zz[] | 1 | "k=\(key)") as $z ireduce ([]; $z | tag)"#, "\"!!str\""),
    ("(.zz[] | [key] | .[0]) as $z ireduce ([]; $z | tag)", "\"!!null\""),
    ("(.zz[] | 1 | [key]) as $z ireduce (7; $z)", "[]"),
    (r#"(.zz[] | 1 | "k=\(key)") as $z ireduce (7; $z)"#, "\"k=\""),
    ("(.zz[] | [key] | .[0]) as $z ireduce (7; $z)", "null"),
];

#[rustfmt::skip]
const LATER_POSITION_READS: &[(&str, &str)] = &[
    ("(.zz[] | 1 | key) as $z ireduce (7; $z | tag)", "7"),
    ("(.zz[] | 1 | parent) as $z ireduce (7; $z | tag)", "7"),
    ("(.zz[] | 1 | path) as $z ireduce (7; $z)", "[]"),
    ("(.zz[] | 1 | path) as $z ireduce (7; $z | tag)", "\"!!seq\""),
    ("(.zz[] | 1 | [parent]) as $z ireduce (7; $z | tag)", "\"!!seq\""),
    ("(.zz[] | 1 | [path]) as $z ireduce (7; $z)", "[[]]"),
    ("(.zz[] | 1 | [key, 2]) as $z ireduce (7; $z)", "[2]"),
    ("(.zz[] | 1 | [key, 2]) as $z ireduce (7; $z | tag)", "\"!!seq\""),
    (r#"(.zz[] | 1 | {"k": key}) as $z ireduce (7; $z | tag)"#, "7"),
    (r#"(.zz[] | 1 | {"k": [key]}) as $z ireduce (7; $z)"#, r#"{"k":[]}"#),
    (r#"(.zz[] | 1 | {"k": path}) as $z ireduce (7; $z | tag)"#, "\"!!map\""),
    ("(.zz[] | 1 | (key, 2)) as $z ireduce (7; $z | tag)", "\"!!int\""),
    ("(.zz[] | 1 | (key // 2)) as $z ireduce (7; $z | tag)", "\"!!int\""),
    ("(.zz[] | 1 | (path | length)) as $z ireduce (7; $z | tag)", "\"!!int\""),
    ("(.zz[] | [key][0]) as $z ireduce (7; $z | tag)", "7"),
    ("(.zz[] | [key][0] | 3) as $z ireduce (7; $z | tag)", "\"!!int\""),
    ("(.zz[] | 1 | [key][0]) as $z ireduce (7; $z | tag)", "\"!!null\""),
    ("(.zz[] | [key] | .[0] | key) as $z ireduce (7; $z | tag)", "\"!!int\""),
    ("(.zz[] | [key] | .[0]) as $z ireduce (7; $z | key)", "0"),
    ("(.zz[] | [key] | .[0]) as $z ireduce (7; $z | path)", "[0]"),
    ("(.zz[] | 1 | [key]) as $z ireduce (7; $z | path)", "[]"),
    (r#"(.zz[] | 1 | "k=\(key)") as $z ireduce (7; $z | path)"#, "[]"),
];

#[rustfmt::skip]
const CHAINED_AND_COMPOUND: &[(&str, &str)] = &[
    ("(.zz[] | 1 | key | 2) as $z ireduce (7; $z | tag)", "\"!!int\""),
    ("(.zz[] | 1 | key | [key]) as $z ireduce (7; $z | tag)", "\"!!seq\""),
    (r#"(.zz[] | 1 | key | "k=\(key)") as $z ireduce (7; $z | tag)"#, "\"!!str\""),
    ("(.zz[] | 1 | key | 2 | key) as $z ireduce (7; $z | tag)", "7"),
    ("(.zz[] | 1 | select(true) | key) as $z ireduce (7; $z | tag)", "7"),
    ("(.a | 1 | .zz[]?) as $z ireduce (7; $z | tag)", "7"),
    ("(.zz[] | 1 | select(false) | 2 | key | 3) as $z ireduce (7; $z | tag)", "\"!!int\""),
    ("(.zz[] | 1 | [key] | select(false) | 2) as $z ireduce (7; $z | tag)", "\"!!int\""),
    ("(.zz[] | .yy[] | 1 | [key]) as $z ireduce (7; $z | tag)", "\"!!seq\""),
    ("(.a | select(false) | 1 | [key]) as $z ireduce (7; $z | tag)", "\"!!seq\""),
    ("(select(false) | 1 | [key]) as $z ireduce (7; $z | tag)", "\"!!seq\""),
    ("((.zz[] | 1) | [key]) as $z ireduce (7; $z | tag)", "\"!!seq\""),
    ("(.zz[] | (1 | [key])) as $z ireduce (7; $z | tag)", "\"!!seq\""),
    ("(.zz[] | ((1 | [key]) // 3)) as $z ireduce (7; $z | tag)", "\"!!seq\""),
    (r#"(.zz[] | ((1 | "k=\(key)") + "!")) as $z ireduce (7; $z | tag)"#, "\"!!str\""),
    (r#"(.zz[] | {"k": (1 | [key])}) as $z ireduce (7; $z | tag)"#, "\"!!map\""),
    ("(.zz[] | ((1 | key) // 3)) as $z ireduce (7; $z | tag)", "7"),
    ("(.zz[] | (1, 2) | [key]) as $z ireduce ([]; . + [$z | tag])", r#"["!!seq","!!seq"]"#),
    (r#"(.zz[] | (1, 2) | "k=\(key)") as $z ireduce ([]; . + [$z])"#, r#"["k=","k="]"#),
    ("(.zz[] | (1, 2) | key) as $z ireduce ([]; . + [$z | tag])", "[]"),
];

#[rustfmt::skip]
const PLACES_AND_NON_EMPTY: &[(&str, &str)] = &[
    (".b.c | ((.zz[]? | 1 | [key]) as $z ireduce (7; $z))", "[]"),
    (".b.c | ((.zz[]? | 1 | [key]) as $z ireduce (7; $z | tag))", "\"!!seq\""),
    (r#".b.c | ((.zz[]? | 1 | "k=\(key)") as $z ireduce (7; $z))"#, "\"k=\""),
    (".b.c | ((.zz[]? | 1 | key) as $z ireduce (7; $z | tag))", "7"),
    (".q = ((.zz[] | 1 | [key]) as $z ireduce (7; $z | tag))", r#"{"a":{"n":1},"b":{"c":2},"l":[5,6],"q":"!!seq"}"#),
    (r#".q = ((.zz[] | 1 | "k=\(key)") as $z ireduce (7; $z | tag))"#, r#"{"a":{"n":1},"b":{"c":2},"l":[5,6],"q":"!!str"}"#),
    (".q = ((.zz[] | 1 | key) as $z ireduce (7; $z | tag))", r#"{"a":{"n":1},"b":{"c":2},"l":[5,6],"q":7}"#),
    (".q = ((.zz[] | 1 | key | 2) as $z ireduce (7; $z | tag))", r#"{"a":{"n":1},"b":{"c":2},"l":[5,6],"q":"!!int"}"#),
    (".a |= ((.zz[]? | 1 | [key]) as $z ireduce (7; $z | tag))", r#"{"a":"!!seq","b":{"c":2},"l":[5,6]}"#),
    (r#".a |= ((select(key == "x") | 1 | [key]) as $z ireduce (7; $z | tag))"#, r#"{"a":"!!seq","b":{"c":2},"l":[5,6]}"#),
    (r#".a |= ((select(key == "x") | 1 | "k=\(key)") as $z ireduce (7; $z | tag))"#, r#"{"a":"!!str","b":{"c":2},"l":[5,6]}"#),
    (r#".a |= ((select(key == "x") | 1 | key) as $z ireduce (7; $z | tag))"#, r#"{"a":7,"b":{"c":2},"l":[5,6]}"#),
    (r#".a = 5 | .a | ((select(key == "x") | 1 | [key]) as $z ireduce (7; $z | tag))"#, "\"!!seq\""),
    (r#".a = 5 | .a | ((select(key == "x") | 1 | key) as $z ireduce (7; $z | tag))"#, "7"),
    ("(.a | ((.zz[] | 1 | [key]) as $z ireduce (.; $z))) | path", "[]"),
    ("(.a | ((.zz[] | 1 | key) as $z ireduce (.; $z))) | path", "[\"a\"]"),
    ("(.a | ((.zz[] | 1 | key | 2) as $z ireduce (7; $z | tag))) | path", "[]"),
    ("(.a | ((.zz[] | [key][0]) as $z ireduce (.; $z))) | path", "[\"a\"]"),
    ("(.b[] | [key]) as $z ireduce ([]; . + [$z])", "[[\"c\"]]"),
    (r#"(.b[] | "k=\(key)") as $z ireduce ([]; . + [$z])"#, "[\"k=c\"]"),
    ("(.b[] | [key] | .[0]) as $z ireduce ([]; . + [$z])", "[\"c\"]"),
    ("(.b[] | [key] | .[0]) as $z ireduce ([]; . + [$z | tag])", "[\"!!str\"]"),
    ("(.b[] | 1 | key) as $z ireduce (7; $z | tag)", "7"),
    ("(.b[] | 1 | key | [key]) as $z ireduce (7; $z | tag)", "\"!!seq\""),
    ("(.l[] | [key]) as $z ireduce ([]; . + [$z])", "[[0],[1]]"),
];

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), code),
            (*expected, 0),
            "{filter}\n{stderr}"
        );
    }
    Ok(())
}

#[test]
fn empty_source_with_later_key_stage_folds_its_answer_9419() -> Result<()> {
    check(REPRO)
}

#[test]
fn later_stage_position_reads_run_on_the_reemitted_unplaced_node_9419() -> Result<()> {
    check(LATER_POSITION_READS)
}

#[test]
fn chained_and_compound_reemits_with_key_reads_fold_as_yq_9419() -> Result<()> {
    check(CHAINED_AND_COMPOUND)
}

#[test]
fn positioned_contexts_and_non_empty_sources_match_yq_9419() -> Result<()> {
    check(PLACES_AND_NON_EMPTY)
}
