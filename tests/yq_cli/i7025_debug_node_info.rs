//! #7025: `--debug-node-info` prints a description of each result's node (kind, style, anchor,
//! tag, comments, value, line and column) in place of the result.
//!
//! Every row of [`ROWS`] was written by yq v4.53.3 with the flag. What differs is pinned apart and
//! listed in `limitations.md`: a value the filter computes is described without a position, style
//! or comment, since only a node of the document has them here.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

/// `(input, flags and filter, expected output)`; the flag itself is added by the test.
type Row = (&'static str, &'static [&'static str], &'static str);

const ROWS: &[Row] = &[
    (
        r"",
        &["-n", r#"{"a":{"b":1}}"#],
        r#"kind: MappingNode
tag: '!!map'
content:
    - kind: ScalarNode
      tag: '!!str'
      value: a
    - kind: MappingNode
      tag: '!!map'
      content:
        - kind: ScalarNode
          tag: '!!str'
          value: b
        - kind: ScalarNode
          tag: '!!int'
          value: "1"

"#,
    ),
    (
        "a: 1:5\n",
        &[".a"],
        r#"kind: ScalarNode
tag: '!!str'
value: "1:5"
line: 1
column: 4

"#,
    ),
    (
        r#"a: &x 1 # lc
# head
b: [*x, "q"]
"#,
        &["."],
        r#"kind: MappingNode
tag: '!!map'
line: 1
column: 1
content:
    - kind: ScalarNode
      tag: '!!str'
      value: a
      line: 1
      column: 1
    - kind: ScalarNode
      anchor: x
      tag: '!!int'
      lineComment: '# lc'
      value: "1"
      line: 1
      column: 4
    - kind: ScalarNode
      tag: '!!str'
      headComment: '# head'
      value: b
      line: 3
      column: 1
    - kind: SequenceNode
      style: FlowStyle
      tag: '!!seq'
      line: 3
      column: 4
      content:
        - kind: AliasNode
          value: x
          line: 3
          column: 5
        - kind: ScalarNode
          style: DoubleQuotedStyle
          tag: '!!str'
          value: q
          line: 3
          column: 9

"#,
    ),
    (
        r"a: !!str 1
b: !foo bar
c: >
  f g
d: 's'
e: |-
  two
  lines
f: !!map {x: 1}
g: []
",
        &["."],
        r#"kind: MappingNode
tag: '!!map'
line: 1
column: 1
content:
    - kind: ScalarNode
      tag: '!!str'
      value: a
      line: 1
      column: 1
    - kind: ScalarNode
      style: TaggedStyle
      tag: '!!str'
      value: "1"
      line: 1
      column: 4
    - kind: ScalarNode
      tag: '!!str'
      value: b
      line: 2
      column: 1
    - kind: ScalarNode
      style: TaggedStyle
      tag: '!foo'
      value: bar
      line: 2
      column: 4
    - kind: ScalarNode
      tag: '!!str'
      value: c
      line: 3
      column: 1
    - kind: ScalarNode
      style: FoldedStyle
      tag: '!!str'
      value: |
        f g
      line: 3
      column: 4
    - kind: ScalarNode
      tag: '!!str'
      value: d
      line: 5
      column: 1
    - kind: ScalarNode
      style: SingleQuotedStyle
      tag: '!!str'
      value: s
      line: 5
      column: 4
    - kind: ScalarNode
      tag: '!!str'
      value: e
      line: 6
      column: 1
    - kind: ScalarNode
      style: LiteralStyle
      tag: '!!str'
      value: |-
        two
        lines
      line: 6
      column: 4
    - kind: ScalarNode
      tag: '!!str'
      value: f
      line: 9
      column: 1
    - kind: MappingNode
      style: TaggedStyle,FlowStyle
      tag: '!!map'
      line: 9
      column: 4
      content:
        - kind: ScalarNode
          tag: '!!str'
          value: x
          line: 9
          column: 11
        - kind: ScalarNode
          tag: '!!int'
          value: "1"
          line: 9
          column: 14
    - kind: ScalarNode
      tag: '!!str'
      value: g
      line: 10
      column: 1
    - kind: SequenceNode
      style: FlowStyle
      tag: '!!seq'
      line: 10
      column: 4

"#,
    ),
    (
        r#"h: ~
i:
l: ""
"#,
        &["."],
        r#"kind: MappingNode
tag: '!!map'
line: 1
column: 1
content:
    - kind: ScalarNode
      tag: '!!str'
      value: h
      line: 1
      column: 1
    - kind: ScalarNode
      tag: '!!null'
      value: "~"
      line: 1
      column: 4
    - kind: ScalarNode
      tag: '!!str'
      value: i
      line: 2
      column: 1
    - kind: ScalarNode
      tag: '!!null'
      line: 2
      column: 3
    - kind: ScalarNode
      tag: '!!str'
      value: l
      line: 3
      column: 1
    - kind: ScalarNode
      style: DoubleQuotedStyle
      tag: '!!str'
      line: 3
      column: 4

"#,
    ),
    (
        r"a: yes
b: 1:20
c: 1:99
d: 190:20:30.5
e: '<<'
f: <<
g: 2001-12-14t21:59:43.10-05:00
h: x:1
i: 1:20.x
",
        &[".[]"],
        r#"kind: ScalarNode
tag: '!!str'
value: "yes"
line: 1
column: 4

kind: ScalarNode
tag: '!!str'
value: "1:20"
line: 2
column: 4

kind: ScalarNode
tag: '!!str'
value: 1:99
line: 3
column: 4

kind: ScalarNode
tag: '!!str'
value: "190:20:30.5"
line: 4
column: 4

kind: ScalarNode
style: SingleQuotedStyle
tag: '!!str'
value: "<<"
line: 5
column: 4

kind: ScalarNode
tag: '!!merge'
value: "<<"
line: 6
column: 4

kind: ScalarNode
tag: '!!timestamp'
value: "2001-12-14t21:59:43.10-05:00"
line: 7
column: 4

kind: ScalarNode
tag: '!!str'
value: x:1
line: 8
column: 4

kind: ScalarNode
tag: '!!str'
value: 1:20.x
line: 9
column: 4

"#,
    ),
    (
        r"m: &m {p: 1}
n:
  <<: *m
o: *m
",
        &["."],
        r#"kind: MappingNode
tag: '!!map'
line: 1
column: 1
content:
    - kind: ScalarNode
      tag: '!!str'
      value: m
      line: 1
      column: 1
    - kind: MappingNode
      style: FlowStyle
      anchor: m
      tag: '!!map'
      line: 1
      column: 4
      content:
        - kind: ScalarNode
          tag: '!!str'
          value: p
          line: 1
          column: 8
        - kind: ScalarNode
          tag: '!!int'
          value: "1"
          line: 1
          column: 11
    - kind: ScalarNode
      tag: '!!str'
      value: "n"
      line: 2
      column: 1
    - kind: MappingNode
      tag: '!!map'
      line: 3
      column: 3
      content:
        - kind: ScalarNode
          tag: '!!merge'
          value: "<<"
          line: 3
          column: 3
        - kind: AliasNode
          value: m
          line: 3
          column: 7
    - kind: ScalarNode
      tag: '!!str'
      value: o
      line: 4
      column: 1
    - kind: AliasNode
      value: m
      line: 4
      column: 4

"#,
    ),
    (
        r"m: &m {p: 1}
o: *m
",
        &[".o, .o.p"],
        r#"kind: AliasNode
value: m
line: 2
column: 4

kind: ScalarNode
tag: '!!int'
value: "1"
line: 1
column: 11

"#,
    ),
    (
        r"? [1, 2]
: v
? {a: 1}
: w
",
        &["."],
        r#"kind: MappingNode
tag: '!!map'
line: 1
column: 1
content:
    - kind: SequenceNode
      style: FlowStyle
      tag: '!!seq'
      line: 1
      column: 3
      content:
        - kind: ScalarNode
          tag: '!!int'
          value: "1"
          line: 1
          column: 4
        - kind: ScalarNode
          tag: '!!int'
          value: "2"
          line: 1
          column: 7
    - kind: ScalarNode
      tag: '!!str'
      value: v
      line: 2
      column: 3
    - kind: MappingNode
      style: FlowStyle
      tag: '!!map'
      line: 3
      column: 3
      content:
        - kind: ScalarNode
          tag: '!!str'
          value: a
          line: 3
          column: 4
        - kind: ScalarNode
          tag: '!!int'
          value: "1"
          line: 3
          column: 7
    - kind: ScalarNode
      tag: '!!str'
      value: w
      line: 4
      column: 3

"#,
    ),
    (
        r"- &a
  k: 1
-
  - x
",
        &["."],
        r#"kind: SequenceNode
tag: '!!seq'
line: 1
column: 1
content:
    - kind: MappingNode
      anchor: a
      tag: '!!map'
      line: 1
      column: 3
      content:
        - kind: ScalarNode
          tag: '!!str'
          value: k
          line: 2
          column: 3
        - kind: ScalarNode
          tag: '!!int'
          value: "1"
          line: 2
          column: 6
    - kind: SequenceNode
      tag: '!!seq'
      line: 4
      column: 3
      content:
        - kind: ScalarNode
          tag: '!!str'
          value: x
          line: 4
          column: 5

"#,
    ),
    (
        r"# header

a: 1
# foot

b: 2
",
        &["."],
        r#"kind: MappingNode
tag: '!!map'
line: 1
column: 1
content:
    - kind: ScalarNode
      tag: '!!str'
      footComment: '# foot'
      value: a
      line: 1
      column: 1
    - kind: ScalarNode
      tag: '!!int'
      value: "1"
      line: 1
      column: 4
    - kind: ScalarNode
      tag: '!!str'
      value: b
      line: 4
      column: 1
    - kind: ScalarNode
      tag: '!!int'
      value: "2"
      line: 4
      column: 4

"#,
    ),
    (
        r"a: 1
---
b: 2
",
        &[".a"],
        r#"kind: ScalarNode
tag: '!!int'
value: "1"
line: 1
column: 4

kind: ScalarNode
tag: '!!null'
value: "null"

"#,
    ),
    (
        r"a: 1
b: x
",
        &[".a, .nokey"],
        r#"kind: ScalarNode
tag: '!!int'
value: "1"
line: 1
column: 4

kind: ScalarNode
tag: '!!null'
value: "null"

"#,
    ),
    (
        r"a: 1
b: x
",
        &[".a | tag"],
        r"kind: ScalarNode
tag: '!!str'
value: '!!int'

",
    ),
    (
        r"a: 1
b: x
",
        &[". | length"],
        r#"kind: ScalarNode
tag: '!!int'
value: "2"

"#,
    ),
    (
        r"# c
",
        &["."],
        r"kind: ScalarNode
tag: '!!null'

",
    ),
    (
        r"---
",
        &["."],
        r"kind: ScalarNode
tag: '!!null'

",
    ),
    (
        r"",
        &["-n", "1"],
        r#"kind: ScalarNode
tag: '!!int'
value: "1"

"#,
    ),
    (
        r"",
        &["-n", "."],
        r"kind: ScalarNode
tag: '!!null'

",
    ),
    (
        r"",
        &["-n", r#""yes""#],
        r#"kind: ScalarNode
tag: '!!str'
value: "yes"

"#,
    ),
    (
        r"",
        &["-n", "1.5"],
        r#"kind: ScalarNode
tag: '!!float'
value: "1.5"

"#,
    ),
    (
        r"",
        &["-n", "true"],
        r#"kind: ScalarNode
tag: '!!bool'
value: "true"

"#,
    ),
    (
        r"",
        &["-n", r#""a\nb""#],
        r"kind: ScalarNode
tag: '!!str'
value: |-
    a
    b

",
    ),
    (
        r#"{"a":1.50,"b":1e3,"c":"yes","d":[true,null],"e":{}}"#,
        &["-p=json", "."],
        r#"kind: MappingNode
tag: '!!map'
content:
    - kind: ScalarNode
      tag: '!!str'
      value: a
    - kind: ScalarNode
      tag: '!!float'
      value: "1.5"
    - kind: ScalarNode
      tag: '!!str'
      value: b
    - kind: ScalarNode
      tag: '!!int'
      value: "1000"
    - kind: ScalarNode
      tag: '!!str'
      value: c
    - kind: ScalarNode
      tag: '!!str'
      value: "yes"
    - kind: ScalarNode
      tag: '!!str'
      value: d
    - kind: SequenceNode
      tag: '!!seq'
      content:
        - kind: ScalarNode
          tag: '!!bool'
          value: "true"
        - kind: ScalarNode
          tag: '!!null'
          value: "null"
    - kind: ScalarNode
      tag: '!!str'
      value: e
    - kind: MappingNode
      tag: '!!map'

"#,
    ),
    (
        r#"a: !t [1]
b: "q"
"#,
        &["-P", "."],
        r#"kind: MappingNode
tag: '!!map'
line: 1
column: 1
content:
    - kind: ScalarNode
      tag: '!!str'
      value: a
      line: 1
      column: 1
    - kind: SequenceNode
      tag: '!t'
      line: 1
      column: 4
      content:
        - kind: ScalarNode
          tag: '!!int'
          value: "1"
          line: 1
          column: 8
    - kind: ScalarNode
      tag: '!!str'
      value: b
      line: 2
      column: 1
    - kind: ScalarNode
      tag: '!!str'
      value: q
      line: 2
      column: 4

"#,
    ),
    (
        r"a: 1
",
        &["-o=json", ".a"],
        r#"kind: ScalarNode
tag: '!!int'
value: "1"
line: 1
column: 4

"#,
    ),
    (
        r"a: 1
",
        &["-I=2", "-r=false", "-C", "-N", ".a"],
        r#"kind: ScalarNode
tag: '!!int'
value: "1"
line: 1
column: 4

"#,
    ),
    (
        r"a: 1
",
        &["-e", ".nokey"],
        r#"kind: ScalarNode
tag: '!!null'
value: "null"

"#,
    ),
    (
        r"a: 1
",
        &["-0", ".a"],
        r#"kind: ScalarNode
tag: '!!int'
value: "1"
line: 1
column: 4

"#,
    ),
    (
        r"a: 1
",
        &["--debug-node-info=false", ".a"],
        r"1
",
    ),
];

/// `(stdout, exit code)` of a run with the flag ahead of `args`, the last of which is the filter.
fn describe(input: &str, args: &[&str]) -> Result<(String, i32)> {
    let (filter, flags) = args.split_last().expect("a filter");
    let mut all = vec!["--debug-node-info"];
    all.extend_from_slice(flags);
    run_yq_stdin(filter, input, &all)
}

#[test]
fn test_node_info_matches_yq_7025() -> Result<()> {
    for (input, args, expected) in ROWS {
        assert_eq!(
            describe(input, args)?,
            ((*expected).to_string(), 0),
            "{args:?} on {input:?}"
        );
    }
    Ok(())
}

/// What a built value is described as. yq has the position, style, anchor and comments of the
/// nodes it copied; here only the values are left.
#[test]
fn test_node_info_of_a_computed_value_has_no_position_7025() -> Result<()> {
    let built = "kind: SequenceNode\ntag: '!!seq'\ncontent:\n    - kind: ScalarNode\n      tag: '!!int'\n      value: \"1\"\n\n";
    assert_eq!(describe("a: 1 # c\n", &["[.a]"])?, (built.to_string(), 0));
    Ok(())
}

/// A write is refused: yq describes the written nodes, which are not nodes here.
#[test]
fn test_node_info_refuses_a_write_7025() -> Result<()> {
    for filter in [
        ".a = 2",
        ".a |= . + 1",
        ".a += 1",
        ". style=\"flow\"",
        "del(.a)",
        "explode(.)",
        "sort_keys(.)",
        "(.a | select(line == 1)) = 2",
        "eval(\".a\")",
        "[.a = 2]",
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, "a: 1\n", &["--debug-node-info"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(
            stderr.contains("cannot describe the result of a write"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}

/// The flags whose output would not describe the input's nodes, and `-i` and `--split-exp`, which
/// would write or name files from the description, are refused before anything is written.
#[test]
fn test_node_info_refuses_flags_it_cannot_honour_7025() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    file.write_all(b"a: 1\n")?;
    let path = file.path().to_str().expect("utf-8 path").to_string();
    for (filter, flags, message) in [
        (path.as_str(), &["-i", "."][..], "with --inplace"),
        (".", &["--split-exp", ".a"][..], "with --split-exp"),
        (".", &["--slurp"][..], "with --slurp"),
        (".", &["-R"][..], "with --raw-input"),
        (".", &["-p=csv"][..], "only YAML and JSON input"),
        (".", &["-p=xml"][..], "only YAML and JSON input"),
    ] {
        let mut all = vec!["--debug-node-info"];
        all.extend_from_slice(flags);
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "a: 1\n", &all)?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{flags:?}");
        assert!(stderr.contains(message), "{flags:?}: {stderr}");
    }
    assert_eq!(std::fs::read_to_string(file.path())?, "a: 1\n");
    Ok(())
}

/// `-e` fails only when nothing is described: a description is not `false` or `null`.
#[test]
fn test_node_info_exit_status_7025() -> Result<()> {
    assert_eq!(describe("a: false\n", &["-e", ".a"])?.1, 0);
    assert_eq!(describe("a: 1\n", &["-e", "select(false)"])?.1, 1);
    Ok(())
}

/// A string of line breaks, which no block scalar holds, is quoted.
#[test]
fn test_node_info_quotes_a_string_of_line_breaks_7025() -> Result<()> {
    let (stdout, code) = describe("k: \"\\n\"\n", &[".k"])?;
    assert_eq!(code, 0);
    assert!(stdout.contains("value: \"\\n\"\n"), "{stdout}");
    Ok(())
}

#[test]
fn test_node_info_errors_print_nothing_of_the_document_7025() -> Result<()> {
    for filter in [r#".a, error("boom")"#, r#"error("boom")"#] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, "a: 1\n", &["--debug-node-info"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(stderr.contains("boom"), "{filter}: {stderr}");
    }
    Ok(())
}

/// `eval-all` has a printer of its own and ignores the flag, as yq's does.
#[test]
fn test_node_info_is_ignored_by_eval_all_7025() -> Result<()> {
    let (stdout, code) = run_yq_stdin(".", "a: 1\n", &["ea", "--debug-node-info"])?;
    assert_eq!((stdout.as_str(), code), ("a: 1\n", 0));
    Ok(())
}

/// `halt` keeps what came before it and `break` keeps nothing, as for printed results.
#[test]
fn test_node_info_halt_and_break_7025() -> Result<()> {
    let flags = ["--debug-node-info", "--jq-extensions"];
    let (stdout, code) = run_yq_stdin("(1, halt)", "a: 1\n", &flags)?;
    assert_eq!(
        (stdout.as_str(), code),
        ("kind: ScalarNode\ntag: '!!int'\nvalue: \"1\"\n\n", 0)
    );
    let (stdout, code) = run_yq_stdin("label $out | (1, break $out)", "a: 1\n", &flags)?;
    assert_eq!(code, 0, "{stdout:?}");
    Ok(())
}
