//! #10076: inside an `ireduce`, an encoder applied to a path under the loop variable
//! (`$x.b | to_yaml`, `"\($x.b)"`) encoded a bare copy of that value, so the text lost the node's
//! tag, comments, quotes and flow style.
//!
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "a: {b: !foo x, c: \"q\"} # c\nz: {b: [1, {k: \"v\"}], e: ~}\nd: &k\n  # head\n  b: 2020-01-01 # tail\n  c: !!str 5\nf: *k\n";
const LIST: &str = "a: [!foo x, \"q\"] # c\nb: [{b: \"2\"}]\n";

/// `(document, filter, stdout with -o=json -I0, stdout as YAML)`.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str, &str)] = &[
    (DOC, r#".[] as $x ireduce (""; . + ($x.b|to_yaml))"#, "\"!foo x\\n[1, {k: \\\"v\\\"}]\\n2020-01-01 # tail\\n2020-01-01 # tail\\n\"\n", "x\n[1, {k: \"v\"}]\n2020-01-01\n2020-01-01\n\n"),
    (DOC, r#".[] as $x ireduce (""; . + ($x|.c|@yaml))"#, "\"\\\"q\\\"\\n!!str 5\\n!!str 5\\n\"\n", "q\n5\n5\n\n"),
    (DOC, ".[] as $x ireduce ([]; . + [$x.b|tostring])", "[\"x\",\"[1, {k: \\\"v\\\"}]\",\"2020-01-01\",\"2020-01-01\"]\n", "- \"x\"\n- \"[1, {k: \\\"v\\\"}]\"\n- \"2020-01-01\"\n- \"2020-01-01\"\n"),
    (DOC, r#".[] as $x ireduce (""; . + "<\($x.b)>")"#, "\"<x><[1, {k: \\\"v\\\"}]><2020-01-01><2020-01-01>\"\n", "<x><[1, {k: \"v\"}]><2020-01-01><2020-01-01>\n"),
    (DOC, r#".[] as $x ireduce (""; . + "<\($x.e);\($x.zz)>")"#, "\"<;><~;><;><;>\"\n", "<;><~;><;><;>\n"),
    (DOC, ".[] as $x ireduce ([]; . + [$x[]|to_yaml])", "[\"!foo x\\n\",\"\\\"q\\\"\\n\",\"[1, {k: \\\"v\\\"}]\\n\",\"~\\n\",\"2020-01-01 # tail\\n\",\"!!str 5\\n\",\"2020-01-01 # tail\\n\",\"!!str 5\\n\"]\n", "- |\n  x\n- |\n  q\n- |\n  [1, {k: \"v\"}]\n- |\n  ~\n- |\n  2020-01-01\n- |\n  5\n- |\n  2020-01-01\n- |\n  5\n"),
    (DOC, r#".z as $x ireduce ({}; . + {"\($x.b[1])": ($x.b[0]|to_yaml), "k": ($x.b[9]|to_yaml)})"#, "{\"{k: \\\"v\\\"}\":\"1\\n\",\"k\":\"null\\n\"}\n", "'{k: \"v\"}': |\n  1\nk: |\n  null\n"),
    (DOC, r#".[] as $x ireduce (""; . + ($x.zz.y|to_yaml))"#, "\"\"\n", "\n"),
    (DOC, r#".a as $x ireduce (""; . + ($x.b|to_yaml) + ($x.b|tag) + ($x.c|to_yaml|upcase))"#, "\"!foo x\\n!foo\\\"Q\\\"\\n\"\n", "x\n!fooQ\n\n"),
    (DOC, r#".a as $x ireduce (""; . + ($x|to_yaml) + ($x.c|to_yaml(4)))"#, "\"{b: !foo x, c: \\\"q\\\"} # c\\n\\\"q\\\"\\n\"\n", "{b: !foo x, c: \"q\"} # c\nq\n\n"),
    (DOC, ".[] as $x ireduce (0; . + ($x.b|to_yaml|length))", "57\n", "38\n"),
    (DOC, r#"(.[] as $x ireduce (""; . + ($x.b|to_yaml))) | path"#, "[]\n", "[]\n"),
    (DOC, r#"select(false) | .[] as $x ireduce (""; . + ($x.b|to_yaml))"#, "\"\"\n", "\n"),
    (LIST, r#".[] as $x ireduce (""; . + ($x[0]|to_yaml) + ($x[1]|to_yaml))"#, "\"!foo x\\n\\\"q\\\"\\n{b: \\\"2\\\"}\\nnull\\n\"\n", "x\nq\n{b: \"2\"}\nnull\n\n"),
    (LIST, r#".[] as $x ireduce (""; . + "\($x[0]),\($x[-1]);")"#, "\"x,q;{b: \\\"2\\\"},{b: \\\"2\\\"};\"\n", "x,q;{b: \"2\"},{b: \"2\"};\n"),
    ("z: {b: [1, {k: \"v\"}]}\n", r#".r = (.[] as $x ireduce (""; . + ($x.b | to_yaml)))"#, "{\"z\":{\"b\":[1,{\"k\":\"v\"}]},\"r\":\"[1, {k: \\\"v\\\"}]\\n\"}\n", "z: {b: [1, {k: \"v\"}]}\nr: |\n  [1, {k: \"v\"}]\n"),
    ("a: {b: [1]}\n", ".[] as $x ireduce ({}; . + {($x.zz|to_yaml): ($x.b.k|to_yaml)})", "{}\n", "{}\n"),
];

#[test]
fn ireduce_encodes_a_path_under_the_loop_variable_10076() -> Result<()> {
    for (doc, filter, json, yaml) in ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I0"])?;
        assert_eq!((out.as_str(), code), (*json, 0), "{filter} -o=json");
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (*yaml, 0), "{filter}");
    }
    Ok(())
}

/// A path that fails fails the fold, as in yq.
#[test]
fn ireduce_over_a_path_that_fails_still_fails_10076() -> Result<()> {
    for filter in [
        r#".[] as $x ireduce (""; . + ($x.b.k|to_yaml))"#,
        ".[] as $x ireduce ([]; . + [$x.b[-7]|to_yaml])",
    ] {
        let (out, code) = run_yq_stdin(filter, "a: {b: [1]}\n", &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}
