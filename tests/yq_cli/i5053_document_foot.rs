//! #5053: the comments at the end of a document, which are the document's own foot, stay below the
//! result of a filter that keeps the document's node in yq: the entries operators, and a `sort`,
//! `reverse`, `unique` or `flatten` of the document itself.
//!
//! Every expected output was captured live from pinned `yq` v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `(document, flags, filter, expected output)`.
type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

const MAP: &str = "# h\n\na: 1\nb:\n  c: 2\n\n# F1\n# F2\n";
const SEQ: &str = "# h\n- k: 3\n# c\n- k: 1\n# F\n";

#[rustfmt::skip]
const KEPT: &[Row] = &[
    (MAP, &[], "with_entries(.)", "# h\n\na: 1\nb:\n  c: 2\n# F1\n# F2\n"),
    (MAP, &[], "with_entries(select(.key == \"a\"))", "# h\n\na: 1\n# F1\n# F2\n"),
    (MAP, &[], "with_entries(.key |= \"x\" + .)", "# h\n\nxa: 1\nxb:\n  c: 2\n# F1\n# F2\n"),
    (MAP, &[], "to_entries", "# h\n\n- key: a\n  value: 1\n- key: b\n  value:\n    c: 2\n# F1\n# F2\n"),
    (MAP, &[], "to_entries | from_entries", "# h\n\na: 1\nb:\n  c: 2\n# F1\n# F2\n"),
    (MAP, &[], "to_entries | reverse", "# h\n\n- key: b\n  value:\n    c: 2\n- key: a\n  value: 1\n# F1\n# F2\n"),
    (MAP, &[], "to_entries | del(.[0])", "# h\n\n- key: b\n  value:\n    c: 2\n# F1\n# F2\n"),
    (MAP, &[], ". | to_entries", "# h\n\n- key: a\n  value: 1\n- key: b\n  value:\n    c: 2\n# F1\n# F2\n"),
    (MAP, &[], "with_entries(.) | to_yaml", "# h\n\na: 1\nb:\n  c: 2\n# F1\n# F2\n\n"),
    ("a: 1\n\n# F\n", &[], "to_entries, 1", "- key: a\n  value: 1\n# F\n1\n"),
    (SEQ, &[], "reverse", "# h\n# c\n- k: 1\n- k: 3\n# F\n"),
    (SEQ, &[], "sort_by(.k)", "# h\n# c\n- k: 1\n- k: 3\n# F\n"),
    (SEQ, &[], "sort", "# h\n- k: 3\n# c\n- k: 1\n# F\n"),
    (SEQ, &[], "unique", "# h\n- k: 3\n# c\n- k: 1\n# F\n"),
    (SEQ, &[], "unique_by(.k)", "# h\n- k: 3\n# c\n- k: 1\n# F\n"),
    (SEQ, &[], "flatten", "# h\n- k: 3\n# c\n- k: 1\n# F\n"),
    (SEQ, &[], "to_entries", "# h\n- key: 0\n  value:\n    k: 3\n- key: 1\n  value:\n    # c\n    k: 1\n# F\n"),
    (SEQ, &[], "with_entries(.)", "# h\n0:\n  k: 3\n1:\n  # c\n  k: 1\n# F\n"),
    (SEQ, &[], "(reverse)", "# h\n# c\n- k: 1\n- k: 3\n# F\n"),
    (SEQ, &[], "reverse | to_yaml", "# h\n# c\n- k: 1\n- k: 3\n# F\n\n"),
    ("- key: b\n  value: 1 # l\n- key: a\n  value: 2\n# F\n", &[], "from_entries", "b: 1 # l\na: 2\n# F\n"),
    ("- key: b\n  value: 1 # l\n- key: a\n  value: 2\n# F\n", &[], "reverse", "- key: a\n  value: 2\n- key: b\n  value: 1 # l\n# F\n"),
    ("- - 1\n  - 2\n\n# F\n", &[], "flatten", "- 1\n- 2\n# F\n"),
    ("- - 1\n  - 2\n\n# F\n", &[], "flatten(1)", "- 1\n- 2\n# F\n"),
    ("- - 1\n  - 2\n\n# F\n", &[], "flatten(0)", "- - 1\n  - 2\n# F\n"),
    ("a:\n  b: 1\n\n# F1\n\n# F2\n", &[], "with_entries(.)", "a:\n  b: 1\n# F1\n\n# F2\n"),
    ("- 3\n- 1\n\n# F1\n\n# F2\n", &[], "sort", "- 1\n- 3\n# F1\n\n# F2\n"),
    ("- 3\n- 1\n# own\n\n# F\n", &[], "reverse", "- 1\n# own\n\n- 3\n# F\n"),
    ("- 3\n# own\n\n- 1\n\n# F\n", &[], "reverse", "- 1\n- 3\n# own\n# F\n"),
    ("a: 1\n# own\n\n# F\n", &[], "with_entries(.)", "a: 1\n# own\n# F\n"),
    ("- |+\n  x\n\n- z\n\n# F\n", &[], "reverse", "- z\n- |+\n  x\n\n# F\n"),
    ("- 4\r\n- 3\r\n\r\n# F\r\n# F2\r\n", &[], "reverse", "- 3\n- 4\n# F\n\n# F2\n"),
    ("a: 1\r\nb:\r\n  - 2\r\n\r\n# F\r\n", &[], "with_entries(.)", "a: 1\nb:\n  - 2\n# F\n"),
    ("\u{feff}- 4\n- 3\n\n# F\n", &[], "reverse", "- 3\n- 4\n# F\n"),
    ("\u{feff}- 4\n- 3\n\n# F\n", &[], "to_entries", "- key: 0\n  value: 4\n- key: 1\n  value: 3\n# F\n"),
    ("{a: 1} # lc\n# F\n", &[], "with_entries(.)", "a: 1\n# F\n"),
    ("[3, 1] # lc\n# F\n", &[], "reverse", "[1, 3] # lc\n# F\n"),
    ("[3, 1] # lc\n# F\n", &[], "flatten", "[3, 1] # lc\n# F\n"),
    ("{}\n# F\n", &[], "to_entries", "[]\n# F\n"),
    ("a: &x {q: 1}\nb: *x\n\n# F\n", &[], "with_entries(.)", "a: &x {q: 1}\nb: *x\n# F\n"),
    ("- 4\n- 3\n\n# F\n---\n- 2\n- 1\n\n# F2\n", &[], "reverse", "- 3\n- 4\n# F\n- 1\n- 2\n# F2\n"),
    ("- 4\n- 3\n\n# F\n---\n- 2\n- 1\n\n# F2\n", &[], "to_entries", "- key: 0\n  value: 4\n- key: 1\n  value: 3\n# F\n- key: 0\n  value: 2\n- key: 1\n  value: 1\n# F2\n"),
    ("a: 1\n# c\n---\n# h2\nb: 1\n\n# F2\n", &[], "with_entries(.)", "a: 1\n# c\n# h2\nb: 1\n# F2\n"),
    (MAP, &["-P"], "with_entries(.)", "# h\n\na: 1\nb:\n  c: 2\n# F1\n# F2\n"),
    (SEQ, &["-P"], "reverse", "# h\n# c\n- k: 1\n- k: 3\n# F\n"),
    (MAP, &["-I4"], "with_entries(.)", "# h\n\na: 1\nb:\n    c: 2\n# F1\n# F2\n"),
    (SEQ, &["-I4"], "reverse", "# h\n# c\n- k: 1\n- k: 3\n# F\n"),
    (MAP, &["-0"], "with_entries(.)", "# h\n\na: 1\nb:\n  c: 2\n# F1\n# F2\0"),
    (SEQ, &["-0"], "reverse", "# h\n# c\n- k: 1\n- k: 3\n# F\0"),
    (MAP, &["-o=props"], "with_entries(.)", "# h\n\na = 1\nb.c = 2\n"),
    (SEQ, &["-o=props"], "reverse", "# h\n0.k = 1\n1.k = 3\n"),
    (MAP, &["-o=json", "-I=0"], "with_entries(.)", "{\"a\":1,\"b\":{\"c\":2}}\n"),
    (SEQ, &["-o=json", "-I=0"], "reverse", "[{\"k\":1},{\"k\":3}]\n"),
    (MAP, &["-o=xml"], "with_entries(.)", "<!-- h\n-->\n<a>1</a>\n<b>\n  <c>2</c>\n</b><!-- F1\nF2 -->\n"),
    (MAP, &["-o=kyaml"], "with_entries(.)", "# h\n\n{\n  a: 1,\n  b: {\n    c: 2,\n  },\n}\n# F1\n# F2\n"),
    (SEQ, &["-o=kyaml"], "sort_by(.k)", "# h\n[\n  # c\n  {\n    k: 1,\n  },\n  {\n    k: 3,\n  },\n]\n# F\n"),
    (MAP, &["-C"], "with_entries(.)", "\x1b[90m# h\n\x1b[0m\n\x1b[36ma\x1b[0m:\x1b[95m 1\x1b[0m\n\x1b[95m\x1b[0m\x1b[36mb\x1b[0m:\x1b[36m\x1b[0m\n\x1b[36m  c\x1b[0m:\x1b[95m 2\x1b[0m\n\x1b[95m\x1b[0m\x1b[32m\x1b[90m# F1\x1b[0m\n\x1b[32m\x1b[0m\x1b[32m\x1b[0m\x1b[90m# F2\x1b[0m\x1b[0m\n"),
    ("- k: 3\n# c\n- k: 1\n# F\n", &["-C"], "reverse", "\x1b[90m# c\x1b[0m\n\x1b[90m\x1b[0m-\x1b[36m k\x1b[0m:\x1b[95m 1\x1b[0m\n\x1b[95m\x1b[0m-\x1b[36m k\x1b[0m:\x1b[95m 3\x1b[0m\n\x1b[95m\x1b[0m\x1b[32m\x1b[90m# F\x1b[0m\x1b[0m\n"),
];

