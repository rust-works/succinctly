//! #9131: a `del()` target that reads metadata of its input (`line`, `. | tag`) inside an update, at
//! the document root, and `parent`. Every row was captured from yq v4.53.3 (`-o=json -I=0`), except
//! where a comment says what yq does.

use crate::run_yq_stdin;

const SMALL: &str = "a: {x: [1], c: 9}\n";
const TWO: &str = "a:\n  x: [1, 2]\n  c: 9\nb: 3\n";
const DEEP: &str = "a:\n  b: {x: [1], c: 9}\n  e: 4\nf: 5\n";
const ITEMS: &str = "a:\n  - {x: [1], c: 9}\n  - 7\n";
const NESTED: &str = "a: [[1], 2, 3]\n";
const NULL: &str = "a: ~\nf: 1\n";

const INT_DOCS: &[&str] = &[
    "a: {}\nb: 1\n",
    "a: {0: 5, 1: 6}\nb: 1\n",
    "a: {\"0\": 5, x: 6}\nb: 1\n",
    "a: [7, 8]\nb: 1\n",
    "a: {0: {c: 1, e: 2}, x: {c: 1}}\nb: {}\n",
    "a: {}\nb: {}\n",
    "a: {true: 1, 0: {c: 3}}\nb: {}\n",
    "a: &s {0: 1, x: 2}\nb: *s\n",
    "a: {0: [1, 2], 01: 5, '1': 6}\nb: {0: 7}\n",
];

/// Each row is `(document, filter, yq's output)`.
fn check(rows: &[(&str, &str, &str)]) {
    for &(doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"]).unwrap();
        assert_eq!((out.trim_end(), code), (expected, 0), "{filter} on {doc:?}");
    }
}

