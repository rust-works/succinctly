//! #10085: a bare `map(f)` or `filter(f)` on the right side of `=` and `op=` read `tag`, `type` and
//! `kind` off the value, so `. = map(select(tag == "!Sub"))` wrote `[]`.
//!
//! Every expected output was captured from yq v4.53.3, except where a test says otherwise.

use anyhow::Result;

use crate::run_yq_stdin;

const BLOCK: &str = "- !Sub a # x\n- b\n- !Ref c # cc\n- 2020-01-01\n";
const FLOW: &str = "[!Sub a, b, !Ref c]\n";
const MAPPING: &str = "p: !Foo 1 # one\nq: \"s\"\nr: 1_000\n";
const RECORDS: &str = "- {n: 1, t: !A x}\n- {n: 2, t: y}\n";
const NESTED: &str = "l:\n  - !Sub a\n  - b\nz: 0\n";

fn check(doc: &str, filter: &str, want: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, doc, &[])?;
    assert_eq!((out.as_str(), code), (want, 0), "{filter} over {doc}");
    Ok(())
}

#[test]
#[rustfmt::skip]
fn a_bare_map_or_filter_reads_the_nodes_tag_10085() -> Result<()> {
    for (doc, filter, want) in [
        (BLOCK, r#". = map(select(tag == "!Sub"))"#, "- !Sub a # x\n"),
        (BLOCK, r#". = filter(tag == "!Sub")"#, "- !Sub a # x\n"),
        (BLOCK, r#". = (map(select(tag == "!Ref")))"#, "- !Ref c # cc\n"),
        (BLOCK, r#". = map(select(tag != "!!str"))"#, "- !Sub a # x\n- !Ref c # cc\n- 2020-01-01\n"),
        (BLOCK, r#". = filter(tag != "!!str")"#, "- !Sub a # x\n- !Ref c # cc\n- 2020-01-01\n"),
        (BLOCK, r#". = (map(select(tag != "!!str")) | reverse)"#, "- 2020-01-01\n- !Ref c # cc\n- !Sub a # x\n"),
        (BLOCK, r#". = (filter(tag != "!!str") | length)"#, "3\n"),
        (BLOCK, r#". = {"n": (map(select(tag == "!Sub")) | length)}"#, "n: 1\n"),
        (BLOCK, r#". -= map(select(tag == "!Sub"))"#, "- b\n- !Ref c # cc\n- 2020-01-01\n"),
        (FLOW, r#". = map(select(tag == "!Sub"))"#, "[!Sub a]\n"),
        (FLOW, r#". = filter(tag != "!!str")"#, "[!Sub a, !Ref c]\n"),
        (MAPPING, ". = map(tag)", "- '!Foo'\n- '!!str'\n- '!!int'\n"),
        (MAPPING, r#". = map(select(tag == "!Sub"))"#, "[]\n"),
        ("{}\n", r#". = map(select(tag == "!Sub"))"#, "{}\n"),
        (RECORDS, r#". = map(select(.t | tag == "!A"))"#, "- {n: 1, t: !A x}\n"),
        (RECORDS, ". = map(.t | tag)", "- '!A'\n- '!!str'\n"),
        ("- !A 1\n- b\n---\n- c\n- !A d\n", r#". = map(select(tag == "!A"))"#, "- !A 1\n---\n- !A d\n"),
        (NESTED, r#".l = (.l | filter(tag == "!Sub"))"#, "l:\n  - !Sub a\nz: 0\n"),
    ] {
        check(doc, filter, want)?;
    }
    Ok(())
}

/// `filter` reads the other properties of its items' nodes in the same places, as `map` did.
#[test]
fn a_filter_reads_the_nodes_line_10085() -> Result<()> {
    for (doc, filter, want) in [
        (BLOCK, ". = filter(line == 3)", "- !Ref c # cc\n"),
        (NESTED, ".l = (.l | filter(line == 3))", "l:\n  - b\nz: 0\n"),
        (NESTED, ".z = 1 | .l | filter(line == 3)", "- b\n"),
    ] {
        check(doc, filter, want)?;
    }
    Ok(())
}

/// A right side that reads what an earlier target of the same write changed is read again for the
/// next one, also where it reads its own position too.
#[test]
#[rustfmt::skip]
fn a_later_target_reads_the_list_an_earlier_one_left_10085() -> Result<()> {
    let list = "- a\n- b\n- 3\n";
    let counts = "- - 1\n  - 2\n- - 1\n  - 1\n- - 1\n  - 0\n";
    for (doc, filter, want) in [
        (list, r#".[] = [line, (map(select(tag == "!!str")) | length)]"#, counts),
        (list, r#".[] = [line, (filter(tag == "!!str") | length)]"#, counts),
        (list, r#".[] = [path, (map(select(tag == "!!str")) | length)]"#, "- - []\n  - 2\n- - []\n  - 1\n- - []\n  - 0\n"),
        (list, r#"(.[0], .[1]) = [line, (map(select(tag == "!!str")) | length)]"#, "- - 1\n  - 2\n- - 1\n  - 1\n- 3\n"),
        (list, r#"[.[] = [line, (map(select(tag == "!!str")) | length)]]"#, "- - - 1\n    - 2\n  - - 1\n    - 1\n  - - 1\n    - 0\n"),
        (list, r#".. = [line, map(select(tag == "!Sub"))]"#, "- 1\n- []\n"),
        ("{a: x, b: y}\n", r#".[] = [line, (map(select(tag == "!!str")) | length)]"#, "{a: [1, 2], b: [1, 1]}\n"),
        // One target, read once.
        (list, r#". = [line, (map(select(tag == "!!str")) | length)]"#, "- 1\n- 2\n"),
    ] {
        check(doc, filter, want)?;
    }
    Ok(())
}

/// Equal values under different tags cannot be told apart once written, and an alias has a tag of
/// its own, so these documents still read the tags off the values. Not yq's output.
#[test]
fn a_clash_of_tags_and_an_alias_keep_the_old_reader_10085() -> Result<()> {
    let clash = "- !Ref a\n- !Sub a\n";
    let alias = "- &x a\n- *x\n- !T c\n";
    for (doc, filter, want) in [
        (clash, r#". = map(select(tag == "!Sub"))"#, "[]\n"),
        (clash, r#". = map(select(tag != "!Sub"))"#, clash),
        (clash, r#". = filter(tag != "!Sub")"#, clash),
        (alias, r#". = map(select(tag == "!T"))"#, "[]\n"),
        (alias, r#". = filter(tag == "!T")"#, "[]\n"),
    ] {
        check(doc, filter, want)?;
    }
    Ok(())
}
