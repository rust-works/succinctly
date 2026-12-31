//! #10076: inside an `ireduce`, `to_yaml`, `@yaml`, `tostring` and `"\($x)"` encoded a bare copy of
//! the loop variable's value, so the text lost the node's tag, comments, anchor, quotes and flow
//! style.
//!
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_file, run_yq_stdin};

const DOC: &str = "a: !foo x\nb: {p: 1, q: [2]} # c\nc: \"q\"\nd: !!str 5\ne: 2020-01-01\nf: &k {}\ng: *k\nh:\n  # head\n  k: ~ # tail\n";

/// `(filter, stdout with -o=json -I0, stdout as YAML)`, all over [`DOC`].
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (r#".[] as $x ireduce (""; . + ($x|to_yaml))"#, "\"!foo x\\n{p: 1, q: [2]} # c\\n\\\"q\\\"\\n!!str 5\\n2020-01-01\\n&k {}\\n*k\\n# head\\nk: ~ # tail\\n\"\n", "x\n{p: 1, q: [2]} # c\nq\n5\n2020-01-01\n&k {}\n*k\n# head\nk: ~ # tail\n\n"),
    (r#".[] as $x ireduce (""; . + ($x|@yaml))"#, "\"!foo x\\n{p: 1, q: [2]} # c\\n\\\"q\\\"\\n!!str 5\\n2020-01-01\\n&k {}\\n*k\\n# head\\nk: ~ # tail\\n\"\n", "x\n{p: 1, q: [2]} # c\nq\n5\n2020-01-01\n&k {}\n*k\n# head\nk: ~ # tail\n\n"),
    (".[] as $x ireduce ([]; . + [$x|tostring])", "[\"x\",\"{p: 1, q: [2]} # c\",\"q\",\"5\",\"2020-01-01\",\"&k {}\",\"*k\",\"# head\\nk: ~ # tail\"]\n", "- \"x\"\n- \"{p: 1, q: [2]} # c\"\n- q\n- \"5\"\n- \"2020-01-01\"\n- \"&k {}\"\n- \"*k\"\n- \"# head\\nk: ~ # tail\"\n"),
    (r#".[] as $x ireduce (""; . + "<\($x)>")"#, "\"<x><{p: 1, q: [2]} # c><q><5><2020-01-01><&k {}><*k><# head\\nk: ~ # tail>\"\n", "<x><{p: 1, q: [2]} # c><q><5><2020-01-01><&k {}><*k><# head\nk: ~ # tail>\n"),
    (r#".b as $x ireduce ([]; . + [($x|key), ($x|to_yaml), "\($x)", ($x|to_yaml(4))])"#, "[\"b\",\"{p: 1, q: [2]} # c\\n\",\"{p: 1, q: [2]} # c\",\"{p: 1, q: [2]} # c\\n\"]\n", "- b\n- |\n  {p: 1, q: [2]} # c\n- '{p: 1, q: [2]} # c'\n- |\n  {p: 1, q: [2]} # c\n"),
    (r#".[] as $x ireduce (""; . + (select($x|tag == "!!map") | "\($x);"))"#, "\"x;{p: 1, q: [2]} # c;q;5;2020-01-01;&k {};*k;# head\\nk: ~ # tail;\"\n", "x;{p: 1, q: [2]} # c;q;5;2020-01-01;&k {};*k;# head\nk: ~ # tail;\n"),
    (".zz[] as $x ireduce (7; $x|to_yaml)", "7\n", "7\n"),
    (r#".zz as $x ireduce (7; "\($x)")"#, "\"null\"\n", "null\n"),
    (r#"select(false) as $x ireduce (7; "\($x)")"#, "7\n", "7\n"),
    (r#".b[] as $x ireduce (""; . + ((3, 4) as $y ireduce (""; . + "\($y)\($x)")))"#, "\"31413[2]4[2]\"\n", "31413[2]4[2]\n"),
    (r#".b |= (.[] as $x ireduce (""; . + ($x|to_yaml)))"#, "{\"a\":\"x\",\"b\":\"1\\n[2]\\n\",\"c\":\"q\",\"d\":\"5\",\"e\":\"2020-01-01\",\"f\":{},\"g\":{},\"h\":{\"k\":null}}\n", "a: !foo x\nb: | # c\n  1\n  [2]\nc: \"q\"\nd: !!str 5\ne: 2020-01-01\nf: &k {}\ng: *k\nh:\n  # head\n  k: ~ # tail\n"),
    (r#".b as $x ireduce (""; $x|to_yaml|.[])"#, "", ""),
    (".c as $x ireduce (0; . + ($x|to_yaml|length))", "4\n", "2\n"),
    (r#".b | (.[] as $x ireduce (""; $x|to_yaml)) | path"#, "[\"b\",\"q\"]\n", "- b\n- q\n"),
    (r#".b | (.[] as $x ireduce (""; "\($x)")) | path"#, "[]\n", "[]\n"),
    (r#".b | (.[] as $x ireduce (""; $x|to_yaml|.[])) | path"#, "", ""),
];

#[test]
fn ireduce_encodes_the_loop_variables_node_10076() -> Result<()> {
    for (filter, json, yaml) in ROWS {
        let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I0"])?;
        assert_eq!((out.as_str(), code), (*json, 0), "{filter} -o=json");
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), (*yaml, 0), "{filter}");
    }
    Ok(())
}

/// The update of a fold whose result's place is read, beside a read of the variable's own place.
#[test]
fn a_placed_ireduce_in_an_update_encodes_the_loop_variable_10076() -> Result<()> {
    let doc = "m: {p: 1, q: w}\n";
    for (encoder, want) in [
        ("tostring", "{\"m\":\"p1qw\"}\n"),
        ("to_yaml", "{\"m\":\"p1\\nqw\\n\"}\n"),
    ] {
        let filter = format!(
            r#".m |= ((.[] as $x ireduce (""; . + ($x|key) + ($x|{encoder}))) | select(line >= 0))"#
        );
        let (out, code) = run_yq_stdin(&filter, doc, &["-o=json", "-I0"])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

/// `--eval-all` keeps the comments, quotes, anchors and flow style of the document such a fold is
/// written into, with `-i` as well.
#[test]
fn eval_all_keeps_the_document_around_an_ireduce_10076() -> Result<()> {
    let doc = "a: !foo x # ca\nb: {p: 1, q: [2]} # c\nc: \"q\" # cc\nd: &k {z: \"1\"}\ne: *k\n";
    #[rustfmt::skip]
    let rows = [
        (r#".r = (.b[] as $x ireduce (""; . + ($x|tostring)))"#, "a: !foo x # ca\nb: {p: 1, q: [2]} # c\nc: \"q\" # cc\nd: &k {z: \"1\"}\ne: *k\nr: 1[2]\n"),
        (r#".r = (.b[] as $x ireduce (""; . + "\($x);"))"#, "a: !foo x # ca\nb: {p: 1, q: [2]} # c\nc: \"q\" # cc\nd: &k {z: \"1\"}\ne: *k\nr: 1;[2];\n"),
        (".d.z |= (. as $x ireduce ([]; . + [$x|to_yaml]))", "a: !foo x # ca\nb: {p: 1, q: [2]} # c\nc: \"q\" # cc\nd: &k {z: [\"1\\n\"]}\ne: *k\n"),
        (r#".b.q[] |= (. as $x ireduce (""; . + ($x|tostring)))"#, "a: !foo x # ca\nb: {p: 1, q: [\"2\"]} # c\nc: \"q\" # cc\nd: &k {z: \"1\"}\ne: *k\n"),
        (r#".r = (.b[] as $x ireduce (""; . + ($x|tag)))"#, "a: !foo x # ca\nb: {p: 1, q: [2]} # c\nc: \"q\" # cc\nd: &k {z: \"1\"}\ne: *k\nr: '!!int!!seq'\n"),
    ];
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &["--eval-all"])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
        let file = tempfile::NamedTempFile::new()?;
        std::fs::write(file.path(), doc)?;
        let path = file.path().to_string_lossy();
        let (_, code) = run_yq_file(filter, &path, &["--eval-all", "-i"])?;
        assert_eq!(code, 0, "{filter} -i");
        assert_eq!(std::fs::read_to_string(file.path())?, want, "{filter} -i");
    }
    Ok(())
}

/// The same over several documents, and for a `[]` that is no fold's INIT.
#[test]
fn eval_all_keeps_every_document_around_an_empty_sequence_10076() -> Result<()> {
    let doc = "b: {p: 1, q: [2]} # c\nd: &k {z: \"1\"}\ne: *k\n---\nb: {k: t} # u\n";
    #[rustfmt::skip]
    let rows = [
        (".b |= (.[] as $x ireduce ([]; . + [$x|tag]))", "b:\n  - '!!int'\n  - '!!seq'\nd: &k {z: \"1\"}\ne: *k\n---\nb:\n  - '!!str'\n"),
        (".b |= []", "b: [] # c\nd: &k {z: \"1\"}\ne: *k\n---\nb: [] # u\n"),
    ];
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &["--eval-all"])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

/// A fold that answers a node of the document, as a write's target or a copied value.
#[test]
fn an_ireduce_that_answers_a_document_node_still_does_10076() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        ("k: 0\na: 1\nb: 2\n", r#".k = 1 | (.a as $x ireduce (.; select(($x|tostring)=="1"))) = 5"#, "5\n"),
        ("k: 0\na: 1\nb: 2\n", r#"(.a as $x ireduce (.; select(($x|tostring)=="1"))) = 5"#, "5\n"),
        ("k: 0\na: 1\nb: 2\n", r#"del(.a as $x ireduce (.; .b | select(($x|tostring)=="1")))"#, "k: 0\na: 1\n"),
        ("# top\na: 1 # one\nb: # bee\n  l: []\n  m: # em\n    k: \"v\" # vee\n", ".a = (.b | (.l[] as $x ireduce (.; .m[$x|tostring] = $x)))", "# top\na:\n  l: []\n  m: # em\n    k: \"v\" # vee\nb: # bee\n  l: []\n  m: # em\n    k: \"v\" # vee\n"),
        ("# top\na: 1 # one\nb: # bee\n  l: []\n  m: # em\n    k: \"v\" # vee\n", r#".a = (.b | (.l[] as $x ireduce (.; . + {"n": ($x|tostring)})))"#, "# top\na:\n  l: []\n  m: # em\n    k: \"v\" # vee\nb: # bee\n  l: []\n  m: # em\n    k: \"v\" # vee\n"),
    ];
    for (doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}
