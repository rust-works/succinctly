//! #6334: a comment written after an element of a flow collection (`[a, # c` / `  b]`) is kept, as yq keeps
//! it: the identity route, a write and a navigation all print the collection across lines with the comment
//! after the element's comma, and the closing bracket on a line of its own when the last element is
//! commented. Every row was captured from yq v4.53.3 (`yq`, YAML output).
//!
//! #8991: where yq writes an untagged empty value inside a flow collection as `''`, a row here
//! holds `null`, on purpose (ADR-0018 rule 4(b)).

use anyhow::Result;

use crate::run_yq_stdin;

#[test]
fn test_a_comment_after_a_flow_collection_element_is_kept_6334() -> Result<()> {
    for (doc, filter, expected) in [
        (
            "v: [\"a\", # c1\n  \"b\", # c2\n  \"c\"]\n",
            ".",
            "v: [\"a\", # c1\n  \"b\", # c2\n  \"c\"]\n",
        ),
        (
            "v: [\"a\", # c1\n  \"b\", # c2\n  \"c\"]\n",
            ".zzkey = 1",
            "v: [\"a\", # c1\n  \"b\", # c2\n  \"c\"]\nzzkey: 1\n",
        ),
        ("v: [\n  x, # c\n  y\n]\n", ".", "v: [x, # c\n  y]\n"),
        (
            "v: [\n  x, # c\n  y\n]\n",
            ".zzkey = 1",
            "v: [x, # c\n  y]\nzzkey: 1\n",
        ),
        ("v: [a, b # last\n  ]\n", ".", "v: [a, b, # last\n]\n"),
        (
            "v: [a, b # last\n  ]\n",
            ".zzkey = 1",
            "v: [a, b, # last\n]\nzzkey: 1\n",
        ),
        (
            "v: [a, # c\n  b, # d\n  ]\n",
            ".",
            "v: [a, # c\n  b, # d\n]\n",
        ),
        (
            "v: [a, # c\n  b, # d\n  ]\n",
            ".zzkey = 1",
            "v: [a, # c\n  b, # d\n]\nzzkey: 1\n",
        ),
        ("v: [[1], # c\n  2]\n", ".", "v: [[1] # c\n, 2]\n"),
        (
            "v: [[1], # c\n  2]\n",
            ".zzkey = 1",
            "v: [[1] # c\n, 2]\nzzkey: 1\n",
        ),
        ("v: [a # c\n  , b]\n", ".", "v: [a, # c\n  b]\n"),
        (
            "v: [a # c\n  , b]\n",
            ".zzkey = 1",
            "v: [a, # c\n  b]\nzzkey: 1\n",
        ),
        (
            "v: [a, {k: 1}, # c\n  b]\n",
            ".",
            "v: [a, {k: 1} # c\n, b]\n",
        ),
        (
            "v: [a, {k: 1}, # c\n  b]\n",
            ".zzkey = 1",
            "v: [a, {k: 1} # c\n, b]\nzzkey: 1\n",
        ),
        ("v: {a: 1, # c\n  b: 2}\n", ".", "v: {a: 1, # c\n  b: 2}\n"),
        (
            "v: {a: 1, # c\n  b: 2}\n",
            ".zzkey = 1",
            "v: {a: 1, # c\n  b: 2}\nzzkey: 1\n",
        ),
        ("v: {a: 1, b: 2 # c\n  }\n", ".", "v: {a: 1, b: 2, # c\n}\n"),
        (
            "v: {a: 1, b: 2 # c\n  }\n",
            ".zzkey = 1",
            "v: {a: 1, b: 2, # c\n}\nzzkey: 1\n",
        ),
        (
            "a:\n  t: [x, # c\n    y]\nb: 1\n",
            ".",
            "a:\n  t: [x, # c\n    y]\nb: 1\n",
        ),
        (
            "a:\n  t: [x, # c\n    y]\nb: 1\n",
            ".zzkey = 1",
            "a:\n  t: [x, # c\n    y]\nb: 1\nzzkey: 1\n",
        ),
        (
            "a:\n  b: [[1, # c0\n    a,\n    x y, # c2\n    ]]\n  c: 2\n",
            ".",
            "a:\n  b: [[1, # c0\n      a, x y, # c2\n    ]]\n  c: 2\n",
        ),
        (
            "a:\n  b: [[1, # c0\n    a,\n    x y, # c2\n    ]]\n  c: 2\n",
            ".zzkey = 1",
            "a:\n  b: [[1, # c0\n      a, x y, # c2\n    ]]\n  c: 2\nzzkey: 1\n",
        ),
        ("- [x, # c\n  y]\n- 2\n", ".", "- [x, # c\n  y]\n- 2\n"),
        (
            "a: {k: [1, # c\n    2], j: 3}\n",
            ".",
            "a: {k: [1, # c\n    2], j: 3}\n",
        ),
        (
            "a: {k: [1, # c\n    2], j: 3}\n",
            ".zzkey = 1",
            "a: {k: [1, # c\n    2], j: 3}\nzzkey: 1\n",
        ),
        (
            "a: [{k: 1, # c\n    j: 2}, 3]\n",
            ".",
            "a: [{k: 1, # c\n    j: 2}, 3]\n",
        ),
        (
            "a: [{k: 1, # c\n    j: 2}, 3]\n",
            ".zzkey = 1",
            "a: [{k: 1, # c\n    j: 2}, 3]\nzzkey: 1\n",
        ),
        ("v: [ x, y ] # end\n", ".", "v: [x, y] # end\n"),
        (
            "v: [ x, y ] # end\n",
            ".zzkey = 1",
            "v: [x, y] # end\nzzkey: 1\n",
        ),
        (
            "v: [x, y, # c\n]\nw: [p, q]\n",
            ".",
            "v: [x, y, # c\n]\nw: [p, q]\n",
        ),
        (
            "v: [x, y, # c\n]\nw: [p, q]\n",
            ".zzkey = 1",
            "v: [x, y, # c\n]\nw: [p, q]\nzzkey: 1\n",
        ),
        ("v: [a, b] # whole\n", ".", "v: [a, b] # whole\n"),
        (
            "v: [a, b] # whole\n",
            ".zzkey = 1",
            "v: [a, b] # whole\nzzkey: 1\n",
        ),
        (
            "v: [a, # c\n  b] # whole\n",
            ".",
            "v: [a, # c\n  b] # whole\n",
        ),
        (
            "v: [a, # c\n  b] # whole\n",
            ".zzkey = 1",
            "v: [a, # c\n  b] # whole\nzzkey: 1\n",
        ),
        (
            "a:\n  t: [x, # c\n    y]\nb: 1\n",
            ".a",
            "t: [x, # c\n  y]\n",
        ),
        ("- [x, # c\n  y]\n- 2\n", ".[0]", "[x, # c\n  y]\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}

/// A comment on a line of its own inside a flow collection is the head of the element after it, or the foot
/// of the last element when the closing bracket follows it, and yq lays the collection out around it. Every
/// row was captured from yq v4.53.3.
#[test]
fn test_a_comment_on_its_own_line_inside_a_flow_collection_is_kept_6334() -> Result<()> {
    let rows: &[(&str, &str, &[&str], &str)] = &[
        (
            "v: [\n  # head\n  x,\n  y, # tail\n  ]\n",
            ".",
            &[],
            "v: [\n  # head\n  x, y, # tail\n]\n",
        ),
        ("v: [a,\n# mid\nb]\n", ".", &[], "v: [a,\n  # mid\n  b]\n"),
        (
            "v: [a, b,\n# last\n]\n",
            ".",
            &[],
            "v: [a, b,\n  # last\n]\n",
        ),
        (
            "v: [\n  # h1\n  # h2\n  x,\n  y]\n",
            ".",
            &[],
            "v: [\n  # h1\n  # h2\n  x, y]\n",
        ),
        (
            "v: {\n  # h\n  a: 1,\n  b: 2}\n",
            ".",
            &[],
            "v: {\n  # h\n  a: 1, b: 2}\n",
        ),
        (
            "v: {a: 1,\n  # mid\n  b: 2}\n",
            ".",
            &[],
            "v: {a: 1,\n  # mid\n  b: 2}\n",
        ),
        (
            "v: {a: 1,\n  b: 2,\n  # last\n  }\n",
            ".",
            &[],
            "v: {a: 1, b: 2,\n  # last\n}\n",
        ),
        (
            "v: [[1,\n  # in\n  2], 3]\n",
            ".",
            &[],
            "v: [[1,\n    # in\n    2], 3]\n",
        ),
        (
            "v: [x, # same\n  # own\n  y]\n",
            ".",
            &[],
            "v: [x, # same\n  # own\n  y]\n",
        ),
        (
            "v: [x,\n  y\n  # foot\n  ]\n",
            ".",
            &[],
            "v: [x, y,\n  # foot\n]\n",
        ),
        (
            "- [\n  # h\n  x,\n  y]\n",
            ".",
            &[],
            "- [\n  # h\n  x, y]\n",
        ),
        ("v: [\n  # only\n  ]\n", ".", &[], "v: []\n"),
        ("v: [ # c\n  x, y]\n", ".", &[], "v: [x, y]\n"),
        (
            "v: [x, [y, z]\n  # f\n  ]\n",
            ".",
            &[],
            "v: [x, [y, z]\n  # f\n]\n",
        ),
        (
            "v: [x, {a: 1}\n  # f\n  ]\n",
            ".",
            &[],
            "v: [x, {a: 1,}\n  # f\n]\n",
        ),
        (
            "v: {a: [1]\n  # f\n  }\n",
            ".",
            &[],
            "v: {a: [1],\n  # f\n}\n",
        ),
        (
            "v: {a: 1,\n  b: {c: 1}\n  # f\n  }\n",
            ".",
            &[],
            "v: {a: 1, b: {c: 1},\n  # f\n}\n",
        ),
        (
            "v: [x # a\n  , # b\n  y]\n",
            ".",
            &[],
            "v: [x, # a\n  # b\n  y]\n",
        ),
        ("v: [x\n  , # b\n  y]\n", ".", &[], "v: [x, # b\n  y]\n"),
        (
            "v: [x # a\n  , # b\n  ]\n",
            ".",
            &[],
            "v: [x, # a\n  # b\n]\n",
        ),
        ("v: [a, b\n# f\n,\n]\n", ".v", &[], "[a, b]\n"),
        (
            "v: [\n  # h\n  x,\n  y,\n  # f\n  ]\n",
            ".z = 1",
            &[],
            "v: [\n  # h\n  x, y,\n  # f\n]\nz: 1\n",
        ),
        (
            "v: [\n  # h\n  x,\n  y,\n  # f\n  ]\n",
            ".v",
            &[],
            "[\n  # h\n  x, y,\n  # f\n]\n",
        ),
        (
            "v: [\n  # h\n  x,\n  y,\n  # f\n  ]\n",
            ".",
            &["-P"],
            "v:\n  # h\n  - x\n  - y\n  # f\n",
        ),
        (
            "v: [\n  # h\n  x,\n  y,\n  # f\n  ]\n",
            ".",
            &["-I4"],
            "v: [\n    # h\n    x, y,\n    # f\n]\n",
        ),
        (
            "v: [\n  # h\n  x,\n  y,\n  # f\n  ]\n",
            ".v[0] | head_comment",
            &[],
            "h\n",
        ),
        (
            "v: [\n  # h\n  x,\n  y,\n  # f\n  ]\n",
            ".v[1] | foot_comment",
            &[],
            "f\n",
        ),
        (
            "v: [\n  # h\n  x,\n  y,\n  # f\n  ]\n",
            ".v[0] | foot_comment",
            &[],
            "\n",
        ),
        (
            "v: {\n  # h\n  a: 1,\n  # m\n  b: 2,\n  # f\n  }\n",
            ".v.b | key | head_comment",
            &[],
            "m\n",
        ),
        (
            "v: {\n  # h\n  a: 1,\n  # m\n  b: 2,\n  # f\n  }\n",
            ".v.b | key | foot_comment",
            &[],
            "f\n",
        ),
        (
            "v: [ [ b ,\n  # c4\n  b ]\n  # c6\n  ]\n",
            ".",
            &["-P"],
            "v:\n  - - b\n    # c4\n    - b\n\n# c6\n",
        ),
        (
            "a:\n  v: [\n  # h\n  x,\n  y]\n  w: 1\n",
            ".",
            &[],
            "a:\n  v: [\n    # h\n    x, y]\n  w: 1\n",
        ),
        ("v: [\n  x,\n  # h\n  y]\n", "del(.v[1])", &[], "v: [x]\n"),
        (
            "v: [\n  # h\n  x,\n  y,\n  # f\n  ]\n",
            "del(.v[1])",
            &[],
            "v: [\n  # h\n  x]\n",
        ),
        (
            "v: [a: 1,\n # h\n b: 2]\n",
            ".",
            &[],
            "v: [{a: 1}, {\n    # h\n    b: 2}]\n",
        ),
        (
            "v: [\n # h\n a: 1]\n",
            ".",
            &[],
            "v: [{\n    # h\n    a: 1}]\n",
        ),
        (
            "v: {a:\n # x\n 1, b: 2}\n",
            ".",
            &[],
            "v: {a: 1,\n  # x\n  b: 2}\n",
        ),
        ("v: {a:\n # x\n 1}\n", ".", &[], "v: {a: 1,\n  # x\n}\n"),
        (
            "v: {a:\n # x\n [1, 2], b: 2}\n",
            ".",
            &[],
            "v: {a: [\n    # x\n    1, 2], b: 2}\n",
        ),
        (
            "v: {a:\n # x\n {c: 1}, b: 2}\n",
            ".",
            &[],
            "v: {a: {\n    # x\n    c: 1}, b: 2}\n",
        ),
        (
            "v: {a: # x\n [1, 2], b: 2}\n",
            ".",
            &[],
            "v: {a: [1, 2], b: 2}\n",
        ),
        (
            "v: {a:\n # x\n # y\n 1,\n b: 2}\n",
            ".",
            &[],
            "v: {a: 1,\n  # x\n  # y\n  b: 2}\n",
        ),
        (
            "k:\n  - [1, 2]\n  # c\n",
            ".",
            &["-P"],
            "k:\n  - - 1\n    - 2\n\n# c\n",
        ),
        (
            "k:\n  - a: 1\n    b: 2\n  # c\n",
            ".",
            &["-P"],
            "k:\n  - a: 1\n    b: 2\n# c\n",
        ),
        (
            "k:\n  - { a: 1 }\n  # c\n",
            ".k[0].a = 2",
            &[],
            "k:\n  - {a: 2,}\n  # c\n",
        ),
        (
            "v: [[1] # c\n  # f\n  ]\n",
            ".",
            &[],
            "v: [[1] # c\n  # f\n]\n",
        ),
        (
            "v: [{a: 1} # c\n  # f\n  ]\n",
            ".",
            &[],
            "v: [{a: 1,} # c\n  # f\n]\n",
        ),
        (
            "v: {a: [1] # c\n  # f\n  }\n",
            ".",
            &[],
            "v: {a: [1] # c\n,\n  # f\n}\n",
        ),
    ];
    for &(doc, filter, flags, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{flags:?} {filter} on {doc:?}"
        );
    }
    Ok(())
}

/// Under `-P` a flow collection becomes a block, and the comment on an element that is a collection (`[[1], # a`
/// / `2]`) has no line of its own: yq holds it for the next line without a comment, as it holds one after the
/// whole collection (#4377), but an element with a comment of its own overwrites it instead of letting it wait.
/// Every row was captured from yq v4.53.3.
#[test]
fn test_p_holds_the_comment_of_a_flow_element_that_is_a_collection_6334() -> Result<()> {
    let rows: &[(&str, &str, &[&str], &str)] = &[
        (
            "v: [1, # a\n 2, # b\n 3]\n",
            ".",
            &["-P"],
            "v:\n  - 1 # a\n  - 2 # b\n  - 3\n",
        ),
        (
            "v: {a: 1, # a\n b: 2}\n",
            ".",
            &["-P"],
            "v:\n  a: 1 # a\n  b: 2\n",
        ),
        (
            "v: [[1], # a\n 2]\n",
            ".",
            &["-P"],
            "v:\n  - - 1\n  - 2 # a\n",
        ),
        (
            "v: [[1], # a\n [2]]\n",
            ".",
            &["-P"],
            "v:\n  - - 1\n  - # a\n    - 2\n",
        ),
        (
            "v: [{a: 1}, # a\n {b: 2}, # b\n 3]\n",
            ".",
            &["-P"],
            "v:\n  - a: 1\n  - # a\n    b: 2\n  - 3 # b\n",
        ),
        (
            "v: {a: [1], # a\n b: 2}\n",
            ".",
            &["-P"],
            "v:\n  a:\n    - 1\n  b: 2 # a\n",
        ),
        (
            "v: {a: {c: 1}, # a\n b: 2}\n",
            ".",
            &["-P"],
            "v:\n  a:\n    c: 1\n  b: 2 # a\n",
        ),
        (
            "v: [1, [2], # a\n 3]\n",
            ".",
            &["-P"],
            "v:\n  - 1\n  - - 2\n  - 3 # a\n",
        ),
        ("v: [1, [2] # a\n]\n", ".", &["-P"], "v:\n  - 1\n  - - 2\n"),
        (
            "v: [[~], # c7\n a , # c9\n []]\n",
            ".",
            &["-P"],
            "v:\n  - - ~\n  - a # c9\n  - []\n",
        ),
        (
            "v: [[1], # a\n b, # b\n c, # c\n d]\n",
            ".",
            &["-P"],
            "v:\n  - - 1\n  - b # b\n  - c # c\n  - d\n",
        ),
        (
            "a: [1] # a\nb: 2 # b\nc: [3]\nd: 4\n",
            ".",
            &["-P"],
            "a:\n  - 1\nb: 2 # b\nc: # a\n  - 3\nd: 4\n",
        ),
        (
            "a: {x: [1] # xi\n  }\nb: 3\n",
            ".",
            &["-P"],
            "a:\n  x:\n    - 1\nb: 3 # xi\n",
        ),
        (
            "a: [[1] # xi\n  ]\nb: 3\n",
            ".",
            &["-P"],
            "a:\n  - - 1\nb: 3 # xi\n",
        ),
        (
            "a: [[1] # xi\n  ] # ec\nb: 3\n",
            ".",
            &["-P"],
            "a:\n  - - 1\nb: 3 # ec\n",
        ),
        (
            "a: [[1], # xi\n  [2]] # ec\nb: 3\n",
            ".",
            &["-P"],
            "a:\n  - - 1\n  - # xi\n    - 2\nb: 3 # ec\n",
        ),
        (
            "v: {a: [1], # a\n b: 2, # b\n c: 3}\n",
            ".",
            &["-P"],
            "v:\n  a:\n    - 1\n  b: 2 # b\n  c: 3 # a\n",
        ),
        (
            "x: &x 5\nv: [[1], # a\n *x, 2]\n",
            ".",
            &["-P"],
            "x: &x 5\nv:\n  - - 1\n  - *x # a\n  - 2\n",
        ),
        (
            "x: &x 5\nv: {a: [1], # a\n b: *x, c: 2}\n",
            ".",
            &["-P"],
            "x: &x 5\nv:\n  a:\n    - 1\n  b: *x\n  c: 2 # a\n",
        ),
        (
            "x: &x 5\nv: [[1], # a\n *x # b\n, 2]\n",
            ".",
            &["-P"],
            "x: &x 5\nv:\n  - - 1\n  - *x # b\n  - 2\n",
        ),
        (
            "v: {a: {x: 1}, # a\n b: 2, # b\n c: 3}\n",
            ".",
            &["-P"],
            "v:\n  a:\n    x: 1\n  b: 2 # b\n  c: 3 # a\n",
        ),
    ];
    for &(doc, filter, flags, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{flags:?} {filter} on {doc:?}"
        );
    }
    Ok(())
}

/// A comment after a single pair in a flow sequence, and after an empty flow value, where yq gives it to
/// the next value read or to the collection that closes first. Every output captured from yq v4.53.3.
#[test]
fn test_flow_comment_after_a_single_pair_or_an_empty_value_6334() -> Result<()> {
    let rows: [(&str, &str, &[&str], &str); 33] = [
        // An anchor with no value is an empty one.
        (
            "v: [a: &z , # c\n  b]\n",
            ".",
            &[],
            "v: [{a: &z null}, b, # c\n]\n",
        ),
        ("v: [a: &z , b]\n", ".", &[], "v: [{a: &z null}, b]\n"),
        // Not yq's `# c` / blank / `# e`: a comment after the closing bracket is the collection's,
        // and the deferred one is dropped.
        ("v: {a: , # c\n  } # e\n", ".", &[], "v: {a: null} # e\n"),
        ("v: [a: , # c\n  ] # e\n", ".", &[], "v: [{a: null}] # e\n"),
        // Own-line comments after a single pair's trailing comma stay; a comment on that
        // comma's line appends inside its braces.
        (
            "v: [{}\n  , true\n  , \"q\", # c1\n  k3: \"q\" # c2\n  ,\n  # o3\n   # c4\n  ]\n",
            ".",
            &[],
            "v: [{}, true, \"q\", # c1\n  {k3: \"q\", # c2\n    # o3\n    # c4\n}]\n",
        ),
        // Not yq's `a: # k` / blank / `# y` / `b:`: the key keeps its own comment and the later one
        // is not given to its empty value, which would move the key's.
        (
            "v: {a # k\n  , # y\n  b}\n",
            ".",
            &["-P"],
            "v:\n  a: # k\n  b:\n",
        ),
        ("v: [a: 1, # c\n  b]\n", ".", &[], "v: [{a: 1, # c\n}, b]\n"),
        ("v: [a: 1, # c\n  ]\n", ".", &[], "v: [{a: 1, # c\n}]\n"),
        (
            "v: [x, a: 1, # c\n  b]\n",
            ".",
            &[],
            "v: [x, {a: 1, # c\n}, b]\n",
        ),
        (
            "v: [a: 1\n  , # c\n  b]\n",
            ".",
            &[],
            "v: [{a: 1, # c\n}, b]\n",
        ),
        (
            "v: [? a : 1, # c\n  b]\n",
            ".",
            &[],
            "v: [{a: 1, # c\n}, b]\n",
        ),
        (
            "v: [a: [1], # c\n  b]\n",
            ".",
            &[],
            "v: [{a: [1] # c\n}, b]\n",
        ),
        (
            "v: [a: {x: 1}, # c\n  b]\n",
            ".",
            &[],
            "v: [{a: {x: 1} # c\n}, b]\n",
        ),
        (
            "v: [a: &y 1, # c\n  b]\n",
            ".",
            &[],
            "v: [{a: &y 1, # c\n}, b]\n",
        ),
        (
            "v: [a: , # c\n  b]\n",
            ".",
            &[],
            "v: [{a: null}, b, # c\n]\n",
        ),
        (
            "v: [a: # c\n  , b]\n",
            ".",
            &[],
            "v: [{a: null}, b, # c\n]\n",
        ),
        (
            "v: {a: , # c\n  b: 2}\n",
            ".",
            &[],
            "v: {a: null, b: 2, # c\n}\n",
        ),
        (
            "v: {a: # c\n  , b: 2}\n",
            ".",
            &[],
            "v: {a: null, b: 2, # c\n}\n",
        ),
        ("v: {a: , # c\n  }\n", ".", &[], "v: {a: null} # c\n"),
        ("v: {a: # c\n  }\n", ".", &[], "v: {a: null} # c\n"),
        ("v: [a: , # c\n  ]\n", ".", &[], "v: [{a: null}] # c\n"),
        (
            "v: [p, q, a: , # c\n  ]\nw: 1\n",
            ".",
            &[],
            "v: [p, q, {a: null}] # c\nw: 1\n",
        ),
        (
            "v: [a: , # c\n  [1], d]\n",
            ".",
            &[],
            "v: [{a: null}, [1], d]\n",
        ),
        (
            "v: {a: , # c\n  b: , d: 2}\n",
            ".",
            &[],
            "v: {a: null, b: null, # c\n  d: 2}\n",
        ),
        (
            "v: {a: , # c\n  b: 2 # e\n  }\n",
            ".",
            &[],
            "v: {a: null, b: 2, # e\n}\n",
        ),
        (
            "v: {a: , # c\n  b: , # e\n  d: 2}\n",
            ".",
            &[],
            "v: {a: null, b: null, # c\n  d: 2, # e\n}\n",
        ),
        (
            "v: {a, # c\n  b: 2}\n",
            ".",
            &[],
            "v: {a: null, # c\n  b: 2}\n",
        ),
        (
            "v: {a: &z , # c\n  b: 2}\n",
            ".",
            &[],
            "v: {a: &z null, b: 2, # c\n}\n",
        ),
        (
            "v: [a: 1, # c\n  b]\n",
            ".",
            &["-P"],
            "v:\n  - a: 1 # c\n  - b\n",
        ),
        (
            "v: {a: , # c\n  b: 2}\n",
            ".",
            &["-P"],
            "v:\n  a:\n  b: 2 # c\n",
        ),
        (
            "v: [a: 1, # c\n  b]\n",
            ".v[0].a = 5",
            &[],
            "v: [{a: 5, # c\n}, b]\n",
        ),
        (
            "v: [a: 1, # c\n  b]\n",
            ".v[0].a | line_comment",
            &[],
            "c\n",
        ),
        (
            "v: [a: , # c\n  b, d]\n",
            ".v[1] | line_comment",
            &[],
            "c\n",
        ),
    ];
    for (doc, filter, flags, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{flags:?} {filter} on {doc:?}"
        );
    }
    Ok(())
}

