//! #9409: an `as` evaluated on its own (in `first`, `select`, a collect, an object entry or an
//! operand) binds a value its source made in several stages (`[.] | .`, `{"k": .} | .k`) where yq
//! places it, so the body's `key`, `path` and `parent` answer. Every row was captured from yq
//! v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[rustfmt::skip]
const LIST: &[(&str, &str)] = &[
    ("first(([.]) as $v | $v | parent)", "4\n"),
    ("first(([.] | .) as $v | $v | key)", "4\n"),
    ("first(([.]) as $v | $v | key == 0)", "4\n"),
    ("filter((. + 0 | .) as $v | $v | key == 1)", "[6]\n"),
    ("filter(([.] | .[0]) as $v | $v | key)", "[4,6]\n"),
    ("first(({\"k\": .} | .k) as $v | $v | key)", "4\n"),
    ("any_c(([.] | .) as $v | $v | key == 1)", "true\n"),
    ("sort_by((. + 0 | .) as $v | $v | key)", "[4,6]\n"),
    ("unique_by(([.] | .[0]) as $v | $v | key)", "[4]\n"),
    (".[] | select(([.] | .) as $v | $v | key)", "4\n6\n"),
    (".[] | select((. + 0 | .) as $v | $v | key == 0)", "4\n"),
    (".[] | [([.] | .) as $v | $v | key]", "[0]\n[1]\n"),
    (".[] | [([.] | .[0]) as $v | $v | key]", "[0]\n[0]\n"),
    (".[] | [([.] | .[0]) as $v | $v | path]", "[[0,0]]\n[[1,0]]\n"),
    (".[] | {\"a\": (([.] | .) as $v | $v | key)}", "{\"a\":0}\n{\"a\":1}\n"),
    (".[] | ((([.] | .) as $v | $v | key) == 0)", "true\nfalse\n"),
    (".[] | [([.] | (., .)) as $v | $v | key]", "[0]\n[1]\n"),
    (".[] | [([key] | .) as $v | $v | key]", "[0]\n[1]\n"),
    (".[] | [([.] | reverse) as $v | $v | path]", "[[0]]\n[[1]]\n"),
    (".[] | [([.] | .) as $v | $v | .[0] | key]", "[0]\n[0]\n"),
    (".[] | [([.] | .) as $v | $v]", "[[4]]\n[[6]]\n"),
    (".[] | [([.] | .) as $v | key]", "[0]\n[1]\n"),
    (".[] | [([.] | select(false)) as $v | $v | key]", "[]\n[]\n"),
    (".[] | [([.] | .) as $v | $v | (key and (key == 1))]", "[false]\n[true]\n"),
    ("[(.[] | [.] | .) as $v | $v | key]", "[0,1]\n"),
];

#[test]
fn a_value_made_from_an_element_keeps_its_position_9409() -> Result<()> {
    check("[4, 6]\n", LIST)
}

#[rustfmt::skip]
const MAPS: &[(&str, &str)] = &[
    (".m[] | [(.n | [.] | .) as $v | $v | path]", "[[\"m\",\"a\",\"n\"]]\n[[\"m\",\"b\",\"n\"]]\n"),
    (".m[] | [(.n | [.] | .) as $v | $v | parent]", "[{\"n\":4}]\n[{\"n\":6}]\n"),
    (".m[] | [(.n + 1 | .) as $v | $v | parent | .n]", "[4]\n[6]\n"),
];

#[test]
fn a_value_made_under_a_mapping_keeps_its_position_9409() -> Result<()> {
    check("m: {a: {n: 4}, b: {n: 6}}\n", MAPS)
}

#[rustfmt::skip]
const NESTED: &[(&str, &str)] = &[
    (".x[] | [(.[] | [.] | .) as $v | $v | path]", "[[\"x\",0,0],[\"x\",0,1]]\n[[\"x\",1,0]]\n"),
    ("(.x[0] | (., . + [4])) as $v | $v | path", "[\"x\",0]\n[\"x\",0]\n"),
    ("[(.x[1] | to_entries | .[] | (., .value)) as $v | $v | path]", "[[\"x\",1,0],[\"x\",1,0,\"value\"]]\n"),
    (".x[] | [(.[] | with_dtf(\"2006\"; ., . + 1)) as $v | $v | parent]", "[[1,2],[1,2],[1,2],[1,2]]\n[[3],[3]]\n"),
    ("[(.x[0] | (tostring, 0)) as $v | $v | path]", "[[\"x\",0],[]]\n"),
    ("((.zz | [.] | .) as $v | $v | parent | length) + 1", "1\n"),
    ("1 + ((.zz | [.] | .) as $v | $v | path | length)", "1\n"),
    ("((.zz | [.] | (., .)) as $v | $v | parent) + 1", "1\n"),
    ("((.zz | [.] | .) as $v | $v | path | length) == 0", "true\n"),
    ("select((.k = 1 | .k) as $v | ($v | key), ($v | path))", ""),
    (".x[0] | [({\"a\": 1} | .a) as $v | $v | path]", "[[\"a\"]]\n"),
    (".x[] | [(.[] | . + 1 | [.]) as $v | $v | (key, path)]", "[0,[\"x\",0,0],1,[\"x\",0,1]]\n[0,[\"x\",1,0]]\n"),
];

#[test]
fn a_source_over_several_nodes_places_each_value_9409() -> Result<()> {
    check("x: [[1, 2], [3]]\n", NESTED)
}

/// Over an empty list the stages after it still run once, and what they build stands nowhere.
#[test]
fn a_value_made_from_no_element_has_no_position_9409() -> Result<()> {
    check(
        "[]\n",
        &[
            (".[] | (([.] | .[0] | parent) as $v | $v | key | . + 1)", ""),
            (
                ".[] | {\"a\": (([.] | map(. + 1)) as $v | $v | path | length)}",
                "{\"a\":0}\n",
            ),
        ],
    )
}

/// `..` stops at an alias.
#[test]
fn a_descent_does_not_enter_an_alias_9409() -> Result<()> {
    check(
        "a: &x {n: 1}\nb: *x\nx: [*x, 5]\n",
        &[
            (
                "[(.. | .) as $v | $v | key]",
                "[\"a\",\"n\",\"b\",\"x\",0,1]\n",
            ),
            ("[(.b | [.] | .) as $v | $v | path]", "[[\"b\"]]\n"),
        ],
    )
}
