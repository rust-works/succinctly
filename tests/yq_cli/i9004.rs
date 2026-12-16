//! #9004: a write that replaces an alias with a node of equal value detaches it. The alias table
//! tells shared nodes apart by value, so after `.c = {"d": 1, "e": 2}` over `b: &b {d: 1, e: 2}` /
//! `c: *b` a later `.c.d = 9` still went through `c` onto `b`, and a later `.b.d = 9` was mirrored
//! into `c`. yq decides by the node written: a new node (a literal, a construction, the copied
//! content of `.b`) replaces the alias, while the alias node itself (`.c = .c`, `.c |= .`, and
//! `.c |= . + {}`, which yq discards) keeps it. Every row is captured from yq v4.53.3, as
//! `yq FILTER` over the document named.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_stdin;

const MAP: &str = "b: &b\n  d: 1\n  e: 2\nc: *b\n";
const TWO: &str = "b: &b\n  d: 1\n  e: 2\nc: *b\nc2: *b\n";
const SCALAR: &str = "a: &x 1\nb: *x\n";

/// (document, filter, yq's stdout).
const ROWS: &[(&str, &str, &str)] = &[
    // A new node rebinds the alias, so later writes stay on their own side.
    (
        MAP,
        ".c = {\"d\": 1, \"e\": 2} | .c.d = 9",
        "b: &b\n  d: 1\n  e: 2\nc:\n  d: 9\n  e: 2\n",
    ),
    (
        MAP,
        ".c = {\"d\": 1, \"e\": 2} | .b.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc:\n  d: 1\n  e: 2\n",
    ),
    (
        MAP,
        ".c = {\"d\": 1, \"e\": 2} | .c.d = 9 | .b.e = 7",
        "b: &b\n  d: 1\n  e: 7\nc:\n  d: 9\n  e: 2\n",
    ),
    (
        MAP,
        ".c = .b | .c.d = 9",
        "b: &b\n  d: 1\n  e: 2\nc:\n  d: 9\n  e: 2\n",
    ),
    (
        MAP,
        ".c = (.b | .) | .c.d = 9",
        "b: &b\n  d: 1\n  e: 2\nc:\n  d: 9\n  e: 2\n",
    ),
    (MAP, "(.c, .b.d) = 9", "b: &b\n  d: 9\n  e: 2\nc: 9\n"),
    (
        MAP,
        ".c |= {\"d\": 1, \"e\": 2} | .c.d = 9",
        "b: &b\n  d: 1\n  e: 2\nc:\n  d: 9\n  e: 2\n",
    ),
    (
        MAP,
        ".c |= {\"d\": .d, \"e\": .e} | .c.d = 9",
        "b: &b\n  d: 1\n  e: 2\nc:\n  d: 9\n  e: 2\n",
    ),
    (
        MAP,
        ".c |= ({\"d\": 1} + {\"e\": 2}) | .c.d = 9",
        "b: &b\n  d: 1\n  e: 2\nc:\n  d: 9\n  e: 2\n",
    ),
    (
        MAP,
        ".c |= (. as $v | {\"d\": 1, \"e\": 2}) | .c.d = 9",
        "b: &b\n  d: 1\n  e: 2\nc:\n  d: 9\n  e: 2\n",
    ),
    (
        MAP,
        ".c = {\"d\": 1, \"e\": 2} | .c |= (.d = 9)",
        "b: &b\n  d: 1\n  e: 2\nc:\n  d: 9\n  e: 2\n",
    ),
    (
        MAP,
        ".c = {\"d\": 1, \"e\": 3} | .c.d = 9",
        "b: &b\n  d: 1\n  e: 2\nc:\n  d: 9\n  e: 3\n",
    ),
    // Every other shape of new node: a value that differs is never linked, whatever it is.
    (
        MAP,
        ".c = [1] | .b.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc:\n  - 1\n",
    ),
    (MAP, ".c = -1 | .b.d = 9", "b: &b\n  d: 9\n  e: 2\nc: -1\n"),
    (
        MAP,
        ".c = \"\\(.b.d)\" | .b.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc: \"1\"\n",
    ),
    (
        MAP,
        ".c = (.b.d == 1) | .b.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc: true\n",
    ),
    (
        MAP,
        ".c = (true and true) | .b.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc: true\n",
    ),
    (
        MAP,
        ".c = (false or true) | .b.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc: true\n",
    ),
    (
        MAP,
        ".c = (true | not) | .b.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc: false\n",
    ),
    (
        MAP,
        ".c |= (\"x\" | @base64) | .b.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc: eA==\n",
    ),
    // Writing the alias node itself keeps the link: the write goes through to the anchor.
    (MAP, ".c.d = 9", "b: &b\n  d: 9\n  e: 2\nc: *b\n"),
    (MAP, ".c = .c | .c.d = 9", "b: &b\n  d: 9\n  e: 2\nc: *b\n"),
    (
        MAP,
        ".c = (.c | .) | .c.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc: *b\n",
    ),
    (MAP, ".c = .c | .b.d = 9", "b: &b\n  d: 9\n  e: 2\nc: *b\n"),
    (MAP, ".c |= . | .c.d = 9", "b: &b\n  d: 9\n  e: 2\nc: *b\n"),
    (MAP, ".c |= . | .b.d = 9", "b: &b\n  d: 9\n  e: 2\nc: *b\n"),
    (
        MAP,
        ".c |= . + {} | .c.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc: *b\n",
    ),
    (
        MAP,
        ".c |= . + {\"e\": 2} | .c.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc: *b\n",
    ),
    (MAP, ".c += {} | .c.d = 9", "b: &b\n  d: 9\n  e: 2\nc: *b\n"),
    (
        MAP,
        ".c |= (.d = 1) | .c.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc: *b\n",
    ),
    (
        MAP,
        ".c as $x | .c = $x | .c.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc: *b\n",
    ),
    (
        TWO,
        ".c = .c2 | .c.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc: *b\nc2: *b\n",
    ),
    (
        TWO,
        ".c = .c2 | .b.d = 9",
        "b: &b\n  d: 9\n  e: 2\nc: *b\nc2: *b\n",
    ),
    // A scalar alias rebound to its own value.
    (SCALAR, ".b = 1 | .a = 2", "a: &x 2\nb: 1\n"),
    (SCALAR, ".b |= 1 | .a = 2", "a: &x 2\nb: 1\n"),
];

