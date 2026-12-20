//! #9373: in a `|=` body that reads its position (`key`, `path`, `parent`), a pipe nested in a union,
//! `//` or a collection lost what yq answers after a stage that matched nothing, so the next branch
//! was written instead. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = r#"{"a":{"n":1,"o":{"p":2}},"l":[3,4]}"#;

#[rustfmt::skip]
const UNION: &[(&str, &str)] = &[
    (r#".a.n |= ((select(false) | [key]), key)"#, r#"{"a":{"n":[],"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((select(false) | [path]), 2)"#, r#"{"a":{"n":[],"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((select(false) | [1]), key)"#, r#"{"a":{"n":[],"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((select(false) | [.]), key)"#, r#"{"a":{"n":[],"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((select(false) | {"k": 1}), key)"#, r#"{"a":{"n":{"k":1},"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((select(false) | 5), key)"#, r#"{"a":{"n":5,"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((select(false) | 1 + 2), path)"#, r#"{"a":{"n":3,"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((select(false) | [1] | length), key)"#, r#"{"a":{"n":0,"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((select(false) | (key, 3)), key)"#, r#"{"a":{"n":3,"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((parent | parent | [key]), key)"#, r#"{"a":{"n":[],"o":{"p":2}},"l":[3,4]}"#),
    (r#".l[] |= ((select(. == 9) | [key]), key)"#, r#"{"a":{"n":1,"o":{"p":2}},"l":[[],[]]}"#),
];

#[rustfmt::skip]
const NESTED: &[(&str, &str)] = &[
    (r#".a.n |= ((select(false) | [1]) // key)"#, r#"{"a":{"n":[],"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= [(select(false) | [1]), key]"#, r#"{"a":{"n":[[],"n"],"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= {"m": (select(false) | 5), "o": key}"#, r#"{"a":{"n":{"m":5,"o":"n"},"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ([select(false) | key], 2)"#, r#"{"a":{"n":[],"o":{"p":2}},"l":[3,4]}"#),
    (r#"with(.a.n; . = ((select(false) | [1]), key))"#, r#"{"a":{"n":"n","o":{"p":2}},"l":[3,4]}"#),
    (r#"with(.a.n; . = ((select(false) | 5) // key))"#, r#"{"a":{"n":5,"o":{"p":2}},"l":[3,4]}"#),
    (r#"with(.a; .j = ((.zz[]? | [key]), key))"#, r#"{"a":{"n":1,"o":{"p":2},"j":"a"},"l":[3,4]}"#),
    (r#".a |= (.n |= ((select(false) | [key]), key))"#, r#"{"a":{"n":[],"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= (select(true) | ((select(false) | 5), key))"#, r#"{"a":{"n":5,"o":{"p":2}},"l":[3,4]}"#),
];

#[rustfmt::skip]
const READS: &[(&str, &str)] = &[
    (r#".a.n |= ((select(false) | key), 2)"#, r#"{"a":{"n":2,"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((select(false) | path), 2)"#, r#"{"a":{"n":2,"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((select(false) | 3 | key), 2)"#, r#"{"a":{"n":2,"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((select(false) | {"k": key}), 2)"#, r#"{"a":{"n":2,"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((select(false) | key + "x"), 2)"#, r#"{"a":{"n":2,"o":{"p":2}},"l":[3,4]}"#),
    (r#"with(.a.n; . = ((select(false) | key) // 7))"#, r#"{"a":{"n":7,"o":{"p":2}},"l":[3,4]}"#),
    (r#"with(.a.n; . = (select(false) | key | [1][0]))"#, r#"{"a":{"n":1,"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ([select(false) | [key][0]], 2)"#, r#"{"a":{"n":[],"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ([select(false) | {"a": key} | .a], 2)"#, r#"{"a":{"n":[],"o":{"p":2}},"l":[3,4]}"#),
    (r#"with(.a.n; . = (.zz // (select(false) | key)))"#, r#"{"a":{"n":1,"o":{"p":2}},"l":[3,4]}"#),
];

/// An index after a `|` is a stage of its own: over the `[]` a collect answers there, it is `null`.
#[rustfmt::skip]
const INDEXED: &[(&str, &str)] = &[
    (r#".a.n |= ([select(false) | [key] | .[0]], key)"#, r#"{"a":{"n":[null],"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= (select(false) | [key] | .[0])"#, r#"{"a":{"n":null,"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((select(false) | [key] | .[0] | 3), key)"#, r#"{"a":{"n":3,"o":{"p":2}},"l":[3,4]}"#),
    (r#".a.n |= ((select(false) | [key][0] | 3), key)"#, r#"{"a":{"n":3,"o":{"p":2}},"l":[3,4]}"#),
    (r#".l[] |= ([select(key == 5) | [key] | .[0]], key)"#, r#"{"a":{"n":1,"o":{"p":2}},"l":[[null],[null]]}"#),
    (r#".l | map(select(key == 5) | [key] | .[0])"#, r#"[null]"#),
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
fn a_union_branch_after_an_empty_stage_answers_beside_a_position_read_9373() -> Result<()> {
    check(UNION)
}

#[test]
fn so_does_one_in_an_operator_a_collection_or_a_nested_write_9373() -> Result<()> {
    check(NESTED)
}

/// A read of the position after the empty stage has no node, so it gives nothing, as before.
#[test]
fn a_position_read_after_an_empty_stage_still_gives_nothing_9373() -> Result<()> {
    check(READS)
}

#[test]
fn an_index_after_a_pipe_reads_the_collect_an_empty_stage_left_9373() -> Result<()> {
    check(INDEXED)
}

#[test]
fn an_error_in_a_collect_after_an_empty_stage_still_raises_9373() -> Result<()> {
    for filter in [
        ".a.n |= ([select(false) | error(key)], key)",
        ".a.n |= [select(false) | error(path)]",
        ".l[] |= ([select(. == 99) | error(key)], [key])",
    ] {
        let (stdout, _, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}