/// In an update the reader of `.` is the update's own target, so `del` deletes that.
#[test]
fn a_reader_of_an_updates_target_deletes_it_9131() {
    check(&[
        (SMALL, ".a |= del(line)", "{}"),
        (TWO, ".a |= del(line)", r#"{"b":3}"#),
        (NESTED, ".a |= del(line)", "{}"),
        (SMALL, ".a |= del(tag)", "{}"),
        (TWO, ".a |= del(tag)", r#"{"b":3}"#),
        (NESTED, ".a |= del(tag)", "{}"),
        (SMALL, ".a |= del(key)", "{}"),
        (TWO, ".a |= del(key)", r#"{"b":3}"#),
        (NESTED, ".a |= del(key)", "{}"),
        (SMALL, ".a |= del((. | style))", "{}"),
        (TWO, ".a |= del((. | style))", r#"{"b":3}"#),
        (NESTED, ".a |= del((. | style))", "{}"),
        (SMALL, ".a |= del(.c, (. | line))", "{}"),
        (TWO, ".a |= del(.c, (. | line))", r#"{"b":3}"#),
        (SMALL, ".a |= del((. | line), .c)", "{}"),
        (TWO, ".a |= del((. | line), .c)", r#"{"b":3}"#),
        (SMALL, ".a |= del(.x[2], (. | line), .c)", "{}"),
        (TWO, ".a |= del(.x[2], (. | line), .c)", r#"{"b":3}"#),
        (SMALL, "with(.a; del(line))", "{}"),
        (TWO, "with(.a; del(line))", r#"{"b":3}"#),
        (NESTED, "with(.a; del(line))", "{}"),
        (DEEP, ".a.b |= del(.c, line)", r#"{"a":{"e":4},"f":5}"#),
        (NULL, ".a.b |= del(.c, line)", r#"{"a":{},"f":1}"#),
        (
            DEEP,
            "with(.a.b; del(line) | .c = 1)",
            r#"{"a":{"e":4},"f":5}"#,
        ),
        (NULL, "with(.a.b; del(line) | .c = 1)", r#"{"a":{},"f":1}"#),
        (
            DEEP,
            "with(.a.b; .c = 1 | del(line))",
            r#"{"a":{"e":4},"f":5}"#,
        ),
        (NULL, "with(.a.b; .c = 1 | del(line))", r#"{"a":{},"f":1}"#),
        (DEEP, ".a[] |= del(line)", r#"{"a":{},"f":5}"#),
        (ITEMS, ".a[] |= del(line)", r#"{"a":[]}"#),
        (NULL, ".a[] |= del(line)", r#"{"a":[],"f":1}"#),
        (ITEMS, ".a[0] |= del(key)", r#"{"a":[7]}"#),
        (DEEP, ".a |= del(.[0], line)", r#"{"f":5}"#),
        (ITEMS, ".a |= del(.[0], line)", "{}"),
        (NULL, ".a |= del(.[0], line)", r#"{"f":1}"#),
        (DEEP, "(.a.b, .f) |= del(line)", r#"{"a":{"e":4}}"#),
        (NULL, "(.a.b, .f) |= del(line)", r#"{"a":{}}"#),
        (DEEP, ".a |= with(.b; del(line))", r#"{"a":{"e":4},"f":5}"#),
        (NULL, ".a |= with(.b; del(line))", r#"{"a":{},"f":1}"#),
        (DEEP, "[.a.b] | .[0] |= del(line)", "[]"),
        (NULL, "[.a.b] | .[0] |= del(line)", "[]"),
        (DEEP, ".a.b |= del(line | tag)", r#"{"a":{"e":4},"f":5}"#),
        (NULL, ".a.b |= del(line | tag)", r#"{"a":{},"f":1}"#),
        (DEEP, ".a.b |= del(anchor)", r#"{"a":{"e":4},"f":5}"#),
        (NULL, ".a.b |= del(anchor)", r#"{"a":{},"f":1}"#),
        (DEEP, ".a.b |= del(path)", r#"{"a":{"e":4},"f":5}"#),
        (NULL, ".a.b |= del(path)", r#"{"a":{},"f":1}"#),
        (
            DEEP,
            ".a.b |= del(.c | line)",
            r#"{"a":{"b":{"x":[1]},"e":4},"f":5}"#,
        ),
        (NULL, ".a.b |= del(.c | line)", r#"{"a":{"b":null},"f":1}"#),
    ]);
}

/// The root has no parent: yq pads for every target, then deletes from the back and stops there.
#[test]
fn a_reader_at_the_root_stops_the_delete_after_the_padding_9131() {
    check(&[
        (
            SMALL,
            "del(.a.x[2], (. | line), .a.c)",
            r#"{"a":{"x":[1,null,null]}}"#,
        ),
        (
            TWO,
            "del(.a.x[2], (. | line), .a.c)",
            r#"{"a":{"x":[1,2,null]},"b":3}"#,
        ),
        (
            SMALL,
            "del(.a.x[2], line)",
            r#"{"a":{"x":[1,null,null],"c":9}}"#,
        ),
        (
            TWO,
            "del(.a.x[2], line)",
            r#"{"a":{"x":[1,2,null],"c":9},"b":3}"#,
        ),
        (
            SMALL,
            "del(.a.x[3], line)",
            r#"{"a":{"x":[1,null,null,null],"c":9}}"#,
        ),
        (
            TWO,
            "del(.a.x[3], line)",
            r#"{"a":{"x":[1,2,null,null],"c":9},"b":3}"#,
        ),
        (SMALL, "del(.a.x[2])", r#"{"a":{"x":[1,null],"c":9}}"#),
        (TWO, "del(.a.x[2])", r#"{"a":{"x":[1,2],"c":9},"b":3}"#),
        (SMALL, "del(line)", r#"{"a":{"x":[1],"c":9}}"#),
        (TWO, "del(line)", r#"{"a":{"x":[1,2],"c":9},"b":3}"#),
        (NESTED, "del(line)", r#"{"a":[[1],2,3]}"#),
        (SMALL, "del(.a, line)", r#"{"a":{"x":[1],"c":9}}"#),
        (TWO, "del(.a, line)", r#"{"a":{"x":[1,2],"c":9},"b":3}"#),
        (NESTED, "del(.a, line)", r#"{"a":[[1],2,3]}"#),
        (SMALL, "del(line, .a)", "{}"),
        (TWO, "del(line, .a)", r#"{"b":3}"#),
        (NESTED, "del(line, .a)", "{}"),
        (DEEP, "del(.f, (line, .a))", r#"{"f":5}"#),
        (ITEMS, "del(.f, (line, .a))", "{}"),
        (NULL, "del(.f, (line, .a))", r#"{"f":1}"#),
        (
            DEEP,
            "del((.a.b.x[2], line))",
            r#"{"a":{"b":{"x":[1,null,null],"c":9},"e":4},"f":5}"#,
        ),
        (NULL, "del((.a.b.x[2], line))", r#"{"a":null,"f":1}"#),
        (
            DEEP,
            ". | del(.a.b.x[2], line)",
            r#"{"a":{"b":{"x":[1,null,null],"c":9},"e":4},"f":5}"#,
        ),
        (NULL, ". | del(.a.b.x[2], line)", r#"{"a":null,"f":1}"#),
        (
            DEEP,
            "del(.a.b.x[2], line) | .g = 1",
            r#"{"a":{"b":{"x":[1,null,null],"c":9},"e":4},"f":5,"g":1}"#,
        ),
        (
            NULL,
            "del(.a.b.x[2], line) | .g = 1",
            r#"{"a":null,"f":1,"g":1}"#,
        ),
        (
            DEEP,
            "del(.a.b.x[2], (line | tag))",
            r#"{"a":{"b":{"x":[1,null,null],"c":9},"e":4},"f":5}"#,
        ),
        (NULL, "del(.a.b.x[2], (line | tag))", r#"{"a":null,"f":1}"#),
        (DEEP, "del(.a.b.x[2], (.a | line))", r#"{"f":5}"#),
        (NULL, "del(.a.b.x[2], (.a | line))", r#"{"f":1}"#),
        (
            DEEP,
            "del(.q[1], line)",
            r#"{"a":{"b":{"x":[1],"c":9},"e":4},"f":5}"#,
        ),
        (ITEMS, "del(.q[1], line)", r#"{"a":[{"x":[1],"c":9},7]}"#),
        (NULL, "del(.q[1], line)", r#"{"a":null,"f":1}"#),
        (
            DEEP,
            "del(.a.b.x[3], (. | key), .f)",
            r#"{"a":{"b":{"x":[1,null,null],"c":9},"e":4}}"#,
        ),
        (NULL, "del(.a.b.x[3], (. | key), .f)", r#"{"a":null}"#),
    ]);
}

/// `parent` stops the delete where it reaches the root, and does nothing below it.
#[test]
fn parent_is_judged_by_the_node_it_reaches_9131() {
    check(&[
        (
            SMALL,
            ".a | del(.x[2], (. | parent), .c)",
            r#"{"x":[1,null,null]}"#,
        ),
        (
            TWO,
            ".a | del(.x[2], (. | parent), .c)",
            r#"{"x":[1,2,null]}"#,
        ),
        (SMALL, ".a | del(.c, parent)", r#"{"x":[1],"c":9}"#),
        (TWO, ".a | del(.c, parent)", r#"{"x":[1,2],"c":9}"#),
        (SMALL, ".a | del(parent, .c)", r#"{"x":[1]}"#),
        (TWO, ".a | del(parent, .c)", r#"{"x":[1,2]}"#),
        (
            SMALL,
            ".a | del(.x[2], parent)",
            r#"{"x":[1,null,null],"c":9}"#,
        ),
        (TWO, ".a | del(.x[2], parent)", r#"{"x":[1,2,null],"c":9}"#),
        (
            SMALL,
            ".a | del(.x[3], (. | parent), .c)",
            r#"{"x":[1,null,null,null]}"#,
        ),
        (
            TWO,
            ".a | del(.x[3], (. | parent), .c)",
            r#"{"x":[1,2,null,null]}"#,
        ),
        (DEEP, ".a.b | del(.c, parent)", r#"{"x":[1]}"#),
        (NULL, ".a.b | del(.c, parent)", "null"),
        (DEEP, ".a.b | del(.x[2], parent)", r#"{"x":[1,null],"c":9}"#),
        (NULL, ".a.b | del(.x[2], parent)", "null"),
        (
            DEEP,
            ".a.b | del(.c, parent | parent)",
            r#"{"x":[1],"c":9}"#,
        ),
        (NULL, ".a.b | del(.c, parent | parent)", "null"),
        (
            DEEP,
            ".a.b | del(.x[2], parent(2))",
            r#"{"x":[1,null,null],"c":9}"#,
        ),
        (NULL, ".a.b | del(.x[2], parent(2))", "null"),
    ]);
}

/// yq cannot delete the value of an integer mapping key, so a reader of it deletes nothing and the
/// body's other deletes still apply. `.a[0]` makes such a key.
#[test]
fn a_reader_keeps_the_value_of_an_integer_key_9131() {
    #[rustfmt::skip]
    check(&[
        (INT_DOCS[2], ".a[0] |= del(.)", r#"{"a":{"x":6},"b":1}"#),
        (INT_DOCS[3], ".a[0] |= del(.)", r#"{"a":[8],"b":1}"#),
        (INT_DOCS[0], ".a[0] |= del(line)", r#"{"a":{"0":null},"b":1}"#),
        (INT_DOCS[1], ".a[0] |= del(line)", r#"{"a":{"0":5,"1":6},"b":1}"#),
        (INT_DOCS[3], ".a[0] |= del(line)", r#"{"a":[8],"b":1}"#),
        (INT_DOCS[1], r#".a["0"] |= del(line)"#, r#"{"a":{"0":5,"1":6},"b":1}"#),
        (INT_DOCS[3], r#".a["0"] |= del(line)"#, r#"{"a":[8],"b":1}"#),
        (INT_DOCS[0], ".a[] |= del(line)", r#"{"a":{},"b":1}"#),
        (INT_DOCS[1], ".a[] |= del(line)", r#"{"a":{"0":5,"1":6},"b":1}"#),
        (INT_DOCS[3], ".a[] |= del(line)", r#"{"a":[],"b":1}"#),
        (INT_DOCS[3], ".a[1] |= del(.)", r#"{"a":[7],"b":1}"#),
        (INT_DOCS[2], ".a |= with(.[0]; del(.))", r#"{"a":{"x":6},"b":1}"#),
        (INT_DOCS[3], ".a |= with(.[0]; del(.))", r#"{"a":[8],"b":1}"#),
        (INT_DOCS[0], ".a[-1] |= del(line)", r#"{"a":{"-1":null},"b":1}"#),
        (INT_DOCS[1], ".a[-1] |= del(line)", r#"{"a":{"0":5,"1":6,"-1":null},"b":1}"#),
        (INT_DOCS[2], ".a[-1] |= del(line)", r#"{"a":{"0":5,"x":6,"-1":null},"b":1}"#),
        (INT_DOCS[3], ".a[-1] |= del(line)", r#"{"a":[7],"b":1}"#),
        (INT_DOCS[4], ".a[0] |= del(line, .c)", r#"{"a":{"0":{"e":2},"x":{"c":1}},"b":{}}"#),
        (INT_DOCS[5], ".a[0] |= del(line, .c)", r#"{"a":{"0":null},"b":{}}"#),
        (INT_DOCS[6], ".a[0] |= del(line, .c)", r#"{"a":{"true":1,"0":{}},"b":{}}"#),
        (INT_DOCS[7], ".a[0] |= del(line, .c)", r#"{"a":{"0":1,"x":2},"b":{"0":1,"x":2}}"#),
        (INT_DOCS[5], ".a[] |= del(.)", r#"{"a":{},"b":{}}"#),
        (INT_DOCS[4], ".[][0] |= del(line)", r#"{"a":{"0":{"c":1,"e":2},"x":{"c":1}},"b":{"0":null}}"#),
        (INT_DOCS[5], ".[][0] |= del(line)", r#"{"a":{"0":null},"b":{"0":null}}"#),
        (INT_DOCS[8], ".[][0] |= del(line)", r#"{"a":{"0":[1,2],"01":5,"1":6},"b":{"0":7}}"#),
        (INT_DOCS[6], ".[][0] |= del(line)", r#"{"a":{"true":1,"0":{"c":3}},"b":{"0":null}}"#),
        (INT_DOCS[7], ".[][0] |= del(line)", r#"{"a":{"0":1,"x":2},"b":{"0":1,"x":2}}"#),
    ]);
}

/// A key has no key, and nothing is above the root: such a target names nothing.
#[test]
fn a_key_of_a_key_and_a_climb_past_the_root_name_nothing_9131() {
    #[rustfmt::skip]
    check(&[
        (INT_DOCS[0], ".a |= del(key | key)", r#"{"a":{},"b":1}"#),
        (INT_DOCS[1], ".a |= del(key | key)", r#"{"a":{"0":5,"1":6},"b":1}"#),
        (INT_DOCS[2], ".a |= del(key | key)", r#"{"a":{"0":5,"x":6},"b":1}"#),
        (INT_DOCS[3], ".a |= del(key | key)", r#"{"a":[7,8],"b":1}"#),
        (INT_DOCS[0], ".a |= del(key | line | key)", r#"{"b":1}"#),
        (INT_DOCS[1], ".a |= del(key | line | key)", r#"{"b":1}"#),
        (INT_DOCS[2], ".a |= del(key | line | key)", r#"{"b":1}"#),
        (INT_DOCS[3], ".a |= del(key | line | key)", r#"{"b":1}"#),
        (INT_DOCS[0], ".a |= del(line | key | key)", r#"{"a":{},"b":1}"#),
        (INT_DOCS[1], ".a |= del(line | key | key)", r#"{"a":{"0":5,"1":6},"b":1}"#),
        (INT_DOCS[2], ".a |= del(line | key | key)", r#"{"a":{"0":5,"x":6},"b":1}"#),
        (INT_DOCS[3], ".a |= del(line | key | key)", r#"{"a":[7,8],"b":1}"#),
        (INT_DOCS[0], ".a | del(.[0], (key | key))", "{}"),
        (INT_DOCS[1], ".a | del(.[0], (key | key))", r#"{"0":5,"1":6}"#),
        (INT_DOCS[2], ".a | del(.[0], (key | key))", r#"{"x":6}"#),
        (INT_DOCS[3], ".a | del(.[0], (key | key))", "[8]"),
        (INT_DOCS[0], "del((parent | line), .a)", r#"{"b":1}"#),
        (INT_DOCS[1], "del((parent | line), .a)", r#"{"b":1}"#),
        (INT_DOCS[2], "del((parent | line), .a)", r#"{"b":1}"#),
        (INT_DOCS[3], "del((parent | line), .a)", r#"{"b":1}"#),
        (INT_DOCS[0], "del(.a, (parent | line))", r#"{"b":1}"#),
        (INT_DOCS[1], "del(.a, (parent | line))", r#"{"b":1}"#),
        (INT_DOCS[2], "del(.a, (parent | line))", r#"{"b":1}"#),
        (INT_DOCS[3], "del(.a, (parent | line))", r#"{"b":1}"#),
        (INT_DOCS[0], ".a | del(.[0], (parent | parent | line))", "{}"),
        (INT_DOCS[1], ".a | del(.[0], (parent | parent | line))", r#"{"0":5,"1":6}"#),
        (INT_DOCS[2], ".a | del(.[0], (parent | parent | line))", r#"{"x":6}"#),
        (INT_DOCS[3], ".a | del(.[0], (parent | parent | line))", "[8]"),
    ]);
}

/// The same in every child of a `.[]`, where the update makes the key.
#[test]
#[allow(clippy::literal_string_with_formatting_args)] // YAML `{x: }`, not a format string
fn an_integer_key_is_kept_through_an_iteration_9131() {
    #[rustfmt::skip]
    check(&[
        ("a: {x: {c: 1}}\nb: {}\n", ".[][0] |= del(line)", r#"{"a":{"x":{"c":1},"0":null},"b":{"0":null}}"#),
        ("a: {0: 1}\nb: {x: {}}\n", ".[][0] |= del(line)", r#"{"a":{"0":1},"b":{"x":{},"0":null}}"#),
        ("a: [{0: 1}, {}]\nb: [[2], {x: {0: 3}}]\n", ".[][0]? |= del(line)", r#"{"a":[{}],"b":[{"x":{"0":3}}]}"#),
        ("a: {x: }\nb: \n", ".[][0]? |= del(line)", r#"{"a":{"x":null,"0":null},"b":[]}"#),
        ("a: [{0: 1}, {}]\nb: [[2], {x: {0: 3}}]\n", ".[][0][1] |= del(line)", r#"{"a":[{"0":1,"1":null},{}],"b":[[2],{"x":{"0":3}}]}"#),
        ("a: {x: {c: 1}}\nb: {}\n", ".[].k[0] |= del(line)", r#"{"a":{"x":{"c":1},"k":[]},"b":{"k":[]}}"#),
        ("a: {0: 1}\nb: {x: {}}\n", ".[].k[0] |= del(line)", r#"{"a":{"0":1,"k":[]},"b":{"x":{},"k":[]}}"#),
        ("a: {x: }\nb: \n", ".a[][0] |= del(tag)", r#"{"a":{"x":[]},"b":null}"#),
        ("a: [{0: 1}, {}]\nb: [[2], {x: {0: 3}}]\n", "(.a, .b)[0] |= del(line)", r#"{"a":[{}],"b":[{"x":{"0":3}}]}"#),
        ("a: {x: }\nb: \n", "(.a, .b)[0] |= del(line)", r#"{"a":{"x":null,"0":null},"b":[]}"#),
        ("a: [{0: 1}, {}]\nb: [[2], {x: {0: 3}}]\n", "with(.[][0]; del(line))", r#"{"a":[{}],"b":[{"x":{"0":3}}]}"#),
        ("a: {x: }\nb: \n", "with(.[][0]; del(line))", r#"{"a":{"x":null,"0":null},"b":[]}"#),
        ("a: {x: {c: 1}}\nb: {}\n", "with(.[]; .[0] |= del(line))", r#"{"a":{"x":{"c":1},"0":null},"b":{"0":null}}"#),
        ("a: {0: 1}\nb: {x: {}}\n", "with(.[]; .[0] |= del(line))", r#"{"a":{"0":1},"b":{"x":{},"0":null}}"#),
        ("a: {x: }\nb: \n", ".[][0] |= del(.c, line)", r#"{"a":{"x":null,"0":null},"b":[]}"#),
        ("a: {0: 1}\nb: {x: {}}\n", "with(.[]; .[0] |= del(line))", r#"{"a":{"0":1},"b":{"x":{},"0":null}}"#),
        ("a: {0: [5, 6], y: 2}\nb: {1: 4}\n", "with(.[]; .[0] |= del(line))", r#"{"a":{"0":[5,6],"y":2},"b":{"1":4,"0":null}}"#),
        ("a: [{0: 1, x: 2}, {'0': 3}]\nb: {0: {1: 2}}\n", ".a |= (.[0] |= del(line))", r#"{"a":[{"0":3}],"b":{"0":{"1":2}}}"#),
        ("a: [{0: 1, x: 2}, {'0': 3}]\nb: {0: {1: 2}}\n", "with(.a; .[0] |= del(line))", r#"{"a":[{"0":3}],"b":{"0":{"1":2}}}"#),
        ("a: [{0: 1, x: 2}, {'0': 3}]\nb: {0: {1: 2}}\n", "(.a, .b) |= (.[0] |= del(line))", r#"{"a":[{"0":3}],"b":{"0":{"1":2}}}"#),
        ("a: {0: 1}\nb: {x: {}}\n", "with(.[]; .[] |= del(line))", r#"{"a":{"0":1},"b":{}}"#),
        ("a: {0: [5, 6], y: 2}\nb: {1: 4}\n", "with(.[]; .[] |= del(line))", r#"{"a":{"0":[5,6]},"b":{"1":4}}"#),
        ("a: [{0: 1, x: 2}, {'0': 3}]\nb: {0: {1: 2}}\n", "with(.[]; .[0] = 3 | .[0] |= del(line))", r#"{"a":[{"0":3}],"b":{"0":3}}"#),
    ]);
}

/// A slice names its container, so a reader of a slice deletes that, unless its key is an integer.
#[test]
fn a_reader_of_a_slice_deletes_the_container_9131() {
    #[rustfmt::skip]
    check(&[
        ("a: [[1, 2], 3]\nb: [{0: [5, 6]}]\n", ".a[0][1:] |= del(line)", r#"{"a":[3],"b":[{"0":[5,6]}]}"#),
        ("a: {x: {c: 1}}\nb: {}\n", ".a[0] |= with(.c[1:]; del(line))", r#"{"a":{"x":{"c":1},"0":{}},"b":{}}"#),
        ("a: {}\nb: \n", ".a[0] |= with(.c[1:]; del(line))", r#"{"a":{"0":{}},"b":null}"#),
        ("a: {0: [1, 2], x: 3}\nb: {}\n", ".a[][0] |= del(line)", r#"{"a":{"0":[2],"x":3},"b":{}}"#),
        ("a: {\"0\": [1, 2], x: 3}\nb: {0: {c: [4]}}\n", ".a[][0] |= del(line)", r#"{"a":{"0":[2],"x":3},"b":{"0":{"c":[4]}}}"#),
        ("a: [[1, 2], 3]\nb: [{0: [5, 6]}]\n", ".a[0][1:] |= del(line, .[0])", r#"{"a":[3],"b":[{"0":[5,6]}]}"#),
        ("a: {x: {c: 1}}\nb: {}\n", ".b[0][0][1:] |= del(tag)", r#"{"a":{"x":{"c":1}},"b":{"0":[]}}"#),
        ("a: {0: [1, 2], x: 3}\nb: {}\n", ".b[0][0][1:] |= del(tag)", r#"{"a":{"0":[1,2],"x":3},"b":{"0":[]}}"#),
    ]);
}

/// A `del` in the update names the target only while the body still runs on it: after a write or a
/// `select`, and not after a computed value or a step down. Nor does it reach an outer target, an
/// anchor's node or an integer key.
#[test]
fn a_reader_names_the_target_only_where_the_body_still_runs_on_it_9131() {
    const BODY: &str = "a: {x: 1, c: 9}\nb: 2\n";
    #[rustfmt::skip]
    check(&[
        (BODY, ".a |= (select(.c) | del(line))", r#"{"b":2}"#),
        (BODY, ".a |= (. | del(line))", r#"{"b":2}"#),
        (BODY, ".a |= (.c = 1 | del(line))", r#"{"b":2}"#),
        (BODY, ".a |= (del(.c) | del(line))", r#"{"b":2}"#),
        (BODY, r#".a |= (. style="flow" | del(line))"#, r#"{"b":2}"#),
        (BODY, ".a |= (. |= del(line))", r#"{"b":2}"#),
        (BODY, r#".a |= (. = {"k": 1} | del(line))"#, r#"{"b":2}"#),
        (BODY, r#".a |= (. += {"k": 1} | del(line))"#, r#"{"b":2}"#),
        (BODY, ".a |= ((.c = 1 | .x = 2) | del(line))", r#"{"b":2}"#),
        (BODY, ".a |= (del(line) | .c = 1)", r#"{"b":2}"#),
        (BODY, r#".a |= (del(line) | {"z": 1})"#, r#"{"b":2}"#),
        (BODY, r#".a |= ({"z": 1} | del(line))"#, r#"{"a":{"z":1},"b":2}"#),
        (BODY, ".a |= (5 | del(line))", r#"{"a":5,"b":2}"#),
        (BODY, ".a |= (keys | del(line))", r#"{"a":["x","c"],"b":2}"#),
        (BODY, ".a |= (map(.) | del(.[0], line))", r#"{"a":[1,9],"b":2}"#),
        (BODY, ".a |= [.[] | [4] | del(line)]", r#"{"a":[[4],[4]],"b":2}"#),
        (BODY, ".a |= (.c = 1 | .x | del(line))", r#"{"a":1,"b":2}"#),
        (BODY, r#".a[] |= ({"k": .} | del(line))"#, r#"{"a":{"x":{"k":1},"c":{"k":9}},"b":2}"#),
        (BODY, r#".a |= ("a,b" | split(",") | del(line))"#, r#"{"a":["a","b"],"b":2}"#),
        ("a: {}\n", ".a[0] |= (.q.r |= del(.))", r#"{"a":{"0":{"q":{}}}}"#),
        ("a: {}\n", ".a[0] |= (.q.r |= del(line))", r#"{"a":{"0":{"q":{}}}}"#),
        ("a: {}\n", "with(.a[0]; .q[0] |= del(line))", r#"{"a":{"0":{"q":[]}}}"#),
        ("a: {}\n", ".a.b |= (.q[0] |= del(line))", r#"{"a":{"b":{"q":[]}}}"#),
        ("a: {}\n", ".a.b |= (.q.r |= del(line))", r#"{"a":{"b":{"q":{}}}}"#),
        ("- {0: a}\n- {\"0\": b, k: 1}\n", "with(.[]; select(.k) | del(.[0]))", r#"[{"0":"a"},{"k":1}]"#),
        ("a: {0: 5, x: 1}\nb: 3\n", "explode(.) | .a[0] |= del(line)", r#"{"a":{"0":5,"x":1},"b":3}"#),
        ("a: {0: 5, x: 1}\nb: 3\n", "sort_keys(.) | .a[0] |= del(line)", r#"{"a":{"0":5,"x":1},"b":3}"#),
        ("a: &s {x: 1}\nb: {<<: *s, y: 2}\n", "explode(.) | .b.x |= del(line)", r#"{"a":{"x":1},"b":{"x":1,"y":2}}"#),
        ("z: &s {x: 1, p: 2}\n0: *s\n", ".[0] |= (.p = 9 | del(line))", r#"{"z":{"x":1,"p":9},"0":{"x":1,"p":9}}"#),
    ]);
}

/// What a path reaches has a parent in yq, a missing node's `null` included: a target that names the
/// `del()`'s own input deletes nothing from it and stops nothing.
#[test]
fn a_missing_node_has_a_parent_9131() {
    #[rustfmt::skip]
    check(&[
        ("a: ~\nb: 1\n", ".a.x | del(.[1], line)", "[null]"),
        ("a: ~\nb: 1\n", ".a.x | del(.[3], line, .[1])", "[null,null]"),
        ("a: ~\nb: 1\n", "[.q][0] | del(.[1], line)", "[null]"),
        ("a: {x: [1, 2]}\nb: {c: {x: 1}}\n", "[.q][0] | del(.[1], line)", "[null]"),
        ("a: ~\nb: 1\n", ".a.x | . | del(.[1], line)", "[null]"),
        ("a: ~\nb: 1\n", ".q | del(.[1], tag, key)", "[null]"),
        ("a: {x: [1, 2]}\nb: {c: {x: 1}}\n", ".q | del(.[1], tag, key)", "[null]"),
        ("a: ~\nb: 1\n", "(.b | length) | del(line, .)", "1"),
        ("a: {x: [1, 2]}\nb: {c: {x: 1}}\n", "(.b | length) | del(line, .)", "1"),
        ("a: ~\nb: 1\n", r#"{"z": .q} | .z | del(.[1], line)"#, "[null]"),
        ("a: {x: [1, 2]}\nb: {c: {x: 1}}\n", r#"{"z": .q} | .z | del(.[1], line)"#, "[null]"),
        ("a: ~\nb: 1\n", ".a[2] | del(.[1], line)", "[null]"),
        ("a: {x: [1, 2]}\nb: {c: {x: 1}}\n", ".a[2] | del(.[1], line)", "[null]"),
        ("a: ~\nb: 1\n", ".q | del(.[1], .)", "[null]"),
        ("a: {x: [1, 2]}\nb: {c: {x: 1}}\n", ".q | del(.[1], .)", "[null]"),
        ("a: ~\nb: 1\n", ".a.x | del((line, .[1]), tag)", "[null]"),
        ("a: ~\nb: 1\n", ".a |= (.x | del(.[1], line))", r#"{"a":[null],"b":1}"#),
        ("a: {x: [1, 2]}\nb: {c: {x: 1}}\n", ".a |= (.x | del(.[1], line))", r#"{"a":[1],"b":{"c":{"x":1}}}"#),
        ("a: ~\nb: 1\n", "[.q | del(.[1], line)]", "[[null]]"),
        ("a: {x: [1, 2]}\nb: {c: {x: 1}}\n", "[.q | del(.[1], line)]", "[[null]]"),
    ]);
}

const MERGED: &str = "s: &s {x: 1, c: 2}\nb: {<<: *s, y: 1}\no: 1\n";

/// An alias's node may not be the updated one's own, and a stage before the update that rebuilds the
/// document hides which nodes those are. A reader then deletes nothing, with `--eval-all` too.
#[test]
fn a_reader_deletes_nothing_in_a_document_with_aliases_9131() {
    let unchanged = r#"{"s":{"x":1,"c":2},"b":{"x":1,"c":2,"y":1},"o":1}"#;
    let with_n = r#"{"n":1,"s":{"x":1,"c":2},"b":{"x":1,"c":2,"y":1},"o":1}"#;
    for (filter, expected) in [
        (r#"{"n": 1} * . | .b.x |= del(line)"#, with_n),
        (r#"{"n": 1} * . | with(.b.x; del(line))"#, with_n),
        (r#"{"n": 1} * . | .b.x |= (.c = 7 | del(line))"#, with_n),
        ("explode(.) | .b.x |= del(line)", unchanged),
        ("explode(.) | .b[] |= del(line)", unchanged),
    ] {
        for flags in [&["-o=json", "-I=0"][..], &["-o=json", "-I=0", "--eval-all"]] {
            let (out, code) = run_yq_stdin(filter, MERGED, flags).unwrap();
            assert_eq!((out.trim_end(), code), (expected, 0), "{filter} {flags:?}");
        }
    }
    // yq deletes `x` from the anchor's node here, and so from both mappings.
    for filter in [".b.x |= del(line)", ". as $v | $v | .b.x |= del(line)"] {
        for flags in [&["-o=json", "-I=0"][..], &["-o=json", "-I=0", "--eval-all"]] {
            let (out, code) = run_yq_stdin(filter, MERGED, flags).unwrap();
            assert_eq!((out.trim_end(), code), (unchanged, 0), "{filter} {flags:?}");
        }
    }
    // A document that the filter decodes may have aliases of its own. yq empties both mappings here.
    let text = "t: \"s: &s {x: 1}\\nb: *s\"\n";
    let (out, code) = run_yq_stdin(
        ".t | from_yaml | .b.x |= del(line)",
        text,
        &["-o=json", "-I=0"],
    )
    .unwrap();
    assert_eq!((out.trim_end(), code), (r#"{"s":{"x":1},"b":{"x":1}}"#, 0));
}

/// The same answers on the other routes into an update: `--eval-all`, a null input, and a JSON file.
#[test]
fn a_reader_of_an_updates_target_deletes_it_on_every_route_9131() {
    for flags in [
        &["--eval-all"][..],
        &["-p=json"],
        &["-p=json", "--eval-all"],
    ] {
        let flags = [&["-o=json", "-I=0"][..], flags].concat();
        let (out, code) =
            run_yq_stdin(".a |= del(line)", r#"{"a": {"x": 1}, "b": 3}"#, &flags).unwrap();
        assert_eq!((out.trim_end(), code), (r#"{"b":3}"#, 0), "{flags:?}");
    }
    let filter = r#"{"a": {"x": 1}, "b": 3} | .a |= del(line)"#;
    let (out, code) = run_yq_stdin(filter, "", &["-n", "-o=json", "-I=0"]).unwrap();
    assert_eq!((out.trim_end(), code), (r#"{"b":3}"#, 0));
}

/// A `select` that gives nothing for a slice of `null` leaves it, as the body never gets to the `del`.
#[test]
fn a_select_before_a_reader_of_a_null_slice_keeps_it_9131() {
    check(&[
        (
            NULL,
            ".a[0:1] |= (select(.) | del(line))",
            r#"{"a":null,"f":1}"#,
        ),
        (NULL, ".a[0:1] |= del(line)", r#"{"f":1}"#),
    ]);
}

/// A computed value may have a parent in yq (`[..]` is made from `.a`), so a reader of it neither
/// stops the `del` nor keeps its padding.
#[test]
fn a_reader_of_a_computed_value_leaves_the_other_targets_alone_9131() {
    check(&[
        (TWO, ".a | [1, 2] | del(.[2], line)", "[1,2]"),
        (TWO, ".a | [1, 2] | del(.[2], line, .[0])", "[2]"),
    ]);
}

/// yq gives `[..]` the parent of the node it is made from, so `parent` of an item is an array that
/// can be deleted from its own parent, which does not show. `split_doc` passes on a node with none.
#[test]
fn parent_of_a_new_arrays_item_and_of_a_split_document_names_nothing_9131() {
    let item = r#"{"x":[1,2]}"#;
    let whole = r#"{"x":[1,2],"c":9}"#;
    check(&[
        (TWO, ".a | [.] | .[0] | del(.c, parent)", item),
        (TWO, ".a | [.] | .[] | del(parent, .c)", item),
        (TWO, ".a | ([.] | .[-1]) | del(.c, (parent | line))", item),
        (TWO, ".a | [.] | .[0] | del(.c, parent(1))", item),
        (TWO, ".a | [.] | .[0] | del(parent)", whole),
        (
            TWO,
            ".a | [.] | .[0] | del(.x[4], parent)",
            r#"{"x":[1,2,null,null],"c":9}"#,
        ),
        (
            TWO,
            ".a | [.] | .[0] | del(.c, parent) | del(.x[0], parent)",
            r#"{"x":[2]}"#,
        ),
        (
            TWO,
            ".a | [.] | .[0] | select(.c == 9) | del(.c, parent)",
            item,
        ),
        (TWO, ".a | [.] | map(del(.c, parent))", r#"[{"x":[1,2]}]"#),
        (TWO, ".a | split_doc | del(.c, parent)", item),
        (TWO, ".a | split_doc | del(.c, (parent | parent))", item),
        (TWO, ".a | split_doc | del(parent)", whole),
        // An array made at the document root has no parent, and `parent` of its item stops the `del`.
        (TWO, "[.a] | .[0] | del(.c, parent)", whole),
        (TWO, "[.a] | map(del(.c, parent))", r#"[{"x":[1,2],"c":9}]"#),
    ]);
}

/// `env(X)` reads YAML, which may have aliases and merge keys of its own (`E`). Without a check the
/// update emptied both mappings. The last row's document has a merge key that is not called `<<`.
#[test]
fn a_reader_deletes_nothing_where_the_environment_holds_an_alias_9131() {
    for (filter, expected) in [
        (
            "env(E9131) | explode(.) | .b[] |= del(line)",
            r#"{"s":{"x":1},"b":{"x":1,"y":1}}"#,
        ),
        (
            "env(E9131) | explode(.) | with(.b.x; del(tag))",
            r#"{"s":{"x":1},"b":{"x":1,"y":1}}"#,
        ),
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-n", "-o=json", "-I=0", filter])
            .env("E9131", "{s: &s {x: 1}, b: {<<: *s, y: 1}}")
            .output()
            .unwrap();
        let out = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            (out.trim_end(), output.status.code()),
            (expected, Some(0)),
            "{filter}"
        );
    }
    let tagged = "!!merge m: {x: 1}\ny: 2\n";
    let (out, code) = run_yq_stdin(".[].x |= del(line)", tagged, &[]).unwrap();
    assert_eq!((out.as_str(), code), (tagged, 0));
    let flags = ["--eval-all", "-o=json", "-I=0"];
    let (out, code) = run_yq_stdin(".[].x |= del(line)", tagged, &flags).unwrap();
    assert_eq!((out.trim_end(), code), (r#"{"m":{"x":1},"y":2}"#, 0));
}

const ITERATED: &str = "a: 1\nb: [1, 2]\nm: {x: 1, y: [3]}\n";

/// The path may go on after the `.[]` with a `.` or a slice, which stays at the element.
#[test]
fn a_reader_deletes_each_element_of_an_iteration_that_goes_on_9131() {
    #[rustfmt::skip]
    check(&[
        (ITERATED, "(.b[] | .) |= del(line)", r#"{"a":1,"b":[],"m":{"x":1,"y":[3]}}"#),
        (ITERATED, "(.m[] | .) |= del(line)", r#"{"a":1,"b":[1,2],"m":{}}"#),
        (ITERATED, "(.m[] | .) |= del(tag)", r#"{"a":1,"b":[1,2],"m":{}}"#),
        (ITERATED, "(.[] | .) |= del(line)", "{}"),
        (ITERATED, "(.b[] | . | .) |= del(key)", r#"{"a":1,"b":[],"m":{"x":1,"y":[3]}}"#),
        (ITERATED, "(.m.y[] | .) |= del(line)", r#"{"a":1,"b":[1,2],"m":{"x":1,"y":[]}}"#),
        (ITERATED, "(.m.y | .[] | .) |= del(line)", r#"{"a":1,"b":[1,2],"m":{"x":1,"y":[]}}"#),
        (ITERATED, ".[][0:1] |= del(line)", "{}"),
        (ITERATED, ".b[][0:1] |= del(line)", r#"{"a":1,"b":[],"m":{"x":1,"y":[3]}}"#),
        (ITERATED, "(.[] | .[0:]) |= del(line)", "{}"),
    ]);
}

/// A null input and `--split-exp` run the filter on routes of their own.
#[test]
fn a_reader_deletes_the_target_over_a_null_input_and_split_files_9131() {
    let filter = r#"{"a": {"b": 1}} | .a.b |= del(line)"#;
    for (filter, expected) in [
        (filter, r#"{"a":{}}"#),
        (r#"{"a": {"b": 1}} | .a |= del(tag)"#, "{}"),
        (".a = 1 | .a |= del(line)", "{}"),
    ] {
        let (out, code) = run_yq_stdin(filter, "", &["-n", "-o=json", "-I=0"]).unwrap();
        assert_eq!((out.trim_end(), code), (expected, 0), "{filter}");
    }
    for (filter, args, expected) in [
        (filter, &["-n"][..], "a: {}\n"),
        (".a |= del(line)", &[][..], "b: 3\n"),
    ] {
        let dir = tempfile::TempDir::new().unwrap();
        let pattern = format!("\"{}/o\" + ($index | tostring)", dir.path().display());
        let args = [args, &["--split-exp", &pattern]].concat();
        let (out, code) = run_yq_stdin(filter, TWO, &args).unwrap();
        assert_eq!((out.as_str(), code), ("", 0), "{filter}");
        let written = std::fs::read_dir(dir.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(written.path()).unwrap(),
            expected,
            "{filter}"
        );
    }
}
