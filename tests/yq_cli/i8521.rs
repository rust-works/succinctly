//! #8521: an alias node read under a variable binding (or with `-P`, or inside a construction) is
//! written as the unbound read writes it. Both write the node the alias names, because the output
//! holds no `&one` for `*one` to refer to (rule 4(a) in `docs/compliance/yq/limitations.md`,
//! #8492); the DOM route wrote a flow collection in block style and without its line comment, where
//! the cursor route wrote `{p: 1} # line of one`. yq prints `*one` in every row.

use anyhow::Result;

use crate::run_yq_stdin;

/// The `DOC` of `tests/yq_cli/i8515.rs`: `a[1]` is `&one {p: 1} # line of one`, `a[4]` is `*one`.
const DOC: &str = "k: 1\na:\n  - 0\n  # head of one\n  - &one {p: 1} # line of one\n  # foot of one\n\n  - !!str 7 # tagged\n  - \"dq\" # quoted\n  - *one\nc: x\n";

fn yq(input: &str, filter: &str, args: &[&str]) -> Result<String> {
    let (out, code) = run_yq_stdin(filter, input, args)?;
    assert_eq!(code, 0, "{filter} {args:?}: {out}");
    Ok(out)
}

#[test]
fn a_bound_read_of_an_alias_is_written_as_the_unbound_read_is_8521() -> Result<()> {
    let want = "{p: 1} # line of one\n";
    assert_eq!(yq(DOC, ".a[4]", &[])?, want);
    for (filter, args) in [
        ("1 as $i | .a[4]", &[][..]),
        (".k as $i | .a[$i + 3]", &[]),
        (".a[4] as $e | $e", &[]),
        (". as $d | .a[4]", &[]),
        (".a[4] | .", &[]),
    ] {
        assert_eq!(yq(DOC, filter, args)?, want, "{filter} {args:?}");
    }
    assert_eq!(yq(DOC, "[.a[4]]", &[])?, "- {p: 1}\n");
    // `-P` writes no flow style: the collection is block, and keeps the comment `-P` gives any
    // flow collection (it waits for a later line, so none here).
    assert_eq!(yq(DOC, ".a[4]", &["-P"])?, "p: 1\n");
    assert_eq!(yq(DOC, "{\"k\": .a[4]}", &[])?, "k: {p: 1}\n");
    Ok(())
}

#[test]
fn an_alias_whose_anchor_is_written_stays_an_alias_8521() -> Result<()> {
    for (filter, args) in [(".a", &[][..]), ("1 as $i | .a", &[]), (".a | .", &[])] {
        let out = yq(DOC, filter, args)?;
        assert!(
            out.contains("&one {p: 1,} # line of one") && out.contains("- *one"),
            "{filter} {args:?}: {out}"
        );
    }
    Ok(())
}

#[test]
fn only_a_flow_collection_changes_8521() -> Result<()> {
    // A block collection and a scalar read as before, bound or not.
    let block = "a:\n  - &s # sc\n    - x\n  - *s\n  - &q \"v\" # qc\n  - *q\n";
    for (index, want) in [(1, "- x # sc\n"), (3, "v\n")] {
        let filter = format!(".a[{index}]");
        let bound = format!("1 as $i | .a[{index}]");
        assert_eq!(yq(block, &filter, &[])?, want, "{filter}");
        assert_eq!(yq(block, &bound, &[])?, want, "{bound}");
    }
    // An alias's own line comment stays, and is the one written (the target's is a cursor read's).
    let own = "a:\n  - &o {p: 1}\n  - *o # mine\n";
    assert_eq!(yq(own, "1 as $i | .a[1]", &[])?, "{p: 1} # mine\n");
    // An empty flow collection keeps its comment too.
    let empty = "a:\n  - &e {} # ec\n  - *e\n";
    for filter in [".a[1]", "1 as $i | .a[1]"] {
        assert_eq!(yq(empty, filter, &[])?, "{} # ec\n", "{filter}");
    }
    Ok(())
}

/// Only a result that is the alias itself takes its target's line comment, as the cursor read
/// does; an alias nested in one is written in flow style without it, whichever route reads it, and
/// a comment the program wrote on it stands.
#[test]
fn a_nested_alias_takes_only_the_flow_style_8521() -> Result<()> {
    let flow = "a: &a {x: 1} # ac\nb: [*a, 2]\nc: {k: *a}\n";
    for filter in [".b", "1 as $i | .b", ".b | .", "del(.a) | .b"] {
        assert_eq!(yq(flow, filter, &[])?, "[{x: 1}, 2]\n", "{filter}");
    }
    let block = "a: &a {x: 1} # ac\nb:\n  - *a\n  - *a\n";
    for filter in [".b", "1 as $i | .b", "del(.a) | .b"] {
        assert_eq!(yq(block, filter, &[])?, "- {x: 1}\n- {x: 1}\n", "{filter}");
    }
    let alias = "a: &a {x: 1} # ac\nb: *a\n";
    assert_eq!(yq(alias, ".b", &[])?, "{x: 1} # ac\n");
    // A comment the program wrote on the alias stands, and one it cleared stays clear.
    assert_eq!(
        yq(alias, ".b line_comment=\"lc\" | del(.a)", &[])?,
        "b: {x: 1} # lc\n"
    );
    assert_eq!(
        yq(alias, ".b line_comment=\"\" | del(.a)", &[])?,
        "b: {x: 1}\n"
    );
    Ok(())
}