/// Results that are new nodes in yq, or a part of the document.
#[rustfmt::skip]
const DROPPED: &[Row] = &[
    (MAP, &[], "to_entries | map(.)", "- key: a\n  value: 1\n- key: b\n  value:\n    c: 2\n"),
    (MAP, &[], "to_entries | .[0]", "key: a\nvalue: 1\n"),
    (MAP, &[], "keys", "- a\n- b\n"),
    (MAP, &[], ".b | to_entries", "- key: c\n  value: 2\n"),
    (SEQ, &[], "map(.)", "- k: 3\n# c\n- k: 1\n"),
    (SEQ, &[], "reverse | .[0]", "# c\nk: 1\n"),
    (SEQ, &[], ".[1:]", "# c\n- k: 1\n"),
    (SEQ, &[], "group_by(.k)", "- - k: 3\n- # c\n  - k: 1\n"),
    (SEQ, &[], "[.[]]", "- k: 3\n# c\n- k: 1\n"),
    (SEQ, &[], "reverse | length", "2\n"),
];

fn check(rows: &[Row]) -> Result<()> {
    for &(doc, flags, filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "{doc:?} {flags:?} {filter}"
        );
    }
    Ok(())
}

#[test]
fn a_result_that_keeps_the_document_node_keeps_its_foot_5053() -> Result<()> {
    check(KEPT)
}

#[test]
fn a_new_node_does_not_take_the_document_foot_5053() -> Result<()> {
    check(DROPPED)
}
