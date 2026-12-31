//! #2802 (ADR-0028 P3): a YAML boolean written `True`, `TRUE`, `False` or `FALSE` keeps its
//! spelling wherever yq reads a scalar's text -- `tostring`, interpolation, `join`, `@csv`, `==`,
//! `unique`, `group_by` -- and wherever a filter copies it to YAML output. Truthiness does not
//! depend on the spelling: `False` is falsy on every route. Every row is a live capture from
//! yq v4.53.3. The null half is in `i2802.rs`.
//!
//! Not here: a text a tag forces (`!!bool yes`) is in `i6292.rs`, a typed mapping key is #9106.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "\
a: True
b: FALSE
c: true
d: false
l:
  - True
  - true
  - TRUE
  - \"True\"
  - False
  - false
m: {k: True}
n: {k: true, j: False}
rows:
  - {n: one, v: True}
  - {n: two, v: true}
  - {n: three, v: False}
";

const ALIAS_DOC: &str = "\
s: &k True
r: *k
f: &g FALSE
g: *g
base: &b {t: True}
one:
  <<: *b
l: [*k, true]
";

const TEXT: &[(&str, &str)] = &[
    (".a | tostring", "True\n"),
    (
        "[.a, .b, .c] | map(tostring)",
        "- \"True\"\n- \"FALSE\"\n- \"true\"\n",
    ),
    ("\"\\(.a)-\\(.b)\"", "True-FALSE\n"),
    (".a + \"x\"", "Truex\n"),
    ("\"x\" + .b", "xFALSE\n"),
    ("[.a, .b] | join(\",\")", "True,FALSE\n"),
    ("[.a, .b, .c] | @csv", "True,FALSE,true\n"),
    ("[.a, .b] | @tsv", "True\tFALSE\n"),
    (".a | length", "4\n"),
    (".b | length", "5\n"),
    (".a | @json", "true\n"),
    (".a | to_yaml", "True\n\n"),
    (".a | to_string", "True\n"),
    (".a | tag", "!!bool\n"),
    (".a | kind", "scalar\n"),
];

const EQUALITY: &[(&str, &str)] = &[
    (".a == true", "false\n"),
    (".a != true", "true\n"),
    (".a == \"True\"", "true\n"),
    (".a == \"true\"", "false\n"),
    ("true == .a", "false\n"),
    ("\"True\" == .a", "true\n"),
    (".b == false", "false\n"),
    (".b == \"FALSE\"", "true\n"),
    (".a == .c", "false\n"),
    (".a == .a", "true\n"),
    (".a == null", "false\n"),
    ("null == .a", "false\n"),
    (".m.k == .n.k", "false\n"),
    (".a == \"T*\"", "true\n"),
    ("[.rows[] | select(.v == true) | .n]", "- two\n"),
    ("[.rows[] | select(.v != true) | .n]", "- one\n- three\n"),
    ("[.rows[] | select(.v == \"True\") | .n]", "- one\n"),
    (".a as $v | $v == true", "false\n"),
    ("eval(\".a == true\")", "false\n"),
    (".x = 1 | .a == true", "false\n"),
    (
        ".l | map(. == true)",
        "- false\n- true\n- false\n- false\n- false\n- false\n",
    ),
];

