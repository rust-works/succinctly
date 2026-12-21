//! #9422: in a `map` body, an `as` nested in a `select`, a collect, an object or an operand binds a
//! value that stands where the source left it, so `key`, `path` and `parent` of it answer. They gave
//! nothing: the read was evaluated before the variable was bound.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const LIST: &str = "[4, 6]\n";
const MAPS: &str = "a: {n: 4}\nb: {n: 6}\n";
const NESTED: &str = "x: [[1, 2], [3]]\ny: {k: 5}\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (LIST, "map(select(. as $v | $v | key))", "[4,6]\n"),
    (LIST, "map(select(([.]) as $v | $v | key))", "[4,6]\n"),
    (LIST, "map(select(([.] | .) as $v | $v | key == 0))", "[4]\n"),
    (LIST, "map([([.]) as $v | $v | key])", "[[0],[1]]\n"),
    (LIST, "map([(. + 0) as $v | $v | path])", "[[[0]],[[1]]]\n"),
    (LIST, "map((([.]) as $v | $v | key) == 0)", "[true,false]\n"),
    (LIST, "map({\"a\": (. as $v | $v | key)})", "[{\"a\":0},{\"a\":1}]\n"),
    (LIST, "map(\"\\(. as $v | $v | key)\")", "[\"0\",\"1\"]\n"),
    (LIST, "map([(., 7) as $v | $v | key])", "[[0],[1]]\n"),
    (LIST, "map([. as $v | $v])", "[[4],[6]]\n"),
    (LIST, "map([. as $v | key])", "[[0],[1]]\n"),
    (LIST, "map(. as $w | [([.]) as $v | $v | key, $w])", "[[0,4],[1,6]]\n"),
    (LIST, "with_entries(select(.value as $v | $v | key))", "{\"0\":4,\"1\":6}\n"),
    (MAPS, "with_entries(select(([.value] | .) as $v | $v | key))", "{\"a\":{\"n\":4},\"b\":{\"n\":6}}\n"),
    (LIST, "[.[] | [([.]) as $v | $v | key]]", "[[0],[1]]\n"),
    (MAPS, "map(select(. as $v | $v | key == \"a\"))", "[{\"n\":4}]\n"),
    (MAPS, "map([.n as $v | $v | path])", "[[[\"a\",\"n\"]],[[\"b\",\"n\"]]]\n"),
    (MAPS, "map([.n as $v | $v | parent])", "[[{\"n\":4}],[{\"n\":6}]]\n"),
    (MAPS, "map([. as $v | $v | .n | key])", "[[\"n\"],[\"n\"]]\n"),
    (MAPS, "map([. as $v | $v | .n | parent | key])", "[[\"a\"],[\"b\"]]\n"),
    (NESTED, ".x | map([. as $v | $v | .[] | path])", "[[[\"x\",0,0],[\"x\",0,1]],[[\"x\",1,0]]]\n"),
    (NESTED, ".x | map(map([. as $v | $v | key]))", "[[[0],[1]],[[0]]]\n"),
    (NESTED, ".x | map([.[] as $v | $v | key])", "[[0,1],[0]]\n"),
];

#[test]
fn a_nested_as_in_a_map_body_keeps_the_position_9422() -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter} over {doc:?}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