/// What is left of #6334 for a comment on a line of its own, as `docs/compliance/yq/limitations.md` lists it:
/// each document below prints differently from yq v4.53.3 (the difference is named per row), so a change that
/// closes one fails here and should replace the row with yq's output.
#[test]
fn test_flow_comments_that_still_differ_from_yq_6334() -> Result<()> {
    for (doc, expected, yq_prints) in [
        // The same after a trailing comma inside a collection that is a flow mapping's value: yq gives
        // the comment to the key, and it is still dropped here.
        (
            "v: {k: [a, b\n# f\n,\n# g\n], m: 2}\n",
            "v: {k: [a, b], m: 2}\n",
            "v: {k: [a, b],\n  # g\n\n  m: 2}\n",
        ),
        // yq writes an empty line before the first comment of a collection after a sibling mapping with a foot.
        (
            "v: [{k: 1\n  # c\n  }, [1,\n  # d\n  2]]\n",
            "v: [{k: 1,\n    # c\n}, [1,\n    # d\n    2]]\n",
            "v: [{k: 1,\n    # c\n}, [1,\n\n    # d\n    2]]\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(".", doc, &[])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{doc:?}");
        assert_ne!(stdout, yq_prints, "{doc:?} now matches yq");
    }
    Ok(())
}

/// Comments after a trailing comma that followed own-line comments become the closing collection's
/// foot for a top-level flow collection, and under `-P` a sequence's last collection element's foot
/// is carried after the next mapping entry line. Every row was captured from yq v4.53.3.
#[test]
fn test_trailing_comma_foot_and_pretty_carried_foot_6334() -> Result<()> {
    let rows: &[(&str, &str, &[&str], &str)] = &[
        (
            "v: [a, b\n# f\n,\n# g\n]\nw: 1\n",
            ".",
            &[],
            "v: [a, b]\n# g\n\nw: 1\n",
        ),
        (
            "v: [a, b\n# f\n,\n# g\n]\nw: 1\n",
            ".zz = 1",
            &[],
            "v: [a, b]\n# g\n\nw: 1\nzz: 1\n",
        ),
        (
            "v: [a, b\n# f\n,\n# g\n]\nw: 1\n",
            ".",
            &["-P"],
            "v:\n  - a\n  - b\n# g\n\nw: 1\n",
        ),
        ("v: [a, b\n# f\n,\n# g\n]\nw: 1\n", ".v", &[], "[a, b]\n"),
        (
            "v: [a, b\n# f\n,\n# g\n]\nw: 1\n",
            ".v | key | foot_comment",
            &[],
            "g\n",
        ),
        (
            "v: [a, b\n# f\n,\n# g\n]\nw: 1\n",
            ".v | foot_comment",
            &[],
            "\n",
        ),
        (
            "v: [a, b\n# f\n,\n# g\n]\nw: 1\n",
            ".",
            &["-o=json", "-I=0"],
            "{\"v\":[\"a\",\"b\"],\"w\":1}\n",
        ),
        ("v: [a, b\n# f\n,\n]\nw: 1\n", ".", &[], "v: [a, b]\nw: 1\n"),
        (
            "v: [a, b\n# f\n,\n# g1\n# g2\n]\nw: 1\n",
            ".",
            &[],
            "v: [a, b]\n# g1\n# g2\n\nw: 1\n",
        ),
        ("v: [a, b\n# f\n,\n# g\n]\n", ".", &[], "v: [a, b]\n# g\n"),
        (
            "v: [a, b\n# f\n,\n# g\n]\n",
            ".",
            &["-P"],
            "v:\n  - a\n  - b\n# g\n",
        ),
        (
            "v: [a, b\n# f\n, # c\n# g\n]\nw: 1\n",
            ".",
            &[],
            "v: [a, b] # c\n# g\n\nw: 1\n",
        ),
        (
            "v: [a, b\n# f\n,\n# g\n] # end\nw: 1\n",
            ".",
            &[],
            "v: [a, b] # end\n# g\n\nw: 1\n",
        ),
        (
            "v: [a, b # bc\n# f\n,\n# g\n]\nw: 1\n",
            ".",
            &[],
            "v: [a, b, # bc\n]\n# g\n\nw: 1\n",
        ),
        (
            "v: [a, b\n# f\n,\n# g\n]\n# vfoot\nw: 1\n",
            ".",
            &[],
            "v: [a, b]\n# g\n\n# vfoot\nw: 1\n",
        ),
        (
            "v: {a: 1\n# f\n,\n# g\n}\nw: 1\n",
            ".",
            &[],
            "v: {a: 1}\n# g\n\nw: 1\n",
        ),
        (
            "v: {a: 1\n# f\n,\n# g\n}\nw: 1\n",
            ".",
            &["-P"],
            "v:\n  a: 1\n# g\n\nw: 1\n",
        ),
        (
            "v: {a: 1\n# f\n, # c\n# g\n}\nw: 1\n",
            ".",
            &[],
            "v: {a: 1} # c\n# g\n\nw: 1\n",
        ),
        (
            "- [a, b\n  # f\n  ,\n  # g\n  ]\n- 2\n",
            ".",
            &[],
            "- [a, b]\n# g\n\n- 2\n",
        ),
        (
            "- {a: 1\n  # f\n  ,\n  # g\n  }\n- 2\n",
            ".",
            &[],
            "- {a: 1,}\n# g\n\n- 2\n",
        ),
        ("[a, b\n# f\n,\n# g\n]\n", ".", &[], "[a, b]\n# g\n"),
        ("{a: 1\n# f\n,\n# g\n}\n", ".", &[], "{a: 1}\n# g\n"),
        (
            "v: [{a: 1} # c\n  # f\n  ]\nw: [1] # z\ny: 2\n",
            ".",
            &["-P"],
            "v:\n  - a: 1\nw: # c\n# f\n  - 1\ny: 2 # z\n",
        ),
        (
            "v: [{a: 1} # c\n  # f\n  ]\nw: [1] # z\ny: 2\n",
            ".zz = 1",
            &["-P"],
            "v:\n  - a: 1\nw: # c\n# f\n  - 1\ny: 2 # z\nzz: 1\n",
        ),
        (
            "v: [{a: 1} # c\n  # f\n  ]\nw: [1] # z\ny: 2\n",
            ".",
            &["-P", "-I4"],
            "v:\n    - a: 1\nw: # c\n# f\n    - 1\ny: 2 # z\n",
        ),
        (
            "v: [{a: 1} # c\n  # f\n  ]\nw: [1] # z\ny: 2\n",
            ".",
            &["-o=json", "-I=0"],
            "{\"v\":[{\"a\":1}],\"w\":[1],\"y\":2}\n",
        ),
        (
            "v: [{a: 1}\n  # f\n  ]\nw: [1] # z\ny: 2\n",
            ".",
            &["-P"],
            "v:\n  - a: 1\nw:\n# f\n  - 1\ny: 2 # z\n",
        ),
        (
            "v: [[1] # c\n  # f\n  ]\nw: [1] # z\ny: 2\n",
            ".",
            &["-P"],
            "v:\n  - - 1\nw: # c\n# f\n  - 1\ny: 2 # z\n",
        ),
        (
            "v: [{a: 1} # c\n  # f\n  ]\nw: 1\ny: 2\n",
            ".",
            &["-P"],
            "v:\n  - a: 1\nw: 1 # c\n# f\n\ny: 2\n",
        ),
        (
            "v: [{a: 1} # c\n  # f\n  ]\nw: 1 # wc\ny: 2\n",
            ".",
            &["-P"],
            "v:\n  - a: 1\nw: 1 # wc\n# f\n\ny: 2 # c\n",
        ),
        (
            "v: [{a: 1} # c\n  # f\n  ]\nw: 1\n# wf\ny: 2\n",
            ".",
            &["-P"],
            "v:\n  - a: 1\nw: 1 # c\n# f\n\n# wf\ny: 2\n",
        ),
        (
            "v: [{a: 1} # c\n  # f\n  ]\nw: # wc\n  - 1\ny: 2\n",
            ".",
            &["-P"],
            "v:\n  - a: 1\nw: # wc\n# f\n  - 1\ny: 2\n",
        ),
        (
            "a:\n  v: [{x: 1} # c\n    # f\n    ]\n  w: [1]\nb: 2\n",
            ".",
            &["-P"],
            "a:\n  v:\n    - x: 1\n  w: # c\n  # f\n    - 1\nb: 2\n",
        ),
        (
            "a:\n  v: [{x: 1} # c\n    # f\n    ]\nb: 2\n",
            ".",
            &["-P"],
            "a:\n  v:\n    - x: 1\nb: 2 # c\n# f\n",
        ),
        (
            "v: [[{a: 1} # c\n  # f\n  ]]\nw: 1\n",
            ".",
            &["-P"],
            "v:\n  - - a: 1\nw: 1 # c\n# f\n",
        ),
        (
            "v: [{a: 1} # c\n  # f1\n  # f2\n  ]\nw: [1]\n",
            ".",
            &["-P"],
            "v:\n  - a: 1\nw: # c\n# f1\n# f2\n  - 1\n",
        ),
        (
            "v: [{a: 1} # c\n  # f\n  ]\n",
            ".",
            &["-P"],
            "v:\n  - a: 1\n\n# f\n",
        ),
        (
            "v: [[{a: 1} # c\n  # f1\n  ] # c2\n  # f2\n  ]\nw: 1\n",
            ".",
            &["-P"],
            "v:\n  - - a: 1\nw: 1 # c2\n# f2\n",
        ),
        (
            "- 1\n- &x\n  [a, b\n  # f\n  ,\n  # g\n  ]\n- 2\n",
            ".",
            &[],
            "- 1\n- &x [a, b]\n# g\n\n- 2\n",
        ),
        (
            "? - 1\n: [a, b\n  # f\n  ,\n  # g\n  ]\nw: 2\n",
            ".",
            &[],
            "? - 1\n: [a, b]\n# g\n\nw: 2\n",
        ),
        (
            "a: 1\n? [x, y\n  # f\n  ,\n  # g\n  ]\n: 2\nb: 3\n",
            ".",
            &[],
            "a: 1\n? [x, y]\n: 2\nb: 3\n",
        ),
        (
            "s: [[{a: 1}\n  # f\n  ]\n  # vf\n  ]\nv: 0\nw: 1\n",
            ".v = .s[0]",
            &["-P"],
            "s:\n  - - a: 1\nv:\n# vf\n  - a: 1\nw: 1\n# vf\n",
        ),
    ];
    for &(doc, filter, flags, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{flags:?} {filter} on {doc:?}"
        );
    }
    Ok(())
}