const TRUTHINESS: &[(&str, &str)] = &[
    ("[.rows[] | select(.v) | .n]", "- one\n- two\n"),
    ("[.rows[] | select(.v | not) | .n]", "- three\n"),
    (".b | not", "true\n"),
    (".a | not", "false\n"),
    (".a and true", "true\n"),
    (".b and true", "false\n"),
    ("true and .b", "false\n"),
    (".b or false", "false\n"),
    ("false or .b", "false\n"),
    (".b // \"d\"", "d\n"),
    (".a // \"d\"", "True\n"),
    ("[.b] | any", "false\n"),
    ("[.a] | all", "true\n"),
    ("[.b] | all", "false\n"),
    (".b as $v | $v | not", "true\n"),
    (".b as $v | [select($v)] | length", "0\n"),
    (".b as $v | $v // \"d\"", "d\n"),
    ("{\"k\": .b} | [select(.k)] | length", "0\n"),
    ("{\"k\": .b} | .k // \"d\"", "d\n"),
    (".z = .b | [select(.z)] | length", "0\n"),
    ("eval(\"[select(.b)] | length\")", "0\n"),
    (".l | map(select(.)) | length", "4\n"),
    ("[.l[] | select(.)] | length", "4\n"),
    (".l | any_c(. | not)", "true\n"),
    (".l | filter(.) | length", "4\n"),
    (".n | with_entries(select(.value))", "k: true\n"),
    ("del(.l[] | select(.)) | .l", "- False\n- false\n"),
    (
        ".rows[] as $r ireduce (0; . + ([select($r.v)] | length))",
        "2\n",
    ),
];

const COPIES: &[(&str, &str)] = &[
    ("{\"k\": .a}", "k: True\n"),
    ("[.b, .a]", "- FALSE\n- True\n"),
    (".z = .a | .z", "True\n"),
    (".c = .a | .c", "True\n"),
    (".a = .c | .a", "true\n"),
    (".a = true | .a", "true\n"),
    (".a |= . | .a", "True\n"),
    (".a |= not | .a", "false\n"),
    (
        ".l += [.b] | .l",
        "- True\n- true\n- TRUE\n- \"True\"\n- False\n- false\n- FALSE\n",
    ),
    (
        ".l + [.a]",
        "- True\n- true\n- TRUE\n- \"True\"\n- False\n- false\n- True\n",
    ),
    (
        ".l - [true]",
        "- True\n- TRUE\n- \"True\"\n- False\n- false\n",
    ),
    (
        ".l - [.a]",
        "- true\n- TRUE\n- \"True\"\n- False\n- false\n",
    ),
    ("[.a] - [\"True\"]", "- True\n"),
    (".n * .m", "{k: True, j: False}\n"),
    (".m * .n", "{k: true, j: False}\n"),
    (".n + .m", "{k: True, j: False}\n"),
    (".n *= .m | .n", "{k: True, j: False}\n"),
    ("to_entries | .[0]", "key: a\nvalue: True\n"),
    ("with_entries(.) | .a", "True\n"),
    ("to_entries | from_entries | .b", "FALSE\n"),
    (".l | unique", "- True\n- true\n- TRUE\n- False\n- false\n"),
    (".l | unique | length", "5\n"),
    (".l | group_by(.) | length", "5\n"),
    (
        ".l | sort",
        "- False\n- false\n- True\n- true\n- TRUE\n- \"True\"\n",
    ),
    (
        ".l |= sort | .l",
        "- False\n- false\n- True\n- true\n- TRUE\n- \"True\"\n",
    ),
    (".rows | sort_by(.v) | map(.n)", "- three\n- one\n- two\n"),
    (".rows | unique_by(.v) | length", "3\n"),
    (".rows | group_by(.v) | length", "3\n"),
    (".rows | group_by(.v) | map(length)", "- 1\n- 1\n- 1\n"),
    ("[.b, .c] | sort", "- FALSE\n- true\n"),
    (
        ".l | reverse",
        "- false\n- False\n- \"True\"\n- TRUE\n- true\n- True\n",
    ),
    (
        "[.l, [.b]] | flatten",
        "- True\n- true\n- TRUE\n- \"True\"\n- False\n- false\n- FALSE\n",
    ),
    ("pick([\"a\"])", "a: True\n"),
    (
        ".rows[] as $r ireduce ({}; .[$r.n] = $r.v)",
        "one: True\ntwo: true\nthree: False\n",
    ),
    (".a as $v | {\"k\": $v}", "k: True\n"),
    ("eval(\".a\")", "True\n"),
    (".x = 1 | [.a]", "- True\n"),
    (".[] |= . | .b", "FALSE\n"),
    (".l | .[0] |= . | .[0]", "True\n"),
    (".n | map_values(.)", "{k: true, j: False}\n"),
    (".n | to_entries | map(.value)", "- true\n- False\n"),
    ("{(.a): 1}", "True: 1\n"),
    (".l | contains([true])", "true\n"),
    ("[.a] | contains([\"True\"])", "false\n"),
    (".a | from_yaml", "True\n"),
    ("\"v: True\" | from_yaml", "v: True\n"),
    (".a.x", ""),
    ("[.a[]]", "[]\n"),
    (".a style=\"double\" | .a", "True\n"),
    (".z = .a | .z style=\"double\" | .z", "True\n"),
];

