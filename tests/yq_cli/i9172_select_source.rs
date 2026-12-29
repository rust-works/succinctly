//! #9172: a variable bound behind a `select` (`(.a[] | select(.k)) as $s`) lost its presentation
//! when it was read after a write, and its `line`, comments and style even without one. Every
//! expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const RECORDS: &str = "c: 1\na: # ha\n  - name: \"web\" # w\n    port: 80\n    tags: [b, \"a\"]\n  - name: 'db' # d\n    port: 0x10\n  - {name: x, port: 80} # fl\nb: {x: 1}\n";

const ALIAS: &str = "x: &v {name: v, port: 80} # xx\na:\n  - &one {name: one, port: 80} # c1\n  - name: \"two\" # t2\n    port: 81\n  - *v # al\nc: 1\n";

const DOCUMENTS: &str =
    "a: [1, '2'] # one\nc: x\n---\na:\n  - &q 3 # three\n  - {p: 1} # p\nc: 'y'\n";

/// Run each `FILTER => OUTPUT` line of `rows`, where `\n` in the output is a line break.
fn check(doc: &str, rows: &str) -> Result<()> {
    for line in rows.trim().lines() {
        let (filter, want) = line.split_once(" => ").expect("row");
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (format!("{}\n", want.replace("\\n", "\n")).as_str(), "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn selected_nodes_keep_their_presentation_after_a_write_9172() -> Result<()> {
    check(
        RECORDS,
        r#"
(.a[] | select(.port == 80)) as $s | .c = 2 | $s => name: "web" # w\nport: 80\ntags: [b, "a"]\n{name: x, port: 80} # fl
(.a[] | select(.port == 80)) as $s | .c = 2 | {"r": $s.name} => r: "web" # w\nr: x
(.a[] | select(.port == 80)) as $s | .c = 2 | [$s] => - name: "web" # w\n  port: 80\n  tags: [b, "a"]\n- {name: x, port: 80} # fl
(.a[] | select(.port == 80)) as $s | with(.b; .x = 3) | $s.name | [line, line_comment] => - 3\n- w\n- 8\n- ""
(.a[] | select(.port == 80)) as $s | .c line_comment = "n" | $s | [line, path] => - 3\n- - a\n  - 0\n- 8\n- - a\n  - 2
(.a[] | select(has("tags"))) as $s | .b.x += 1 | $s => name: "web" # w\nport: 80\ntags: [b, "a"]
(.a[] | select(has("tags"))) as $s | .c = 2 | $s.tags => [b, "a"]
(.a[] | select(.name | test("^d"))) as $s | .c = 2 | .e = 3 | $s => name: 'db' # d\nport: 0x10
(.a[1:] | .[] | select(.port)) as $s | .c = 2 | $s => name: 'db' # d\nport: 0x10\n{name: x, port: 80} # fl
((.a[], .b) | select(.x or .tags)) as $s | .c = 2 | $s => name: "web" # w\nport: 80\ntags: [b, "a"]\n{x: 1}
.c as $n | (.a[] | select($n == 1)) as $s | .c = 2 | $s | .port => 80\n0x10\n80
(.a[] | select(false)) as $s | .c = 2 | [$s] => []
(.a[1] | select(.zz)) as $s | .c = 2 | [$s] => []
"#,
    )?;
    check(
        ALIAS,
        r#"
(.a[0, 1] | select(.port)) as $s | .c = 2 | $s => &one {name: one, port: 80} # c1\nname: "two" # t2\nport: 81
(.a[1] | select(.port)) as $s | .c = 2 | $s => name: "two" # t2\nport: 81
(.a[] | select(.port == 80)) as $s | .c = 2 | $s | [line, alias] => - 3\n- ""\n- 6\n- v
"#,
    )?;
    check(
        DOCUMENTS,
        r"
(.a[] | select(. != 1)) as $s | .c = 2 | $s => 2\n---\n3\n{p: 1} # p
",
    )
}

#[test]
fn selected_nodes_answer_their_line_comments_and_style_9172() -> Result<()> {
    check(
        RECORDS,
        r#"
(.a[] | select(.port == 80)) as $s | $s | line => 3\n8
(.a[] | select(.port == 80)) as $s | $s.name | line_comment => w\n
(.a[] | select(.port == 80)) as $s | $s.tags | style => flow\n
(.a[] | select(.port == 80)) as $s | [$s, ($s | line)] => - name: "web" # w\n  port: 80\n  tags: [b, "a"]\n- 3\n- {name: x, port: 80} # fl\n- 8
(.a | select(length > 1)) as $s | $s[1] | line => 6
.a[] | select(.port == 80) as $s | $s | line => 3\n8
select(.b) as $s | $s.a | line => 3
(.a[1:][] | select(.port)) as $s | .c = 2 | $s | line => 6\n8
(.a[1:] | select(length > 1)) as $s | .c = 2 | $s[1] | [line, line_comment] => - 8\n- fl
(.a[] | select(.port) | select(.tags)) as $s | $s | select(line_comment == "") => name: "web" # w\nport: 80\ntags: [b, "a"]
(.. | select(tag == "!!seq")) as $s | $s | [line, style] => - 3\n- ""\n- 5\n- flow
(.a[] | select(.port == 80)) as $s | .c = 2 | [$s | line, .c] => - 3\n- 2\n- 8\n- 2
"#,
    )?;
    check(
        ALIAS,
        r#"
(.a[] | select(.port == 80)) as $s | $s | [line, alias, line_comment] => - 3\n- ""\n- c1\n- 6\n- v\n- al
"#,
    )
}

/// A value computed before the `select`, a read of a position (a slice's own index, the place of an
/// absent node), a write that reaches a selected node, one beside a `select` that drops a document
/// and a read of the written document take the route they did before.
#[test]
fn other_selected_bindings_keep_their_route_9172() -> Result<()> {
    check(
        RECORDS,
        r#"
(.b.x + 1 | select(true)) as $s | [$s, ($s | path)] => - 2\n- - b\n  - x
(.a | reverse | select(true)) as $s | $s | [path, line] => - - a\n- 0
(.a[1:][] | select(line_comment == "fl")) as $s | [$s | key, $s | line] => - 1\n- 8
(.a[1:][] | select(line > 4)) as $s | $s | [path, line] => - - a\n  - 0\n- 6\n- - a\n  - 1\n- 8
(.a[1, 5] | select(true)) as $s | .c = 2 | $s | line => 6\n0
(.a[7] | select(. == null)) as $s | $s | key => 7
(.a[7] | select(. == null)) as $s | .c = ($s | key) | .c => 7
(.a[7] | select(. == null)) as $s | del(.b) | $s | key => 7
(.a[] | select(has("tags"))) as $s | .c = 2 | $s as $t | $t | [path, line_comment] => - - a\n  - 0\n- ""
(.a[] | select(.port == 80)) as $s | .a[0].name = "zz" | $s.name => web\nx
(.a[] | select(.port == 80)) as $s | .c = 2 | $s | parent | length => 3\n3
(.a[] | select(.port == 80)) as $s | .c = $s.port | $s.name => web\nx
"#,
    )?;
    check(
        ALIAS,
        r#"
(.a[] | select(.port == 80)) as $s | .x.port = 7 | $s | [line, anchor] => - 3\n- one\n- 6\n- ""
"#,
    )
}
