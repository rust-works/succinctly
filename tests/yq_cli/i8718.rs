//! #8718: yq's `select(...)` over an alias node reads the alias node itself (tag/type `""`,
//! `length` 0, `has(_)` false, `==`/`!=` never equal to a value, truthy in boolean context),
//! while explicit steps (`.p`, `.[0]`) still follow the alias. Recursive descents (`..`, `...`,
//! `(.y, .x) | ..`, and targets with multiple `..` or `...`) all stop at untouched alias nodes.
//! Every row is a live yq v4.53.3 capture (`-o=json -I=0` or default YAML), plus anchor soundness
//! where yq emits a dangling alias and jq 1.7.1 non-regression.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin, run_yq_stdin_with_stderr};

const SCALAR: &str = "x: &a 1\ny: *a\n";
const STR: &str = "x: &a hello\ny: *a\n";
const BOOL_F: &str = "x: &a false\ny: *a\n";
const NULL_A: &str = "x: &a null\ny: *a\n";
const MAP: &str = "b: &b {p: 1, q: 2}\nc: *b\n";
const NEST: &str = "i: &i 1\nb: &b {p: *i, q: 2}\nc: *b\n";
const TAGS: &str = "x: &a [1, 2]\ny: *a\nz: [3]\n";
const SEQ: &str = "x: &a [1, 2, 3]\ny: *a\n";
const SEQ6: &str = "x: &a [1, 2, 3, 4, 5, 6]\ny: *a\n";
const DEEP: &str = "x: &a [[1, 2], 3]\ny: *a\n";
const DEEP6: &str = "x: &a [[1, 2, 3, 4, 5], 9]\ny: *a\n";
const NESTED: &str = "x: &o {p: &i [1, 2], q: 3}\ny: *o\nz: *i\n";
const TREE: &str = "a:\n  b: 1\n  c: 2\n";
const ALIAS_MAP: &str = "a: &a {p: 1}\nb: *a\n";
const DUP: &str = "a: 1\na: 2\nb: 3\n";
const AB: &str = "a: 1\nb: 2\n";
const ANULL: &str = "a: null\n";