/// #6334 residuals closed here, every row captured live from yq v4.53.3:
/// - a comment on the line of a comma after own-line comments is deferred to the next value (or
///   the closing collection),
/// - a later comma-line comment after a single pair with a comment appends inside its braces, and
/// - under `-I4`, nested flow collections inside a `- [` item close at their parent item's column.
#[test]
fn test_flow_comma_comments_and_nested_i4_closing_brackets_6334() -> Result<()> {
    let rows: &[(&str, &str, &[&str], &str)] = &[
        (
            "v: [\n  [ 's'\n  # c3\n  , # c4\n  ~, \"q\"\n  ]]\n",
            ".",
            &[],
            "v: [['s',\n    # c3\n    ~, # c4\n    \"q\"]]\n",
        ),
        (
            "v: [\n  [ 's'\n  # c3\n  , # c4\n  ~, \"q\"\n  ]]\n",
            ".z = 1",
            &[],
            "v: [['s',\n    # c3\n    ~, # c4\n    \"q\"]]\nz: 1\n",
        ),
        (
            "v: [\n  [ 's'\n  # c3\n  , # c4\n  ~, \"q\"\n  ]]\n",
            ".",
            &["-P"],
            "v:\n  - - s\n    # c3\n    - ~ # c4\n    - q\n",
        ),
        (
            "v: [\n  [ 's'\n  # c3\n  , # c4\n  ~, \"q\"\n  ]]\n",
            ".v[0][1] | line_comment",
            &[],
            "c4\n",
        ),
        (
            "v: [\n  [ 's'\n  # c3\n  , # c4\n  ~, \"q\"\n  ]]\n",
            ".v[0][1] | head_comment",
            &[],
            "c3\n",
        ),
        (
            "v: [a\n  # c1\n  , # c2\n  b, c]\n",
            ".",
            &[],
            "v: [a,\n  # c1\n  b, # c2\n  c]\n",
        ),
        (
            "v: [a\n  # c1\n  , # c2\n  b, c]\n",
            ".",
            &["-I4"],
            "v: [a,\n    # c1\n    b, # c2\n    c]\n",
        ),
        ("v: [a\n  # c1\n  , # c2\n  ]\n", ".", &[], "v: [a] # c2\n"),
        (
            "v: [a\n  # c1\n  , # c2\n  ]\n",
            ".z = 1",
            &[],
            "v: [a] # c2\nz: 1\n",
        ),
        (
            "v: [a\n  # c1\n  , # c2\n  ]\n",
            ".",
            &["-P"],
            "v:\n  - a\n",
        ),
        ("v: [a\n  # c1\n  , # c2\n  ]\n", ".v", &[], "[a] # c2\n"),
        (
            "v: [a\n  # c1\n  , # c2\n  ]\n",
            ".v | line_comment",
            &[],
            "c2\n",
        ),
        (
            "v: {a: 1\n  # c1\n  , # c2\n  b: 2, c: 3}\n",
            ".",
            &[],
            "v: {a: 1,\n  # c1\n  b: 2, # c2\n  c: 3}\n",
        ),
        (
            "v: {a: 1\n  # c1\n  , # c2\n  b: 2, c: 3}\n",
            ".z = 1",
            &[],
            "v: {a: 1,\n  # c1\n  b: 2, # c2\n  c: 3}\nz: 1\n",
        ),
        (
            "v: {a: 1\n  # c1\n  , # c2\n  b: 2, c: 3}\n",
            ".",
            &["-P"],
            "v:\n  a: 1\n  # c1\n  b: 2 # c2\n  c: 3\n",
        ),
        (
            "v: {a: 1\n  # c1\n  , # c2\n  }\n",
            ".",
            &[],
            "v: {a: 1} # c2\n",
        ),
        (
            "v: [a\n  # c1\n  , # c2\n  [b], c]\n",
            ".",
            &[],
            "v: [a,\n  # c1\n  [b], c]\n",
        ),
        (
            "v: [a\n  # c1\n  , # c2\n  x: 1\n  , # c3\n  b]\n",
            ".",
            &[],
            "v: [a, {\n    # c1\n    x: 1, # c3\n}, b]\n",
        ),
        (
            "v: [a\n  # c1\n  , # c2\n  x: # c3\n  1\n  , # c4\n  b]\n",
            ".",
            &[],
            "v: [a, {\n    # c1\n    x: 1, # c3\n    # c4\n}, b]\n",
        ),
        (
            "v: [a\n  # c1\n  , # c2\n  x: 1 # c3\n  , # c4\n  b]\n",
            ".",
            &[],
            "v: [a, {\n    # c1\n    x: 1, # c3\n    # c4\n}, b]\n",
        ),
        (
            "v: [a: 1 # x\n, # y\n  b]\n",
            ".",
            &[],
            "v: [{a: 1, # x\n    # y\n}, b]\n",
        ),
        (
            "v: [a: 1 # x\n, # y\n  b]\n",
            ".z = 1",
            &[],
            "v: [{a: 1, # x\n    # y\n}, b]\nz: 1\n",
        ),
        (
            "v: [a: 1 # x\n, # y\n  b]\n",
            ".",
            &["-P"],
            "v:\n  - a: 1 # x\n    # y\n  - b\n",
        ),
        (
            "v: [a: 1 # x\n, # y\n  b]\n",
            ".",
            &["-I4"],
            "v: [{a: 1, # x\n        # y\n}, b]\n",
        ),
        (
            "v: [a: 1 # x\n, # y\n  b]\n",
            ".v[0].a | line_comment",
            &[],
            "x\ny\n",
        ),
        (
            "v: [a: 1 # x\n, # y\n  ]\n",
            ".",
            &[],
            "v: [{a: 1, # x\n    # y\n}]\n",
        ),
        (
            "v: [a: [1] # x\n, # y\n  b]\n",
            ".",
            &[],
            "v: [{a: [1] # x\n    # y\n}, b]\n",
        ),
        (
            "v: [? a : 1 # x\n, # y\n  b]\n",
            ".",
            &[],
            "v: [{a: 1, # x\n    # y\n}, b]\n",
        ),
        (
            "- [[x, # c\n  y, # d\n]]\n- 2\n",
            ".",
            &["-I4"],
            "- [[x, # c\n    y, # d\n  ]]\n- 2\n",
        ),
        (
            "- [[x, # c\n  y, # d\n]]\n- 2\n",
            ". + [3]",
            &["-I4"],
            "- [[x, # c\n    y, # d\n  ]]\n- 2\n- 3\n",
        ),
        (
            "- [[x, # c\n  y, # d\n]]\n- 2\n",
            ".[0]",
            &["-I4"],
            "[[x, # c\n        y, # d\n    ]]\n",
        ),
        (
            "- [[x, # c\n  y, # d\n]]\n- 2\n",
            ".",
            &["-I4", "-P"],
            "- - - x # c\n    - y # d\n- 2\n",
        ),
        (
            "k:\n  - [[x, # c\n    y, # d\n  ]]\n  - 2\n",
            ".",
            &["-I4"],
            "k:\n    - [[x, # c\n        y, # d\n      ]]\n    - 2\n",
        ),
        (
            "k:\n  - [x, y, # c\n  ]\n  - 2\n",
            ".",
            &["-I4"],
            "k:\n    - [x, y, # c\n    ]\n    - 2\n",
        ),
        (
            "- {a: [x, # c\n  y, # d\n]}\n- 2\n",
            ".",
            &["-I4"],
            "- {a: [x, # c\n    y, # d\n  ]}\n- 2\n",
        ),
        (
            "v: {a: 1\n  # c1\n  , # c2\n  b: 2 # c3\n  , # c4\n  c: 3}\n",
            ".",
            &[],
            "v: {a: 1,\n  # c1\n  b: 2, # c3\n  # c4\n  c: 3}\n",
        ),
        (
            "v: {a: , # c\n  b: 2 # c3\n  , # c4\n  c: 3}\n",
            ".",
            &[],
            "v: {a: null, b: 2, # c3\n  # c4\n  c: 3}\n",
        ),
        (
            "- k:\n    # head\n    [x, y, # c\n    ]\n",
            ".",
            &["-I4"],
            "- k: [\n    # head\n    x, y, # c\n  ]\n",
        ),
        (
            "a:\n  - k:\n      # head\n      [x, y, # c\n      ]\n",
            ".",
            &["-I4"],
            "a:\n    - k: [\n        # head\n        x, y, # c\n      ]\n",
        ),
        (
            "- k:\n    # head\n    [[x, y, # c\n    ]]\n",
            ".",
            &["-I4"],
            "- k: [\n    # head\n    [x, y, # c\n    ]]\n",
        ),
        (
            "- [x, # c\n  [y, # d\n  z, # e\n]]\n- 2\n",
            ".",
            &["-I4"],
            "- [x, # c\n  [y, # d\n    z, # e\n  ]]\n- 2\n",
        ),
    ];
    for &(doc, filter, flags, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{flags:?} {filter} on {doc:?}"
        );
    }
    Ok(())
}

