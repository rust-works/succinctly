//! #8444 (part C2, step 2b): a slice that is the whole query (`.a[1:]`, `.a[:-1]`,
//! `.a[(length - 2):]`, `.[1:]`) is printed from the element nodes it covers, through the writer
//! `.a` prints a sequence with, where it was copied and the elements' presentation replayed onto
//! the copy (#5429). Each element keeps its comments, tag, anchor, quoting and flow style, and the
//! comments the copy dropped now print as yq prints them: a foot comment on an element (`# f0`)
//! and the sequence's foot comment when the slice reaches the last element (`# foot a`).
//! The rows of the first test were captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// Head, line and foot comments on the elements of a block sequence.
const COMMENTS: &str = "# doc head\na:\n  # h0\n  - x0 # l0\n  # f0\n\n  # h1\n  - x1 # l1\n  # h2\n  - k: v # l2\n    j: w\n  # h3\n  - [p, q] # l3\n  # foot a\n# doc foot\n";
/// A sequence whose first element has a head comment and whose last is followed by a foot one.
const DOC_COMMENTS: &str = "# doc head\na: # a line\n  # seq head\n  - 1 # one\n  - 2 # two\n\n  # between\n  - 3\n  # foot\n# doc foot\n";
/// Comments, an anchor and its alias, flow collections, a tag and a block scalar under `a`.
const RICH: &str = "a:\n  - id: 0 # c0\n    b: \"x0\"\n  # head of 1\n  - id: &one 1 # c1\n    b: 'x1'\n  - {id: 2, b: x2} # c2\n  - *one\n  - [5, 6] # c4\n  - !!str 7 # tagged\n  - |\n    literal\n    block\n  - \"quoted\" # dq\n  # foot of a\n";
/// A flow sequence holding a quoted string, a flow mapping and a flow sequence.
const FLOW: &str = "a: [1, \"two\", {k: v}, [3], 'four'] # flow\nb: 2\n";
/// Merge keys, one naming an anchor before `a` and one naming an element of `a`.
const MERGE: &str =
    "base: &b {p: 1}\na:\n  - <<: *b\n    q: 2\n  - &m {r: 3}\n  - <<: *m\n    s: 4\n  - *b\n";
/// Elements whose value sits below a bare `-`, one with a comment on the dash.
const BARE: &str = "a:\n  -\n    k: v # on k\n  - # dash comment\n    p: q\n  -\n  - 4\n";
/// A document that is a sequence, with comments above and below it.
const ROOT: &str = "# doc head\n- 1 # one\n# h2\n- 2\n- 3\n# doc foot\n";

#[test]
fn printing_a_slice_prints_its_element_nodes_as_yq_does_8444() -> Result<()> {
    let rows: [(&str, &str, &[&str], &str); 16] = [
        (COMMENTS, ".a[:-1]", &[], "# h0\n- x0 # l0\n# f0\n\n# h1\n- x1 # l1\n# h2\n- k: v # l2\n  j: w\n"),
        (COMMENTS, ".a[1:]", &[], "# h1\n- x1 # l1\n# h2\n- k: v # l2\n  j: w\n# h3\n- [p, q] # l3\n# foot a\n"),
        (COMMENTS, ".a[:1]", &[], "# h0\n- x0 # l0\n# f0\n"),
        (COMMENTS, ".a[(length - 2):]", &[], "# h2\n- k: v # l2\n  j: w\n# h3\n- [p, q] # l3\n# foot a\n"),
        (DOC_COMMENTS, ".a[1:]", &[], "- 2 # two\n# between\n- 3\n# foot\n"),
        (DOC_COMMENTS, ".a[0:]", &[], "# seq head\n- 1 # one\n- 2 # two\n# between\n- 3\n# foot\n"),
        (RICH, ".a[1:]", &[], "# head of 1\n- id: &one 1 # c1\n  b: 'x1'\n- {id: 2, b: x2} # c2\n- *one\n- [5, 6] # c4\n- !!str 7 # tagged\n- |\n  literal\n  block\n- \"quoted\" # dq\n# foot of a\n"),
        (RICH, ".a[(length - 2):]", &[], "- |\n  literal\n  block\n- \"quoted\" # dq\n# foot of a\n"),
        (RICH, ".a | .[1:3]", &[], "# head of 1\n- id: &one 1 # c1\n  b: 'x1'\n- {id: 2, b: x2} # c2\n"),
        (FLOW, ".a[1:]", &[], "- \"two\"\n- {k: v}\n- [3]\n- 'four'\n"),
        (MERGE, ".a[1:-1]", &[], "- &m {r: 3}\n- !!merge <<: *m\n  s: 4\n"),
        (BARE, ".a[1:]", &[], "- # dash comment\n  p: q\n-\n- 4\n"),
        (ROOT, ".[1:]", &[], "# h2\n- 2\n- 3\n# doc foot\n"),
        (RICH, ".a[1:]", &["-o=json", "-I=0"], "[{\"id\":1,\"b\":\"x1\"},{\"id\":2,\"b\":\"x2\"},1,[5,6],\"7\",\"literal\\nblock\\n\",\"quoted\"]\n"),
        (FLOW, ".a[1:]", &["-o=json"], "[\n  \"two\",\n  {\n    \"k\": \"v\"\n  },\n  [\n    3\n  ],\n  \"four\"\n]\n"),
        // A slice the evaluator does not read as nodes is printed as before: yq slices an
        // alias node's own content, which is empty (#7111).
        ("x: &s [1, 2, 3]\na: *s\n", ".a[1:]", &[], "[]\n"),
    ];
    for (doc, filter, args, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, "", 0),
            "{filter} {args:?}"
        );
    }
    Ok(())
}