#[test]
fn test_yq_equal_value_rebind_detaches_alias_9004() -> Result<()> {
    for (doc, filter, want) in ROWS {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter} over {doc:?}");
    }
    Ok(())
}

/// A document with two aliases of one anchor and a plain key, for the rows below.
const RELINK: &str = "b: &b\n  d: 1\n  e: 2\nc: *b\nc2: *b\nx: 5\n";

/// (filter, yq's stdout with `-o=json -I0` over [`RELINK`]). An alias node read from the document
/// makes the target an alias of its anchor, even after an earlier write detached it or when it
/// was no alias at all; `+`, `*` and `//` hand on their left node, and of several outputs a built
/// one replaces the alias.
const RELINK_ROWS: &[(&str, &str)] = &[
    (".c = 5 | .c = .c2 | .c.d = 9", "{\"b\":{\"d\":9,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":9,\"e\":2},\"x\":5}\n"),
    (".c = 5 | .c = .c2 | .b.d = 9", "{\"b\":{\"d\":9,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":9,\"e\":2},\"x\":5}\n"),
    (".c = {\"d\": 1, \"e\": 2} | .c = .c2 | .c.d = 9", "{\"b\":{\"d\":9,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":9,\"e\":2},\"x\":5}\n"),
    (".x = .c | .x.d = 9", "{\"b\":{\"d\":9,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":9,\"e\":2},\"x\":{\"d\":9,\"e\":2}}\n"),
    (".x = .c | .b.d = 9", "{\"b\":{\"d\":9,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":9,\"e\":2},\"x\":{\"d\":9,\"e\":2}}\n"),
    (".x = .b | .x.d = 9", "{\"b\":{\"d\":1,\"e\":2},\"c\":{\"d\":1,\"e\":2},\"c2\":{\"d\":1,\"e\":2},\"x\":{\"d\":9,\"e\":2}}\n"),
    (".c = .b + {} | .c.d = 9", "{\"b\":{\"d\":1,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":1,\"e\":2},\"x\":5}\n"),
    (".c = .b * {} | .c.d = 9", "{\"b\":{\"d\":1,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":1,\"e\":2},\"x\":5}\n"),
    (".c = .c + {} | .c.d = 9", "{\"b\":{\"d\":9,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":9,\"e\":2},\"x\":5}\n"),
    (".c = .c2 + {} | .c.d = 9", "{\"b\":{\"d\":9,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":9,\"e\":2},\"x\":5}\n"),
    (".c = (.b // 1) | .c.d = 9", "{\"b\":{\"d\":1,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":1,\"e\":2},\"x\":5}\n"),
    (".c = (.c // 1) | .c.d = 9", "{\"b\":{\"d\":9,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":9,\"e\":2},\"x\":5}\n"),
    (".c = ({\"d\": 1, \"e\": 2} // 1) | .c.d = 9", "{\"b\":{\"d\":1,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":1,\"e\":2},\"x\":5}\n"),
    (".c = (.c, {\"d\": 1, \"e\": 2}) | .c.d = 9", "{\"b\":{\"d\":1,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":1,\"e\":2},\"x\":5}\n"),
    (".c = ({\"d\": 1, \"e\": 2}, .c) | .c.d = 9", "{\"b\":{\"d\":1,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":1,\"e\":2},\"x\":5}\n"),
    (".c |= ({\"x\": {\"d\": 1, \"e\": 2}} | .x) | .c.d = 9", "{\"b\":{\"d\":1,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":1,\"e\":2},\"x\":5}\n"),
    (".c = ([{\"d\": 1, \"e\": 2}] | .[0]) | .c.d = 9", "{\"b\":{\"d\":1,\"e\":2},\"c\":{\"d\":9,\"e\":2},\"c2\":{\"d\":1,\"e\":2},\"x\":5}\n"),
    (".c = 5 | .c.d = 9", "{\"b\":{\"d\":1,\"e\":2},\"c\":5,\"c2\":{\"d\":1,\"e\":2},\"x\":5}\n"),
];

