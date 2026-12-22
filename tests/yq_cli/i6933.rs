//! #6933 (part 1): yq's `to_yaml`, `@yaml`, `tostring`, and string interpolation keep source flow
//! style, comments, anchors, and aliases for values copied, constructed, reshaped, or reordered
//! from the document, including under `-o=json` and `-P`.
//!
//! Every expected output was captured live from pinned yq v4.53.3, except dangling aliases inside
//! collections (`[.b] | to_yaml`, `{"k": .b} | to_yaml`), which dereference per ADR-0018 rule 4(a)
//! and #8909.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const BASIC: &str = "o: {p: 1, q: [1]}\nl: [1, 2]\n";
const COMMENTED: &str = "o: {p: 1, q: [1]} # oc\nl: [1, 2] # lc\n";
const BLOCK: &str = "b:\n  a:\n    c: 2\n  x: [1, 2]\n";
const ALIAS: &str = "a: &a {p: 1}\nb: *a\n";

#[rustfmt::skip]
const ROWS: &[(&str, &[&str], &str, &str)] = &[
    // Copy and construction rows (#6933).
    (BASIC, &[], "[.o] | to_yaml", "- {p: 1, q: [1]}\n\n"),
    (BASIC, &[], "{\"k\": .o} | .k | to_yaml", "{p: 1, q: [1]}\n\n"),
    (BASIC, &[], "{\"k\": .o} | to_yaml", "k: {p: 1, q: [1]}\n\n"),
    (BASIC, &[], "[.o] | @yaml", "- {p: 1, q: [1]}\n\n"),
    (BASIC, &[], "[.o] | tostring", "- {p: 1, q: [1]}\n"),
    (BASIC, &[], "\"\\([.o])\"", "- {p: 1, q: [1]}\n"),
    (BASIC, &[], "{\"s\": ([.o] | to_yaml)}", "s: |\n  - {p: 1, q: [1]}\n"),
    (BASIC, &[], "{\"s\": ([.o] | tostring)}", "s: \"- {p: 1, q: [1]}\"\n"),
    (BASIC, &[], "[.o] | to_yaml | length", "17\n"),
    (BASIC, &[], "[.o] | tostring | length", "16\n"),
    // Reorder and reshape rows (#6933).
    (BASIC, &[], ".l | sort | to_yaml", "[1, 2]\n\n"),
    (BASIC, &[], ".l | reverse | to_yaml", "[2, 1]\n\n"),
    (BASIC, &[], ".l | unique | tostring", "[1, 2]\n"),
    (BASIC, &[], ".l | . + [3] | to_yaml", "[1, 2, 3]\n\n"),
    (BASIC, &[], ".o | pick([\"p\"]) | to_yaml", "{p: 1}\n\n"),
    (BASIC, &[], ".o | with_entries(.) | to_yaml", "p: 1\nq: [1]\n\n"),
    (BASIC, &[], ".o | to_entries | to_yaml", "- key: p\n  value: 1\n- key: q\n  value: [1]\n\n"),
    // Trailing comments and nested comments.
    (COMMENTED, &[], "[.o] | to_yaml", "- {p: 1, q: [1]} # oc\n\n"),
    (COMMENTED, &[], "{\"k\": .o} | to_yaml", "k: {p: 1, q: [1]} # oc\n\n"),
    (COMMENTED, &[], "{\"k\": .o} | .k | to_yaml", "{p: 1, q: [1]} # oc\n\n"),
    (COMMENTED, &[], "[.o] | tostring", "- {p: 1, q: [1]} # oc\n"),
    (COMMENTED, &[], ".l | sort | to_yaml", "[1, 2] # lc\n\n"),
    (COMMENTED, &[], ".l | reverse | to_yaml", "[2, 1] # lc\n\n"),
    (COMMENTED, &[], ".l | unique | tostring", "[1, 2] # lc\n"),
    (COMMENTED, &[], ".l | . + [3] | to_yaml", "[1, 2, 3] # lc\n\n"),
    (COMMENTED, &[], ".o | pick([\"p\"]) | to_yaml", "{p: 1} # oc\n\n"),
    // `-o=json` and `-P` preserve YAML style inside encoded strings.
    (COMMENTED, &["-o=json"], "[.o] | to_yaml", "\"- {p: 1, q: [1]} # oc\\n\"\n"),
    (COMMENTED, &["-o=json"], "{\"k\": .o} | .k | to_yaml", "\"{p: 1, q: [1]} # oc\\n\"\n"),
    (COMMENTED, &["-o=json"], "[.o] | tostring", "\"- {p: 1, q: [1]} # oc\"\n"),
    (COMMENTED, &["-o=json"], "\"\\([.o])\"", "\"- {p: 1, q: [1]} # oc\"\n"),
    (COMMENTED, &["-o=json"], ".l | sort | to_yaml", "\"[1, 2] # lc\\n\"\n"),
    (COMMENTED, &["-o=json"], ".l | reverse | to_yaml", "\"[2, 1] # lc\\n\"\n"),
    (COMMENTED, &["-o=json"], ".l | unique | tostring", "\"[1, 2] # lc\"\n"),
    (COMMENTED, &["-o=json"], ".o | pick([\"p\"]) | to_yaml", "\"{p: 1} # oc\\n\"\n"),
    (COMMENTED, &["-o=json"], ".o | with_entries(.) | to_yaml", "\"p: 1\\nq: [1]\\n\"\n"),
    (COMMENTED, &["-o=json"], ".o | to_entries | to_yaml", "\"- key: p\\n  value: 1\\n- key: q\\n  value: [1]\\n\"\n"),
    (COMMENTED, &["-P"], "[.o] | to_yaml", "- {p: 1, q: [1]} # oc\n\n"),
    (COMMENTED, &["-o=props"], "{\"s\": ([.o] | to_yaml)}", "s = - {p: 1, q: [1]} # oc\\n\n"),
    // `tostring` double-quoting inside copied containers and with `--unwrapScalar=false`.
    ("b: 1\na: [3, 4]\n", &[], "[.b, (.a | tostring)] | to_yaml", "- 1\n- \"[3, 4]\"\n\n"),
    ("l: [1, 2]\n", &["--unwrapScalar=false"], ".l | sort | tostring", "\"[1, 2]\"\n"),
    ("l: [1, 2]\n", &["-P", "--unwrapScalar=false"], ".l | sort | tostring", "'[1, 2]'\n"),
    ("a: |+\n  hi\n\n", &["-o=json"], "[.a] | tostring", "\"- |+\\n  hi\"\n"),
    // Indentation rules (`to_yaml(N)` and `-I=N`).
    (BLOCK, &[], "{\"k\": .b} | to_yaml(4)", "k:\n    a:\n        c: 2\n    x: [1, 2]\n\n"),
    (BLOCK, &[], "{\"k\": .b} | to_yaml(0)", "k:\n    a:\n        c: 2\n    x: [1, 2]\n\n"),
    (BLOCK, &["-I=4"], "{\"k\": .b} | tostring", "k:\n    a:\n        c: 2\n    x: [1, 2]\n"),
    (BLOCK, &["-I=0"], "{\"k\": .b} | tostring", "k:\n    a:\n        c: 2\n    x: [1, 2]\n"),
    // Root header and foot comments on root reorders.
    ("# h\n- 1 # a\n- 2 # b\n", &[], ". | sort | to_yaml", "# h\n- 1 # a\n- 2 # b\n\n"),
    ("# h\n- 1 # a\n- 2 # b\n", &[], ". | reverse | to_yaml", "# h\n- 2 # b\n- 1 # a\n\n"),
    ("# h\n- 1 # a\n- 2 # b\n# foot\n", &[], ". | sort | to_yaml", "# h\n- 1 # a\n- 2 # b\n# foot\n\n"),
    // Anchors and aliases (flow and block); dangling aliases in collections dereference (#8909).
    (ALIAS, &[], "[.a] | to_yaml", "- &a {p: 1}\n\n"),
    (ALIAS, &[], "{\"k\": .a} | to_yaml", "k: &a {p: 1}\n\n"),
    (ALIAS, &[], "{\"k\": .a} | .k | to_yaml", "&a {p: 1}\n\n"),
    ("a: &a\n  p: 1\n", &[], "{\"k\": .a} | .k | to_yaml", "&a\np: 1\n\n"),
    (ALIAS, &[], "[.b] | to_yaml", "- {p: 1}\n\n"),
    (ALIAS, &[], "{\"k\": .b} | to_yaml", "k: {p: 1}\n\n"),
    (ALIAS, &[], "{\"k\": .b} | .k | to_yaml", "*a\n\n"),
    (ALIAS, &[], "[.a, .b] | to_yaml", "- &a {p: 1}\n- *a\n\n"),
    // `-p json` keeps block style (no YAML flow style to preserve).
    ("{\"o\":{\"p\":1}}", &["-p", "json"], "[.o] | to_yaml", "- p: 1\n\n"),
    ("{\"l\":[1,2]}", &["-p", "json"], ".l | sort | to_yaml", "- 1\n- 2\n\n"),
    // Scalar fallback inside `split_yaml_encoder` and while `stamped()` is true.
    ("a: 1\n", &[], ".a | . + 1 | to_yaml", "2\n\n"),
    ("o: {p: 1, q: [1]}\n", &[], "[.o] | length | to_yaml", "1\n\n"),
];

#[test]
fn to_yaml_and_tostring_keep_copied_and_reshaped_style_6933() -> Result<()> {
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
    let (_, _, code) = run_yq_stdin_with_stderr(".a | sort | to_yaml", "a: 1\n", &[])?;
    assert_eq!(code, 1);
    Ok(())
}
