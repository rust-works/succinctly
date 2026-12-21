//! #9492: in YAML output, yq writes the string that `tostring` / `to_string` makes from a
//! non-string value (mapping, sequence, number, boolean, null) in double quotes
//! (`DoubleQuotedStyle`), and keeps that style through `+`, `*`, `upcase`, `downcase`, `trim`,
//! variable bindings, constructions, updates, and chained writes. Strings already typed `!!str`,
//! string interpolation `"\(.a)"`, and `tostring | tostring` carry no double-quote style.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const FLOW: &str = "a: [3, 4]\nc: {k: v}\nn: 1\nx: 1\n";
const BLOCK: &str = "a:\n  - 3\n  - 4\nc:\n  k: v\nx: 1\n";
const EMPTY: &str = "a: []\nc: {}\nx: 1\n";
const SINGLE: &str = "a: [3, 4]\nx: 'old'\n";
const STRINGS: &str = "a: [3, 4]\ns: hello\nq: '[3, 4]'\nd: \"[3, 4]\"\nx: 1\n";
const TAGGED: &str = "a: [3, 4]\nx: !foo 1\ny: !foo old\nz: !!str old\n";
const SCALARS: &str = "n: 1\nb: true\nz: null\ne:\nt: ~\nx: 1\n";
const MULTI: &str = "a: [3, 4]\nx: 1\n---\na: {k: v}\nx: 2\n";