#[test]
fn test_yq_alias_node_read_relinks_and_operators_copy_their_left_node_9004() -> Result<()> {
    for (filter, want) in RELINK_ROWS {
        let (out, code) = run_yq_stdin(filter, RELINK, &["-o=json", "-I0"])?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

/// The same through `load`, the route #9004 was first reported on, and below it the subtree of a
/// loaded file whose two aliases name an anchor outside it (#8281's external-anchor groups).
const LOAD_ROWS: &[(&[&str], &str, &str)] = &[
    (
        &[],
        r#"load("map.yaml") | .c = {"d": 1, "e": 2} | .c.d = 9"#,
        "b: &b\n  d: 1\n  e: 2\nc:\n  d: 9\n  e: 2\n",
    ),
    (
        &["-o=json", "-I0"],
        r#"load("ext_map.yaml") | .m | .p = {"k": 1} | .q.k = 9"#,
        "{\"p\":{\"k\":1},\"q\":{\"k\":9}}\n",
    ),
    (
        &["-o=json", "-I0"],
        r#"load("ext_map.yaml") | .m | .p = {"k": 1} | .p.k = 9"#,
        "{\"p\":{\"k\":9},\"q\":{\"k\":1}}\n",
    ),
    (
        &["-o=json", "-I0"],
        r#"load("ext_map.yaml") | .m | .p = .p | .q.k = 9"#,
        "{\"p\":{\"k\":9},\"q\":{\"k\":9}}\n",
    ),
    (
        &["-o=json", "-I0"],
        r#"load("ext_map.yaml") | .m | .p = .q | .p.k = 9"#,
        "{\"p\":{\"k\":9},\"q\":{\"k\":9}}\n",
    ),
];

#[test]
fn test_yq_equal_value_rebind_detaches_loaded_alias_9004() -> Result<()> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("map.yaml"), MAP)?;
    std::fs::write(
        dir.path().join("ext_map.yaml"),
        "b: &x {k: 1}\nm:\n  p: *x\n  q: *x\n",
    )?;
    for (args, filter, want) in LOAD_ROWS {
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .arg("yq")
            .args(*args)
            .arg(filter)
            .arg("map.yaml")
            .current_dir(dir.path())
            .output()?;
        assert_eq!(
            (
                String::from_utf8(output.stdout)?.as_str(),
                output.status.code()
            ),
            (*want, Some(0)),
            "{filter}"
        );
    }
    Ok(())
}
