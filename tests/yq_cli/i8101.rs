//! #8101: a pipe nested as a stage after a fan-out (`.x[] | (select(false) | [1])`) is the flat
//! pipe in yq, whose `|` only hands a node list on, so a collection after its empty stage is `[]`
//! once over the whole list, as an object already was. It was answered once per member here:
//! `[.x[] | (select(false) | [1])] | length` was `3` over `x: [1, 2, 3]`, where yq says `1`.
//!
//! Every row was captured from yq v4.53.3 as `yq -o=json -I0 FILTER` on `x: [1, 2, 3]` unless it
//! says otherwise.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin};

const XS: &str = "x: [1, 2, 3]\n";
const JSON: &[&str] = &["-o=json", "-I0"];

/// (filter, yq's stdout).
const ROWS: &[(&str, &str)] = &[
    // The issue's two rows.
    ("[.x[] | (select(false) | [1])] | length", "1\n"),
    ("[.x[] | (select(false) | {})] | length", "1\n"),
    // Any collection, after any stage that matched nothing.
    ("[.x[] | (select(false) | [.])]", "[[]]\n"),
    (".x[] | (select(false) | [1])", "[]\n"),
    ("[.x[] | (.missing | [1])] | length", "1\n"),
    ("[.x[] | (.missing[] | [1, 2])]", "[[]]\n"),
    // A stage after the nested pipe, or around it, runs on the one `[]`.
    ("[.x[] | ((select(false) | [1]) | length)]", "[0]\n"),
    ("[.x[] | (select(false) | [1]) | length]", "[0]\n"),
    // Nested deeper, or behind a navigation of its own.
    (
        "[.x[] | (select(false) | (select(false) | [1]))] | length",
        "1\n",
    ),
    ("[.x[] | (.x | (select(false) | [1]))] | length", "1\n"),
    // Once-built stages (#8075) and a union branch were answered once already, and still are.
    ("[.x[] | (select(false) | (now + \"1h\"))] | length", "1\n"),
    ("[.x[] | (select(false) | {\"t\": now})] | length", "1\n"),
    ("[.x[] | (select(false) | [now])] | length", "1\n"),
    ("[.x[] | ((select(false) | [1]), 2)] | length", "4\n"),
    (".x | map((select(false) | [1]))", "[[]]\n"),
    // Members that pass keep their own collections, and the ones that do not add none: the list
    // was not empty (`[[],[2],[]]` before).
    ("[.x[] | (select(. > 1) | [1])] | length", "2\n"),
    ("[.x[] | (select(. == 2) | [.])]", "[[2]]\n"),
    (".x | map(. | (.a | [1]))", "[[]]\n"),
    // After a descent, whose route runs the rest of the pipe once per node it reaches, flat or
    // nested (`3`, `[[],[2],[]]` and `[null,null,null]` before).
    ("[.x[] | .. | (select(false) | [1])] | length", "1\n"),
    ("[.x[] | .. | select(false) | [1]] | length", "1\n"),
    ("[.x[] | .. | (select(. == 2) | [.])]", "[[2]]\n"),
    ("[.x[] | .. | (select(. == 9) | [1])]", "[[]]\n"),
    (".x | map(.. | (select(false) | [1]))", "[[]]\n"),
    ("[.x[] | (select(false) | [1]) | .[0]]", "[null]\n"),
    (
        "[.x[] | ((select(. == 9) | [.]) | (select(true) | [5]))]",
        "[[5]]\n",
    ),
    // A pipe in an object value is not a stage, and is asked once per member.
    (
        "[.x[] | (. | {\"k\": (select(false) | [1])})]",
        "[{\"k\":[]},{\"k\":[]},{\"k\":[]}]\n",
    ),
    // A binding's source runs once per member in yq (`variableLoopSingleChild`), so it re-emits
    // for each.
    (
        "[.x[] | ((select(false) | [1]) as $v | $v)] | length",
        "3\n",
    ),
];

#[test]
fn a_nested_pipe_re_emits_a_collection_once_over_the_list_8101() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, XS, JSON)?;
        assert_eq!((stdout.as_str(), code), (*expected, 0), "{filter}");
    }
    Ok(())
}

/// A nested pipe that answers for some members only answers for those (`[[1],[],[],[2]]` before).
#[test]
fn members_a_nested_pipe_drops_add_nothing_8101() -> Result<()> {
    let items = "items: [{n: 1}, {n: null}, {n: false}, {n: 2}]\n";
    let (stdout, code) = run_yq_stdin("[.items[] | (.n | select(.) | [.])]", items, JSON)?;
    assert_eq!((stdout.as_str(), code), ("[[1],[2]]\n", 0));
    Ok(())
}

/// Each document is its own list, and `--eval-all`'s list holds both (`yq` and `yq ea`).
#[test]
fn the_list_is_per_document_or_the_eval_all_list_8101() -> Result<()> {
    const DOCS: &str = "x: [1, 2]\n---\nx: [3]\n";
    let filter = "[.x[] | (select(false) | [1])] | length";
    let (stdout, code) = run_yq_stdin(filter, DOCS, JSON)?;
    assert_eq!((stdout.as_str(), code), ("1\n1\n", 0));
    let (stdout, code) = run_yq_stdin(filter, DOCS, &["-o=json", "-I0", "--eval-all"])?;
    assert_eq!((stdout.as_str(), code), ("2\n", 0));
    Ok(())
}

/// `succinctly jq` is unchanged: jq's pipe loops zero times over an empty stage.
#[test]
fn jq_mode_still_answers_nothing_8101() -> Result<()> {
    for (filter, expected) in [
        ("[.x[] | (select(false) | [1])] | length", "0\n"),
        ("[.x[] | ((select(false) | [1]) | length)]", "[]\n"),
    ] {
        let (stdout, code) = run_jq_stdin(filter, "{\"x\":[1,2,3]}", &["-c"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
