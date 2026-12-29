//! #9172: a variable bound to several nodes (`.a[] as $s`) lost their presentation when it was read
//! after a write. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const RECORDS: &str = "c: 1\na: # ha\n  - name: \"web\" # w\n    port: 80\n    tags: [b, \"a\"]\n  - name: 'db' # d\n    port: 0x10\n  # third\n  - &q name\nb: {x: 1}\n";

const ALIAS: &str =
    "x: &v 1\na:\n  - 0\n  - &one {p: 1} # c1\n  - \"dq\"\n  - *v # al\nb: *one\nc: 1\n";

const DOCUMENTS: &str = "a: [1, '2'] # one\nc: x\n---\na:\n  - &q 3 # three\n  - {p: 1}\nc: 'y'\n";

/// Run each `FILTER => OUTPUT` line of `rows`, where `\n` in the output is a line break.
fn check(doc: &str, args: &[&str], rows: &str) -> Result<()> {
    for line in rows.trim().lines() {
        let (filter, want) = line.split_once(" => ").expect("row");
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (format!("{}\n", want.replace("\\n", "\n")).as_str(), "", 0),
            "{filter} {args:?}"
        );
    }
    Ok(())
}

#[test]
fn several_bound_nodes_keep_their_presentation_after_a_write_9172() -> Result<()> {
    check(
        RECORDS,
        &[],
        r#"
.a[]? as $s | .c = 2 | $s => name: "web" # w\nport: 80\ntags: [b, "a"]\nname: 'db' # d\nport: 0x10\nname
.a[] as $s | .c = 2 | $s => name: "web" # w\nport: 80\ntags: [b, "a"]\nname: 'db' # d\nport: 0x10\nname
.a[] as $s | .c += 1 | $s | select(has("tags")) => name: "web" # w\nport: 80\ntags: [b, "a"]
.a[] as $s | .c = 2 | $s | [.] => - name: "web" # w\n  port: 80\n  tags: [b, "a"]\n- name: 'db' # d\n  port: 0x10\n# third\n- &q name
.a[] as $s | del(.c) | $s | line_comment => \n\n
.a[] as $s | with(.b; .x = 3) | $s.name => web\ndb
.a[] as $s | .c style = "double" | $s | [line, path] => - 3\n- - a\n  - 0\n- 6\n- - a\n  - 1\n- 9\n- - a\n  - 2
.a[] as $s | .c = .a[1] | .c.name = 9 | $s => name: "web" # w\nport: 80\ntags: [b, "a"]\nname: 'db' # d\nport: 0x10\nname
.a[] as $s | .c = (.a | length) | $s | .port // "none" => 80\n0x10\nnone
.a[][] as $s | .c = 2 | $s => web\n80\n[b, "a"]\ndb\n0x10
(.a, .b) as $s | .c = 2 | $s => - name: "web" # w\n  port: 80\n  tags: [b, "a"]\n- name: 'db' # d\n  port: 0x10\n# third\n- &q name\n{x: 1}
(.a[1], .b.x) as $s | .c = 2 | $s => name: 'db' # d\nport: 0x10\n1
.a[0,1] as $s | .c = 2 | .e = 3 | $s => name: "web" # w\nport: 80\ntags: [b, "a"]\nname: 'db' # d\nport: 0x10
(.a | .[]) as $s | .c = 2 | $s => name: "web" # w\nport: 80\ntags: [b, "a"]\nname: 'db' # d\nport: 0x10\nname
.a[1:][] as $s | .c = 2 | $s => name: 'db' # d\nport: 0x10\nname
.a[-1:][] as $s | .c = 2 | $s => name
.a[-2] as $s | .c = 2 | $s => name: 'db' # d\nport: 0x10
1 as $i | .a[$i:][] as $s | .c = 2 | $s => name: 'db' # d\nport: 0x10\nname
.a[] as $s | .c = 2 | $s | to_yaml => name: "web" # w\nport: 80\ntags: [b, "a"]\n\nname: 'db' # d\nport: 0x10\n\nname\n
"#,
    )?;
    check(
        ALIAS,
        &[],
        r#"
.a[] as $s | .c = 2 | $s | anchor => \none\n\n
.a[1,2] as $s | .c = 2 | $s => &one {p: 1} # c1\ndq
.a[1,2] as $s | .c = 2 | $s | [line, path] => - 4\n- - a\n  - 1\n- 5\n- - a\n  - 2
"#,
    )?;
    check(
        DOCUMENTS,
        &[],
        r#"
.a[] as $s | .c = 2 | $s => 1\n2\n---\n3\n{p: 1}
"#,
    )
}

/// A read of the written document or of a node above the variable, a write through an alias of a
/// bound node and an empty source take the route they did before.
#[test]
fn a_read_that_sees_the_write_keeps_its_route_9172() -> Result<()> {
    check(
        RECORDS,
        &[],
        r#"
.a[] as $s | .c = 2 | $s | parent | length => 3\n3\n3
.a[] as $s | .c = 2 | [$s | line, .c] => - 3\n- 2\n- 6\n- 2\n- 9\n- 2
.zz[] as $s | .c = 2 | [.c] => - 2
"#,
    )?;
    check(
        ALIAS,
        &["-o=json", "-I=0"],
        r#"
.a[1, 2] as $s | .b.p = 9 | $s | .p // "no" => 1\n"no"
"#,
    )
}

#[test]
fn a_write_that_fails_is_reported_once_9172() -> Result<()> {
    let filter = ".a[] as $s | .c = error(\"boom\") | $s";
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, RECORDS, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("", "Error: boom\n", 1)
    );
    Ok(())
}
