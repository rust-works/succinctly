//! #9172: a bound sequence printed after a write lost its presentation when the read reordered,
//! filtered or tested its elements (`$s | reverse`, `$s[] | select(has("k"))`) or bound a variable of
//! its own. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// Records with comments, both quote styles, flow sequences and a hexadecimal number.
const RECORDS: &str = "c: 1\na: # ha\n  - name: \"web\" # w\n    port: 80\n    tags: [b, \"a\"]\n  - name: 'db' # d\n    port: 0x10\n    enabled: true\n  # third\n  - name: api\n    port: 5\n    tags: [z] # t\n";

/// An anchor, comments, a tag and a quoted scalar, but no alias.
const RICH: &str = "k: 1\na:\n  - 0\n  # head of one\n  - &one {p: 1} # line of one\n  # foot of one\n\n  - !!str 7 # tagged\n  - \"dq\" # quoted\nc: x\n";

const ALIAS: &str = "a:\n  - 0\n  - &one {p: 1} # c1\n  - !!str 7\n  - *one # al\nc: x\n";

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
fn a_read_of_bound_records_keeps_their_presentation_9172() -> Result<()> {
    check(
        RECORDS,
        &[],
        r#"
.a as $s | .c = 2 | $s | reverse => # third\n- name: api\n  port: 5\n  tags: [z] # t\n- name: 'db' # d\n  port: 0x10\n  enabled: true\n- name: "web" # w\n  port: 80\n  tags: [b, "a"]
.a as $s | .a[0].port = 1 | $s | sort_by(.port) => # third\n- name: api\n  port: 5\n  tags: [z] # t\n- name: 'db' # d\n  port: 0x10\n  enabled: true\n- name: "web" # w\n  port: 80\n  tags: [b, "a"]
.a as $s | del(.a[0]) | $s | sort_by(.name) | .[0] => # third\nname: api\nport: 5\ntags: [z] # t
.a as $s | with(.c; . = 2) | $s | unique_by(.port) => - name: "web" # w\n  port: 80\n  tags: [b, "a"]\n- name: 'db' # d\n  port: 0x10\n  enabled: true\n# third\n- name: api\n  port: 5\n  tags: [z] # t
.a as $s | .c line_comment = "n" | $s | group_by(.port) => - - name: "web" # w\n    port: 80\n    tags: [b, "a"]\n- - name: 'db' # d\n    port: 0x10\n    enabled: true\n- # third\n  - name: api\n    port: 5\n    tags: [z] # t
.a as $s | sort_keys(.) | $s | filter(.port > 5) => - name: "web" # w\n  port: 80\n  tags: [b, "a"]\n- name: 'db' # d\n  port: 0x10\n  enabled: true
.a[1:] as $s | del(.a) | $s | map(select(has("tags"))) => # third\n- name: api\n  port: 5\n  tags: [z] # t
.a[1:] as $s | .c = 2 | $s | .[] | select(has("tags")) => # third\nname: api\nport: 5\ntags: [z] # t
.a as $s | .c = 2 | $s[] | select(.name | test("b")) => name: "web" # w\nport: 80\ntags: [b, "a"]\nname: 'db' # d\nport: 0x10\nenabled: true
.a as $s | .c = 2 | $s[] | select(.name == "db" or .port == 5) => name: 'db' # d\nport: 0x10\nenabled: true\n# third\nname: api\nport: 5\ntags: [z] # t
.a as $s | .c = 2 | $s[] | select(.name != "db" and .port != 5) => name: "web" # w\nport: 80\ntags: [b, "a"]
.a as $s | .c = 2 | $s[] | select(.name == "db" | not) => name: "web" # w\nport: 80\ntags: [b, "a"]\n# third\nname: api\nport: 5\ntags: [z] # t
.a as $s | .c = 2 | $s[] | select(.enabled // false) => name: 'db' # d\nport: 0x10\nenabled: true
.a as $s | .c = 2 | $s[] | (.tags // .name) => [b, "a"]\ndb\n[z] # t
.a as $s | .c = 2 | $s[] | select(.name | contains("e")) => name: "web" # w\nport: 80\ntags: [b, "a"]
.a as $s | .c = 2 | $s[] | select(.name | upcase | trim == "WEB") => name: "web" # w\nport: 80\ntags: [b, "a"]
.a as $s | .c = 2 | $s[] | select(.name | downcase | split("e") | length > 1) => name: "web" # w\nport: 80\ntags: [b, "a"]
.a as $s | .c = 2 | $s[] | select(.tags | join(",") == "b,a") => name: "web" # w\nport: 80\ntags: [b, "a"]
.a as $s | .c = 2 | $s[] | select(.tags | any_c(. == "z")) => # third\nname: api\nport: 5\ntags: [z] # t
.a as $s | .c = 2 | $s[] | select(.tags | all_c(. == "z")) => # third\nname: api\nport: 5\ntags: [z] # t
.a as $s | .c = 2 | $s[] | select(.port | tostring == "80") => name: "web" # w\nport: 80\ntags: [b, "a"]
.a as $s | .c = 2 | $s[] | select(keys | contains(["enabled"])) => name: 'db' # d\nport: 0x10\nenabled: true
.a as $s | .c = 2 | $s[0] | pick(["name"]) => name: "web" # w
.a as $s | .c = 2 | $s[0] | omit(["name"]) => port: 80\ntags: [b, "a"]
.a as $s | .c = 2 | $s | .[] as $q | $q => name: "web" # w\nport: 80\ntags: [b, "a"]\nname: 'db' # d\nport: 0x10\nenabled: true\n# third\nname: api\nport: 5\ntags: [z] # t
.a as $s | .c = 2 | $s | .[2].port as $p | .[] | select(.port == $p) => # third\nname: api\nport: 5\ntags: [z] # t
.a as $s | .c = 2 | $s | length as $n | .[$n - 1] => # third\nname: api\nport: 5\ntags: [z] # t
.a as $s | .c = 2 | 1 as $i | $s[$i] => name: 'db' # d\nport: 0x10\nenabled: true
"#,
    )
}

#[test]
fn a_reordered_or_filtered_binding_keeps_anchors_and_comments_9172() -> Result<()> {
    check(
        RICH,
        &[],
        r#"
.a as $s | .c = 2 | $s | sort => # head of one\n- &one {p: 1,} # line of one\n# foot of one\n\n- 0\n- !!str 7 # tagged\n- "dq" # quoted
.a as $s | .c = 2 | $s | unique => - 0\n# head of one\n- &one {p: 1,} # line of one\n# foot of one\n\n- !!str 7 # tagged\n- "dq" # quoted
.a as $s | .a[1] = 99 | $s | reverse => - "dq" # quoted\n- !!str 7 # tagged\n# head of one\n- &one {p: 1,} # line of one\n# foot of one\n\n- 0
.a[1:] as $s | .c = 2 | $s[] | select(has("p")) => # head of one\n&one {p: 1} # line of one\n# foot of one
"#,
    )?;
    check(
        ALIAS,
        &[],
        r#"
.a as $s | .c = 2 | $s | omit([0]) => - &one {p: 1} # c1\n- !!str 7\n- *one # al
.a as $s | .a[0] = 9 | $s | filter(tag == "!!map") => - &one {p: 1} # c1
"#,
    )
}

/// A read that also looks at the written document, or steps above a variable it bound, stays off
/// the route; a variable that shadows the binding is read as itself.
#[test]
fn a_read_of_the_written_document_sees_the_write_9172() -> Result<()> {
    check(
        ALIAS,
        &["-o=json", "-I=0"],
        r#"
.a as $s | .c = 2 | $s | .[0] as $q | $q | parent => [0,{"p":1},"7",{"p":1}]
.a as $s | .c = 2 | $s | .[1] as $s | $s => {"p":1}
.a as $s | .c = 2 | $s[0].zz // .c => 2
.a as $s | .c = 2 | $s[0].p as $q | .c => 2
"#,
    )
}
