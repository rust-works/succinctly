//! #8193: `*=n` merges through an alias into its anchor. yq's `n` merge walks through the alias to
//! the anchor's own node, where the merge here wrote a copy at the alias and left the anchor (and
//! every other alias of it) without the new keys. Every row of `ROWS` was captured from yq v4.53.3;
//! `COPIES` pins the shapes that still differ.
use crate::{run_jq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const ONE: &str = "x: &x {p: 1}\nm: {a: *x, k: 1}\nn: *x\n";
const VALS: &str = "x: &x {p: 1, u: null, s: [1, 2]}\nm: {a: *x}\n";
const NULL: &str = "x: &x null\nm: {a: *x}\n";
const SCALAR: &str = "x: &x 5\nm: {a: *x}\n";
const CHAIN: &str = "y: &y {k: 1}\nx: &x {p: *y}\nm: {a: *x}\n";
const MERGE: &str = "y: &y {k: 1}\nx: &x {<<: *y, p: 1}\nm: {a: *x}\n";
const PAIR: &str = "x: &x {p: 1}\nm: {a: *x, b: *x}\nr: {a: {z: 1}}\n";
const LIST: &str = "x: &x {p: 1}\nl: [{a: *x}, {a: *x}]\ns: [*x, *x]\n";
const NODE: &str = "x: &x {p: 1}\nm: &m {a: *x}\no: *m\n";
const INSIDE: &str = "m: {x: &x {p: 1}, a: *x}\nn: {a: *x}\n";
const BLOCK: &str = "x: &x\n  p: 1 # c\nm:\n  a: *x\n  k: 1\n";
const TWICE: &str = "x: &x {c: &c {q: 1}, d: *c}\nm: {a: *x}\n";
const FOLLOW: &str = "x: &x {p: 1}\nm: {a: *x}\nn: *x\nw: {<<: *x, t: 1}\n";
const NESTED: &str = "x: &x {c: &c {q: 1}, p: 1}\nm: {a: *x}\no: *c\n";
const HELD: &str = "x: &x {p: 1}\nm: {a: *x, c: &c {q: 1}}\no: *c\n";
const J: &[&str] = &["-o=json", "-I=0"];

/// `(doc, filter, args, expected stdout)`.
#[rustfmt::skip]
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    (ONE, r#".m *=n {"a": {"z": 3}}"#, &[], "x: &x {p: 1, z: 3}\nm: {a: *x, k: 1}\nn: *x\n"),
    (ONE, r#".m *=n {"a": {"z": 3}}"#, J, "{\"x\":{\"p\":1,\"z\":3},\"m\":{\"a\":{\"p\":1,\"z\":3},\"k\":1},\"n\":{\"p\":1,\"z\":3}}\n"),
    (ONE, r#".m *=+n {"a": {"z": [3]}}"#, J, "{\"x\":{\"p\":1,\"z\":[3]},\"m\":{\"a\":{\"p\":1,\"z\":[3]},\"k\":1},\"n\":{\"p\":1,\"z\":[3]}}\n"),
    (ONE, r#".m *=nd {"a": {"z": 3}}"#, &[], "x: &x {p: 1, z: 3}\nm: {a: *x, k: 1}\nn: *x\n"),
    (ONE, r#".m *=nc {"a": {"z": 3}}"#, &[], "x: &x {p: 1, z: 3}\nm: {a: *x, k: 1}\nn: *x\n"),
    (ONE, r#".m *=?n {"a": {"z": 3}}"#, &[], "x: &x {p: 1}\nm: {a: *x, k: 1}\nn: *x\n"),
    (ONE, r#".m *=n {"a": {"p": 9}}"#, &[], "x: &x {p: 1}\nm: {a: *x, k: 1}\nn: *x\n"),
    (ONE, r#".m *=n {"a": 5, "b": 2}"#, &[], "x: &x {p: 1}\nm: {a: *x, k: 1, b: 2}\nn: *x\n"),
    (ONE, r#".m *=n {"a": {"z": .x.p + 1}}"#, &[], "x: &x {p: 1, z: 2}\nm: {a: *x, k: 1}\nn: *x\n"),
    (ONE, r#".m *=n {"a": {"z": 3}} | .x.z"#, J, "3\n"),
    (ONE, r#".m *=n {"a": {"z": 3}} | .m.a = 4"#, &[], "x: &x {p: 1, z: 3}\nm: {a: 4, k: 1}\nn: *x\n"),
    (ONE, r#".m *=n {"a": {"z": 3}} | .x.p = 8"#, &[], "x: &x {p: 8, z: 3}\nm: {a: *x, k: 1}\nn: *x\n"),
    (ONE, r#".x.p = 7 | .m *=n {"a": {"z": 3}}"#, &[], "x: &x {p: 7, z: 3}\nm: {a: *x, k: 1}\nn: *x\n"),
    (ONE, r#".m.a = 4 | .m *=n {"a": {"z": 3}}"#, &[], "x: &x {p: 1}\nm: {a: 4, k: 1}\nn: *x\n"),
    (ONE, r#".m *=n {"a": {"z": 3}} | .m *=n {"a": {"z": 4, "w": 5}}"#, &[], "x: &x {p: 1, z: 3, w: 5}\nm: {a: *x, k: 1}\nn: *x\n"),
    (ONE, r#".m *=n {"a": {"z": 3}} | .m *= {"a": {"q": 5}}"#, &[], "x: &x {p: 1, z: 3}\nm: {a: {q: 5}, k: 1}\nn: *x\n"),
    (VALS, r#".m *=n {"a": {"p": 9, "u": 5, "s": [7], "z": {"y": 1}}}"#, J, "{\"x\":{\"p\":1,\"u\":5,\"s\":[1,2],\"z\":{\"y\":1}},\"m\":{\"a\":{\"p\":1,\"u\":5,\"s\":[1,2],\"z\":{\"y\":1}}}}\n"),
    (VALS, r#".m *=n {"a": {"u": {"k": 1}}}"#, &[], "x: &x {p: 1, u: {k: 1}, s: [1, 2]}\nm: {a: *x}\n"),
    (VALS, r#".m *=nd {"a": {"s": [7, 8, 9]}}"#, J, "{\"x\":{\"p\":1,\"u\":null,\"s\":[1,2,9]},\"m\":{\"a\":{\"p\":1,\"u\":null,\"s\":[1,2,9]}}}\n"),
    (VALS, r#".m *=?n {"a": {"u": 5, "z": 1}}"#, &[], "x: &x {p: 1, u: 5, s: [1, 2]}\nm: {a: *x}\n"),
    (VALS, r#".m *=n+ {"a": {"s": [7], "z": 1}}"#, J, "{\"x\":{\"p\":1,\"u\":null,\"s\":[1,2],\"z\":1},\"m\":{\"a\":{\"p\":1,\"u\":null,\"s\":[1,2],\"z\":1}}}\n"),
    (NULL, r#".m *=n {"a": {"z": 3}}"#, J, "{\"x\":{\"z\":3},\"m\":{\"a\":{\"z\":3}}}\n"),
    (NULL, r#".m *=nd {"a": [3]}"#, J, "{\"x\":[3],\"m\":{\"a\":[3]}}\n"),
    (SCALAR, r#".m *=n {"a": {"z": 3}}"#, &[], "x: &x 5\nm: {a: *x}\n"),
    (PAIR, r#".m *=n {"a": {"z": 5}, "b": {"z": 6, "y": 7}}"#, &[], "x: &x {p: 1, z: 5, y: 7}\nm: {a: *x, b: *x}\nr: {a: {z: 1}}\n"),
    (PAIR, ".m *=n .r", &[], "x: &x {p: 1, z: 1}\nm: {a: *x, b: *x}\nr: {a: {z: 1}}\n"),
    (PAIR, r#"(.m, .r) *=n {"a": {"w": 5}}"#, &[], "x: &x {p: 1, w: 5}\nm: {a: *x, b: *x}\nr: {a: {z: 1, w: 5}}\n"),
    (LIST, r#".l[] *=n {"a": {"z": 5}}"#, &[], "x: &x {p: 1, z: 5}\nl: [{a: *x}, {a: *x}]\ns: [*x, *x]\n"),
    (LIST, r#".l *=nd [{"a": {"z": 5}}, {"a": {"w": 6}}]"#, &[], "x: &x {p: 1, z: 5, w: 6}\nl: [{a: *x}, {a: *x}]\ns: [*x, *x]\n"),
    (LIST, r#".s *=nd [{"z": 5}, {"w": 6}]"#, &[], "x: &x {p: 1, z: 5, w: 6}\nl: [{a: *x}, {a: *x}]\ns: [*x, *x]\n"),
    (NODE, r#".m *=n {"a": {"z": 5}}"#, &[], "x: &x {p: 1, z: 5}\nm: &m {a: *x}\no: *m\n"),
    (FOLLOW, r#".m *=n {"a": {"z": 5}}"#, J, "{\"x\":{\"p\":1,\"z\":5},\"m\":{\"a\":{\"p\":1,\"z\":5}},\"n\":{\"p\":1,\"z\":5},\"w\":{\"p\":1,\"z\":5,\"t\":1}}\n"),
    (FOLLOW, r#".m *=n {"a": {"z": 5}} | .x.p = 9"#, J, "{\"x\":{\"p\":9,\"z\":5},\"m\":{\"a\":{\"p\":9,\"z\":5}},\"n\":{\"p\":9,\"z\":5},\"w\":{\"p\":9,\"z\":5,\"t\":1}}\n"),
    (FOLLOW, r#".m *=n {"a": {"z": 5}} | .n.p = 9"#, J, "{\"x\":{\"p\":9,\"z\":5},\"m\":{\"a\":{\"p\":9,\"z\":5}},\"n\":{\"p\":9,\"z\":5},\"w\":{\"p\":9,\"z\":5,\"t\":1}}\n"),
    (FOLLOW, r#".m *=n {"a": {"z": 5}} | .m.a.p = 9"#, J, "{\"x\":{\"p\":9,\"z\":5},\"m\":{\"a\":{\"p\":9,\"z\":5}},\"n\":{\"p\":9,\"z\":5},\"w\":{\"p\":9,\"z\":5,\"t\":1}}\n"),
    (FOLLOW, r#".m *=n {"a": {"z": 5}} | .n.z = 8"#, J, "{\"x\":{\"p\":1,\"z\":8},\"m\":{\"a\":{\"p\":1,\"z\":8}},\"n\":{\"p\":1,\"z\":8},\"w\":{\"p\":1,\"z\":8,\"t\":1}}\n"),
    (FOLLOW, r#".m *=n {"a": {"z": 5}} | .x.z = 8"#, J, "{\"x\":{\"p\":1,\"z\":8},\"m\":{\"a\":{\"p\":1,\"z\":8}},\"n\":{\"p\":1,\"z\":8},\"w\":{\"p\":1,\"z\":8,\"t\":1}}\n"),
    (FOLLOW, r#".m *=n {"a": {"z": 5}} | .x = {"p": 7}"#, J, "{\"x\":{\"p\":7},\"m\":{\"a\":{\"p\":7}},\"n\":{\"p\":7},\"w\":{\"p\":7,\"t\":1}}\n"),
    (FOLLOW, r#".m *=n {"a": {"z": 5}} | .w.p = 6"#, J, "{\"x\":{\"p\":6,\"z\":5},\"m\":{\"a\":{\"p\":6,\"z\":5}},\"n\":{\"p\":6,\"z\":5},\"w\":{\"p\":6,\"z\":5,\"t\":1}}\n"),
    (FOLLOW, r#".m *=n {"a": {"z": 5}} | .w.z = 6"#, J, "{\"x\":{\"p\":1,\"z\":6},\"m\":{\"a\":{\"p\":1,\"z\":6}},\"n\":{\"p\":1,\"z\":6},\"w\":{\"p\":1,\"z\":6,\"t\":1}}\n"),
    (FOLLOW, r#".m *=n {"a": {"z": 5}} | del(.n.z)"#, J, "{\"x\":{\"p\":1},\"m\":{\"a\":{\"p\":1}},\"n\":{\"p\":1},\"w\":{\"p\":1,\"t\":1}}\n"),
    (FOLLOW, r#".m *=n {"a": {"z": 5}} | .n = 4"#, J, "{\"x\":{\"p\":1,\"z\":5},\"m\":{\"a\":{\"p\":1,\"z\":5}},\"n\":4,\"w\":{\"p\":1,\"z\":5,\"t\":1}}\n"),
    (FOLLOW, r#".m *=n {"a": {"z": 5}} | .x.y = {"q": 1} | .n.y.q = 2"#, J, "{\"x\":{\"p\":1,\"z\":5,\"y\":{\"q\":2}},\"m\":{\"a\":{\"p\":1,\"z\":5,\"y\":{\"q\":2}}},\"n\":{\"p\":1,\"z\":5,\"y\":{\"q\":2}},\"w\":{\"p\":1,\"z\":5,\"y\":{\"q\":2},\"t\":1}}\n"),
    (FOLLOW, r#".m *=n {"a": {"z": 5}} | .m = {"b": 1}"#, J, "{\"x\":{\"p\":1,\"z\":5},\"m\":{\"b\":1},\"n\":{\"p\":1,\"z\":5},\"w\":{\"p\":1,\"z\":5,\"t\":1}}\n"),
    (NESTED, r#".m *=n {"a": {"z": 5}} | .x.c.q = 9 | .o"#, J, "{\"q\":9}\n"),
    (NESTED, r#".m *=n {"a": {"z": 5}} | .o.q = 9 | .x.c"#, J, "{\"q\":9}\n"),
    (NESTED, r#".m *=n {"a": {"z": 5}} | .m"#, J, "{\"a\":{\"c\":{\"q\":1},\"p\":1,\"z\":5}}\n"),
    (HELD, r#".m *=n {"a": {"z": 5}} | .o.q = 9 | .m.c"#, J, "{\"q\":1}\n"),
    (HELD, r#".m *=n {"a": {"z": 5}} | .m.c.q = 9 | .o"#, J, "{\"q\":1}\n"),
    (HELD, r#".m *=n {"a": {"z": 5}} | .m"#, J, "{\"a\":{\"p\":1,\"z\":5},\"c\":{\"q\":1}}\n"),
    (BLOCK, r#".m *=n {"a": {"z": 3}}"#, &[], "x: &x\n  p: 1 # c\n  z: 3\nm:\n  a: *x\n  k: 1\n"),
    (INSIDE, r#".n *=n {"a": {"z": 5}}"#, &[], "m: {x: &x {p: 1, z: 5}, a: *x}\nn: {a: *x}\n"),
    (INSIDE, r#".m *=n {"b": 5}"#, J, "{\"m\":{\"x\":{\"p\":1},\"a\":{\"p\":1},\"b\":5},\"n\":{\"a\":{\"p\":1}}}\n"),
];

/// `(doc, filter, JSON output)`: shapes that still merge into a copy, each with what yq answers.
#[rustfmt::skip]
const COPIES: &[(&str, &str, &str)] = &[
    // yq: `{"y":{"k":1,"t":1},"x":{"p":{"k":1,"t":1}},"m":{"a":{"p":{"k":1,"t":1}}}}`
    (CHAIN, r#".m *=n {"a": {"p": {"t": 1}}}"#, "{\"y\":{\"k\":1},\"x\":{\"p\":{\"k\":1}},\"m\":{\"a\":{\"p\":{\"k\":1,\"t\":1}}}}\n"),
    // yq: `{"y":{"k":1},"x":{"p":{"k":1},"z":2},"m":{"a":{"p":{"k":1},"z":2}}}`
    (CHAIN, r#".m *=n {"a": {"z": 2}}"#, "{\"y\":{\"k\":1},\"x\":{\"p\":{\"k\":1}},\"m\":{\"a\":{\"p\":{\"k\":1},\"z\":2}}}\n"),
    // yq: `{"y":{"k":1},"x":{"k":1,"p":1,"z":5},"m":{"a":{"k":1,"p":1,"z":5}}}`
    (MERGE, r#".m *=n {"a": {"z": 5}}"#, "{\"y\":{\"k\":1},\"x\":{\"k\":1,\"p\":1},\"m\":{\"a\":{\"k\":1,\"p\":1,\"z\":5}}}\n"),
    // yq: `{"y":{"k":1},"x":{"p":1,"k":5},"m":{"a":{"p":1,"k":5}}}`
    (MERGE, r#".m *=n {"a": {"k": 5}}"#, "{\"y\":{\"k\":1},\"x\":{\"k\":1,\"p\":1},\"m\":{\"a\":{\"k\":1,\"p\":1}}}\n"),
    // yq: `{"x":{"c":{"q":1,"z":5},"d":{"q":1,"z":5}},"m":{"a":{"c":{"q":1,"z":5},"d":{"q":1,"z":5}}}}`
    (TWICE, r#".m *=n {"a": {"d": {"z": 5}}}"#, "{\"x\":{\"c\":{\"q\":1},\"d\":{\"q\":1}},\"m\":{\"a\":{\"c\":{\"q\":1},\"d\":{\"q\":1,\"z\":5}}}}\n"),
    // yq: `{"x":{"c":{"q":1},"p":1,"z":5},"m":{"a":{"c":{"q":1},"p":1,"z":5}},"o":{"q":1}}`
    (NESTED, r#".m *=n {"a": {"z": 5}}"#, "{\"x\":{\"c\":{\"q\":1},\"p\":1},\"m\":{\"a\":{\"c\":{\"q\":1},\"p\":1,\"z\":5}},\"o\":{\"q\":1}}\n"),
    // yq: `{"x":{"p":1,"z":5},"m":{"a":{"p":1,"z":5},"c":{"q":1}},"o":{"q":1}}`
    (HELD, r#".m *=n {"a": {"z": 5}}"#, "{\"x\":{\"p\":1},\"m\":{\"a\":{\"p\":1,\"z\":5},\"c\":{\"q\":1}},\"o\":{\"q\":1}}\n"),
];

#[test]
fn an_only_new_merge_writes_through_an_alias_into_its_anchor_8193() -> Result<()> {
    for &(doc, filter, args, expected) in ROWS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}: {err}");
    }
    Ok(())
}

/// An anchor that holds an anchor, an alias or a `<<`, or a target that holds an anchor, would lose
/// or gain sharing if the merge went into the anchor, so the copy is kept as before.
#[test]
fn a_merge_over_a_shared_shape_keeps_the_copy_8193() -> Result<()> {
    for &(doc, filter, expected) in COPIES {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, J)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}: {err}");
    }
    Ok(())
}

/// More anchors than one merge writes into keep the copies, and lose no key.
#[test]
fn a_merge_over_many_anchors_keeps_copies_8193() -> Result<()> {
    let (mut doc, mut aliases, mut rhs) = (String::new(), Vec::new(), Vec::new());
    for i in 0..9 {
        doc.push_str(&format!("x{i}: &x{i} {{p: 1}}\n"));
        aliases.push(format!("a{i}: *x{i}"));
        rhs.push(format!("\"a{i}\": {{\"z\": 3}}"));
    }
    doc.push_str(&format!("m: {{{}}}\n", aliases.join(", ")));
    let filter = format!(".m *=n {{{}}} | [.x0, .m.a8]", rhs.join(", "));
    let (out, err, code) = run_yq_stdin_with_stderr(&filter, &doc, J)?;
    assert_eq!(
        (out.as_str(), code),
        ("[{\"p\":1},{\"p\":1,\"z\":3}]\n", 0),
        "{err}"
    );
    Ok(())
}

/// `succinctly jq` has no such flag, and its plain merge is unchanged.
#[test]
fn jq_merge_is_unchanged_8193() -> Result<()> {
    let (out, code) = run_jq_stdin(
        r#".m *= {"a": {"z": 3}}"#,
        r#"{"m": {"a": {"p": 1}}}"#,
        &["-c"],
    )?;
    assert_eq!(
        (out.as_str(), code),
        ("{\"m\":{\"a\":{\"p\":1,\"z\":3}}}\n", 0)
    );
    Ok(())
}
