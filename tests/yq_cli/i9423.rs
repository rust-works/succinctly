//! #9423: `group_by(f)` over a list reads `f` at each element's own node, so a key that asks where
//! the element stands (`key`, `path`, `line`) or for its metadata (`style`, `alias`) has an answer.
//! It ran over copies of the elements, and `group_by(key)` put every element in one group.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const LIST: &str = "[4, 6]\n";
const TEXT: &str = "l:\n  - {k: 1, v: a} # one\n  - {k: 2, v: b}\n  - k: 1\n    v: a\n";
const ALIAS: &str = "p: &p {k: 1}\nl: [*p, {k: 1}, *p, 3, \"3\"]\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (LIST, "group_by(key)", "[[4],[6]]\n"),
    (LIST, "group_by([.] | key)", "[[4],[6]]\n"),
    (LIST, "group_by(select(true) | key)", "[[4],[6]]\n"),
    (LIST, "group_by(. as $v | $v | key)", "[[4],[6]]\n"),
    (LIST, "group_by(([.]) as $v | $v | key == 0)", "[[4],[6]]\n"),
    (LIST, "group_by(key, .)", "[[4],[6]]\n"),
    (LIST, "group_by(key % 2)", "[[4],[6]]\n"),
    (LIST, "group_by(path | join(\".\"))", "[[4],[6]]\n"),
    (LIST, "group_by(line)", "[[4,6]]\n"),
    (LIST, "group_by(column)", "[[4],[6]]\n"),
    (LIST, "group_by(parent | length)", "[[4,6]]\n"),
    (LIST, "group_by(select(false) | key)", "[[4,6]]\n"),
    (LIST, "group_by(key) | length", "2\n"),
    (LIST, "group_by(key) | .[1]", "[6]\n"),
    (LIST, "group_by(key) | map(.[0])", "[4,6]\n"),
    (LIST, "[group_by(key)[] | .[0]]", "[4,6]\n"),
    (LIST, "group_by(key)[] | length", "1\n1\n"),
    (TEXT, ".l | group_by(line) | length", "3\n"),
    (TEXT, ".l | group_by(style) | map(length)", "[2,1]\n"),
    (TEXT, ".l | group_by(line_comment) | map(length)", "[1,2]\n"),
    (TEXT, ".l | group_by(.k | key) | length", "1\n"),
    (TEXT, ".l | group_by(.k | line) | length", "3\n"),
    (TEXT, ".l | group_by(.k, key) | map(length)", "[2,1]\n"),
    (TEXT, ".l | group_by([.k, key] | join(\"-\")) | length", "3\n"),
    (TEXT, ".l |= group_by(key)", "{\"l\":[[{\"k\":1,\"v\":\"a\"}],[{\"k\":2,\"v\":\"b\"}],[{\"k\":1,\"v\":\"a\"}]]}\n"),
    (TEXT, "[.l[] | .v] | group_by(key) | length", "3\n"),
    (TEXT, ".l[0] | to_entries | group_by(key) | length", "2\n"),
    (ALIAS, ".l | group_by(alias) | map(length)", "[2,1,2]\n"),
    (ALIAS, ".l | group_by(key) | length", "5\n"),
    (ALIAS, ".l | group_by(kind) | map(length)", "[2,1,2]\n"),
    (ALIAS, ".l | group_by(tag) | map(length)", "[2,1,1,1]\n"),
    (ALIAS, ".l | group_by(line) | .[0] | length", "5\n"),
];

#[test]
fn group_by_reads_where_an_element_stands_9423() -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, expected) in ROWS {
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
