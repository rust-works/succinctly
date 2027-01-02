//! #10238: `-c` / `--yaml-compact-seq-indent` reaches the YAML encoders: `to_yaml`, `to_yaml(N)`,
//! `@yaml`, `tostring` and interpolation write a sequence under a key two columns back, as the CLI's
//! own output does. Every expected output was written by yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const BLOCK: &str = r"x:
  q:
    - 1
    - a: 1
      b: [2]
    - - 3
      - 4
";

const COMMENTS: &str = r"x:
  q: # qc
    # head
    - 1 # one
    # head2
    - k:
        - z
  f: [1, {a: 2}]
# foot
";

const MARKED: &str = r"x:
  a: &an
    - 1
  t: !foo
    - 2
  s: !!seq
    - 3
  l:
    - k:
        - m:
            - 4
      j: 1
  e: []
  b: |
    - not
      seq
  ms:
    - |
      text
  al: *an
  ? [1, 2]
  :
    - 9
";

/// `(input, flags, filter, expected output)`.
type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

/// A node of the document: block, commented and flow-styled, anchored and tagged.
const NODE_ROWS: &[Row] = &[
    (
        BLOCK,
        &["-c"],
        r".x |= to_yaml",
        r"x: |
  q:
  - 1
  - a: 1
    b: [2]
  - - 3
    - 4
",
    ),
    (
        BLOCK,
        &["-c"],
        r".x | @yaml",
        r"q:
- 1
- a: 1
  b: [2]
- - 3
  - 4

",
    ),
    (
        BLOCK,
        &["-c"],
        r".x | tostring",
        r"q:
- 1
- a: 1
  b: [2]
- - 3
  - 4
",
    ),
    (
        COMMENTS,
        &["-c"],
        r".x | to_yaml",
        r"q: # qc
# head
- 1 # one
# head2
- k:
  - z
f: [1, {a: 2}]

",
    ),
    (
        COMMENTS,
        &["-c"],
        r".x | tostring",
        r"q: # qc
# head
- 1 # one
# head2
- k:
  - z
f: [1, {a: 2}]
",
    ),
    (
        MARKED,
        &["-c"],
        r".x | to_yaml",
        r"a: &an
- 1
t: !foo
- 2
s: !!seq
- 3
l:
- k:
  - m:
    - 4
  j: 1
e: []
b: |
  - not
    seq
ms:
- |
  text
al: *an
? [1, 2]
: - 9

",
    ),
    (
        BLOCK,
        &["-c"],
        r#""v=\(.x)""#,
        r"v=q:
- 1
- a: 1
  b: [2]
- - 3
  - 4
",
    ),
];

/// A node after a write.
const WRITTEN_ROWS: &[Row] = &[
    (
        BLOCK,
        &["-c"],
        r".x.q += [5] | .x | to_yaml",
        r"q:
- 1
- a: 1
  b: [2]
- - 3
  - 4
- 5

",
    ),
    (
        COMMENTS,
        &["-c"],
        r".x.q += [5] | .x | to_yaml",
        r"q: # qc
# head
- 1 # one
# head2
- k:
  - z
- 5
f: [1, {a: 2}]

",
    ),
    (
        BLOCK,
        &["-c"],
        r".x.q += [5] | .x | tostring",
        r"q:
- 1
- a: 1
  b: [2]
- - 3
  - 4
- 5
",
    ),
    (
        MARKED,
        &["-c"],
        r".x.new = 1 | .x | to_yaml",
        r"a: &an
- 1
t: !foo
- 2
s: !!seq
- 3
l:
- k:
  - m:
    - 4
  j: 1
e: []
b: |
  - not
    seq
ms:
- |
  text
al: *an
? [1, 2]
: - 9
new: 1

",
    ),
];

/// A value the filter builds.
const BUILT_ROWS: &[Row] = &[
    (
        r"null
",
        &["-c"],
        r#"{"k": [1], "m": {"n": [[2]]}} | to_yaml"#,
        r"k:
- 1
m:
  n:
  - - 2

",
    ),
    (
        r"null
",
        &["-c"],
        r#"{"k": [1], "m": {"n": [[2]]}} | @yaml"#,
        r"k:
- 1
m:
  n:
  - - 2

",
    ),
    (
        r"null
",
        &["-c"],
        r#"{"k": [1], "m": {"n": [[2]]}} | tostring"#,
        r"k:
- 1
m:
  n:
  - - 2
",
    ),
    (
        r"null
",
        &["-c"],
        r#"[{"k": [1, {"j": [2]}]}] | to_yaml"#,
        r"- k:
  - 1
  - j:
    - 2

",
    ),
    (
        r"null
",
        &["-c"],
        r#"{"a": {"k": [1]}} | to_yaml(4)"#,
        r"a:
    k:
      - 1

",
    ),
    (
        BLOCK,
        &["-c"],
        r#"{"w": .x} | to_yaml"#,
        r"w:
  q:
  - 1
  - a: 1
    b: [2]
  - - 3
    - 4

",
    ),
];

/// An odd width: as without `-c`, where yq writes text it cannot read back.
const ODD_ROWS: &[Row] = &[
    (
        r"null
",
        &["-c"],
        r#"[{"k": []}] | to_yaml(3)"#,
        r"- k: []

",
    ),
    (
        r"null
",
        &["-c"],
        r#"[{"k": [1]}] | to_yaml(3)"#,
        r"- k:
   - 1

",
    ),
    (
        r"null
",
        &["-c"],
        r#"[{"k": [1]}] | to_yaml(3) | from_yaml"#,
        r"- k:
    - 1
",
    ),
    (
        BLOCK,
        &["-c"],
        r".x | to_yaml(3)",
        r"q:
   - 1
   - a: 1
     b: [2]
   - - 3
     - 4

",
    ),
];

/// Without `-c` the encoders indent a sequence under its key.
const DEFAULT_ROWS: &[Row] = &[
    (
        BLOCK,
        &[],
        r".x | to_yaml",
        r"q:
  - 1
  - a: 1
    b: [2]
  - - 3
    - 4

",
    ),
    (
        r"null
",
        &[],
        r#"{"k": [1], "m": {"n": [[2]]}} | to_yaml"#,
        r"k:
  - 1
m:
  n:
    - - 2

",
    ),
];

fn check(rows: &[Row]) -> Result<()> {
    for (input, flags, filter, expected) in rows {
        let (output, code) = run_yq_stdin(filter, input, flags)?;
        assert_eq!(code, 0, "{filter} {flags:?} over {input}");
        assert_eq!(&output, expected, "{filter} {flags:?} over {input}");
    }
    Ok(())
}

#[test]
fn a_document_node_10238() -> Result<()> {
    check(NODE_ROWS)
}

#[test]
fn a_node_after_a_write_10238() -> Result<()> {
    check(WRITTEN_ROWS)
}

#[test]
fn a_built_value_10238() -> Result<()> {
    check(BUILT_ROWS)
}

#[test]
fn an_odd_width_10238() -> Result<()> {
    check(ODD_ROWS)
}

#[test]
fn the_default_indent_10238() -> Result<()> {
    check(DEFAULT_ROWS)
}
