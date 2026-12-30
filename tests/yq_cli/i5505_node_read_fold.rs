//! #5505: an `ireduce` that reads its loop variable only at its node (`$n | tag`, `$n | path`,
//! `$n | select(tag == "!!int")`) copies none of the nodes its source finds. Each was copied with
//! its whole subtree, which is quadratic in the depth and exponential over nested aliases.
//!
//! Expected output captured from yq v4.53.3. The rows pin that leaving the node out changes no
//! answer: every kind of node and read, several reads, an empty source, several INIT outputs, a
//! fold in a fold and in a write, and an UPDATE that reads the variable itself as well. That the
//! node is not copied shows in the document nested past the depth a copy is refused at.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "a: &k {p: 1, q: [2, 3]}
b: *k
c:
  <<: *k
  z: 5
d: !foo [1]
e: hi
f: 2001-01-01
";

/// `(program, stdout)`.
const ROWS: &[(&str, &str)] = &[
    (
        r#"[.. as $n ireduce (""; . + ($n | tag) + " ")] | .[0]"#,
        "!!map !!map !!int !!seq !!int !!int  !!map  !!int !foo !!int !!str !!timestamp \n",
    ),
    (
        r#".. as $n ireduce (""; . + ($n | kind) + " ")"#,
        "map map scalar seq scalar scalar alias map alias scalar seq scalar scalar scalar \n",
    ),
    (".. as $n ireduce (0; . + ($n | tag | length))", "65\n"),
    (".. as $n ireduce (0; . + ($n | path | length))", "22\n"),
    (
        r#".. as $n ireduce (0; . + ($n | select(tag == "!!int")))"#,
        "12\n",
    ),
    (
        r#"... as $n ireduce (0; . + ($n | select(tag == "!!int") | . * 10))"#,
        "120\n",
    ),
    (
        r#".. as $n ireduce ([]; . + ($n | select(kind == "seq")))"#,
        "- 2\n- 3\n- 1\n",
    ),
    (
        r#".[] as $n ireduce (""; . + ($n | anchor) + ($n | alias) + ",")"#,
        "k,k,,,hi,2001-01-01,\n",
    ),
    (
        r#".[] as $n ireduce (""; . + ($n | tag) + ($n | key))"#,
        "!!mapab!!mapc!food!!stre!!timestampf\n",
    ),
    (
        ".a[] as $n ireduce ([]; . + [$n | parent | key])",
        "- a\n- a\n",
    ),
    (
        ".[] as $n ireduce ((0, 100); . + ($n | tag | length))",
        "30\n130\n",
    ),
    (".zz[] as $n ireduce (7; $n | tag)", "7\n"),
    (".zz as $n ireduce (7; $n | tag)", "!!null\n"),
    ("select(false) as $n ireduce (7; $n | tag)", "7\n"),
    (
        r#"(.a, .d) as $n ireduce (""; . + ($n | tag))"#,
        "!!map!foo\n",
    ),
    (".a | (.[] as $n ireduce (0; $n | key)) | path", "- a\n- q\n"),
    (
        ".a as $a | .[] as $n ireduce (0; . + ($n | tag | length) + ($a | length))",
        "42\n",
    ),
    (
        ".a[] as $a ireduce (0; . + ($a | .. as $n ireduce (0; . + ($n | tag | length))))",
        "20\n",
    ),
    (
        ".e = (.[] as $n ireduce (0; . + ($n | key | length)))",
        "a: &k {p: 1, q: [2, 3]}\nb: *k\nc:\n  !!merge <<: *k\n  z: 5\nd: !foo [1]\ne: 6\nf: 2001-01-01\n",
    ),
    // `$n` is read itself as well, so it is still the node's value.
    (
        ".a[] as $n ireduce (0; . + ($n | tag | length) + ($n | length))",
        "13\n",
    ),
];

#[test]
fn test_a_fold_that_reads_only_its_node_matches_yq_5505() -> Result<()> {
    for (program, want) in ROWS {
        let (out, code) = run_yq_stdin(program, DOC, &[])?;
        assert_eq!((out.as_str(), code), (*want, 0), "{program}");
    }
    Ok(())
}

/// Mappings 300 deep, where a copy of the document is refused past 256.
#[test]
fn test_a_fold_that_reads_only_its_node_over_a_deep_document_matches_yq_5505() -> Result<()> {
    let mut doc = String::new();
    for level in 0..300 {
        doc.push_str(&format!("{}k:\n", " ".repeat(level)));
    }
    doc.push_str(&format!("{}v: 1\n", " ".repeat(300)));
    for (program, want) in [
        (".. as $n ireduce (0; . + ($n | tag | length))", "1510\n"),
        (
            r#".. as $n ireduce (0; . + ($n | select(tag == "!!int")))"#,
            "1\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(program, &doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{program}");
    }
    Ok(())
}

/// Four levels of ten aliases over a list of ten: a value of 100,000 numbers for `l4` written out.
#[test]
fn test_a_fold_that_reads_only_its_node_over_nested_aliases_matches_yq_5505() -> Result<()> {
    let mut doc = String::from("l0: &l0 [1, 2, 3, 4, 5, 6, 7, 8, 9, 0]\n");
    for level in 1..5 {
        let below = format!("*l{}", level - 1);
        let items = vec![below; 10].join(", ");
        doc.push_str(&format!("l{level}: &l{level} [{items}]\n"));
    }
    for (program, want) in [
        (".. as $n ireduce (0; . + ($n | tag | length))", "80\n"),
        (".. as $n ireduce (0; . + ($n | path | length))", "105\n"),
    ] {
        let (out, code) = run_yq_stdin(program, &doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{program}");
    }
    Ok(())
}
