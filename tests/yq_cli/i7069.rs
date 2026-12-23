//! #7069: yq's `...` is `..` that also yields each mapping key before its value, so `[...] | length` counts the
//! keys too (7 over `a:` / `  b: thing` / `  c: something`, where `[..] | length` is 4). It was a parse error
//! outside a metadata assignment (`... comments = ""`, #2796). Each row is a live yq v4.53.3 capture
//! (`yq -o=json -I0 FILTER`). The tests from `META_ROWS` on are the second slice: a metadata assignment in the
//! body of `with(PATH; ...)` or `PATH |= (...)`, which is a stage of the filter with `PATH` in front of its
//! target (YAML output, `yq FILTER`).

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin, run_yq_stdin_with_stderr};

/// `(document, filter, yq's output)`.
const ROWS: &[(&str, &str, &str)] = &[
    ("a:\n  b: thing\n  c: something\n", "[...] | length", "7\n"),
    ("a:\n  b: thing\n  c: something\n", "[...]", "[{\"a\":{\"b\":\"thing\",\"c\":\"something\"}},\"a\",{\"b\":\"thing\",\"c\":\"something\"},\"b\",\"thing\",\"c\",\"something\"]\n"),
    ("a:\n  b: thing\n  c: something\n", "[... | tag]", "[\"!!map\",\"!!str\",\"!!map\",\"!!str\",\"!!str\",\"!!str\",\"!!str\"]\n"),
    ("a:\n  b: thing\n  c: something\n", "... | select(tag == \"!!str\")", "\"a\"\n\"b\"\n\"thing\"\n\"c\"\n\"something\"\n"),
    ("a:\n  b: thing\n  c: something\n", "[... | select(kind == \"scalar\")] | length", "5\n"),
    ("a:\n  b: thing\n  c: something\n", "[...] | map(select(. != null)) | length", "7\n"),
    ("a:\n  b: thing\n  c: something\n", ".a | [...]", "[{\"b\":\"thing\",\"c\":\"something\"},\"b\",\"thing\",\"c\",\"something\"]\n"),
    ("a:\n  b: thing\n  c: something\n", "map(...)", "[{\"b\":\"thing\",\"c\":\"something\"},\"b\",\"thing\",\"c\",\"something\"]\n"),
    ("a:\n  b: thing\n  c: something\n", "[...] | .[1]", "\"a\"\n"),
    ("a:\n  b: thing\n  c: something\n", "[... | select(. == \"b\")]", "[\"b\"]\n"),
    ("a:\n  b: thing\n  c: something\n", "[... | select(tag == \"!!int\")] | length", "0\n"),
    ("a: [1, {x: 2}]\nb: ~\n", "[...] | length", "9\n"),
    ("a: [1, {x: 2}]\nb: ~\n", "[...]", "[{\"a\":[1,{\"x\":2}],\"b\":null},\"a\",[1,{\"x\":2}],1,{\"x\":2},\"x\",2,\"b\",null]\n"),
    ("a: [1, {x: 2}]\nb: ~\n", "[... | tag]", "[\"!!map\",\"!!str\",\"!!seq\",\"!!int\",\"!!map\",\"!!str\",\"!!int\",\"!!str\",\"!!null\"]\n"),
    ("a: [1, {x: 2}]\nb: ~\n", "... | select(tag == \"!!str\")", "\"a\"\n\"x\"\n\"b\"\n"),
    ("a: [1, {x: 2}]\nb: ~\n", "[... | select(kind == \"scalar\")] | length", "6\n"),
    ("a: [1, {x: 2}]\nb: ~\n", "[...] | map(select(. != null)) | length", "8\n"),
    ("a: [1, {x: 2}]\nb: ~\n", ".a | [...]", "[[1,{\"x\":2}],1,{\"x\":2},\"x\",2]\n"),
    ("a: [1, {x: 2}]\nb: ~\n", "map(...)", "[[1,{\"x\":2}],1,{\"x\":2},\"x\",2,null]\n"),
    ("a: [1, {x: 2}]\nb: ~\n", "[...] | .[1]", "\"a\"\n"),
    ("a: [1, {x: 2}]\nb: ~\n", "[... | select(. == \"b\")]", "[\"b\"]\n"),
    ("a: [1, {x: 2}]\nb: ~\n", "[... | select(tag == \"!!int\")] | length", "2\n"),
    ("- k: 1\n- [x, y]\n- z\n", "[...] | length", "8\n"),
    ("- k: 1\n- [x, y]\n- z\n", "[...]", "[[{\"k\":1},[\"x\",\"y\"],\"z\"],{\"k\":1},\"k\",1,[\"x\",\"y\"],\"x\",\"y\",\"z\"]\n"),
    ("- k: 1\n- [x, y]\n- z\n", "[... | tag]", "[\"!!seq\",\"!!map\",\"!!str\",\"!!int\",\"!!seq\",\"!!str\",\"!!str\",\"!!str\"]\n"),
    ("- k: 1\n- [x, y]\n- z\n", "... | select(tag == \"!!str\")", "\"k\"\n\"x\"\n\"y\"\n\"z\"\n"),
    ("- k: 1\n- [x, y]\n- z\n", "[... | select(kind == \"scalar\")] | length", "5\n"),
    ("- k: 1\n- [x, y]\n- z\n", "[...] | map(select(. != null)) | length", "8\n"),
    ("- k: 1\n- [x, y]\n- z\n", "map(...)", "[{\"k\":1},\"k\",1,[\"x\",\"y\"],\"x\",\"y\",\"z\"]\n"),
    ("- k: 1\n- [x, y]\n- z\n", "[...] | .[1]", "{\"k\":1}\n"),
    ("- k: 1\n- [x, y]\n- z\n", "[... | select(. == \"b\")]", "[]\n"),
    ("- k: 1\n- [x, y]\n- z\n", "[... | select(tag == \"!!int\")] | length", "1\n"),
    ("a: {}\nb: []\nc: [{}]\n", "[...]", "[{\"a\":{},\"b\":[],\"c\":[{}]},\"a\",{},\"b\",[],\"c\",[{}],{}]\n"),
    ("a: {}\nb: []\nc: [{}]\n", "[...] | length", "8\n"),
    ("a: {}\nb: []\nc: [{}]\n", "[... | tag]", "[\"!!map\",\"!!str\",\"!!map\",\"!!str\",\"!!seq\",\"!!str\",\"!!seq\",\"!!map\"]\n"),
    ("a: 1\n---\nb: [2]\n", "[...]", "[{\"a\":1},\"a\",1]\n[{\"b\":[2]},\"b\",[2],2]\n"),
    ("a: 1\n---\nb: [2]\n", "[...] | length", "3\n4\n"),
    ("a: 1\n---\nb: [2]\n", "[... | tag]", "[\"!!map\",\"!!str\",\"!!int\"]\n[\"!!map\",\"!!str\",\"!!seq\",\"!!int\"]\n"),
    ("# h\na: 1 # l\n# f\n", "[...]", "[{\"a\":1},\"a\",1]\n"),
    ("# h\na: 1 # l\n# f\n", "[...] | length", "3\n"),
    ("# h\na: 1 # l\n# f\n", "[... | tag]", "[\"!!map\",\"!!str\",\"!!int\"]\n"),
];

