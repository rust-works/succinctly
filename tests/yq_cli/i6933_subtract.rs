//! #6933: a sequence that `-` takes items from keeps its presentation. yq computes it on a copy of
//! the left node, so the anchor, tag, flow style and comments of that node stay, and so do those of
//! every item left, inside a construction and through `to_yaml`, `@yaml` and `tostring` too.
//!
//! Every expected output was captured live from pinned yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const FLOW: &str = "l: [3, 1, 2] # lc\n";
const PROPS: &str = "l: &x !foo [3, \"a\", 'b', 0x10] # lc\nq: [\"a\"]\n";
const BLOCK: &str =
    "l: # lc\n  # h1\n  - 3 # c3\n  # h2\n  - 1 # c1\n  # h3\n  - \"q\" # cq\n  # foot\nk: 2\n";
const MIXED: &str =
    "l:\n  - 3 # c3\n  # h2\n  - 1 # c1\n  # f1\n\n  - {a: 1, b: 'x'} # cm\n  - [1, 2]\n";
const ROOT: &str = "# head\n\n# h2\n- 3 # c3\n- 1\n- \"b\"\n# foot\n";
const ROOT_FLOW: &str = "# head\n[3, 1, 'b'] # t\n# foot\n";
const MARKER: &str = "---\n# h\n- 1\n- 2\n";
const NESTED: &str = "c:\n  - [a, b] # n1\n  - [\"a\", c] # n2\nl: [a] # l\n";
const ALIAS: &str = "- &a {p: 1}\n- *a\n- 2 # c\n";
const FLOW_LINES: &str = "l: [ # x\n  3, # c3\n  1, # c1\n  2 # c2\n] # lc\n";
const ANCHORED: &str = "l: &x # lc\n  - 3\n";
const TWO_DOCS: &str = "# d1\n- 1\n- 2\n---\n# d2\n- 1\n- 3 # x\n";

