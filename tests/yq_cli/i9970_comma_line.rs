//! #9970: a comment on the line of a flow collection's comma that starts a line of its own, after an
//! element that has a line comment already, is a further line of that line comment in yq v4.53.3, not
//! the head comment of the next element.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, filter, flags, expected output from yq v4.53.3)`.
type Row = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static str,
);

#[rustfmt::skip]
const COMMA_LINE: &[Row] = &[
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".", &[], "z: 0\nv: [[1] # l\n  # m\n, b]\nw: 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  - - 1\n  - b # l\n  # m\nw: 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".", &["-I4"], "z: 0\nv: [[1] # l\n    # m\n, b]\nw: 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".zz = 1", &[], "z: 0\nv: [[1] # l\n  # m\n, b]\nw: 1\nzz: 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".v", &[], "[[1] # l\n  # m\n, b]\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".v[1] = 9", &[], "z: 0\nv: [[1] # l\n  # m\n, 9]\nw: 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", "del(.v[1])", &[], "z: 0\nv: [[1] # l\n  # m\n]\nw: 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".v |= reverse", &[], "z: 0\nv: [b, [1] # l\n  # m\n]\nw: 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".v[0] | line_comment", &[], "l\nm\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".v[1] | head_comment", &[], "\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".", &["-o=json", "-I=0"], "{\"z\":0,\"v\":[[1],\"b\"],\"w\":1}\n"),
    ("z: 0\nv: {a: [1] # l\n  , # m\n  b: 2}\nw: 1\n", ".", &[], "z: 0\nv: {a: [1] # l\n  # m\n, b: 2}\nw: 1\n"),
    ("z: 0\nv: {a: [1] # l\n  , # m\n  b: 2}\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  a:\n    - 1\n  b: 2 # l\n  # m\nw: 1\n"),
    ("z: 0\nv: {a: [1] # l\n  , # m\n  b: 2}\nw: 1\n", ".", &["-I4"], "z: 0\nv: {a: [1] # l\n    # m\n, b: 2}\nw: 1\n"),
    ("z: 0\nv: {a: [1] # l\n  , # m\n  b: 2}\nw: 1\n", ".zz = 1", &[], "z: 0\nv: {a: [1] # l\n  # m\n, b: 2}\nw: 1\nzz: 1\n"),
    ("z: 0\nv: {a: [1] # l\n  , # m\n  b: 2}\nw: 1\n", ".v.a | line_comment", &[], "l\nm\n"),
    ("z: 0\nv: {a: [1] # l\n  , # m\n  b: 2}\nw: 1\n", ".v.b | key | head_comment", &[], "\n"),
    ("z: 0\nv: [a # l\n  , # m\n  b]\nw: 1\n", ".", &[], "z: 0\nv: [a, # l\n  # m\n  b]\nw: 1\n"),
    ("z: 0\nv: [a # l\n  , # m\n  b]\nw: 1\n", ".", &["-P"], "z: 0\nv:\n  - a # l\n  # m\n  - b\nw: 1\n"),
    ("z: 0\nv: [a # l\n  , # m\n  b]\nw: 1\n", ".v[0] | line_comment", &[], "l\nm\n"),
    ("z: 0\nv: [a # l\n  , # m\n  b]\nw: 1\n", ".v[1] | head_comment", &[], "\n"),
    ("z: 0\nv: [a # l\n  , # m\n  b]\nw: 1\n", "del(.v[1])", &[], "z: 0\nv: [a, # l\n  # m\n]\nw: 1\n"),
    ("z: 0\nv: [a # l\n  , # m\n  b]\nw: 1\n", ".v |= reverse", &[], "z: 0\nv: [b, a, # l\n  # m\n]\nw: 1\n"),
    ("z: 0\nv: {a: 1 # l\n  , # m\n  b: 2}\n", ".v.a | line_comment", &[], "l\nm\n"),
    ("z: 0\nv: {a: 1 # l\n  , # m\n  b: 2}\n", ".v.b | key | head_comment", &[], "\n"),
    ("z: 0\nv: {a: 1 # l\n  , # m\n  b: 2}\n", ".v.a = 9", &[], "z: 0\nv: {a: 9, # l\n  # m\n  b: 2}\n"),
    ("z: 0\nv: [{k: 1} # l\n  , # m\n  b]\n", ".", &[], "z: 0\nv: [{k: 1} # l\n  # m\n, b]\n"),
    ("z: 0\nv: [[1] # l\n\n  , # m\n  b]\n", ".", &[], "z: 0\nv: [[1] # l\n  # m\n, b]\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  # h\n  [2]]\n", ".", &[], "z: 0\nv: [[1] # l\n  # m\n,\n  # h\n  [2]]\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  ]\n", ".", &[], "z: 0\nv: [[1] # l\n  # m\n]\n"),
    ("z: 0\nv: [[1 # x\n  ] # l\n  , # m\n  b]\n", ".", &[], "z: 0\nv: [[1, # x\n  ] # l\n  # m\n, b]\n"),
    ("z: 0\nv: [[[1] # l\n  , # m\n  2], 3]\n", ".", &[], "z: 0\nv: [[[1] # l\n    # m\n, 2], 3]\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  [2] # n\n  , # o\n  c]\n", ".", &[], "z: 0\nv: [[1] # l\n  # m\n, [2] # n\n  # o\n, c]\n"),
    ("z: 0\nv: [[1] # l\n  ,\n  # m\n  b]\n", ".", &[], "z: 0\nv: [[1] # l\n,\n  # m\n  b]\n"),
    ("z: 0\nv: [[1]\n  , # m\n  b]\n", ".", &[], "z: 0\nv: [[1] # m\n, b]\n"),
    ("z: 0\r\nv: [[1] # l\r\n  , # m\r\n  b]\r\n", ".", &[], "z: 0\nv: [[1] # l\n  # m\n, b]\n"),
    ("v: [[1] # l\n, # m\nb]\n", ".", &[], "v: [[1] # l\n  # m\n, b]\n"),
    ("z: 0\nv: [a # l\n  , # m\n  # h\n  b]\n", ".v[0] | line_comment", &[], "l\nm\n"),
    ("z: 0\nv: [a # l\n  , # m\n  # h\n  b]\n", ".v[1] | head_comment", &[], "h\n"),
    ("q: &q {x: 1}\nv: {<<: *q # l\n  , # m\n  b: 2}\n", ".", &[], "q: &q {x: 1}\nv: {!!merge <<: *q, # l\n  # m\n  b: 2}\n"),
    ("q: &q {x: 1}\nv: {<<: *q # l\n  , # m\n  b: 2}\n", ".zz = 1", &[], "q: &q {x: 1}\nv: {!!merge <<: *q, # l\n  # m\n  b: 2}\nzz: 1\n"),
    ("q: &q {x: 1}\nv: {<<: *q # l\n  , # m\n  b: 2}\n", ".v.b = 3", &[], "q: &q {x: 1}\nv: {!!merge <<: *q, # l\n  # m\n  b: 3}\n"),
    ("q: &q {x: 1}\nv: {<<: *q # l\n  , # m\n  b: 2}\n", ".zz = 1", &["-I4"], "q: &q {x: 1}\nv: {!!merge <<: *q, # l\n    # m\n    b: 2}\nzz: 1\n"),
    ("q: &q {x: 1}\nv: {<<: *q # l\n  , # m\n  b: 2}\n", ".", &["-P"], "q: &q\n  x: 1\nv:\n  !!merge <<: *q # l\n  # m\n  b: 2\n"),
    ("q: &q {x: 1}\nv: {<<: *q # l\n  , # m\n  b: 2}\n", ".zz = 1", &["-P"], "q: &q\n  x: 1\nv:\n  !!merge <<: *q # l\n  # m\n  b: 2\nzz: 1\n"),
    ("q: &q {x: 1}\nv: {<<: *q # l\n  , # m\n  b: 2}\n", "explode(.)", &[], "q: {x: 1}\nv: {x: 1, b: 2}\n"),
    ("q: &q {x: 1}\nv: {<<: *q # l\n  , # m\n  # h\n  b: 2}\n", ".zz = 1", &[], "q: &q {x: 1}\nv: {!!merge <<: *q, # l\n  # m\n  # h\n  b: 2}\nzz: 1\n"),
    ("q: &q {x: 1}\nv: {b: 2, <<: *q # l\n  , # m\n  }\n", ".zz = 1", &[], "q: &q {x: 1}\nv: {b: 2, !!merge <<: *q, # l\n  # m\n}\nzz: 1\n"),
    ("q: &q {x: 1}\nv: {b: 2, <<: *q # l\n  , # m\n  }\n", ".", &["-P"], "q: &q\n  x: 1\nv:\n  b: 2\n  !!merge <<: *q # l\n  # m\n"),
    ("z: 0\nv: [a # l\n  , # m\n  b]\nw: 1\n", ".", &["-o=props"], "z = 0\n\n# l\n# # m\nv.0 = a\nv.1 = b\nw = 1\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".", &["-o=props"], "z = 0\nv.0.0 = 1\nv.1 = b\nw = 1\n"),
    ("z: 0\nv: {a: [1] # l\n  , # m\n  b: 2}\nw: 1\n", ".", &["-o=props"], "z = 0\nv.a.0 = 1\nv.b = 2\nw = 1\n"),
    ("q: &q {x: 1}\nv: {<<: *q # l\n  , # m\n  b: 2}\n", ".", &["-o=props"], "q.x = 1\nv.x = 1\nv.b = 2\n"),
    ("z: 0\nv: {a: 1 # l\n  , # m\n  b: 2}\n", ".", &["-o=props"], "z = 0\n\n# l\n# # m\nv.a = 1\nv.b = 2\n"),
    ("x: &x 1\nv: [*x # l\n  , # m\n  b]\n", ".", &["-o=props"], "x = 1\n\n# l\n# # m\nv.0 = 1\nv.1 = b\n"),
    ("z: 0\nv: [1 # l\n  , # m\n  # h\n  b # k\n  , # n\n ]\n", ".", &["-o=props"], "z = 0\n\n# l\n# # m\nv.0 = 1\n\n# h k\n# # n\nv.1 = b\n"),
    ("x: &x 1\nv: [*x # l\n  , # m\n  b]\n", ".v[0] | @yaml", &[], "*x # l\n\n# m\n\n"),
    ("x: &x {p: 1}\nv: [*x # l\n  , # m\n  b]\n", ".v[0] | to_yaml", &[], "*x # l\n\n# m\n\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".v[0] | @yaml", &[], "[1] # l\n\n# m\n\n"),
    ("z: 0\nv: [[1] # l\n  , # m\n  b]\nw: 1\n", ".v[0]", &[], "[1] # l\n\n# m\n"),
    ("z: 0\nv: [\"a\" # l\n  , # m\n  b]\n", ".v[0] | @yaml", &["-r=false"], "|\n  \"a\" # l\n\n  # m\n"),
    ("z: 0\nv: [a # l\n  , # m\n  b]\nw: 1\n", ".v[0]", &["--debug-node-info"], "kind: ScalarNode\ntag: '!!str'\nlineComment: |-\n    # l\n    # m\nvalue: a\nline: 2\ncolumn: 5\n\n"),
];

#[test]
fn test_comment_on_a_flow_comma_line_joins_the_line_comment_9970() -> Result<()> {
    // Every row is run, so that one failure does not hide the rows below it.
    let mut failures = Vec::new();
    for (doc, filter, flags, expected) in COMMA_LINE {
        let (output, code) = run_yq_stdin(filter, doc, flags)?;
        if (output.as_str(), code) != (*expected, 0) {
            failures.push(format!(
                "{flags:?} {filter} on {doc:?}\n  want {expected:?}\n  got  {output:?} (exit {code})"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