#[rustfmt::skip]
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    // Exact issue #9492 repros
    (FLOW, ".x = (.a | tostring)", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4]\"\n"),
    (FLOW, ".x = (.c | tostring)", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"{k: v}\"\n"),
    (FLOW, ".x = (.a | tostring | . + \"\")", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4]\"\n"),
    (FLOW, ".x = (.n | tostring)", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"1\"\n"),
    (FLOW, ".x = \"\\(.a)\"", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: '[3, 4]'\n"),
    (FLOW, ".x = (\"[3, 4]\" | tostring)", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: '[3, 4]'\n"),
    // to_string alias
    (FLOW, ".x = (.a | to_string)", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4]\"\n"),
    (FLOW, ".x = (.c | to_string)", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"{k: v}\"\n"),
    // Block containers print double-quoted (not block scalars)
    (BLOCK, ".x = (.a | tostring)", &[], "a:\n  - 3\n  - 4\nc:\n  k: v\nx: \"- 3\\n- 4\"\n"),
    (BLOCK, ".x = (.c | tostring)", &[], "a:\n  - 3\n  - 4\nc:\n  k: v\nx: \"k: v\"\n"),
    (BLOCK, ".a |= tostring", &[], "a: \"- 3\\n- 4\"\nc:\n  k: v\nx: 1\n"),
    (BLOCK, ".c |= tostring", &[], "a:\n  - 3\n  - 4\nc: \"k: v\"\nx: 1\n"),
    // Empty and constructed containers
    (EMPTY, ".x = (.a | tostring)", &[], "a: []\nc: {}\nx: \"[]\"\n"),
    (EMPTY, ".x = (.c | tostring)", &[], "a: []\nc: {}\nx: \"{}\"\n"),
    ("x: 1\n", ".x = ([] | tostring)", &[], "x: \"[]\"\n"),
    ("x: 1\n", ".x = ({} | tostring)", &[], "x: \"{}\"\n"),
    ("x: 1\n", ".x = ([1, 2] | tostring)", &[], "x: \"- 1\\n- 2\"\n"),
    ("x: 1\n", ".x = ({\"k\": \"v\"} | tostring)", &[], "x: \"k: v\"\n"),
    // In-place updates and with(...)
    (FLOW, ".a |= tostring", &[], "a: \"[3, 4]\"\nc: {k: v}\nn: 1\nx: 1\n"),
    (FLOW, ".c |= tostring", &[], "a: [3, 4]\nc: \"{k: v}\"\nn: 1\nx: 1\n"),
    (FLOW, ".[] |= tostring", &[], "a: \"[3, 4]\"\nc: \"{k: v}\"\nn: \"1\"\nx: \"1\"\n"),
    (FLOW, "with(.a; . |= tostring)", &[], "a: \"[3, 4]\"\nc: {k: v}\nn: 1\nx: 1\n"),
    (FLOW, "with(.; .x = (.a | tostring))", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4]\"\n"),
    // String operations preserving or dropping double-quote style
    (FLOW, ".x = (.a | tostring | . + \"x\")", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4]x\"\n"),
    (FLOW, ".x = (\"x\" + (.a | tostring))", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: x[3, 4]\n"),
    (FLOW, ".x = (\"\" + (.a | tostring))", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: '[3, 4]'\n"),
    (FLOW, ".x = (.a | tostring | tostring)", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: '[3, 4]'\n"),
    (FLOW, ".x = (.c | tostring | upcase)", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"{K: V}\"\n"),
    (FLOW, ".x = (.c | tostring | trim)", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"{k: v}\"\n"),
    (FLOW, ".x = (.a | tostring | sub(\"3\", \"9\"))", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: '[9, 4]'\n"),
    (FLOW, ".x = ((.a | tostring) * 2)", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4][3, 4]\"\n"),
    (FLOW, ".x = (2 * (.a | tostring))", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4][3, 4]\"\n"),
    (FLOW, ".x = (null + (.a | tostring))", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4]\"\n"),
    (FLOW, ".x = ((.a | tostring) + null)", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4]\"\n"),
    (FLOW, ".x = ((.a | tostring) + 1)", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4]1\"\n"),
    (FLOW, ".x = ((.a | tostring) + true)", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4]true\"\n"),
    (FLOW, ".x = (1 + (.a | tostring))", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: 1[3, 4]\n"),
    // Chained writes and bindings across the re-index bridge
    (FLOW, ".x = (.a | tostring) | .y = 2", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4]\"\ny: 2\n"),
    (FLOW, ".x = (.a | tostring) | .x |= . + \"!\"", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4]!\"\n"),
    (FLOW, ".x = (.a | tostring) | .y = .x", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4]\"\ny: \"[3, 4]\"\n"),
    (FLOW, "(.a | tostring) as $s | .x = $s", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: \"[3, 4]\"\n"),
    // Constructions and maps
    (FLOW, "[.a | tostring, .c | tostring]", &[], "- \"[3, 4]\"\n- \"{k: v}\"\n"),
    (FLOW, "{\"x\": (.a | tostring)}", &[], "x: \"[3, 4]\"\n"),
    (BLOCK, "[.a | tostring]", &[], "- \"- 3\\n- 4\"\n"),
    (BLOCK, "map_values(tostring)", &[], "a: \"- 3\\n- 4\"\nc: \"k: v\"\nx: \"1\"\n"),
    ("a: [[1, 2], {k: v}, 3, hi]\n", ".a |= map(tostring)", &[], "a: [\"[1, 2]\", \"{k: v}\", \"3\", hi]\n"),
    // Dynamic mapping keys from tostring
    (FLOW, "{(.a | tostring): 1}", &[], "\"[3, 4]\": 1\n"),
    (FLOW, "{(.c | tostring): 1}", &[], "\"{k: v}\": 1\n"),
    (BLOCK, "{(.a | tostring): 1}", &[], "? \"- 3\\n- 4\"\n: 1\n"),
    // Existing target scalar styles win when the target is already a string
    (SINGLE, ".x = (.a | tostring)", &[], "a: [3, 4]\nx: '[3, 4]'\n"),
    ("a: [3, 4]\nx: |\n  old\n", ".x = (.a | tostring)", &[], "a: [3, 4]\nx: |-\n  [3, 4]\n"),
    ("a: [3, 4]\nx: >\n  old\n", ".x = (.a | tostring)", &[], "a: [3, 4]\nx: >-\n  [3, 4]\n"),
    // Tagged targets
    (TAGGED, ".x = (.a | tostring)", &[], "a: [3, 4]\nx: !foo \"[3, 4]\"\ny: !foo old\nz: !!str old\n"),
    (TAGGED, ".y = (.a | tostring)", &[], "a: [3, 4]\nx: !foo 1\ny: !foo '[3, 4]'\nz: !!str old\n"),
    (TAGGED, ".z = (.a | tostring)", &[], "a: [3, 4]\nx: !foo 1\ny: !foo old\nz: !!str '[3, 4]'\n"),
    // Strings passed to tostring do not gain double-quote style
    (STRINGS, ".x = (.s | tostring)", &[], "a: [3, 4]\ns: hello\nq: '[3, 4]'\nd: \"[3, 4]\"\nx: hello\n"),
    (STRINGS, ".x = (.q | tostring)", &[], "a: [3, 4]\ns: hello\nq: '[3, 4]'\nd: \"[3, 4]\"\nx: '[3, 4]'\n"),
    (STRINGS, ".x = (.d | tostring)", &[], "a: [3, 4]\ns: hello\nq: '[3, 4]'\nd: \"[3, 4]\"\nx: '[3, 4]'\n"),
    // Non-string scalars keep double-quote style through concatenation
    (SCALARS, ".x = (.n | tostring | . + \"x\")", &[], "n: 1\nb: true\nz: null\ne:\nt: ~\nx: \"1x\"\n"),
    (SCALARS, ".x = (.b | tostring | . + \"x\")", &[], "n: 1\nb: true\nz: null\ne:\nt: ~\nx: \"truex\"\n"),
    (SCALARS, ".x = (.z | tostring | . + \"x\")", &[], "n: 1\nb: true\nz: null\ne:\nt: ~\nx: \"nullx\"\n"),
    (SCALARS, ".x = (.e | tostring | . + \"x\")", &[], "n: 1\nb: true\nz: null\ne:\nt: ~\nx: \"x\"\n"),
    (SCALARS, ".x = (.t | tostring | . + \"x\")", &[], "n: 1\nb: true\nz: null\ne:\nt: ~\nx: \"~x\"\n"),
    // Top-level scalar (unwrapped by default, double-quoted with --unwrapScalar=false)
    (FLOW, ".a | tostring", &[], "[3, 4]\n"),
    (FLOW, ".c | tostring", &[], "{k: v}\n"),
    (FLOW, ".a | tostring", &["--unwrapScalar=false"], "\"[3, 4]\"\n"),
    (FLOW, ".c | tostring", &["--unwrapScalar=false"], "\"{k: v}\"\n"),
    // style builtin
    (FLOW, ".a | tostring | style", &[], "double\n"),
    (FLOW, ".c | tostring | style", &[], "double\n"),
    (FLOW, ".n | tostring | style", &[], "double\n"),
    (FLOW, "(.a | tostring | . + \"\") | style", &[], "double\n"),
    (FLOW, "(.a | tostring | . + \"x\") | style", &[], "double\n"),
    (FLOW, "(.x = (.a | tostring)) | .x | style", &[], "double\n"),
    (SINGLE, "(.x = (.a | tostring)) | .x | style", &[], "single\n"),
    (TAGGED, "(.y = (.a | tostring)) | .y | style", &[], "tagged\n"),
    (TAGGED, "(.x = (.a | tostring)) | .x | style", &[], "double\n"),
    (FLOW, "(.x = (.a | tostring)) | .x | select(style == \"double\")", &[], "[3, 4]\n"),
    (FLOW, "[.a | tostring] | .[0] | style", &[], "double\n"),
    (FLOW, "[.a | tostring] | .[0] | select(style == \"double\")", &[], "[3, 4]\n"),
    (STRINGS, ".s | tostring | style", &[], "\n"),
    (STRINGS, ".d | tostring | style", &[], "\n"),
    // Explicit style override after tostring write
    (FLOW, "(.x = (.a | tostring)) | .x style=\"single\"", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: '[3, 4]'\n"),
    (FLOW, "(.x = (.a | tostring)) | .x style=\"\"", &[], "a: [3, 4]\nc: {k: v}\nn: 1\nx: '[3, 4]'\n"),
    // Pretty-print -P strips double-quote style
    (FLOW, ".x = (.a | tostring)", &["-P"], "a:\n  - 3\n  - 4\nc:\n  k: v\nn: 1\nx: '[3, 4]'\n"),
    (BLOCK, ".x = (.a | tostring)", &["-P"], "a:\n  - 3\n  - 4\nc:\n  k: v\nx: |-\n  - 3\n  - 4\n"),
    // Multi-doc, --eval-all, -n, and -o=json
    (MULTI, ".x = (.a | tostring)", &[], "a: [3, 4]\nx: \"[3, 4]\"\n---\na: {k: v}\nx: \"{k: v}\"\n"),
    (BLOCK, ".x = (.a | tostring)", &["--eval-all"], "a:\n  - 3\n  - 4\nc:\n  k: v\nx: \"- 3\\n- 4\"\n"),
    (BLOCK, ".x = (.c | tostring)", &["--eval-all"], "a:\n  - 3\n  - 4\nc:\n  k: v\nx: \"k: v\"\n"),
    (BLOCK, ".x = (.a | tostring)", &["--eval-all", "-P"], "a:\n  - 3\n  - 4\nc:\n  k: v\nx: |-\n  - 3\n  - 4\n"),
    (BLOCK, "[.a | tostring]", &["--eval-all"], "- \"- 3\\n- 4\"\n"),
    ("x: 1\n", ".x = ([] | tostring)", &["--eval-all"], "x: \"[]\"\n"),
    ("x: 1\n", ".x = ({} | tostring)", &["--eval-all"], "x: \"{}\"\n"),
    ("", ".x = ([1, 2] | tostring)", &["-n"], "x: \"- 1\\n- 2\"\n"),
    (FLOW, ".x = (.a | tostring)", &["-o=json", "-I=0"], "{\"a\":[3,4],\"c\":{\"k\":\"v\"},\"n\":1,\"x\":\"[3, 4]\"}\n"),
    // Quotes inside container elements
    ("a: [\"hi\"]\nx: 1\n", ".x = (.a | tostring)", &[], "a: [\"hi\"]\nx: \"[\\\"hi\\\"]\"\n"),
    ("a: ['hi']\nx: 1\n", ".x = (.a | tostring)", &[], "a: ['hi']\nx: \"['hi']\"\n"),
    // Owned YAML encoder (stream.rs): to_yaml / @yaml / nested tostring / multiline marked keys
    (FLOW, "[.a | tostring] | to_yaml", &[], "- \"[3, 4]\"\n\n"),
    (FLOW, "[.a | tostring] | @yaml", &[], "- \"[3, 4]\"\n\n"),
    (BLOCK, "[.a | tostring] | to_yaml", &[], "- \"- 3\\n- 4\"\n\n"),
    (FLOW, "{(.a | tostring): 1} | to_yaml", &[], "\"[3, 4]\": 1\n\n"),
    (BLOCK, "{(.a | tostring): 1} | to_yaml", &[], "? \"- 3\\n- 4\"\n: 1\n\n"),
    (BLOCK, "{(.a | tostring): 1} | @yaml", &[], "? \"- 3\\n- 4\"\n: 1\n\n"),
    (BLOCK, "{\"m\": {(.a | tostring): 1}} | to_yaml", &[], "m:\n  ? \"- 3\\n- 4\"\n  : 1\n\n"),
    (BLOCK, "{\"m\": {(.a | tostring): [1, 2]}} | to_yaml", &[], "m:\n  ? \"- 3\\n- 4\"\n  : - 1\n    - 2\n\n"),
    (BLOCK, "{\"m\": {(.a | tostring): {\"k\": \"v\"}}} | to_yaml", &[], "m:\n  ? \"- 3\\n- 4\"\n  : k: v\n\n"),
    (FLOW, "[.a | tostring] | tostring", &[], "- \"[3, 4]\"\n"),
    (BLOCK, "[.a | tostring] | tostring", &[], "- \"- 3\\n- 4\"\n"),
    (BLOCK, "(.x = (.a | tostring)) | to_yaml", &[], "a:\n  - 3\n  - 4\nc:\n  k: v\nx: \"- 3\\n- 4\"\n\n"),
    (BLOCK, "(.x = (.a | tostring)) | tostring", &[], "a:\n  - 3\n  - 4\nc:\n  k: v\nx: \"- 3\\n- 4\"\n"),
    // Leading-sequence-then-write path (evaluate_leading_seq_then_write)
    ("a: [3, 4]\n", ".a[0:1] | .[0] = ([3, 4] | tostring)", &[], "- \"- 3\\n- 4\"\n"),
    ("a:\n  - - 1\n    - 2\n  - - 3\n    - 4\n", ".a[0:1] | .[0] |= tostring", &[], "- \"- 1\\n- 2\"\n"),
    // eval-all: ireduce merge followed by write, and ea_presentation with mixed styles
    ("a:\n  - 3\n  - 4\n---\nb: 2\n", ". as $item ireduce ({}; . * $item) | .x = (.a | tostring)", &["--eval-all"], "a:\n  - 3\n  - 4\nb: 2\nx: \"- 3\\n- 4\"\n"),
    ("a:\n  - 3\n  - 4\nb: 'kept'\n", "[.b, (.a | tostring)]", &["--eval-all"], "- 'kept'\n- \"- 3\\n- 4\"\n"),
    // Non-!!str string cursors (custom tags, plain timestamps, tag-forced null/bool)
    ("x: !foo old\ny: 1\n", ".y = (.x | tostring)", &[], "x: !foo old\ny: \"old\"\n"),
    ("x: !foo old\n", ".x | tostring | style", &[], "double\n"),
    ("x: 2020-01-01\ny: 1\n", ".y = (.x | tostring | . + \"x\")", &[], "x: 2020-01-01\ny: \"2020-01-01x\"\n"),
    ("x: 2020-01-01\n", ".x | tostring | style", &[], "double\n"),
    ("x: !!null null\ny: 1\n", ".y = (.x | tostring)", &[], "x: !!null null\ny: \"null\"\n"),
    ("x: !!null abc\n", ".x | tostring | style", &[], "double\n"),
    ("x: !!bool true\ny: 1\n", ".y = (.x | tostring)", &[], "x: !!bool true\ny: \"true\"\n"),
    // JSON-bridged date strings stay !!str (must not be mis-marked as YAML timestamps)
    ("{}\n", "[\"2020-01-01\"] | .[0] | tostring | style", &[], "\n"),
    ("d: \"2020-01-01\"\n", "[.d] | .[0] | tostring | style", &[], "\n"),
    ("d: \"2020-01-01\"\nx: 1\n", ".x = ([.d] | .[0] | tostring | . + \"x\")", &[], "d: \"2020-01-01\"\nx: 2020-01-01x\n"),
    // M2 streaming gate path enters tostring_style scope
    ("a: [3, 4]\n", "select((.a | tostring | style) == \"double\")", &[], "a: [3, 4]\n"),
    ("a: hello\n", "select((.a | tostring | style) == \"double\")", &[], ""),
    // Folded string concatenation preserves mark in place, and aliases stringify double-quoted
    ("a: [3, 4]\nx: 1\n", "(.a | tostring) as $init | .x = ([\"x\", \"y\", \"z\"] | .[] as $c ireduce ($init; . + $c))", &[], "a: [3, 4]\nx: \"[3, 4]xyz\"\n"),
    ("a: &a [3, 4]\nb: *a\nx: 1\n", ".x = (.b | tostring)", &[], "a: &a [3, 4]\nb: *a\nx: \"*a\"\n"),
    ("a: &a [3, 4]\nb: *a\n", ".b | tostring | style", &[], "double\n"),
    // Succinctly --slurp / -R / -R -s routes (tree_with_tostring_styles)
    ("1\n---\n2\n", "{\"x\": (. | tostring)}", &["--slurp"], "x: \"- 1\\n- 2\"\n"),
    ("1\n---\n2\n", "{\"x\": (. | tostring)}", &["--slurp", "-P"], "x: |-\n  - 1\n  - 2\n"),
    ("hi\n", "{\"x\": ([.] | tostring)}", &["-R"], "x: \"- hi\"\n"),
    ("hi", "{\"x\": ([.] | tostring)}", &["-R", "-s"], "x: \"- hi\"\n"),
];

#[test]
fn tostring_of_non_string_is_double_quoted_in_yaml_9492() -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, flags, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter} {flags:?} over {doc:?}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