const ALIASES: &[(&str, &str)] = &[
    (".r == true", "false\n"),
    (".g | not", "false\n"),
    ("[.l[] | select(. == true)] | length", "1\n"),
    ("explode(.)", "s: True\nr: True\nf: FALSE\ng: FALSE\nbase: {t: True}\none:\n  t: True\nl: [True, true]\n"),
    (".z = .r", "s: &k True\nr: *k\nf: &g FALSE\ng: *g\nbase: &b {t: True}\none:\n  !!merge <<: *b\nl: [*k, true]\nz: *k\n"),
    (".x = 1", "s: &k True\nr: *k\nf: &g FALSE\ng: *g\nbase: &b {t: True}\none:\n  !!merge <<: *b\nl: [*k, true]\nx: 1\n"),
    (".one.t", "True\n"),
    (".one.t == true", "false\n"),
    (".l | unique | length", "2\n"),
    (".r = true", "s: &k True\nr: true\nf: &g FALSE\ng: *g\nbase: &b {t: True}\none:\n  !!merge <<: *b\nl: [*k, true]\n"),
    ("explode(.) | .r == true", "false\n"),
];

/// Operators that read a computed boolean's text as a length, a separator, a key or an argument.
const COMPUTED: &[(&str, &str)] = &[
    ("{\"k\": .a} | .k | length", "4\n"),
    (".b as $v | $v | length", "5\n"),
    (".x = 1 | .b | length", "5\n"),
    (".a as $v | [\"x\", \"y\"] | join($v)", "xTruey\n"),
    (".b as $v | [1, 2] | join($v)", "1FALSE2\n"),
    (".a | @csv", "True\n"),
    (".a as $v | {\"True\": 5} | .[$v]", "5\n"),
    (".b as $v | {\"FALSE\": 5} | .[$v]", "5\n"),
    (".a as $v | {\"true\": 5} | .[$v]", "null\n"),
    (".a as $v | {} | .[$v] = 1", "True: 1\n"),
    (".b as $v | {} | .[$v] = 1", "FALSE: 1\n"),
    (".a as $v | {\"z\": 1} | has($v)", "false\n"),
    (".x = 1 | .a.y", ""),
    (".x = 1 | [.a.y, .b.z]", "[]\n"),
    (".a = 2 | .b.x.y", ""),
    ("del(.c) | .b.x", ""),
];

const ERRORS: &[(&str, &str)] = &[
    (
        "[[1], .a] | @csv",
        "arrays of scalars (string/numbers/booleans), child[1] is a !!bool",
    ),
    (
        "[{\"k\": 1}, .a] | @csv",
        "(string key => string/numbers/boolean value), child[1] is a !!bool",
    ),
];

