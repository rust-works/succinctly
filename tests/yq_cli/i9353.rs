//! #9353: a fold source run over an owned value follows yq's rule that a literal or `error` after a
//! stage that matched nothing still runs. A `with` body's discarded stages are such a source, so an
//! `error` behind a `select` on `key` was lost. Every expected output is yq v4.53.3's.

use crate::run_yq_stdin;

const DOC: &str = "a: {n: 1}\n";

fn check(filter: &str, expected: &str) {
    assert_eq!(
        run_yq_stdin(filter, DOC, &["-o=json", "-I=0"]).unwrap(),
        (format!("{expected}\n"), 0),
        "`{filter}`"
    );
}

#[test]
fn an_error_behind_an_empty_select_on_a_position_is_raised() {
    for filter in [
        r#"with(.a; select(key == "x") | error("e"))"#,
        r#"with(.a; .n = 9 | select(key == "x") | error("e"))"#,
        r#"with(.a; . | select(key == "x") | error("e"))"#,
        r#"with(.a; .n | select(key == "x") | error("e"))"#,
        r#"with(.a; select(path | length == 9) | error("e"))"#,
        r#"with(.a; select(key == "a") | error("e"))"#,
        r#".a |= ((select(key == "x") | error("e")) as $z ireduce (.; .))"#,
        r#"{"x": 1} | ((select(false) | error("e")) as $z ireduce (0; $z))"#,
    ] {
        let (stdout, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"]).unwrap();
        assert_eq!((stdout.as_str(), code), ("", 1), "`{filter}`");
    }
}

#[test]
fn a_fold_source_runs_a_literal_after_an_empty_stage() {
    check(
        r#".a |= ((select(key == "x") | 3) as $z ireduce (.; $z))"#,
        r#"{"a":3}"#,
    );
    check(
        r#".a |= ((select(key == "x") | 3) as $z ireduce ("i"; $z))"#,
        r#"{"a":3}"#,
    );
    check(
        r#"{"x": 1} | ((select(false) | 3) as $z ireduce (0; $z))"#,
        "3",
    );
    check(
        r".a = 5 | .a | ((select(false) | 3) as $z ireduce (0; $z))",
        "3",
    );
    check(
        r#"{"x": 1} | [(select(false) | 3) as $z ireduce (0; $z)]"#,
        "[3]",
    );
    check(
        r#"{"x": 1} | ((.[] | select(. == 9) | "y") as $z ireduce (0; $z))"#,
        r#""y""#,
    );
}

/// A navigation or a `key` after the empty stage still gives the fold nothing.
#[test]
fn a_read_after_an_empty_stage_gives_a_fold_source_nothing() {
    check(
        r#".a |= ((select(key == "x") | key) as $z ireduce (.; $z))"#,
        r#"{"a":{"n":1}}"#,
    );
    check(
        r#".a |= ((select(key == "a") | key) as $z ireduce (.; $z))"#,
        r#"{"a":"a"}"#,
    );
    check(
        r#"{"x": 1} | ((select(false) | .x) as $z ireduce (0; $z))"#,
        "0",
    );
    check(
        r#"with(.a; select(key == "x") | .n = 2)"#,
        r#"{"a":{"n":1}}"#,
    );
}

/// After a write, `key` in a fold source is not rewritten into a literal that would re-emit.
#[test]
fn a_key_read_after_a_write_is_not_re_emitted_by_a_fold() {
    check(
        r#".a = 5 | .a | ((select(key == "x") | key) as $z ireduce (0; $z))"#,
        "0",
    );
    check(
        r#".a = 5 | .a | ((select(false) | {"k": key}) as $z ireduce (0; $z))"#,
        "0",
    );
    check(
        r".a = 5 | .a | ((select(. == 9) | key) as $z ireduce ([]; . + [$z]))",
        "[]",
    );
}

/// Where the update reads the loop variable's node, the rule is asked of the source as written, so
/// an empty source that is not itself a pipe with such a stage folds nothing.
#[test]
fn a_fold_that_reads_its_variables_node_folds_nothing_over_an_empty_source() {
    check(r#"{"x": []} | (.x[] as $z ireduce (0; $z | tag))"#, "0");
    check(
        r#"{"x": 1} | (key as $z ireduce (0; [$z | path, $z]))"#,
        "0",
    );
    check(
        r#"{"x": 1} | ((select(false) | 3) as $z ireduce (0; $z | tag))"#,
        r#""!!int""#,
    );
    check(
        r#"{"x": 1} | ((select(false) | "k") as $z ireduce (0; [$z, $z | path]))"#,
        r#"["k",[]]"#,
    );
}