#[rustfmt::skip]
const ROWS: &[(&str, &[&str], &str, &str)] = &[
    (FLOW, &[], ".l - [1]", "[3, 2] # lc\n"),
    (FLOW, &[], ".l | . - [1]", "[3, 2] # lc\n"),
    (FLOW, &[], ".l - [1] - [3]", "[3, 2] # lc\n"),
    (FLOW, &[], ".l - (.l - [1])", "[1] # lc\n"),
    (FLOW, &[], ".l - [.l[0]]", "[1, 2] # lc\n"),
    (FLOW, &[], ".l - .l", "[] # lc\n"),
    (FLOW, &[], ".l - []", "[3, 1, 2] # lc\n"),
    (FLOW, &[], "(.l - [1]) + [9]", "[3, 2, 9] # lc\n"),
    (FLOW, &[], ".l as $v | $v - [1]", "[3, 2] # lc\n"),
    (FLOW, &[], "[.l - [1]]", "- [3, 2] # lc\n"),
    (FLOW, &[], "{\"a\": .l - [1]}", "a: [3, 2] # lc\n"),
    (FLOW, &[], "{\"a\": [.l - [1]]}", "a:\n  - [3, 2] # lc\n"),
    (FLOW, &[], "null - .l", "[3, 1, 2] # lc\n"),
    (FLOW, &[], ".l - [1] | to_yaml", "[3, 2] # lc\n\n"),
    (FLOW, &[], ".l - [1] | @yaml", "[3, 2] # lc\n\n"),
    (FLOW, &[], ".l - [1] | tostring", "[3, 2] # lc\n"),
    (FLOW, &["-P"], ".l - [1]", "- 3\n- 2\n"),
    (FLOW, &["-o=json", "-I=0"], ".l - [1]", "[3,2]\n"),
    (FLOW, &["-o=json"], ".l - [1] | to_yaml", "\"[3, 2] # lc\\n\"\n"),
    ("{\"l\":[3,1]}", &["-p=json"], ".l - [1]", "- 3\n"),
    (PROPS, &[], ".l - .q", "&x !foo [3, 'b', 0x10] # lc\n"),
    (PROPS, &[], ".l - [3, \"b\"]", "&x !foo [\"a\", 0x10] # lc\n"),
    (PROPS, &[], ".l - .l", "&x !foo [] # lc\n"),
    (BLOCK, &[], ".l - [1]", "# h1\n- 3 # c3\n# h3\n- \"q\" # cq\n# foot\n"),
    (BLOCK, &[], ".l - [3]", "# h2\n- 1 # c1\n# h3\n- \"q\" # cq\n# foot\n"),
    (BLOCK, &[], ".l - [\"q\"]", "# h1\n- 3 # c3\n# h2\n- 1 # c1\n"),
    (BLOCK, &[], "{\"a\": .l - [3]}", "a:\n  # h2\n  - 1 # c1\n  # h3\n  - \"q\" # cq\n  # foot\n"),
    (BLOCK, &[], "[.l - [1]]", "- # h1\n  - 3 # c3\n  # h3\n  - \"q\" # cq\n  # foot\n"),
    (BLOCK, &[], ".l - .l", "[]\n"),
    (BLOCK, &[], "{\"a\": .l - .l}", "a: []\n"),
    (BLOCK, &[], ".l - [1] | to_yaml", "# h1\n- 3 # c3\n# h3\n- \"q\" # cq\n# foot\n\n"),
    (MIXED, &[], ".l - [1]", "- 3 # c3\n- {a: 1, b: 'x'} # cm\n- [1, 2]\n"),
    (MIXED, &[], ".l - [3]", "# h2\n- 1 # c1\n# f1\n\n- {a: 1, b: 'x'} # cm\n- [1, 2]\n"),
    (MIXED, &[], ".l - [[1, 2]]", "- 3 # c3\n# h2\n- 1 # c1\n# f1\n\n- {a: 1, b: 'x'} # cm\n"),
    (MIXED, &[], ".l - [{\"b\": \"x\", \"a\": 1}]", "- 3 # c3\n# h2\n- 1 # c1\n# f1\n\n- [1, 2]\n"),
    (ROOT, &[], ". - [1]", "# head\n\n# h2\n- 3 # c3\n- \"b\"\n# foot\n"),
    (ROOT, &[], ". - [3]", "# head\n\n# h2\n- 1\n- \"b\"\n# foot\n"),
    (ROOT, &[], ". - [\"b\"]", "# head\n\n# h2\n- 3 # c3\n- 1\n"),
    (ROOT, &[], ". - .", "# head\n\n# h2\n[]\n"),
    (ROOT, &[], ". - [1] | to_yaml", "# head\n\n# h2\n- 3 # c3\n- \"b\"\n# foot\n\n"),
    (ROOT_FLOW, &[], ". - [1]", "# head\n[3, 'b'] # t\n# foot\n"),
    (ROOT_FLOW, &[], ". - .", "# head\n[] # t\n# foot\n"),
    (MARKER, &[], ". - [1]", "---\n# h\n- 2\n"),
    (NESTED, &[], "[.c[] - [\"a\"]]", "- [b] # n1\n- [c] # n2\n"),
    (NESTED, &[], "[.c[0] - [\"a\"]]", "- [b] # n1\n"),
    (NESTED, &[], ".c | map(. - [\"a\"])", "- [b] # n1\n- [c] # n2\n"),
    (NESTED, &[], ".c[0] - .l", "[b] # n1\n"),
    (NESTED, &[], ".c - [[\"a\", \"b\"]]", "- [\"a\", c] # n2\n"),
    (ALIAS, &[], ". - [2]", "- &a {p: 1}\n- *a\n"),
    (FLOW_LINES, &[], ".l - [1]", "[3, # c3\n  2, # c2\n] # lc\n"),
    (FLOW_LINES, &[], ".l - [2]", "[3, # c3\n  1, # c1\n] # lc\n"),
    (ANCHORED, &[], ".l - [9]", "&x\n- 3 # lc\n"),
    (ANCHORED, &[], ".l - .l", "&x []\n"),
    (TWO_DOCS, &[], ". - [2]", "# d1\n- 1\n---\n# d2\n- 1\n- 3 # x\n"),
    (TWO_DOCS, &[], ". - [1]", "# d1\n- 2\n---\n- 3 # x\n"),
    (FLOW, &[], "map_values(. - [1])", "l: [3, 2] # lc\n"),
];

#[test]
fn sequence_subtraction_keeps_presentation_6933() -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, flags, filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{flags:?} {filter} over {doc:?}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