/// `(document, filter, yq v4.53.3 -o=json -I=0 output)`.
const JSON_ROWS: &[(&str, &str, &str)] = &[
    // 1. Scalar alias comparisons, truthiness, length, and tag/type in del and writes.
    (SCALAR, "del(.. | select(. == 1))", r#"{"y":1}"#),
    (SCALAR, "del(.[] | select(. == 1))", r#"{"y":1}"#),
    (SCALAR, "del(.y | select(. == 1))", r#"{"x":1,"y":1}"#),
    (SCALAR, "del(.[] | select(. != 1))", r#"{"x":1}"#),
    (SCALAR, "(.. | select(. == 1)) = 9", r#"{"x":9,"y":9}"#),
    (SCALAR, "(.[] | select(. == 1)) = 9", r#"{"x":9,"y":9}"#),
    (SCALAR, "(.[] | select(. != 1)) = 9", r#"{"x":1,"y":9}"#),
    (
        SCALAR,
        "(.. | select(. == 1)) |= . + 10",
        r#"{"x":11,"y":11}"#,
    ),
    (SCALAR, "(.[] | select(. == 1)) += 10", r#"{"x":11,"y":11}"#),
    (
        SCALAR,
        r#"del(.[] | select(type == "!!int"))"#,
        r#"{"y":1}"#,
    ),
    (
        SCALAR,
        r#"(.[] | select(type == "!!int")) = 9"#,
        r#"{"x":9,"y":9}"#,
    ),
    (
        SCALAR,
        r#"(.[] | select(type != "!!int")) = 9"#,
        r#"{"x":1,"y":9}"#,
    ),
    (
        SCALAR,
        r#"(.[] | select(tag == "!!int")) += 5"#,
        r#"{"x":6,"y":6}"#,
    ),
    (
        SCALAR,
        r#"(.. | select(tag == "!!int")) |= . + 1"#,
        r#"{"x":2,"y":2}"#,
    ),
    (STR, r#"del(.. | select(. == "hello"))"#, r#"{"y":"hello"}"#),
    (STR, "del(.. | select(length == 5))", r#"{"y":"hello"}"#),
    (STR, "del(.[] | select(length == 0))", r#"{"x":"hello"}"#),
    (BOOL_F, "del(.[] | select(not))", r#"{"y":false}"#),
    (BOOL_F, "del(.[] | select(.))", r#"{"x":false}"#),
    (BOOL_F, "(.[] | select(.)) = 5", r#"{"x":false,"y":5}"#),
    (NULL_A, "del(.[] | select(. == null))", r#"{"y":null}"#),
    (NULL_A, "(.[] | select(. == null)) = 5", r#"{"x":5,"y":5}"#),
    (NULL_A, "del(.[] | select(not))", r#"{"y":null}"#),
    // 2. Mapping alias `has`, `length`, explicit `.p` steps, and nested aliases.
    (
        MAP,
        r#"del(.. | select(has("p")))"#,
        r#"{"c":{"p":1,"q":2}}"#,
    ),
    (
        MAP,
        r#"del(.[] | select(has("p")))"#,
        r#"{"c":{"p":1,"q":2}}"#,
    ),
    (MAP, r#"(.[] | select(has("p"))) = 5"#, r#"{"b":5,"c":5}"#),
    (
        MAP,
        r#"(.[] | select(has("p") | not)) = 5"#,
        r#"{"b":{"p":1,"q":2},"c":5}"#,
    ),
    (MAP, "del(.. | select(.p == 1))", "{}"),
    (MAP, "del(.[] | select(.p == 1))", "{}"),
    (MAP, "(.[] | select(.p == 1)) = 5", r#"{"b":5,"c":5}"#),
    (
        MAP,
        "del(.[] | select(length == 0))",
        r#"{"b":{"p":1,"q":2}}"#,
    ),
    (
        MAP,
        r#"del(.[] | select(tag == "!!map" and has("p")))"#,
        r#"{"c":{"p":1,"q":2}}"#,
    ),
    (
        NEST,
        "del(.[] | select(.p == 1))",
        r#"{"i":1,"b":{"p":1,"q":2},"c":{"p":1,"q":2}}"#,
    ),
    (NEST, "del(.[] | select(.q == 2))", r#"{"i":1}"#),
    (
        NEST,
        "del(.. | select(. == 1))",
        r#"{"b":{"p":1,"q":2},"c":{"p":1,"q":2}}"#,
    ),
    (
        NEST,
        "(.. | select(. == 1)) = 9",
        r#"{"i":9,"b":{"p":9,"q":2},"c":{"p":9,"q":2}}"#,
    ),
    // 3. Tag/type/length selections in writes (`=`, `|=`, `+=`), rebinds, and `key` + alias.
    (
        TAGS,
        r#"(.[] | select(tag != "!!seq")) = 5"#,
        r#"{"x":[1,2],"y":5,"z":[3]}"#,
    ),
    (
        TAGS,
        r#"(.[] | select(tag != "!!seq")) |= 5"#,
        r#"{"x":[1,2],"y":5,"z":[3]}"#,
    ),
    (
        TAGS,
        r#"(.[] | select(tag == "!!seq")) = 5"#,
        r#"{"x":5,"y":5,"z":5}"#,
    ),
    (
        TAGS,
        r#"(.[] | select(tag == "")) = 5"#,
        r#"{"x":[1,2],"y":5,"z":[3]}"#,
    ),
    (
        TAGS,
        r#"(.[] | select(type != "!!seq")) = 5"#,
        r#"{"x":[1,2],"y":5,"z":[3]}"#,
    ),
    (
        TAGS,
        r#"(.[] | select(type == "!!seq")) = 5"#,
        r#"{"x":5,"y":5,"z":5}"#,
    ),
    (
        TAGS,
        r#"(.. | select(tag == "!!seq")) = 5"#,
        r#"{"x":5,"y":5,"z":5}"#,
    ),
    (
        TAGS,
        r#"(.. | select(tag == "")) = 5"#,
        r#"{"x":[1,2],"y":5,"z":[3]}"#,
    ),
    (
        TAGS,
        r#"(.[] | select(tag == "!!seq")) |= . + [9]"#,
        r#"{"x":[1,2,9],"y":[1,2,9],"z":[3,9]}"#,
    ),
    (
        TAGS,
        r#"(.[] | select(tag == "!!seq")) += [9]"#,
        r#"{"x":[1,2,9],"y":[1,2,9],"z":[3,9]}"#,
    ),
    (
        TAGS,
        "(.[] | select(length == 0)) = 5",
        r#"{"x":[1,2],"y":5,"z":[3]}"#,
    ),
    (
        TAGS,
        "(.[] | select(.[0] == 1)) = 5",
        r#"{"x":5,"y":5,"z":[3]}"#,
    ),
    (TAGS, "del(.[] | select(.[0] == 1))", r#"{"z":[3]}"#),
    (
        TAGS,
        r#".y = [9] | (.[] | select(tag != "!!seq")) = 5"#,
        r#"{"x":[1,2],"y":[9],"z":[3]}"#,
    ),
    (
        TAGS,
        ".y = [9] | del(.. | select(. == 9))",
        r#"{"x":[1,2],"y":[],"z":[3]}"#,
    ),
    (
        SCALAR,
        r#"del(.[] | select(key == "y" and tag == ""))"#,
        r#"{"x":1}"#,
    ),
    (
        SCALAR,
        r#"del(.[] | select(key == "x" and . == 1))"#,
        r#"{"y":1}"#,
    ),
    // 4. `...`, `(.y, .x) | ..`, and multi-`..` / multi-`...` shapes.
    (
        SEQ6,
        "del(... | select(. == 2))",
        r#"{"x":[1,3,4,5,6],"y":[1,3,4,5,6]}"#,
    ),
    (
        SEQ6,
        "(... | select(. == 2)) = 9",
        r#"{"x":[1,9,3,4,5,6],"y":[1,9,3,4,5,6]}"#,
    ),
    (
        SEQ6,
        r#"del(... | select(. == "y"))"#,
        r#"{"x":[1,2,3,4,5,6]}"#,
    ),
    (
        SEQ6,
        r#"del(... | select(. == "x"))"#,
        r#"{"y":[1,2,3,4,5,6]}"#,
    ),
    (
        SEQ6,
        "del((.y, .x) | .. | select(. == 2))",
        r#"{"x":[1,3,4,5,6],"y":[1,3,4,5,6]}"#,
    ),
    (
        SEQ6,
        "del((.x, .y) | .. | select(. == 2))",
        r#"{"x":[1,3,4,5,6],"y":[1,3,4,5,6]}"#,
    ),
    (
        SEQ6,
        "((.y, .x) | .. | select(. == 2)) = 9",
        r#"{"x":[1,9,3,4,5,6],"y":[1,9,3,4,5,6]}"#,
    ),
    (
        SEQ6,
        "del((.y, .x) | ... | select(. == 2))",
        r#"{"x":[1,3,4,5,6],"y":[1,3,4,5,6]}"#,
    ),
    (
        SEQ6,
        "del(.. | .. | select(. == 2))",
        r#"{"x":[1,5,6],"y":[1,5,6]}"#,
    ),
    (
        SEQ6,
        "(.. | .. | select(. == 2)) = 9",
        r#"{"x":[1,9,3,4,5,6],"y":[1,9,3,4,5,6]}"#,
    ),
    (
        SEQ6,
        "del(... | ... | select(. == 2))",
        r#"{"x":[1,5,6],"y":[1,5,6]}"#,
    ),
    (
        SEQ6,
        "del(.y | .. | .. | select(. == 2))",
        r#"{"x":[1,2,3,4,5,6],"y":[1,2,3,4,5,6]}"#,
    ),
    (
        SEQ6,
        "del(.[] | .. | select(. == 2))",
        r#"{"x":[1,3,4,5,6],"y":[1,3,4,5,6]}"#,
    ),
    (
        SEQ6,
        "del(.[] | ... | select(. == 2))",
        r#"{"x":[1,3,4,5,6],"y":[1,3,4,5,6]}"#,
    ),
    (
        SEQ6,
        r#"del(.. | select(tag == "!!seq") | .. | select(. == 2))"#,
        r#"{"x":[1,3,4,5,6],"y":[1,3,4,5,6]}"#,
    ),
    (
        SEQ,
        "[...]",
        r#"[{"x":[1,2,3],"y":[1,2,3]},"x",[1,2,3],1,2,3,"y",[1,2,3]]"#,
    ),
    (
        SEQ,
        "[... | path]",
        r#"[[],["x"],["x"],["x",0],["x",1],["x",2],["y"],["y"]]"#,
    ),
    (
        SEQ,
        "[... | tag]",
        r#"["!!map","!!str","!!seq","!!int","!!int","!!int","!!str",""]"#,
    ),
    (
        DEEP6,
        "del(.. | .[]? | .. | select(. == 1))",
        r#"{"x":[[5],9],"y":[[5],9]}"#,
    ),
    (
        DEEP6,
        "del(.. | .[0] | .. | select(. == 1))",
        r#"{"x":[[4,5],9],"y":[[4,5],9]}"#,
    ),
    (
        DEEP6,
        "del((.y[0], .x) | .. | select(. == 1))",
        r#"{"x":[[3,4,5],9],"y":[[3,4,5],9]}"#,
    ),
    (SCALAR, "del(... | select(. == 1))", r#"{"y":1}"#),
    (SCALAR, r#"del(... | select(tag == "!!int"))"#, r#"{"y":1}"#),
    (SCALAR, r#"del(... | select(tag == ""))"#, r#"{"x":1}"#),
    (
        MAP,
        r#"del(... | select(has("p")))"#,
        r#"{"c":{"p":1,"q":2}}"#,
    ),
    (
        NESTED,
        "del(... | select(. == 1))",
        r#"{"x":{"p":[2],"q":3},"y":{"p":[2],"q":3},"z":[2]}"#,
    ),
    (
        NESTED,
        "del((.y, .x) | .. | select(. == 1))",
        r#"{"x":{"p":[2],"q":3},"y":{"p":[2],"q":3},"z":[2]}"#,
    ),
    (
        NESTED,
        "del(.. | .. | select(. == 1))",
        r#"{"x":{"p":[],"q":3},"y":{"p":[],"q":3},"z":[]}"#,
    ),
    // 5. Self-comparisons, `//` outside boolean context, terminal `select`, multi-output operands.
    (SCALAR, "del(.[] | select(. == .))", r#"{"y":1}"#),
    (SCALAR, "del(.[] | select(. != .))", r#"{"x":1}"#),
    (SCALAR, "del(.y | select(. == (1, 2)))", r#"{"x":1,"y":1}"#),
    (SCALAR, "del(.y | select(. != (1, 2)))", r#"{"x":1}"#),
    (BOOL_F, "del(.[] | select((. // 9) == 9))", r#"{"y":false}"#),
    (
        BOOL_F,
        "del(.[] | select((. // false) | not))",
        r#"{"y":false}"#,
    ),
    (
        BOOL_F,
        r#"del(.[] | select(. | select(tag == "")))"#,
        r#"{"x":false}"#,
    ),
    (
        BOOL_F,
        r#"del(.[] | select(select(tag == "")))"#,
        r#"{"x":false}"#,
    ),
    (
        BOOL_F,
        r#"del(.[] | select(. | select(tag == "!!bool")))"#,
        r#"{"x":false,"y":false}"#,
    ),
    (
        BOOL_F,
        "(.[] | select((. // 9) == 9)) = 5",
        r#"{"x":5,"y":5}"#,
    ),
    (
        BOOL_F,
        r#"del(.y | select((. // error("boom")) | not))"#,
        r#"{"x":false,"y":false}"#,
    ),
    (NULL_A, "del(.[] | select((. // 9) == 9))", r#"{"y":null}"#),
    (
        NULL_A,
        "del(.[] | select((. // false) | not))",
        r#"{"y":null}"#,
    ),
    (
        NULL_A,
        r#"del(.[] | select(. | select(tag == "")))"#,
        r#"{"x":null}"#,
    ),
    (SCALAR, "del(.[] | select((. // 9) == 1))", r#"{"y":1}"#),
    // 6. `...` with `is_key`, reader tails, vivify, edge inputs, and M2 streaming.
    (TREE, "del(... | select(is_key))", "{}"),
    (TREE, "del(.. | select(is_key))", r#"{"a":{"b":1,"c":2}}"#),
    (TREE, "del(... | select(is_key | not))", ""),
    (
        TREE,
        r#"del(... | select(is_key and . == "b"))"#,
        r#"{"a":{"c":2}}"#,
    ),
    (TREE, "del(... | select(. | is_key))", "{}"),
    (ALIAS_MAP, "del(... | select(is_key))", "{}"),
    (
        ALIAS_MAP,
        r#"del(... | select(is_key and . == "b"))"#,
        r#"{"a":{"p":1}}"#,
    ),
    (
        ALIAS_MAP,
        r#"del(... | select(is_key and . == "p"))"#,
        r#"{"a":{},"b":{}}"#,
    ),
    (AB, "del(... | line)", "{}"),
    (AB, "del(... | key)", "{}"),
    (ANULL, "del(... | .a[0])", r#"{"a":[]}"#),
    (DUP, "...", "{\"a\":1,\"a\":2,\"b\":3}\n\"a\"\n2\n\"b\"\n3"),
    (
        SEQ,
        "...",
        "{\"x\":[1,2,3],\"y\":[1,2,3]}\n\"x\"\n[1,2,3]\n1\n2\n3\n\"y\"\n[1,2,3]",
    ),
    (
        SEQ,
        r#"... | select(tag == "!!int") |= . + 1"#,
        "{\"x\":[2,3,4],\"y\":[2,3,4]}\n\"x\"\n[2,3,4]\n2\n3\n4\n\"y\"\n[2,3,4]",
    ),
    ("{}\n", "[...]", "[{}]"),
    ("[]\n", "[...]", "[[]]"),
    ("42\n", "[...]", "[42]"),
    ("null\n", "[...]", "[null]"),
    ("{}\n", "del(... | select(. == 1))", "{}"),
    ("[]\n", "del(... | select(. == 1))", "[]"),
    ("42\n", "del(... | select(. == 1))", "42"),
    ("null\n", "del(... | select(. == 1))", "null"),
    // 7. `kind` combined with `has`/`length`/value tests, piped `length`/`tag`, bracket keys, `.y | ..`.
    (
        TAGS,
        r#"(.[] | select(kind == "alias")) = 5"#,
        r#"{"x":[1,2],"y":5,"z":[3]}"#,
    ),
    (
        TAGS,
        r#"del(.[] | select(kind == "alias"))"#,
        r#"{"x":[1,2],"z":[3]}"#,
    ),
    (
        MAP,
        r#"del(.[] | select(kind == "map" and has("p")))"#,
        r#"{"c":{"p":1,"q":2}}"#,
    ),
    (
        MAP,
        r#"(.[] | select(kind == "map" and has("p"))) = 5"#,
        r#"{"b":5,"c":5}"#,
    ),
    (
        MAP,
        r#"del(.[] | select(kind == "alias" and length == 0))"#,
        r#"{"b":{"p":1,"q":2}}"#,
    ),
    (
        MAP,
        r#"(.[] | select(kind == "alias" and length == 0)) = 5"#,
        r#"{"b":{"p":1,"q":2},"c":5}"#,
    ),
    (
        SCALAR,
        r#"del(.[] | select(kind == "alias" and . == 1))"#,
        r#"{"x":1,"y":1}"#,
    ),
    (
        SCALAR,
        r#"del(.[] | select(kind == "alias" and . != 1))"#,
        r#"{"x":1}"#,
    ),
    (
        BOOL_F,
        r#"del(.[] | select(kind == "alias" and not))"#,
        r#"{"x":false,"y":false}"#,
    ),
    (
        BOOL_F,
        r#"del(.[] | select(kind == "alias" and .))"#,
        r#"{"x":false}"#,
    ),
    (
        MAP,
        "del(.[] | select((. | length) == 0))",
        r#"{"b":{"p":1,"q":2}}"#,
    ),
    (
        TAGS,
        r#"(.[] | select((. | tag) == "")) = 5"#,
        r#"{"x":[1,2],"y":5,"z":[3]}"#,
    ),
    (
        SEQ,
        "del(.y | .. | select(. == 9))",
        r#"{"x":[1,2,3],"y":[1,2,3]}"#,
    ),
    (
        SEQ,
        "del(.y | .. | select(. == 2))",
        r#"{"x":[1,2,3],"y":[1,2,3]}"#,
    ),
    (
        DEEP,
        "del(.y[0] | .. | select(. == 1))",
        r#"{"x":[[2],3],"y":[[2],3]}"#,
    ),
    (
        NEST,
        r#"del(.[] | select(.["p"] == 1))"#,
        r#"{"i":1,"b":{"p":1,"q":2},"c":{"p":1,"q":2}}"#,
    ),
];

/// `(document, filter, YAML output matching yq v4.53.3)`.
const YAML_ROWS: &[(&str, &str, &str)] = &[
    (
        TAGS,
        r#"(.[] | select(tag != "!!seq")) = 5"#,
        "x: &a [1, 2]\ny: 5\nz: [3]\n",
    ),
    (
        TAGS,
        r#"(.[] | select(tag == "!!seq")) = 5"#,
        "x: &a 5\ny: *a\nz: 5\n",
    ),
    (SCALAR, "(.. | select(. == 1)) = 9", "x: &a 9\ny: *a\n"),
    (
        SEQ6,
        "del(... | select(. == 2))",
        "x: &a [1, 3, 4, 5, 6]\ny: *a\n",
    ),
    (
        SEQ6,
        "del((.y, .x) | .. | select(. == 2))",
        "x: &a [1, 3, 4, 5, 6]\ny: *a\n",
    ),
];

#[test]
fn alias_selections_and_uncounted_descents_match_yq_8718() -> Result<()> {
    for (document, filter, expected) in JSON_ROWS {
        let (out, code) = run_yq_stdin(filter, document, &["-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), code),
            (*expected, 0),
            "{filter} over {document:?}"
        );
    }
    Ok(())
}

#[test]
fn alias_selections_and_descents_preserve_yaml_and_anchor_soundness_8718() -> Result<()> {
    for (document, filter, expected) in YAML_ROWS {
        let (out, code) = run_yq_stdin(filter, document, &[])?;
        assert_eq!(
            (out.as_str(), code),
            (*expected, 0),
            "{filter} over {document:?}"
        );
    }
    // Anchor soundness (ADR-0018 rule 4(a)): yq prints dangling `y: *a`, succinctly prints `y: 1`.
    let (out, code) = run_yq_stdin("del(.. | select(. == 1))", SCALAR, &[])?;
    assert_eq!((out.as_str(), code), ("y: 1\n", 0));
    Ok(())
}

#[test]
fn jq_mode_descents_are_untouched_8718() -> Result<()> {
    for (doc, filter, expected) in [
        (
            r#"{"x":[1,2,3],"y":[1,2,3]}"#,
            "del(.. | select(. == 2))",
            r#"{"x":[1,3],"y":[1,3]}"#,
        ),
        (
            r#"{"x":[1,2,3],"y":[1,2,3]}"#,
            "del((.y, .x) | .. | select(. == 2))",
            r#"{"x":[1,3],"y":[1,3]}"#,
        ),
        (
            r#"{"x":[1,2,3,4,5,6],"y":[1,2,3,4,5,6]}"#,
            "del(.. | .. | select(. == 2))",
            r#"{"x":[1,3,4,5,6],"y":[1,3,4,5,6]}"#,
        ),
    ] {
        let (out, code) = run_jq_stdin(filter, doc, &["-c"])?;
        assert_eq!(
            (out.trim_end(), code),
            (expected, 0),
            "jq {filter} over {doc:?}"
        );
    }
    Ok(())
}

#[test]
fn alias_selection_error_propagation_matches_yq_8718() -> Result<()> {
    for (doc, filter) in [
        (SCALAR, r#"del(.y | select(. == error("boom")))"#),
        (SCALAR, r#"del(.y | select(. != error("boom")))"#),
        (SCALAR, r#"del(.y | select(error("boom") == .))"#),
        (SCALAR, r#"del(.y | select(has(error("boom"))))"#),
        (SCALAR, r#"(.y | select(. == error("boom"))) = 9"#),
    ] {
        let (_out, err, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_ne!(code, 0, "{filter} should fail");
        assert!(
            err.contains("boom"),
            "{filter} stderr should contain boom, got: {err:?}"
        );
    }
    Ok(())
}

#[test]
fn alias_if_and_is_key_jq_extensions_8718() -> Result<()> {
    for (doc, filter, expected) in [
        (
            TAGS,
            r#"(.[] | if tag != "!!seq" then . else empty end) = 5"#,
            r#"{"x":[1,2],"y":5,"z":[3]}"#,
        ),
        (
            SCALAR,
            "del(.[] | if . == 1 then . else empty end)",
            r#"{"y":1}"#,
        ),
        (TREE, "del(... | if is_key then . else empty end)", "{}"),
        (
            BOOL_F,
            "del(.[] | select(if . then true else false end))",
            r#"{"x":false}"#,
        ),
        (SCALAR, "del(.y | select(. == empty))", r#"{"x":1,"y":1}"#),
        (SCALAR, "del(.y | select(. != empty))", r#"{"x":1,"y":1}"#),
        (
            MAP,
            "del(.c | select(has(empty)))",
            r#"{"b":{"p":1,"q":2},"c":{"p":1,"q":2}}"#,
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &["--jq-extensions", "-o=json", "-I=0"])?;
        assert_eq!(
            (out.trim_end(), code),
            (expected, 0),
            "--jq-extensions {filter} over {doc:?}"
        );
    }
    Ok(())
}
