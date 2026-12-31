//! #10085: the right side of `=` and `op=` read `tag`, `type` and `kind` off the value, so a custom
//! tag and a timestamp were `!!str`, and a filter by tag wrote `[]`.
//!
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const TAGS: &str =
    "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\n";
const ALIAS: &str = "a: &x {p: 1, t: !Foo z}\nb: *x\n";

/// `(filter, stdout)` over [`TAGS`].
#[rustfmt::skip]
const TAGS_ROWS: &[(&str, &str)] = &[
    (r#".l = [.l[] | select(tag == "!Sub")]"#, "l:\n  - !Sub a\nm: {p: !Foo 1, q: \"s\", r: 1_000}\n"),
    (r#".l = (.l | map(select(tag == "!Ref")))"#, "l:\n  - !Ref c # cc\nm: {p: !Foo 1, q: \"s\", r: 1_000}\n"),
    (r#".l = [.l[] | select(tag != "!Sub")]"#, "l:\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\n"),
    (".l = (.l | unique_by(tag))", "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\n"),
    (".l = (.l | sort_by(tag))", "l:\n  - b\n  - 2020-01-01\n  - !Ref c # cc\n  - !Sub a\nm: {p: !Foo 1, q: \"s\", r: 1_000}\n"),
    (r#".l -= [.l[] | select(tag == "!Sub")]"#, "l:\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\n"),
    (r#".l -= (.l | map(select(tag != "!!timestamp")))"#, "l:\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\n"),
    (".l += [.l[] | tag]", "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\n  - '!Sub'\n  - '!!str'\n  - '!Ref'\n  - '!!timestamp'\nm: {p: !Foo 1, q: \"s\", r: 1_000}\n"),
    (r#".m = (.m | with_entries(select(.value | tag == "!Foo")))"#, "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1}\n"),
    (".k = (.l[0] | tag)", "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk: '!Sub'\n"),
    (".k = [.l[] | type]", "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk:\n  - '!Sub'\n  - '!!str'\n  - '!Ref'\n  - '!!timestamp'\n"),
    (".k = (.l[3] | tag)", "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk: '!!timestamp'\n"),
    (".k = (.m.r | tag)", "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk: '!!int'\n"),
    (".k += (.m.p | tag)", "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk: '!Foo'\n"),
    (r#".k = {"t": (.m.p | tag)}"#, "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk:\n  t: '!Foo'\n"),
    (r#".k = "is \(.m.p | tag)""#, "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk: is !Foo\n"),
    (r#".k = (.l | any_c(tag == "!Ref"))"#, "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk: true\n"),
    (r#".k = ([.l[] | select(tag == "!!str")] | length)"#, "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk: 1\n"),
    (r#".k = (.l[0] | tag == "!Sub")"#, "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk: true\n"),
    (".l[0] = (.l[0] | tag)", "l:\n  - !Sub '!Sub'\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\n"),
    (".l[] = (.m.p | tag)", "l:\n  - !Sub '!Foo'\n  - '!Foo'\n  - !Ref '!Foo' # cc\n  - '!Foo'\nm: {p: !Foo 1, q: \"s\", r: 1_000}\n"),
    (".m.q = (.l[2] | tag)", "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"!Ref\", r: 1_000}\n"),
    (".k = [.[] | tag]", "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk:\n  - '!!seq'\n  - '!!map'\n  - '!!null'\n"),
    (".k = (.l[1] | tag)", "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk: '!!str'\n"),
    (".k = (.l[0] | kind)", "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk: scalar\n"),
    (".k = (.zz | tag)", "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk: null\n"),
    ("(.m.q, .m.p) = (.m.q | tag)", "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo '!!str', q: \"!!str\", r: 1_000}\n"),
    (r#".k = [.. | select(kind == "seq") | length]"#, "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk:\n  - 4\n"),
    (r#".k = (.m | select(tag != "!!int") | to_yaml)"#, "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk: |\n  {p: !Foo 1, q: \"s\", r: 1_000}\n"),
    (r#".k = (.l[0] | select(kind == "scalar") | tostring)"#, "l:\n  - !Sub a\n  - b\n  - !Ref c # cc\n  - 2020-01-01\nm: {p: !Foo 1, q: \"s\", r: 1_000}\nk: \"a\"\n"),
];

/// `(filter, stdout)` over [`ALIAS`]: an alias node answers for itself (#8519).
#[rustfmt::skip]
const ALIAS_ROWS: &[(&str, &str)] = &[
    (".k = (.b | tag)", "a: &x {p: 1, t: !Foo z}\nb: *x\nk: \"\"\n"),
    (".k = (.b | kind)", "a: &x {p: 1, t: !Foo z}\nb: *x\nk: alias\n"),
    (r#".k = (.b | select(kind == "alias") | has("p"))"#, "a: &x {p: 1, t: !Foo z}\nb: *x\nk: false\n"),
    (".k = (.a | del(.p) | .t | kind)", "a: &x {t: !Foo z}\nb: *x\nk: scalar\n"),
    (".b = (.b | tag)", "a: &x {p: 1, t: !Foo z}\nb: \"\"\n"),
];

#[test]
fn an_assignments_right_side_reads_the_nodes_tag_10085() -> Result<()> {
    for (doc, rows) in [(TAGS, TAGS_ROWS), (ALIAS, ALIAS_ROWS)] {
        for (filter, want) in rows {
            let (out, code) = run_yq_stdin(filter, doc, &[])?;
            assert_eq!((out.as_str(), code), (*want, 0), "{filter}");
        }
    }
    Ok(())
}

/// Each document of a stream is read by its own nodes.
#[test]
fn each_document_reads_its_own_tags_10085() -> Result<()> {
    let doc = "l: [!A 1, b]\n---\nl: [c, !A d]\n";
    let (out, code) = run_yq_stdin(r#".l = [.l[] | select(tag == "!A")]"#, doc, &[])?;
    assert_eq!((out.as_str(), code), ("l: [!A 1]\n---\nl: [!A d]\n", 0));
    Ok(())
}

/// A right side that reads what an earlier target of the same write changed is still read again for
/// the next one.
#[test]
fn a_later_target_reads_the_tag_an_earlier_one_left_10085() -> Result<()> {
    let (out, code) = run_yq_stdin(".l[] = (.l[0] | tag)", "l: [1, 2]\n", &[])?;
    assert_eq!((out.as_str(), code), ("l: ['!!int', '!!str']\n", 0));
    Ok(())
}