/// A comment before a key (`{a: , # c` / `  b: 2`) is the key's in yq, so the value after it has no
/// line comment and takes the one on a later comma's line (`, # e`). The comment after a colon, and
/// the one after a pair in a flow sequence, are the value's and keep both lines.
#[test]
fn test_a_comment_before_a_key_does_not_displace_a_later_comma_comment_6334() -> Result<()> {
    for (doc, filter, expected) in [
        (
            "v: {a: , # c\n  b: 2\n  , # e\n  d: 3}\n",
            ".",
            "v: {a: null, b: 2, # e\n  d: 3}\n",
        ),
        (
            "v: {a: # c\n  2\n  , # e\n  d: 3}\n",
            ".",
            "v: {a: 2, # c\n  # e\n  d: 3}\n",
        ),
        (
            "v: [a: , # c\n  b\n  , # e\n  d]\n",
            ".",
            "v: [{a: null}, b, # c\n  # e\n  d]\n",
        ),
        (
            "v: {a: , # c\n  b: 2}\n",
            ".",
            "v: {a: null, b: 2, # c\n}\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{doc:?}");
    }
    Ok(())
}

/// Comments after a trailing comma that followed own-line comments are the foot of a nested
/// collection that is a flow sequence's element, last or not. Every row was captured from
/// yq v4.53.3.
#[test]
fn test_trailing_comma_foot_of_a_nested_sequence_element_6334() -> Result<()> {
    let rows: &[(&str, &str, &[&str], &str)] = &[
        (
            "v: [[a, b\n# f\n,\n# g\n], 2]\n",
            ".",
            &[],
            "v: [[a, b]\n  # g\n, 2]\n",
        ),
        (
            "v: [[a, b\n# f\n,\n# g\n], 2]\n",
            ".zz = 1",
            &[],
            "v: [[a, b]\n  # g\n, 2]\nzz: 1\n",
        ),
        (
            "v: [[a, b\n# f\n,\n# g\n], 2]\n",
            ".v += [\"c\"]",
            &[],
            "v: [[a, b]\n  # g\n, 2, c]\n",
        ),
        (
            "v: [[a, b\n# f\n,\n# g\n], 2]\n",
            ".",
            &["-I4"],
            "v: [[a, b]\n    # g\n, 2]\n",
        ),
        (
            "v: [[a, b\n# f\n,\n# g\n], 2]\n",
            ".v[0] | foot_comment",
            &[],
            "g\n",
        ),
        (
            "[[a, b\n# f\n,\n# g\n], 2]\n",
            ".",
            &[],
            "[[a, b]\n  # g\n, 2]\n",
        ),
        (
            "v: [1, [a, b\n# f\n,\n# g\n]]\nw: 1\n",
            ".",
            &[],
            "v: [1, [a, b]\n  # g\n]\nw: 1\n",
        ),
        (
            "v: [{a: 1\n# f\n,\n# g\n}, 2]\n",
            ".",
            &[],
            "v: [{a: 1,}\n  # g\n, 2]\n",
        ),
        (
            "v: [&x [a, b\n# f\n,\n# g\n], *x]\n",
            ".",
            &[],
            "v: [&x [a, b]\n  # g\n, *x]\n",
        ),
        (
            "v: [[a, b\n# f\n,\n# g\n],\n# h\n 2]\n",
            ".",
            &[],
            "v: [[a, b]\n  # g\n,\n\n  # h\n  2]\n",
        ),
        (
            "v: [[a, b\n# f\n,\n# g\n], # c\n 2]\n",
            ".",
            &[],
            "v: [[a, b] # c\n  # g\n, 2]\n",
        ),
        (
            "v: [a, [b]\n# g\n]\n",
            ".v += [\"c\"]",
            &[],
            "v: [a, [b]\n  # g\n, c]\n",
        ),
    ];
    for &(doc, filter, args, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{doc:?} {filter} {args:?}"
        );
    }
    Ok(())
}