#[test]
fn dots_walks_the_nodes_and_the_keys_of_mappings_7069() -> Result<()> {
    for (document, filter, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, document, &["-o=json", "-I0"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*want, 0),
            "{filter} over {document:?}"
        );
    }
    Ok(())
}

/// The clearing write keeps its own reading of `...`, and jq has no `...` at all.
#[test]
fn dots_as_a_comment_target_and_in_jq_keep_their_readings_7069() -> Result<()> {
    let (out, code) = run_yq_stdin("... comments = \"\"", "# h\na: 1 # l\n# m\nb: 2\n", &[])?;
    assert_eq!((out.as_str(), code), ("a: 1\nb: 2\n", 0));
    let (_, code) = run_jq_stdin("...", "{}", &[])?;
    assert_ne!(code, 0, "jq has no `...`");
    Ok(())
}

/// #7069 (the slice of the 2026-11-18 triage): a metadata assignment in the body of `with(PATH; ...)` or
/// `PATH |= (...)` is a stage of the filter with `PATH` in front of its target, in the same order, so
/// `with(.a.b; . = "new" | . style="double")` is `.a.b = "new" | .a.b style="double"`. Both spellings
/// were refused. Each row is a live yq v4.53.3 capture (`yq FILTER`, YAML output).
const META_ROWS: &[(&str, &str, &str)] = &[
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.b; . = \"new\" | . style=\"double\")",
        "a:\n  b: \"new\"\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.deeply.nested; . = \"newValue\" | . style=\"single\")",
        "a:\n  b: thing\n  c: something\n  deeply:\n    nested: 'newValue'\n",
    ),
    (
        "a:\n  deeply:\n    nested: v\n",
        "with(.a.deeply.nested; . = \"newValue\" | . style=\"single\")",
        "a:\n  deeply:\n    nested: 'newValue'\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a; .b line_comment=\"x\")",
        "a:\n  b: thing # x\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.b; . style=\"double\" | . = \"new\")",
        "a:\n  b: \"new\"\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.b; . style=\"double\")",
        "a:\n  b: \"thing\"\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.b; . line_comment=\"x\")",
        "a:\n  b: thing # x\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.b; . = \"n\" | . line_comment=\"x\")",
        "a:\n  b: n # x\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a; .b style=\"double\" | .c style=\"single\")",
        "a:\n  b: \"thing\"\n  c: 'something'\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a; .b = \"n\" | .b style=\"double\")",
        "a:\n  b: \"n\"\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.b; . = {\"x\": 1} | .x style=\"double\")",
        "a:\n  b:\n    x: \"1\"\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.b; . = [1, 2] | . style=\"flow\")",
        "a:\n  b: [1, 2]\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.b; . = 5 | . style=\"single\")",
        "a:\n  b: '5'\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.b; . anchor=\"z\")",
        "a:\n  b: &z thing\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.b; . tag=\"!!str\")",
        "a:\n  b: thing\n  c: something\n",
    ),
    (
        "a:\n  b: thing # c1\n  c: [1, 2]\nd: 4\n",
        "with(.a.b; . = \"new\" | . style=\"double\")",
        "a:\n  b: \"new\" # c1\n  c: [1, 2]\nd: 4\n",
    ),
    (
        "a:\n  b: thing # c1\n  c: [1, 2]\nd: 4\n",
        "with(.a.c; . style=\"double\")",
        "a:\n  b: thing # c1\n  c:\n    - 1\n    - 2\nd: 4\n",
    ),
    (
        "a:\n  b: thing # c1\n  c: [1, 2]\nd: 4\n",
        "with(.d; . line_comment=\"y\")",
        "a:\n  b: thing # c1\n  c: [1, 2]\nd: 4 # y\n",
    ),
    (
        "l:\n  - x\n  - y\n",
        "with(.l[0]; . = \"new\" | . style=\"double\")",
        "l:\n  - \"new\"\n  - y\n",
    ),
    (
        "l:\n  - x\n  - y\n",
        "with(.l[]; . style=\"double\")",
        "l:\n  - \"x\"\n  - \"y\"\n",
    ),
    (
        "l:\n  - x\n  - y\n",
        "with(.l[]; . = \"n\" | . style=\"single\")",
        "l:\n  - 'n'\n  - 'n'\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.z; . = \"new\" | . style=\"double\")",
        "a:\n  b: thing\n  c: something\nz: \"new\"\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.z; . = 5 | . line_comment=\"five\")",
        "a:\n  b: thing\n  c: something\n  z: 5 # five\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.b?; . style=\"double\")",
        "a:\n  b: \"thing\"\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        ".a.b |= (. = \"new\" | . style=\"double\")",
        "a:\n  b: \"new\"\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        ".a |= (.b line_comment=\"x\")",
        "a:\n  b: thing # x\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        ".a.b |= (. style=\"double\" | . = \"new\")",
        "a:\n  b: \"new\"\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        ".a.b |= . style=\"double\"",
        "a:\n  b: \"thing\"\n  c: something\n",
    ),
    (
        "l:\n  - x\n  - y\n",
        ".l[] |= (. = \"n\" | . style=\"single\")",
        "l:\n  - 'n'\n  - 'n'\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        ".a[] |= (. style=\"double\")",
        "a:\n  b: \"thing\"\n  c: \"something\"\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        ".[] |= (.b style=\"single\" | .c line_comment=\"x\")",
        "a:\n  b: 'thing'\n  c: something # x\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.b; . |= \"new\" | . style=\"double\")",
        "a:\n  b: \"new\"\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        ".a.b |= (. |= \"x\" | . style=\"single\")",
        "a:\n  b: 'x'\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a.b; . = [1] | . style=\"flow\")",
        "a:\n  b: [1]\n  c: something\n",
    ),
    (
        "a:\n  b: thing\n  c: something\n",
        "with(.a; .c |= [7] | .c style=\"flow\")",
        "a:\n  b: thing\n  c: [7]\n",
    ),
];

#[test]
fn a_metadata_assignment_inside_with_or_an_update_body_writes_at_the_path_7069() -> Result<()> {
    for &(doc, filter, want) in META_ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

/// A body whose right side reads the node it runs on, or that deletes, was refused until #9337. yq's
/// answers.
#[test]
fn a_body_that_reads_the_node_or_deletes_is_stages_too_7069() -> Result<()> {
    for (filter, expected) in [
        (
            "with(.a; .b line_comment = .c)",
            "a:\n  b: thing # something\n  c: something\n",
        ),
        (".a |= (. = .b | . style=\"double\")", "a: \"thing\"\n"),
        (
            "with(.a; del(.b) | . style=\"double\")",
            "a:\n  c: something\n",
        ),
        (
            "with(.a; . style=\"double\" | .c = .b)",
            "a:\n  b: thing\n  c: thing\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, "a:\n  b: thing\n  c: something\n", &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

/// Further `with` and `|=` metadata-body shapes (#7069): node-reading right-hand sides for
/// `style`/`tag`/`line_comment`, writes and `del` beside metadata, nested `with`/`|=`,
/// optional targets over multi-node paths, `select` before presentation-only metadata writes
/// ahead of trailing writes, non-empty `head_comment`/`foot_comment`, missing paths, and
/// multi-document inputs. Every row is a live yq v4.53.3 capture.
const EXTRA_META_ROWS: &[(&str, &str, &str)] = &[
    (
        "a:\n  b: hi\n  s: double\n",
        "with(.a; .b style = .s)",
        "a:\n  b: \"hi\"\n  s: double\n",
    ),
    (
        "a:\n  b: 1\n  t: \"!!str\"\n",
        "with(.a; .b tag = .t)",
        "a:\n  b: \"1\"\n  t: \"!!str\"\n",
    ),
    (
        "a:\n  b: 1\n  c: hi\n",
        "with(.a; .b = .c | .b style = \"double\")",
        "a:\n  b: \"hi\"\n  c: hi\n",
    ),
    (
        "a:\n  b: 1\n  c: 2\n  d: note\n",
        ".a |= (.b = .c | .b line_comment = .d)",
        "a:\n  b: 2 # note\n  c: 2\n  d: note\n",
    ),
    (
        "a:\n  b: 1\n  c: hi\n",
        "with(.a; .b line_comment = (.c + \"!\"))",
        "a:\n  b: 1 # hi!\n  c: hi\n",
    ),
    (
        "a:\n  x: 1\n",
        ".a |= (.x += 1 | .x style = \"double\")",
        "a:\n  x: \"2\"\n",
    ),
    (
        "a:\n  b: 1\n  c: old\n",
        "with(.a; .c = \"hi\" | .b line_comment = .c)",
        "a:\n  b: 1 # hi\n  c: hi\n",
    ),
    (
        "a:\n  b: 1\n  c: 2\n",
        "with(.a; del(.c) | .b style = \"double\")",
        "a:\n  b: \"1\"\n",
    ),
    (
        "a:\n  b: 1\n  c: 2\n",
        "with(.a; .b line_comment = \"x\" | del(.c))",
        "a:\n  b: 1 # x\n",
    ),
    (
        "a:\n  b: 1\n  c: 2\n",
        ".a |= (del(.c) | .b style = \"double\")",
        "a:\n  b: \"1\"\n",
    ),
    (
        "a:\n  n: 1\n  o:\n    p: 2\n",
        "with(.a; with(.o; .p style = \"double\"))",
        "a:\n  n: 1\n  o:\n    p: \"2\"\n",
    ),
    (
        "a:\n  n: 1\n  o:\n    p: 2\n",
        "with(.a; .o |= (.p = 9 | .p style = \"double\"))",
        "a:\n  n: 1\n  o:\n    p: \"9\"\n",
    ),
    (
        "a:\n  n: 1\n  o:\n    p: 2\n",
        ".a |= with(.o; .p style = \"double\")",
        "a:\n  n: 1\n  o:\n    p: \"2\"\n",
    ),
    (
        "a:\n  n: 0\n---\na:\n  n: 5\n",
        "with(.a; .n = 1 | .n line_comment = \"x\")",
        "a:\n  n: 1 # x\n---\na:\n  n: 1 # x\n",
    ),
    (
        "a:\n  n: 1\n  o: 2\n",
        "with(.a; .n head_comment = \"h\")",
        "a:\n  n: 1\n  # h\n  o: 2\n",
    ),
    (
        "a:\n  n: 1\n  o: 2\n",
        "with(.a; .n foot_comment = \"f\")",
        "a:\n  n: 1\n  # f\n\n  o: 2\n",
    ),
    (
        "a: 1\n",
        "with(.z; .b = \"hi\" | .b style = \"double\")",
        "a: 1\nz:\n  b: \"hi\"\n",
    ),
    (
        "a: {n: 1, o: {p: 2}}\n",
        "with(.a; select(.n == 1) | . style=\"\" | .n = 2)",
        "a:\n  n: 2\n  o: {p: 2}\n",
    ),
    (
        "a: {n: 1, o: {p: 2}}\n",
        "with(.a; select(.n == 9) | . style=\"\" | .n = 2)",
        "a: {n: 1, o: {p: 2}}\n",
    ),
    (
        "m:\n  x: {n: 1}\n  y: {n: 2}\n",
        "with(.m[]; select(.n == 1) | . style=\"\" | .n = 2 | .m = 3)",
        "m:\n  x:\n    n: 2\n    m: 3\n  y: {n: 2}\n",
    ),
    (
        "a: {n: 1, o: {p: 2}}\n",
        "with(.a; select(.n == 1) | . style=\"\" | .n = 2 | .m = 3)",
        "a:\n  n: 2\n  o: {p: 2}\n  m: 3\n",
    ),
    (
        "a: {n: 1, o: {p: 2}}\n",
        "with(.a; select(.n == 1) | . style=\"\" | del(.n) | .m = 3)",
        "a:\n  o: {p: 2}\n  m: 3\n",
    ),
    (
        "a: {n: 1, o: {p: 2}}\n",
        "with(.a; select(.n == 1) | . style=\"\" | .m = .n)",
        "a:\n  n: 1\n  o: {p: 2}\n  m: 1\n",
    ),
    (
        "m:\n  x: {n: 1}\n  y: {n: 2}\n",
        "with(.m[]; .n? line_comment = key)",
        "m:\n  x: {n: 1, # x\n}\n  y: {n: 2, # y\n}\n",
    ),
    (
        "m:\n  x: {o: {p: 1}}\n  y: {o: {q: 2}}\n",
        "with(.m[]; .o?.p? line_comment = key)",
        "m:\n  x: {o: {p: 1, # x\n}}\n  y: {o: {q: 2, p: null, # y\n}}\n",
    ),
    (
        "m:\n  x: {n: 1}\n  y: {n: 2}\n",
        ".m[] |= (.n? line_comment = key)",
        "m:\n  x: {n: 1, # x\n}\n  y: {n: 2, # y\n}\n",
    ),
    (
        "m:\n  x: {n: 1}\n  y: 2\n",
        "with(.m[]; .n? line_comment = key)",
        "m:\n  x: {n: 1, # x\n}\n  y: 2\n",
    ),
    (
        "m:\n  x: {n: 1}\n  y: {k: 2}\n",
        "with(.m[]; .n? line_comment = key)",
        "m:\n  x: {n: 1, # x\n}\n  y: {k: 2, n: null, # y\n}\n",
    ),
];

#[test]
fn more_metadata_body_shapes_and_errors_7069() -> Result<()> {
    for &(doc, filter, want) in EXTRA_META_ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} on {doc:?}");
    }
    for (filter, expected_err) in [
        ("with(.a; .b line_comment = error(\"boom\"))", "boom"),
        (
            "with(.a; .b = error(\"boom\") | .b style = \"double\")",
            "boom",
        ),
        (
            "with(.a; select(. | style == \"flow\") | . style=\"\" | .n = 2)",
            "only supported as a pipe stage",
        ),
        (
            "with(.a; select(line == 1) | . style=\"\" | .n = 2)",
            "only supported as a pipe stage",
        ),
        (
            "with(.a; select(tag == \"!foo\") | . style=\"\" | .n = 2)",
            "only supported as a pipe stage",
        ),
    ] {
        let (out, stderr, code) = run_yq_stdin_with_stderr(filter, "a: {b: 1, n: 1}\n", &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}\n{stderr}");
        assert!(stderr.contains(expected_err), "{filter}: {stderr}");
    }
    Ok(())
}

/// The same writes as a stage among others: behind a variable binding, a `select`, a parenthesis,
/// another write, and as the first of two (every row is yq's output).
const META_CONTEXT_ROWS: &[(&str, &str, &str)] = &[
    (
        "- a: x\n- a: y\n",
        ". as $v | with(.[0]; .a style=\"double\")",
        "- a: \"x\"\n- a: y\n",
    ),
    (
        "- a: x\n- a: y\n",
        "select(true) | with(.[]; .a style=\"double\")",
        "- a: \"x\"\n- a: \"y\"\n",
    ),
    (
        "- a: x\n- a: y\n",
        "with(.[0]; .a style=\"double\") | .[0]",
        "a: \"x\"\n",
    ),
    (
        "- a: x\n- a: y\n",
        "(with(.[]; .a style=\"double\"))",
        "- a: \"x\"\n- a: \"y\"\n",
    ),
    (
        "- a: x\n- a: y\n",
        "with(.[1]; with(.[]; .a style=\"double\"))",
        "- a: x\n- a: y\n",
    ),
    (
        "- a: x\n- a: y\n",
        ".[0] |= (.a style=\"double\") | .[0] |= (.a style=\"double\")",
        "- a: \"x\"\n- a: y\n",
    ),
    (
        "- a: x\n- a: y\n",
        "with(.[0]; .a style=\"double\") | with(.[0]; .a style=\"double\")",
        "- a: \"x\"\n- a: y\n",
    ),
    (
        "- a: x\n- a: y\n",
        ". as $v | .[0] |= (.a style=\"double\")",
        "- a: \"x\"\n- a: y\n",
    ),
];

#[test]
fn a_metadata_assignment_in_a_with_body_works_as_a_stage_among_others_7069() -> Result<()> {
    for &(doc, filter, want) in META_CONTEXT_ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} on {doc:?}");
    }
    Ok(())
}

/// Behind a navigation that is not a path to one node the write is refused (#2679), where the build
/// before the rewrite printed the input with an extra `0: null` entry for the same filters. Behind
/// `.[]` it runs on each node, as in yq (#8244).
#[test]
fn a_metadata_assignment_in_a_with_body_behind_a_navigation_is_refused_7069() -> Result<()> {
    let (out, code) = run_yq_stdin(
        ".. | .[0] |= (.a style=\"double\")",
        "- a: x\n- a: y\n",
        &[],
    )?;
    assert_eq!((out.as_str(), code), ("", 1));
    let (out, code) = run_yq_stdin(
        ".[] | with(.[0]; .a style=\"double\")",
        "- a: x\n- a: y\n",
        &[],
    )?;
    assert_eq!(
        (out.as_str(), code),
        ("a: x\n0:\n  a: \"null\"\na: y\n0:\n  a: \"null\"\n", 0)
    );
    Ok(())
}

/// #7069 (map metadata slice): live yq v4.53.3 captures for metadata writes inside `map(...)`.
#[test]
fn metadata_assignments_inside_map_apply_7069() -> Result<()> {
    let (d1, w1) = ("- a: hi\n", "- a: \"hi\"\n");
    let (d2, w2) = ("- a: hi\n- a: bye\n", "- a: \"hi\"\n- a: \"bye\"\n");
    let d2b = "- a: hi\n  b: 1\n- a: bye\n  b: 2\n";
    let (di, wi) = ("items:\n  - a: hi\n", "items:\n  - a: \"hi\"\n");
    let m = r#"map(.a style="double")"#;
    let um = r#".items |= map(.a style="double")"#;
    let c = |d: &str, f: &str, w: &str| -> Result<()> {
        let (out, code) = run_yq_stdin(f, d, &[])?;
        assert_eq!((out.as_str(), code), (w, 0), "{f} on {d:?}");
        assert_eq!(run_yq_stdin(".", &out, &["-o=json", "-I0"])?.1, 0);
        Ok(())
    };
    c(d2, m, w2)?;
    c(d1, r#"map(.a line_comment="c")"#, "- a: hi # c\n")?;
    c(d1, r#"map(.a head_comment="h")"#, "- a: hi\n  # h\n")?;
    c(d1, r#"map(.a foot_comment="f")"#, "- a: hi\n  # f\n")?;
    c("- a: hi # c\n", r#"map(.a comments="")"#, d1)?;
    c("- a: 1\n", r#"map(.a tag="!!str")"#, "- a: \"1\"\n")?;
    c(d1, r#"map(.a anchor="x")"#, "- a: &x hi\n")?;
    c(d1, r#"map(. style="flow")"#, "- {a: hi}\n")?;
    c(d1, r#"map(.a = "x" | .a style="double")"#, "- a: \"x\"\n")?;
    c(d2, r#"map(select(.a == "hi") | .a style="double")"#, w1)?;
    let fs = r#"map(select(.b == 1) | .a style="double" | .b = 9)"#;
    c(d2b, fs, "- a: \"hi\"\n  b: 9\n")?;
    let wl = "- a: hi # 1\n  b: 1\n- a: bye # 1\n  b: 2\n";
    c(d2b, "map(.a line_comment = .b)", wl)?;
    let fs2 = "map(select(.b == 2) | .a line_comment = .b)";
    c(d2b, fs2, "- a: bye # 2\n  b: 2\n")?;
    let dm = "- a: hi\n- a: bye\n  b: 2\n";
    c(
        dm,
        "map(.a line_comment = .b)",
        "- a: hi # 2\n- a: bye # 2\n  b: 2\n",
    )?;
    let ds = "- a: hi\n  s: single\n- a: bye\n  s: double\n";
    let w_s = "- a: 'hi'\n  s: single\n- a: 'bye'\n  s: double\n";
    c(ds, "map(.a style = .s)", w_s)?;
    let dt = "- a: 1\n  t: \"!!float\"\n- a: 2\n  t: \"!!str\"\n";
    let w_t = "- a: !!float 1\n  t: \"!!float\"\n- a: !!float 2\n  t: \"!!str\"\n";
    c(dt, "map(.a tag = .t)", w_t)?;
    c(d1, r#"map(with(.a; . style="double"))"#, w1)?;
    let (du, wu) = ("- a: hi # old\n", "- a: hi # hi!\n");
    c(du, r#"map(.a line_comment |= . + "!")"#, wu)?;
    let (dx, wx) = ("- &x {a: hi}\n- *x\n", "- {a: hi}\n- {a: hi}\n");
    c(dx, "map(explode(.))", wx)?;
    c("x:\n  a: hi\n", m, w1)?;
    c("[hi]\n", r#"map(. style="double")"#, "[\"hi\"]\n")?;
    c("!custom\n- a: 1\n", m, "!!seq\n- a: \"1\"\n")?;
    c(di, r#".items | map(.a style="double")"#, w1)?;
    c(di, um, wi)?;
    let fr = r#".ref |= map(.a style="double") | .ref"#;
    c("b: &l\n  - a: hi\nref: *l\n", fr, w1)?;
    let f0 = r#".[0].items |= map(.a style="double")"#;
    c("- items:\n    - a: hi\n", f0, "- items:\n    - a: \"hi\"\n")?;
    let dmd = "items:\n  - a: hi\n---\nitems:\n  - a: bye\n";
    c(dmd, r#".items | map(.a style="double")"#, w2)?;
    let wc = "items: !custom\n  - {a: \"hi\"}\n";
    c("items: !custom\n  x: {a: hi}\n", um, wc)?;
    let (dl, wl2) = ("items: &l\n  - x: 1\n", "items: &l\n  - x: \"1\"\n");
    c(dl, r#".items |= map(.x style="double")"#, wl2)?;
    c("other: 1\n", um, "other: 1\nitems: []\n")?;
    c(d1, r#". |= map(.a style="double")"#, w1)?;
    c(d2, r#"map(.a style="double") | .[0]"#, "a: \"hi\"\n")?;
    let fz = r#"map(.a style="double") | map(.a line_comment="z")"#;
    c(d1, fz, "- a: \"hi\" # z\n")?;
    let fm = r#"map(map(.a style="double"))"#;
    c("- - a: hi\n", fm, "- - a: \"hi\"\n")?;
    let (dg, wg) = ("g:\n  - - a: hi\n", "g:\n  - - a: \"hi\"\n");
    c(dg, r#".g[] |= map(.a style="double")"#, wg)?;
    c("[]\n", r#"map(.a style="bogus")"#, "[]\n")?;
    c("{}\n", r#"map(.a style="bogus")"#, "{}\n")?;
    c("null\n", m, "[]\n")?;
    let fa = r#".a |= map(. style="double")"#;
    c("a: !custom null\n", fa, "a: !custom null\n")?;
    c("a: null # c\n", fa, "a: [] # c\n")?;
    c("a: &n null\n", fa, "a: &n []\n")?;
    c("5\n", m, "5\n")?;
    c(d1, r#"map(.a line_comment = (.a | style))"#, d1)?;
    c(d1, r#"[map(.a style="double")]"#, "- - a: hi\n")?;
    let (jf, jd) = (r#"map(.a tag="!!str")"#, "- a: 1\n- a: 2\n");
    let jw = ("[{\"a\":\"1\"},{\"a\":\"2\"}]\n".into(), 0);
    assert_eq!(run_yq_stdin(jf, jd, &["-o=json", "-I0"])?, jw);
    assert_eq!(run_yq_stdin(m, d2, &["-P"])?, (d2.to_string(), 0));
    let ef = r#"map(select(false) | .a line_comment = error("boom"))"#;
    let ub = "unknown style bogus";
    let e2 = r#"map(.a line_comment = (.b // error("boom")))"#;
    for (doc, f, e) in [
        (d2, r#"map(.a style="bogus")"#, ub),
        (d2, r#"map(.a line_comment = error("boom"))"#, "boom"),
        (d2, ef, "boom"),
        (di, r#".items |= map(.a style="bogus")"#, ub),
        (d1, r#"error("pre") | map(.a style="double")"#, "pre"),
        (d1, r#"map(error("boom") | .a line_comment = .b)"#, "boom"),
        ("- a: hi\n  b: 1\n- a: bye\n", e2, "boom"),
    ] {
        let (out, stderr, code) = run_yq_stdin_with_stderr(f, doc, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{f}: {stderr}");
        assert!(stderr.contains(e), "{f}: {stderr}");
    }
    let uq = r#".. |= map(.a style="double")"#;
    assert_eq!(run_yq_stdin(uq, d1, &[])?.1, 1);
    Ok(())
}
