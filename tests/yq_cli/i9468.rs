//! #9468: `line` and `column` after writes keep surviving source positions (yq v4.53.3).

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a:\n  b: 1\n  c: 2\n";
const ALIAS: &str = "a: &anc\n  b:\n    k: 9\n  c: 2\nm: *anc\n";
const Y2J: &[&str] = &["-o=json", "-I=0"];

#[rustfmt::skip]
const CASES: &[(&str, &[&str], &str, &str)] = &[
    (DOC, Y2J, ".x = 1 | .a.c | [line, column]", "[3,6]"),
    (DOC, Y2J, ".a.b = 5 | .a.c | [line, column]", "[3,6]"),
    (DOC, Y2J, "del(.a.b) | .a.c | [line, column]", "[3,6]"),
    (DOC, Y2J, ".a |= del(.b) | .a.c | [line, column]", "[3,6]"),
    (DOC, Y2J, "((.a | del(.b)), .a.c) | [., line, column, path]", "[{\"c\":2},2,3,[\"a\"]]\n[2,3,6,[\"a\",\"c\"]]"),
    (DOC, Y2J, ".x = 1 | [. | line, .a | line, .x | line, (.a.c | key | line), (.a.c | key | column)]", "[1,2,0,3,3]"),
    (DOC, Y2J, ".a.b = {\"k\": 1} | .a.b.k = 2 | .a = {\"b\": 9, \"c\": 2} | [.a | line, .a.c | line]", "[2,0]"),
    (DOC, Y2J, "del(.a.b, .z.w) | .a.b = 9 | .a.b | [., line, (key | line)]", "[9,0,0]"),
    (DOC, Y2J, ".a.b = 5 | select(.a.c | line == 3) | .a.b | tostring | [., line, (key | line), (parent | line)]", "[\"5\",0,2,2]"),
    (DOC, Y2J, ".a | .b = 5 | [key | line, parent | line]", "[1,1]"),
    (DOC, Y2J, "(.x = 1 | .a | del(.b) | .c) | [line, column]", "[3,6]"),
    (DOC, Y2J, ".a.c as $c | (.x = 1 | .a) as $a | [$a.c | line, .a.c | column]", "[3,6]"),
    (DOC, Y2J, ".a.b += 1 | .a.b *= 2 | .a += {\"c\": 9, \"d\": 4} | [.a.b, (.a.b | line), (.a.b | column), (.a.c | line), (.a.c | key | line), (.a.d | line)]", "[4,2,6,0,3,0]"),
    ("a:\n  m:\n    b:\n      - 1\n      - 2\n    c: 2\n", Y2J, ".a *= {\"m\": {\"b\": [1, 2]}} | [.a.m.b | line, .a.m.b[0] | line, .a.m.c | line]", "[4,0,6]"),
    (DOC, Y2J, "(. * {\"x\": 1}) | [.a | line, .a.c | line, .x | line, ((.a * {\"z\": 1}) | line), ((.a * {\"z\": 1}) | .c | line)]", "[2,3,0,2,3]"),
    (DOC, Y2J, ". |= (.x = 1) | .a |= (.b = 9 | del(.z)) | with(.a; del(.b)) | pick([\"a\"]) | omit([\"x\"]) | sort_keys(..) | [.a.b | line, .a.c | line, .a.c | column]", "[0,3,6]"),
    ("a:\n  b:\n    k: 9\n  c: 2\n", Y2J, ".a |= with_entries(.value = {\"k\": 1}) | [.a.b | line, .a.b.k | line]", "[3,0]"),
    ("- x\n- y\n- z\n", Y2J, "del(.[0]) | . += [\"w\"] | [.[0] | line, .[2] | line, (omit([0]) | . | line), (sort | . | line)]", "[2,0,1,1]"),
    ("- - 1\n  - 2\n- - 3\n  - 4\n", Y2J, "delpaths([[0, -2]]) | [.[0][0] | line, .[1][0] | line]", "[2,3]"),
    ("a:\n  m:\n    b:\n      - x: 8\n      - x: 9\n", Y2J, "setpath([\"a\", \"m\", \"b\", -1]; {\"x\": 1}) | [.a.m.b[1] | line, .a.m.b[1].x | line, .a.m.b[0].x | line]", "[5,0,4]"),
    ("a:\n  - 10\n  - 20\n  - 30\n", Y2J, "del(.a[0], .a[2]) | .a[] |= . + 1 | .a[0] | [., line, column]", "[21,3,5]"),
    ("m:\n  0: 10\n  1: 20\n", Y2J, "del(.m[0]) | .m[1] | [., line, column]", "[20,3,6]"),
    (ALIAS, Y2J, ".m.b = {\"k\": 1} | [.a.b | line, .a.b.k | line, .a.c | line]", "[3,0,4]"),
    (ALIAS, Y2J, "del(.m.b) | .a.b = 9 | [.a.b | line, (.a.b | key | line), .a.c | line]", "[0,0,4]"),
    (ALIAS, Y2J, ".m |= del(.b) | [.a.c | line, .a.b | line]", "[4,0]"),
    (r#"{"a":{"b":1,"c":2}}"#, &["-p=json", "-o=json", "-I=0"], ".x = 1 | .a.c | [line, column]", "[0,0]"),
    ("a: 1\nb: 2\n---\na: 10\nb: 20\n", &["--eval-all", "-o=json", "-I=0"], ".x = 1 | .b | [., line, column]", "[2,2,4]\n[20,5,4]"),
];

#[test]
fn line_and_column_after_write_keep_source_position_9468() -> anyhow::Result<()> {
    for &(doc, flags, flt, exp) in CASES {
        let (out, err, code) = run_yq_stdin_with_stderr(flt, doc, flags)?;
        assert_eq!((out.trim_end(), code), (exp, 0), "{flt}: {err}");
    }
    Ok(())
}
