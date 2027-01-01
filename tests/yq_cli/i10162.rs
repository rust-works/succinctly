//! #10162: renaming keys with `with_entries` in an update (`.l |= with_entries(.key |= "x" + .)`)
//! dropped the tags, comments, quoting and flow style of the renamed entries, or gave one of them
//! those of the entry whose key it took. Every expected value was captured from yq
//! v4.53.3, but for the plain row after a `sort_keys` and the last one.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// Runs each filter over its document and expects the last column.
fn check(rows: &[(&str, &str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        if (code, out.as_str()) != (0, *want) {
            wrong.push(format!("{filter}:\n{out}expected:\n{want}{err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

const ENTRIES: &str = "l:\n  a: 0x1F # c\n  b: !Ref \"q\"\n";
const COMMENTED: &str = "l: # lc\n  # h\n  a: 1 # c\n  # fa\n\n  # hb\n  \"b\": '2'\n  c: {p: 1, q: \"s\"} # z\n  d: |\n    t\n  # fd\nz: \"1\" # e\n";
const CLASHING: &str = "l:\n  a: 1 # c\n  b: \"2\" # d\n  xa: !T 3 # e\n";
const TAGGED: &str = "l:\n  a: 1 # c\n  b: !Ref \"2\" # d\n";
const ITEMS: &str = "s:\n  - q: 1\n    l:\n      a: 1 # c\n      b: \"2\" # d\n";
const FLOW: &str = "l: {a: 0x1F, b: !Ref \"q\"} # k\nz: 1\n";
const NESTED: &str = "l:\n  a:\n    n: 0x1 # c\n    m: !T \"2\"\n  b: {m: \"2\"} # k\n";

/// A renamed entry is the node it was, with its tag, spelling, comments and style, and the mapping
/// keeps its own.
#[test]
fn renamed_entries_keep_their_nodes_10162() -> Result<()> {
    check(&[
        (ENTRIES, ".l |= with_entries(.key |= \"x\" + .)", "l:\n  xa: 0x1F # c\n  xb: !Ref \"q\"\n"),
        (COMMENTED, ".l |= with_entries(.key |= \"x\" + .)", "l: # lc\n  # h\n  xa: 1 # c\n  # fa\n\n  # hb\n  \"xb\": '2'\n  xc: {p: 1, q: \"s\"} # z\n  xd: |\n    t\n  # fd\nz: \"1\" # e\n"),
        (FLOW, ".l |= with_entries(.key |= \"x\" + .)", "l: {xa: 0x1F, xb: !Ref \"q\"} # k\nz: 1\n"),
        (ENTRIES, ".l = (.l | with_entries(.key |= \"x\" + .))", "l:\n  xa: 0x1F # c\n  xb: !Ref \"q\"\n"),
        (FLOW, ".l = (.l | with_entries(.key |= \"x\" + .))", "l: {xa: 0x1F, xb: !Ref \"q\"} # k\nz: 1\n"),
        (ITEMS, ".s[0].l |= with_entries(.key |= \"x\" + .)", "s:\n  - q: 1\n    l:\n      xa: 1 # c\n      xb: \"2\" # d\n"),
        (ITEMS, ".s[-1].l |= with_entries(.key |= \"x\" + .)", "s:\n  - q: 1\n    l:\n      xa: 1 # c\n      xb: \"2\" # d\n"),
        (ENTRIES, ".l |= with_entries(.key = .key + \"_y\")", "l:\n  a_y: 0x1F # c\n  b_y: !Ref \"q\"\n"),
    ])
}

/// `a` becomes `xa`, which was another entry; and every entry may end up with one key.
#[test]
fn an_entry_that_takes_another_ones_key_keeps_its_own_node_10162() -> Result<()> {
    check(&[
        (
            CLASHING,
            ".l |= with_entries(.key |= \"x\" + .)",
            "l:\n  xa: 1 # c\n  xb: \"2\" # d\n  xxa: !T 3 # e\n",
        ),
        (
            CLASHING,
            ".l |= with_entries(.key = \"k\")",
            "l:\n  k: 1 # c\n  k: \"2\" # d\n  k: !T 3 # e\n",
        ),
        (
            CLASHING,
            ".l |= with_entries(.key = \"b\")",
            "l:\n  b: 1 # c\n  b: \"2\" # d\n  b: !T 3 # e\n",
        ),
    ])
}

/// A value the body writes keeps of the old one what yq keeps: the tag, the comment and the quoting, not the spelling.
#[test]
fn a_value_the_body_writes_too_is_the_new_one_10162() -> Result<()> {
    check(&[
        (
            TAGGED,
            ".l |= with_entries(.key |= \"x\" + . | .value = 3)",
            "l:\n  xa: 3 # c\n  xb: !Ref \"3\" # d\n",
        ),
        (
            TAGGED,
            ".l = (.l | with_entries(.key |= \"x\" + . | .value = 3))",
            "l:\n  xa: 3 # c\n  xb: !Ref \"3\" # d\n",
        ),
        (
            FLOW,
            ".l |= with_entries(.key |= \"x\" + . | .value = 3)",
            "l: {xa: 3, xb: !Ref 3} # k\nz: 1\n",
        ),
        (
            ITEMS,
            ".s[0].l |= with_entries(.key |= \"x\" + . | .value = [\"n\"])",
            "s:\n  - q: 1\n    l:\n      xa:\n        - n\n      xb: # c\n        - n\n",
        ),
        (
            NESTED,
            ".l |= with_entries(.value |= with_entries(.key |= \"x\" + .))",
            "l:\n  a:\n    xn: 0x1 # c\n    xm: !T \"2\"\n  b: {xm: \"2\"} # k\n",
        ),
    ])
}

/// Entries of one key are told apart by their order, which the `sort_keys` changed: they stay plain,
/// where yq keeps `# d` on the first and `!T` and `# c` on the second.
#[test]
fn a_rename_after_a_sort_mixes_up_no_entries_10162() -> Result<()> {
    let doc = "l:\n  b: !T 1 # c\n  a: \"2\" # d\n";
    check(&[
        (
            doc,
            "sort_keys(.l) | .l |= with_entries(.key = \"k\")",
            "l:\n  k: \"2\"\n  k: 1\n",
        ),
        (
            doc,
            "sort_keys(.l) | .l |= with_entries(.key |= \"x\" + .)",
            "l:\n  xa: \"2\" # d\n  xb: !T 1 # c\n",
        ),
    ])
}

/// The other writes leave the mapping alone, or copy it once it is renamed.
#[test]
fn a_rename_beside_writes_to_other_nodes_10162() -> Result<()> {
    check(&[
        (COMMENTED, ".z = 3 | .l |= with_entries(.key |= \"x\" + .)", "l: # lc\n  # h\n  xa: 1 # c\n  # fa\n\n  # hb\n  \"xb\": '2'\n  xc: {p: 1, q: \"s\"} # z\n  xd: |\n    t\n  # fd\nz: 3 # e\n"),
        (ENTRIES, ".l |= with_entries(.key |= \"x\" + .) | .c = .l", "l:\n  xa: 0x1F # c\n  xb: !Ref \"q\"\nc:\n  xa: 0x1F # c\n  xb: !Ref \"q\"\n"),
        ("l:\n  a: 0x1F # c\n  b: !Ref \"q\"\nm: 1\n", ".l |= with_entries(.key |= \"x\" + .) | del(.m)", "l:\n  xa: 0x1F # c\n  xb: !Ref \"q\"\n"),
    ])
}

/// A path that iterates, a sequence, an empty mapping, a document with an alias and a null that ends
/// the document with a comment under it, which is lost where yq prints `# foot` below the mapping.
#[test]
fn what_is_not_followed_keeps_its_value_10162() -> Result<()> {
    check(&[
        (
            "l:\n  - a: 1\n  - b: 2\n",
            ".l[] |= with_entries(.key |= \"x\" + .)",
            "l:\n  - xa: 1\n  - xb: 2\n",
        ),
        (
            "l:\n  - a\n  - b\n",
            ".l |= with_entries(.key |= . + 1)",
            "l:\n  1: a\n  2: b\n",
        ),
        (
            "l: {} # c\n",
            ".l |= with_entries(.key |= \"x\" + .)",
            "l: {} # c\n",
        ),
        (
            "l:\n  a: 1\nm: &m 2\nn: *m\n",
            ".l |= with_entries(.key |= \"x\" + .)",
            "l:\n  xa: 1\nm: &m 2\nn: *m\n",
        ),
        (
            "l:\n  a: 1\n  b: 2\n",
            ".l |= with_entries(.key |= \"x\" + .) | .l.xa = 5",
            "l:\n  xa: 5\n  xb: 2\n",
        ),
        (
            "l:\n  a: 1\n  b:\n  # foot\n",
            ".l |= with_entries(.key |= \"x\" + .)",
            "l:\n  xa: 1\n  xb:\n",
        ),
    ])
}
