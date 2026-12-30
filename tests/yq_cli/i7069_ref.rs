//! #7069: `PATH ref $x | BODY` binds `$x` to the node, so a write through it changes the document. The
//! rows are live yq v4.53.3 captures.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a:\n  b: thing # c1\n  c: something\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n";

/// `(filter, yq's output)`.
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    (r#".a.b ref $x | $x = "new""#, "a:\n  b: new # c1\n  c: something\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (r#".a.b ref $x|$x+="new""#, "a:\n  b: thingnew # c1\n  c: something\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (r#".a.b ref $x | $x |= . + "new""#, "a:\n  b: thingnew # c1\n  c: something\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (r#".a.b ref $x | $x = $x + "new" # a comment"#, "a:\n  b: thingnew # c1\n  c: something\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (r#".a.b ref $x | $x = {"r": 1}"#, "a:\n  b:\n    r: 1\n  c: something # c1\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (r#".a.b ref $x | $x style="double" | $x line_comment="z""#, "a:\n  b: \"thing\" # z\n  c: something\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (r#".a.b ref $x | $x tag="!!foo""#, "a:\n  b: !!foo thing # c1\n  c: something\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (r#".a.b ref $x | $x = "n" | $x += "m" | .l = []"#, "a:\n  b: nm # c1\n  c: something\nl: []\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (r#".a.b ref $x | $x = "n" | .a"#, "b: n # c1\nc: something\n"),
    (".a.b ref $x | $x", "thing\n"),
    (r#".a.b ref $x | with($x; . = "w" | . style="single")"#, "a:\n  b: 'w' # c1\n  c: something\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (r#".a.b ref $x | with($x; select(. == "thing") | . style="double")"#, "a:\n  b: \"thing\" # c1\n  c: something\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (".a.b ref $x | del($x)", "a:\n  c: something\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (".a ref $x | $x.b = 1 | $x.new = [1]", "a:\n  b: 1 # c1\n  c: something\n  new:\n    - 1\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (".a ref $x | del($x.b) | $x.c |= length", "a:\n  c: 9\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (".l ref $x | $x[0] = 9 | $x += [4]", "a:\n  b: thing # c1\n  c: something\nl: [9, 2, 3, 4]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (".l ref $x | $x[] |= . * 2", "a:\n  b: thing # c1\n  c: something\nl: [2, 4, 6]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (".l[1] ref $x | $x = 9", "a:\n  b: thing # c1\n  c: something\nl: [1, 9, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n"),
    (".m.y ref $x | $x.z = 5 | $x", "{z: 5}\n"),
    (".al ref $x | $x = 5", "a:\n  b: thing # c1\n  c: something\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: 5\n\"k e/y\": 7 # k\nn:\n"),
    (r#".["k e/y"] ref $x | $x = 8"#, "a:\n  b: thing # c1\n  c: something\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 8 # k\nn:\n"),
    (".n ref $x | $x.q = 1", "a:\n  b: thing # c1\n  c: something\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn:\n  q: 1\n"),
    (".a.b ref $x | .n = 3", "a:\n  b: thing # c1\n  c: something\nl: [1, 2, 3]\nm: &m {x: 1, y: {z: 2}}\nal: *m\n\"k e/y\": 7 # k\nn: 3\n"),
];

#[test]
fn a_ref_variable_writes_the_document_7069() -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, want) in ROWS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        if (out.as_str(), code) != (*want, 0) {
            wrong.push(format!(
                "{filter}: exit {code} {err}\n got {out:?}\nwant {want:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// Each is answered by yq in a way this does not reproduce, or refused by yq too.
const REFUSED: &[(&str, &str)] = &[
    // yq writes to the anchor's node, but `.al | has("x")` is false on an alias, as in yq.
    (".al.x ref $x | $x = 5", "does not hold itself"),
    // yq drops the write, or pads the list.
    (".n.q ref $x | $x = 1", "does not hold itself"),
    (".zz ref $x | $x = 1", "does not hold itself"),
    (".a.b.c ref $x | $x = 1", "does not hold itself"),
    (".l[7] ref $x | $x = 1", "does not hold itself"),
    (".l[] ref $x | $x = 9", "a path to one node"),
    (".a.b, .a.c ref $x | $x = 9", "part of a filter"),
    (".a | .b ref $x | $x = 9", "part of a filter"),
    ("(.a.b ref $x | $x = 9)", "part of a filter"),
    (".a.b ref $x | $x = 9, .n", "part of a filter"),
    (r#""\(.a.b ref $x | $x)""#, "part of a filter"),
    (r#".["a\"b"] ref $x | $x = 9"#, "needs an escape"),
    (".a.b ref $x | $x = .n", "this use"),
    (".a.b ref $x | .n = $x", "this use"),
    (".a.b ref $x | $x |= $x + 1", "this use"),
    (".a.b ref $x | .a = {} | $x = 1", "this use"),
    (".a.b ref $x | del($x) | $x = 1", "this use"),
    (".a.b ref $x | del($x) | del($x)", "this use"),
    (".a.b ref $x | .a | $x = 1", "this use"),
    (".a.b ref $x | .a.c ref $y | $x = 1", "part of a filter"),
    (".a.b ref $x", "must use variable with a pipe"),
    (".a.b ref $x |= 1", "must use variable with a pipe"),
    (".a.b ref", "expected a variable"),
];

#[test]
fn a_ref_that_is_not_covered_is_refused_7069() -> Result<()> {
    for (filter, why) in REFUSED {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(err.contains(why), "{filter}: {err}");
    }
    // yq writes a merged key to the anchor.
    let merged = "m: &m {x: 1}\nmm:\n  <<: *m\n  k: 1\n";
    let (out, err, code) = run_yq_stdin_with_stderr(".mm.x ref $x | $x = 5", merged, &[])?;
    assert_eq!((out.as_str(), code), ("", 1), "{err}");
    assert!(err.contains("does not hold itself"), "{err}");
    let (out, err, code) = run_yq_stdin_with_stderr(".n ref $x | $x = 1", DOC, &["--eval-all"])?;
    assert_eq!((out.as_str(), code), ("", 1), "{err}");
    assert!(err.contains("--eval-all"), "{err}");
    Ok(())
}