/// An alias whose anchor lies before the slice is written as the node it names, in flow style,
/// where yq writes `*one`/`*b`, which neither tool can read back (rule 4(a) in
/// `docs/compliance/yq/limitations.md`, #8492); one whose anchor the slice holds stays an alias. A
/// copied node that holds aliases itself is written once with an anchor, under a name no node of
/// the slice declares (`x__1` where the slice re-declares `&x`), so a chain stays linear. Each
/// output reads back, in both tools, to the value `-o=json` prints.
#[test]
fn a_slice_writes_an_alias_whose_anchor_it_does_not_hold_as_the_node_8444() -> Result<()> {
    let redeclared = "b: &b v\nx: &x [*b, *b]\na:\n  - 0\n  - *x\n  - &x y\n  - *x\n  - [*b, *x]\n";
    let chain = "x0: &x0 v\nx1: &x1 [*x0, *x0]\nx2: &x2 [*x1, *x1]\na:\n  - *x2\n  - &x0 w\n  - *x0\n  - *x1\n";
    for (doc, filter, out, json) in [
        (RICH, ".a[3:]", "- 1\n- [5, 6] # c4\n- !!str 7 # tagged\n- |\n  literal\n  block\n- \"quoted\" # dq\n# foot of a\n", "[1,[5,6],\"7\",\"literal\\nblock\\n\",\"quoted\"]\n"),
        (MERGE, ".a[1:]", "- &m {r: 3}\n- !!merge <<: *m\n  s: 4\n- {p: 1}\n", "[{\"r\":3},{\"r\":3,\"s\":4},{\"p\":1}]\n"),
        (MERGE, ".a[:2]", "- p: 1\n  q: 2\n- &m {r: 3}\n", "[{\"p\":1,\"q\":2},{\"r\":3}]\n"),
        (redeclared, ".a[1:]", "- &x__1 [v, v]\n- &x y\n- *x\n- [v, *x]\n", "[[\"v\",\"v\"],\"y\",\"y\",[\"v\",\"y\"]]\n"),
        (chain, ".a[1:]", "- &x0 w\n- *x0\n- &x1 [v, v]\n", "[\"w\",\"w\",[\"v\",\"v\"]]\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((stdout.as_str(), stderr.as_str(), code), (out, "", 0), "{filter}");
        let (value, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((value.as_str(), stderr.as_str(), code), (json, "", 0), "{filter} -o=json");
        let (read_back, stderr, code) = run_yq_stdin_with_stderr(".", &stdout, &["-o=json", "-I=0"])?;
        assert_eq!((read_back.as_str(), stderr.as_str(), code), (json, "", 0), "{filter} read back");
    }
    Ok(())
}

/// Under `-o=json` a slice whose element yq's JSON encoder refuses prints nothing of the slice and
/// stops, as yq does: the sequence is written whole or not at all. An integer past 64 bits is
/// refused with yq's own error, where the copy printed it as the float `9223372036854776000.0`.
#[test]
fn a_slice_yq_cannot_write_as_json_prints_nothing_8444() -> Result<()> {
    let parse_int = "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseInt: parsing \"9223372036854775808\": value out of range\n";
    let parse_float = "Error: json: error calling MarshalJSON for type *yqlib.CandidateNode: json: error calling MarshalJSON for type *yqlib.CandidateNode: strconv.ParseFloat: parsing \".inf\": invalid syntax\n";
    for (doc, filter, err) in [
        ("a: [1, 9223372036854775808, 2]\n", ".a[1:]", parse_int),
        ("a: [1, .inf, 3]\n---\na: [4, 5]\n", ".a[1:]", parse_float),
        ("a: [1, .inf, 3]\n---\na: [4, 5]\n", ".a[:-1]", parse_float),
    ] {
        for args in [&["-o=json", "-I=0"][..], &["-o=json"][..]] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
            assert_eq!(
                (stdout.as_str(), stderr.as_str(), code),
                ("", err, 1),
                "{filter} {args:?}"
            );
        }
    }
    Ok(())
}

/// `-o=json` raises yq's error for `filter` over `doc`, naming `tag`. A streamed result may have
/// written the elements before the refused one.
fn assert_refused(filter: &str, doc: &str, tag: &str) -> Result<()> {
    let (_, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
    assert_eq!(code, 1, "{filter} -o=json");
    let want = format!("of maps, but got sequence containing {tag}");
    assert!(stderr.contains(&want), "{filter} -o=json: {stderr}");
    Ok(())
}

/// A `<<` whose alias names a node that is not a mapping merges nothing (#8444, review of #8509).
/// yq v4.53.3 prints the entry as written (`!!merge <<: *o`) and refuses `-o=json` with `can only
/// use merge anchors with maps (!!map) or sequences (!!seq) of maps, but got sequence containing
/// !!int` (`!!seq` for a sequence), as `-o=json` does here since #8510. The anchor lies outside
/// each YAML result, so the entry is written as the node `*o` names (rule 4(a), #8492), where it was
/// dropped. yq reads that YAML back as a `<<` written in place, which its JSON leaves out
/// (`{"z":3}`).
#[test]
fn a_merge_of_a_node_that_is_not_a_mapping_keeps_its_entry_in_yaml_8444() -> Result<()> {
    for (anchored, node, tag) in [
        ("5", "5", "!!int"),
        ("[1, 2]", "[1, 2]", "!!seq"),
        ("[{p: 1}, 2]", "[{p: 1}, 2]", "!!seq"),
    ] {
        let doc = format!("o: &o {anchored}\na:\n  - 0\n  - <<: *o\n    z: 3\n");
        for (filter, out, value) in [
            (
                ".a",
                format!("- 0\n- !!merge <<: {node}\n  z: 3\n"),
                "[0,{\"z\":3}]\n",
            ),
            (
                ".a[1:]",
                format!("- !!merge <<: {node}\n  z: 3\n"),
                "[{\"z\":3}]\n",
            ),
            (
                ".a[1]",
                format!("!!merge <<: {node}\nz: 3\n"),
                "{\"z\":3}\n",
            ),
        ] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, &doc, &[])?;
            assert_eq!(
                (stdout.as_str(), stderr.as_str(), code),
                (out.as_str(), "", 0),
                "{anchored} {filter}"
            );
            assert_refused(filter, &doc, tag)?;
            // The YAML output read back prints the same JSON, as it does in yq.
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", &out, &["-o=json", "-I=0"])?;
            assert_eq!(
                (stdout.as_str(), stderr.as_str(), code),
                (value, "", 0),
                "{anchored} {filter} read back"
            );
        }
    }
    Ok(())
}

