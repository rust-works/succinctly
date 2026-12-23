//! #6933: yq's `to_yaml`, `@yaml`, `tostring`, and string interpolation keep source flow style,
//! comments, anchors, and aliases for values copied, constructed, reshaped, reordered, written
//! behind a navigation, or exploded from the document, including under `-o=json` and `-P`.
//!
//! Every expected output was captured live from pinned yq v4.53.3, except dangling aliases inside
//! collections (`[.b] | to_yaml`, `{"k": .b} | to_yaml`), which dereference per ADR-0018 rule 4(a)
//! and #8909, and the known gaps noted inline below.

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
    // Navigated writes and root writes (#6933 part 2).
    (BASIC, &[], ".l | .[0] = 9 | to_yaml", "[9, 2]\n\n"),
    (BASIC, &[], ".o | .p = 5 | to_yaml", "{p: 5, q: [1]}\n\n"),
    (BASIC, &[], ".o | del(.p) | to_yaml", "{q: [1]}\n\n"),
    (BASIC, &[], ".l | .[0] = 9 | @yaml", "[9, 2]\n\n"),
    (BASIC, &[], ".o | .p = 5 | @yaml", "{p: 5, q: [1]}\n\n"),
    (BASIC, &[], ".o | del(.p) | @yaml", "{q: [1]}\n\n"),
    (BASIC, &[], ".l | .[0] = 9 | tostring", "[9, 2]\n"),
    (BASIC, &[], ".o | .p = 5 | tostring", "{p: 5, q: [1]}\n"),
    (BASIC, &[], ".o | del(.p) | tostring", "{q: [1]}\n"),
    (BASIC, &[], "\"\\(.l | .[0] = 9)\"", "[9, 2]\n"),
    (BASIC, &[], "\"\\(.o | .p = 5)\"", "{p: 5, q: [1]}\n"),
    (BASIC, &[], "\"\\(.o | del(.p))\"", "{q: [1]}\n"),
    (BASIC, &[], ".o | .p += 1 | to_yaml", "{p: 2, q: [1]}\n\n"),
    (BASIC, &[], ".l | .[0] += 1 | to_yaml", "[2, 2]\n\n"),
    (BASIC, &[], ".o | .q[0] = 9 | to_yaml", "{p: 1, q: [9]}\n\n"),
    (BASIC, &[], ".o | (.p = 5 | del(.q)) | to_yaml", "{p: 5}\n\n"),
    (BASIC, &[], ".o | .p = 5 | to_yaml(0)", "{p: 5, q: [1]}\n\n"),
    (BASIC, &[], ".o | .p = 5 | to_yaml(4)", "{p: 5, q: [1]}\n\n"),
    (BASIC, &["-P"], ".o | .p = 5 | to_yaml", "{p: 5, q: [1]}\n\n"),
    (BASIC, &["-o=json"], ".o | .p = 5 | to_yaml", "\"{p: 5, q: [1]}\\n\"\n"),
    (BASIC, &["-o=json"], ".l | .[0] = 9 | to_yaml", "\"[9, 2]\\n\"\n"),
    (BASIC, &["-o=json"], ".o | del(.p) | to_yaml", "\"{q: [1]}\\n\"\n"),
    (BASIC, &["-o=json"], ".o | .p = 5 | tostring", "\"{p: 5, q: [1]}\"\n"),
    (BASIC, &["-o=json"], "\"\\(.o | .p = 5)\"", "\"{p: 5, q: [1]}\"\n"),
    (BASIC, &[], ".o.p = 5 | .o | to_yaml", "{p: 5, q: [1]}\n\n"),
    (BASIC, &[], "del(.o.p) | .o | to_yaml", "{q: [1]}\n\n"),
    (BASIC, &[], ". | .o.p = 5 | to_yaml", "o: {p: 5, q: [1]}\nl: [1, 2]\n\n"),
    (BASIC, &[], ".o |= (.p = 5) | to_yaml", "o: {p: 5, q: [1]}\nl: [1, 2]\n\n"),
    (BASIC, &[], ".o | .p style = \"double\" | to_yaml", "{p: \"1\", q: [1]}\n\n"),
    (BASIC, &[], ".o | .p tag = \"!!str\" | to_yaml", "{p: \"1\", q: [1]}\n\n"),
    (BASIC, &[], ".missing | .p = 5 | to_yaml", "p: 5\n\n"),
    (BASIC, &[], ".missing | del(.p) | to_yaml", "null\n\n"),
    // Missing-target metadata write under `-o=json` does not trigger `#2679` (falls back to block).
    (BASIC, &["-o=json"], ".missing | .p style = \"double\" | to_yaml", "\"p: null\\n\"\n"),
    // Empty-yielding single-slot interpolation prints an empty string.
    (BASIC, &[], "\"\\(.o | .p = 5 | select(false))\"", "\n"),
    (BASIC, &["-o=json"], "\"\\(.o | .p = 5 | select(false))\"", "\"\"\n"),
    (COMMENTED, &[], ".l | .[0] = 9 | to_yaml", "[9, 2] # lc\n\n"),
    (COMMENTED, &[], ".o | .p = 5 | to_yaml", "{p: 5, q: [1]} # oc\n\n"),
    (COMMENTED, &[], ".o | del(.p) | to_yaml", "{q: [1]} # oc\n\n"),
    (COMMENTED, &["-o=json"], ".o | .p = 5 | to_yaml", "\"{p: 5, q: [1]} # oc\\n\"\n"),
    ("b:\n  p: 1\n  q:\n    - 1\n    - 2\n", &[], ".b | .p = 5 | to_yaml", "p: 5\nq:\n  - 1\n  - 2\n\n"),
    ("b:\n  p: 1\n  q:\n    - 1\n    - 2\n", &[], ".b | del(.p) | to_yaml", "q:\n  - 1\n  - 2\n\n"),
    ("b:\n  p: 1\n  q:\n    - 1\n    - 2\n", &[], ".b | .q[0] = 9 | to_yaml", "p: 1\nq:\n  - 9\n  - 2\n\n"),
    ("b:\n  p: 1\n  q:\n    - 1\n    - 2\n", &[], ".b | .p = 5 | to_yaml(4)", "p: 5\nq:\n    - 1\n    - 2\n\n"),
    ("b:\n  p: 1\n  q:\n    - 1\n    - 2\n", &[], ".b | .p = 5 | to_yaml(0)", "p: 5\nq:\n    - 1\n    - 2\n\n"),
    ("b:\n  p: 1\n  q:\n    - 1\n    - 2\n", &["-I=4"], ".b | .p = 5 | tostring", "p: 5\nq:\n    - 1\n    - 2\n"),
    ("o: {p: 1, q: [1]}\n---\no: {p: 2, q: [3]}\n", &[], ".o | .p = 5 | to_yaml", "{p: 5, q: [1]}\n\n---\n{p: 5, q: [3]}\n\n"),
    ("{\"o\":{\"p\":1,\"q\":[1]}}", &["-p", "json"], ".o | .p = 5 | to_yaml", "p: 5\nq:\n  - 1\n\n"),
    // `explode(.)` and navigated `explode(.)` (#6933 part 2).
    (BASIC, &[], ".o | explode(.)", "{p: 1, q: [1]}\n"),
    (BASIC, &[], ".o | explode(.) | to_yaml", "{p: 1, q: [1]}\n\n"),
    (BASIC, &[], ".o | explode(.) | @yaml", "{p: 1, q: [1]}\n\n"),
    (BASIC, &[], ".o | explode(.) | tostring", "{p: 1, q: [1]}\n"),
    (BASIC, &[], "\"\\(.o | explode(.))\"", "{p: 1, q: [1]}\n"),
    (BASIC, &[], ".missing | explode(.) | to_yaml", "null\n\n"),
    ("a: &a {p: 1}\nb: {x: *a}\n", &[], "explode(.) | to_yaml", "a: {p: 1}\nb: {x: {p: 1}}\n\n"),
    ("a: &a {p: 1}\nb: {x: *a}\n", &[], "explode(.) | .b | to_yaml", "{x: {p: 1}}\n\n"),
    ("a: &a {p: 1}\nb: {x: *a}\n", &[], ".b | explode(.) | to_yaml", "{x: {p: 1}}\n\n"),
    ("a: &a {p: 1}\nb: {x: *a}\n", &[], ".b | explode(.) | @yaml", "{x: {p: 1}}\n\n"),
    ("a: &a {p: 1}\nb: {x: *a}\n", &[], ".b | explode(.) | tostring", "{x: {p: 1}}\n"),
    ("a: &a {p: 1}\nb: {x: *a}\n", &[], "\"\\(.b | explode(.))\"", "{x: {p: 1}}\n"),
    ("a: &a {p: 1}\nb: {x: *a}\n", &["-o=json"], ".b | explode(.) | to_yaml", "\"{x: {p: 1}}\\n\"\n"),
    ("a: &a {p: 1}\nb: {x: *a}\n", &["-P"], ".b | explode(.) | to_yaml", "{x: {p: 1}}\n\n"),
    ("a: &a {p: 1}\nb: {x: *a}\n", &[], ".missing | explode(.) | to_yaml", "null\n\n"),
    // Known gap: navigated writes other than `explode(.)` on aliased documents expand dangling
    // aliases soundly (#8909) with their target's flow style (#2651), while the outer mapping falls
    // back to block style (yq prints `{x: *a, y: 2}`).
    ("a: &a {p: 1}\nb: {x: *a}\n", &[], ".b | .y = 2 | to_yaml", "x: {p: 1}\ny: 2\n\n"),
    ("a: &a {p: 1} # ac\nb: {x: *a} # bc\n", &[], ".b | explode(.) | to_yaml", "{x: {p: 1}} # bc\n\n"),
    ("a: &a {p: 1} # ac\nb: {x: *a} # bc\n", &[], "explode(.) | to_yaml", "a: {p: 1} # ac\nb: {x: {p: 1}} # bc\n\n"),
    ("a: &a\n  p: 1\nb:\n  x: *a\n", &[], "explode(.) | to_yaml", "a:\n  p: 1\nb:\n  x:\n    p: 1\n\n"),
    ("a: &a\n  p: 1\nb: {x: *a}\n", &[], ".b | explode(.) | to_yaml", "{x: {p: 1}}\n\n"),
    // `explode(.)` on a bare alias promotes the target's flow style (#2651).
    (ALIAS, &[], ".b | explode(.) | to_yaml", "{p: 1}\n\n"),
    ("a: 1\n", &[], ".a | .p = 5 | to_yaml", "1\n\n"),
    ("a: 1\n", &[], ".a | explode(.) | to_yaml", "1\n\n"),
    ("a: &a 1\nb: *a\n", &[], ".b | explode(.) | to_yaml", "1\n\n"),
    ("a: 1\n", &[], ".a | . style = \"double\" | to_yaml", "1\n\n"),
    ("a: 1\n", &[], "\"\\(.a | . + 1)\"", "2\n"),
    // Known gap: multi-part interpolation falls back to block style (yq prints `"x={p: 5}"`).
    ("o: {p: 1}\n", &["-o=json"], "\"x=\\(.o | .p = 5)\"", "\"x=p: 5\"\n"),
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
    let (_, _, code) = run_yq_stdin_with_stderr(".o | .p = error(\"boom\") | to_yaml", BASIC, &[])?;
    assert_eq!(code, 1);
    let (_, _, code) = run_yq_stdin_with_stderr("\"\\(.o | .p = error(\"boom\"))\"", BASIC, &[])?;
    assert_eq!(code, 1);
    Ok(())
}