const ENCODERS: &[(&str, &str, &str)] = &[
    ("json", "{\"k\": .a}", "{\n  \"k\": true\n}\n"),
    ("json", "[.a, \"x\"]", "[\n  true,\n  \"x\"\n]\n"),
    ("json", ".a", "true\n"),
    ("props", "{\"k\": .a}", "k = True\n"),
    ("props", "[.a, \"x\"]", "0 = True\n1 = x\n"),
    ("props", ".a", "True\n"),
    ("csv", "[.a, \"x\"]", "True,x\n"),
    ("csv", ".a", "True\n"),
    ("tsv", "[.a, \"x\"]", "True\tx\n"),
    ("tsv", ".a", "True\n"),
    ("xml", "{\"k\": .a}", "<k>True</k>\n"),
    ("xml", ".a", "True"),
    ("lua", "{\"k\": .a}", "return {\n\t[\"k\"] = true;\n};\n"),
    ("lua", "[.a, \"x\"]", "return {\n\ttrue,\n\t\"x\",\n};\n"),
    ("lua", ".a", "return true;\n"),
    ("shell", "{\"k\": .a}", "k=True\n"),
    ("shell", "[.a, \"x\"]", "_0=True\n_1=x\n"),
    ("shell", ".a", "value=True\n"),
    ("toml", "{\"k\": .a}", "k = True\n"),
    ("toml", ".a", "True\n"),
    ("ini", "{\"k\": .a}", "k = True\n"),
    ("ini", ".a", "True\n"),
    ("kyaml", "{\"k\": .a}", "{\n  k: true,\n}\n"),
    ("kyaml", "[.a, \"x\"]", "[\n  true,\n  \"x\",\n]\n"),
    ("kyaml", ".a", "true\n"),
];

#[track_caller]
fn check(rows: &[(&str, &str)], doc: &str, args: &[&str]) -> Result<()> {
    for (filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (*expected, 0), "{filter} {args:?}");
    }
    Ok(())
}

#[test]
fn test_text_readers_keep_a_spelled_bool_2802() -> Result<()> {
    check(TEXT, DOC, &[])
}

#[test]
fn test_equality_reads_a_spelled_bools_text_2802() -> Result<()> {
    check(EQUALITY, DOC, &[])
}

#[test]
fn test_truthiness_ignores_a_bools_spelling_2802() -> Result<()> {
    check(TRUTHINESS, DOC, &[])
}

#[test]
fn test_a_copied_bool_keeps_its_spelling_2802() -> Result<()> {
    check(COPIES, DOC, &[])
}

#[test]
fn test_spelled_bools_behind_aliases_2802() -> Result<()> {
    check(ALIASES, ALIAS_DOC, &[])
}

#[test]
fn test_operators_read_a_computed_bools_text_2802() -> Result<()> {
    check(COMPUTED, DOC, &[])?;
    for (filter, message) in ERRORS {
        let (out, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
        assert!(stderr.contains(message), "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn test_encoders_print_a_spelled_bool_as_yq_does_2802() -> Result<()> {
    for (format, filter, expected) in ENCODERS {
        let (out, code) = run_yq_stdin(filter, DOC, &[&format!("-o={format}")])?;
        assert_eq!((out.as_str(), code), (*expected, 0), "{filter} -o={format}");
    }
    Ok(())
}

/// A `<<` whose anchor holds a value written in its own spelling stays a `<<` when a write goes
/// elsewhere, as it does for `true`.
#[test]
fn test_a_merge_of_a_spelled_scalar_is_not_expanded_2802() -> Result<()> {
    for text in ["True", "FALSE", "true", "~", "0x10", "1.50"] {
        let doc = format!("base: &b\n  t: {text}\none:\n  <<: *b\n");
        let want = format!("base: &b\n  t: {text}\none:\n  !!merge <<: *b\nu: 1\n");
        check(&[(".u = 1", &want)], &doc, &[])?;
    }
    Ok(())
}

/// `--eval-all` evaluates over values it has written out and read back.
#[test]
fn test_eval_all_keeps_a_spelled_bool_2802() -> Result<()> {
    let rows: &[(&str, &str)] = &[
        (".a == true", "false\n"),
        (".a == \"True\"", "true\n"),
        ("[.a | tostring]", "- \"True\"\n"),
        ("[.a, true] | unique | length", "2\n"),
        ("[.b | select(.)] | length", "0\n"),
        ("[.a, .b]", "- True\n- FALSE\n"),
    ];
    check(rows, DOC, &["--eval-all"])
}