/// A `<<` sequence of aliases that names a mapping and a scalar (#8444, review of #8509). yq v4.53.3
/// prints `!!merge <<: [*m, *n]` and refuses `-o=json` with `... but got sequence containing !!int`
/// as `-o=json` does here since #8510. The YAML writers keep the entry, written as the nodes the
/// aliases name, and that YAML read back has the whole `<<` left out of its JSON (`{"z":3}`), as in
/// yq.
#[test]
fn a_merge_sequence_naming_a_scalar_keeps_its_entry_in_yaml_8444() -> Result<()> {
    let doc = "m: &m {p: 1}\nn: &n 5\na:\n  - 0\n  - <<: [*m, *n]\n    z: 3\n";
    for (filter, out, value) in [
        (
            ".a",
            "- 0\n- !!merge <<: [{p: 1}, 5]\n  z: 3\n",
            "[0,{\"z\":3}]\n",
        ),
        (
            ".a[1:]",
            "- !!merge <<: [{p: 1}, 5]\n  z: 3\n",
            "[{\"z\":3}]\n",
        ),
        (".a[1]", "!!merge <<: [{p: 1}, 5]\nz: 3\n", "{\"z\":3}\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, "", 0),
            "{filter}"
        );
        assert_refused(filter, doc, "!!int")?;
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", out, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (value, "", 0),
            "{filter} read back"
        );
    }
    Ok(())
}
