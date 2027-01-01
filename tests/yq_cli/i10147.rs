//! #10147: a document that `. = {"R": .}` or `. |= [.a, .b]` builds from its own nodes keeps their
//! tags, quoting, styles, comments and anchors (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "p: \"2024-01-02\"\nr: !Ref X\nl: [1, 2]\n";
const BODY: &str = "  p: \"2024-01-02\"\n  r: !Ref X\n  l: [1, 2]\n";
const FLOW: &str = "p: {a: \"1\"}\nq: !t 2\n";
const STAGED: &str = "p: !t 1\nl: !u [1, \"2\"]\n";

/// Runs each filter on its document and expects yq's output.
fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(doc, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} over {doc}");
    }
    Ok(())
}

#[test]
fn a_wrapped_document_keeps_its_presentation_10147() -> Result<()> {
    let wrapped = format!("R:\n{BODY}");
    let after_one = format!("v: 1\n{wrapped}");
    let before_one = format!("{wrapped}q: \"2024-01-02\"\n");
    let listed = format!("-{}", &BODY[1..]);
    check(&[
        (DOC, ". = {\"R\": .}", wrapped.as_str()),
        (DOC, "(.) = {\"R\": (.)}", wrapped.as_str()),
        (DOC, ". |= {\"R\": .}", wrapped.as_str()),
        (DOC, ". = {\"v\": 1, \"R\": .}", after_one.as_str()),
        (DOC, ". = {\"R\": ., \"q\": .p}", before_one.as_str()),
        (DOC, ". = [.]", listed.as_str()),
        // A read of an absent member builds nothing, which leaves the document.
        (DOC, ". = {\"R\": ., \"gone\": .zz}", DOC),
    ])
}

#[test]
#[rustfmt::skip]
fn a_construction_keeps_each_node_it_reads_10147() -> Result<()> {
    check(&[
        (DOC, ". = {\"a\": .p, \"b\": .r, \"c\": .l}", "a: \"2024-01-02\"\nb: !Ref X\nc: [1, 2]\n"),
        (DOC, ". |= [.r, .p]", "- !Ref X\n- \"2024-01-02\"\n"),
        (FLOW, ". = [[.p], .q, \"2\", 3]", "- - {a: \"1\"}\n- !t 2\n- \"2\"\n- 3\n"),
        (FLOW, ". = {\"a\": {\"b\": .zz}, \"c\": .q}", "c: !t 2\n"),
        (FLOW, ". = {\"a\": [.zz], \"c\": .q}", "a: []\nc: !t 2\n"),
        (FLOW, ". = {\"1\": .q, \"true\": \"x\"}", "\"1\": !t 2\n\"true\": x\n"),
        ("u:\n- \"a\"\n- !t b # c\n", ". = [.u[-1], .u[0]]", "- !t b # c\n- \"a\"\n"),
        ("{a: {b: \"1\"}, c: !t 2}\n", ". = {\"x\": [.a], \"y\": .c}", "{x: [{b: \"1\"}], y: !t 2}\n"),
    ])
}

/// A flow mapping after the first entry is written as a block, but not in a document in flow style.
#[test]
#[rustfmt::skip]
fn a_flow_document_keeps_its_entries_in_flow_10147() -> Result<()> {
    let flow = "{a: {x: 1} # c\n, b: {y: 1} # d\n}\n";
    check(&[
        (flow, ". = {\"a\": .a, \"b\": .b}", flow),
        (flow, ". |= {\"a\": .a, \"b\": .b}", flow),
        ("[{x: 1}, {y: 1}]\n", ". = [{\"a\": .[0], \"b\": .[1]}]", "[{a: {x: 1}, b: {y: 1}}]\n"),
        ("a: {x: 1} # c\nb: {y: 1} # d\n", ". = {\"a\": .a, \"b\": .b}", "a: {x: 1} # c\nb:\n  y: 1\n"),
    ])
}

/// The new members of a name the document had before take nothing from the old ones.
#[test]
#[rustfmt::skip]
fn a_member_of_an_old_name_is_the_node_it_reads_10147() -> Result<()> {
    check(&[
        ("p: 1\nq: !t 2\n", ". = {\"q\": \"2\", \"p\": .q}", "q: \"2\"\np: !t 2\n"),
        ("R: \"1\" # c\nS: !t 2\n", ". = {\"R\": .S, \"S\": .R}", "R: !t 2\nS: \"1\" # c\n"),
        ("\"p\": \"a\" # c\nq: 2 # d\n", ". = {\"p\": .p}", "p: \"a\" # c\n"),
        ("q: 1\n# foot\n\nz: 2\n", ". = {\"w\": .q}", "w: 1\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn the_documents_own_marks_stay_on_it_10147() -> Result<()> {
    check(&[
        ("# head\np: \"x\" # c\n# mid\nq: 1\n# foot\n", ". = {\"R\": .}",
         "# head\nR:\n  p: \"x\" # c\n  # mid\n  q: 1\n  # foot\n"),
        ("# head\np: \"x\" # c\n", ". = {\"a\": .p}", "# head\na: \"x\" # c\n"),
        ("!t\np: \"1\"\n", ". = {\"R\": .}", "!t\nR: !t\n  p: \"1\"\n"),
        ("!t 12\n", ". = {\"R\": .}", "!t\nR: !t 12\n"),
        ("[1] # c\n", ". = {\"R\": .}", "R: [1] # c\n"),
        ("{} # c\n", ". = {\"R\": .}", "R: {} # c\n"),
        ("x: 1\n---\n- \"a\"\n- !t b\n", ". = {\"R\": .}", "R:\n  x: 1\n---\nR:\n  - \"a\"\n  - !t b\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn anchors_and_aliases_go_with_their_nodes_10147() -> Result<()> {
    check(&[
        ("p: &a \"2024-01-02\"\nq: *a\n", ". = {\"R\": .}", "R:\n  p: &a \"2024-01-02\"\n  q: *a\n"),
        // No `&a` is left for the alias, which yq writes all the same.
        ("p: &a \"1\"\nq: *a\n", ". = {\"R\": .q}", "R: \"1\"\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn later_writes_are_made_on_the_built_document_10147() -> Result<()> {
    check(&[
        (STAGED, ". = {\"R\": .} | .v = 1", "R:\n  p: !t 1\n  l: !u [1, \"2\"]\nv: 1\n"),
        (STAGED, ". = {\"R\": .} | .S = .R.l", "R:\n  p: !t 1\n  l: !u [1, \"2\"]\nS: !u [1, \"2\"]\n"),
        (STAGED, ". = {\"R\": .} | del(.R.p)", "R:\n  l: !u [1, \"2\"]\n"),
        ("p: !t 1\n", ". = {\"R\": .} | . = {\"S\": .}", "S:\n  R:\n    p: !t 1\n"),
    ])
}
