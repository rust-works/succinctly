//! #9401: `SOURCE as $v | $v | path` inside a collection, an object value or an operand yielded
//! nothing over a computed value, so the collection came out empty. Every expected output was
//! captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "x: [[1, 2, 3], [4]]\ny: {a: 5, b: 6}\n";

/// The binding shadows an outer variable of its name. The last two also answered before.
#[rustfmt::skip]
const SHADOWED: &[(&str, &str)] = &[
    ("1 as $v | .x | map(.) | .[0] | [.[] as $v | $v | path]", "[[0,0],[0,1],[0,2]]\n"),
    (".y as $v | .y | with_entries(.) | [1, ((.[] | .) as $v | $v | key)]", "[1,\"a\",\"b\"]\n"),
    (".y as $v | .x | reverse | .[0] | [.[0] as $v | $v | parent | path]", "[[\"x\",0]]\n"),
    ("1 as $v | .y | to_entries | [.[] as $v | {\"a\": ($v | key)}]", "[{\"a\":0},{\"a\":1}]\n"),
    ("1 as $v | .x[0] = [4, 5] | .x[0] | {\"a\": (. as $v | $v | key)}", "{\"a\":0}\n"),
    ("1 as $v | .x | map(.) | .[0] | [.[9:] | .[] as $v | $v | path]", "[[]]\n"),
    ("1 as $v | .x | map(.) | .[0] | [.[] as $v | $v]", "[1,2,3]\n"),
];

/// The last three read no position of `$v`, or stand on document nodes: they answered before.
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    (".x | map(.) | .[0] | [.[] as $v | $v | path]", "[[0,0],[0,1],[0,2]]\n"),
    (".x | (. + []) | .[0] | [(.[0], .[1]) as $v | $v | path]", "[[\"x\",0,0],[\"x\",0,1]]\n"),
    (".x | reverse | .[0] | [.[0] as $v | $v | parent | path]", "[[\"x\",0]]\n"),
    (".y | with_entries(.) | [1, ((.[] | .) as $v | $v | key)]", "[1,\"a\",\"b\"]\n"),
    (".y | to_entries | [.[] as $v | {\"a\": ($v | key)}]", "[{\"a\":0},{\"a\":1}]\n"),
    (".x[0] = [4, 5] | .x[0] | {\"a\": (. as $v | $v | key)}", "{\"a\":0}\n"),
    (".x[0] = [4, 5] | .x[0] | {\"a\": ((.[] | (., . + 1)) as $v | [$v | path])}", "{\"a\":[[\"x\",0,0]]}\n{\"a\":[[\"x\",0,1]]}\n{\"a\":[[\"x\",0,0]]}\n{\"a\":[[\"x\",0,1]]}\n"),
    (".y | . * {\"c\": 7} | [.[] as $v | $v as $w | $w | path] | length", "3\n"),
    (".x | map(.) | .[0] | [.[] as $v | $v | {\"p\": path, \"v\": .}]", "[{\"p\":[0,0],\"v\":1},{\"p\":[0,1],\"v\":2},{\"p\":[0,2],\"v\":3}]\n"),
    (".x | map(.) | .[0] | [.[] as $v | $v]", "[1,2,3]\n"),
    (".x | map(.) | .[0] | [.[] as $v | path]", "[[0],[0],[0]]\n"),
    (".x[0] | [.[] as $v | $v | path]", "[[\"x\",0,0],[\"x\",0,1],[\"x\",0,2]]\n"),
];

#[test]
fn a_binding_in_a_collection_reads_where_its_variable_stands_9401() -> Result<()> {
    for (filter, expected) in ROWS.iter().chain(SHADOWED) {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
