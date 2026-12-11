//! #8711: an element appended from a document node keeps that node's quoting and comment.
//!
//! yq's `+=` appends a clone of each node its right side names. A node appended by itself, rather
//! than as an item of a sequence, takes the quote style of the target's first item (#7070).
//!
//! Expected values are captured from yq v4.53.3 (Homebrew), except where a test says otherwise.

use anyhow::Result;

use crate::run_yq_stdin;

fn check(doc: &str, filter: &str, expected: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, doc, &[])?;
    assert_eq!(
        (out.as_str(), code),
        (expected, 0),
        "{filter:?} over {doc:?}"
    );
    Ok(())
}

#[test]
fn a_node_appended_by_itself_takes_the_first_items_quotes_8711() -> Result<()> {
    let doc = "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\n";
    for (filter, expected) in [
        (
            ".a += .c",
            "a:\n  - 'x'\n  - \"y\" # why\n  - 'd' # cc\nb: 'w' # bee\nc: \"d\" # cc\n",
        ),
        (
            ".a += .b",
            "a:\n  - 'x'\n  - \"y\" # why\n  - 'w' # bee\nb: 'w' # bee\nc: \"d\" # cc\n",
        ),
        (
            ".a = .a + .c",
            "a:\n  - 'x'\n  - \"y\" # why\n  - 'd' # cc\nb: 'w' # bee\nc: \"d\" # cc\n",
        ),
        (
            ".a += (.c, .b)",
            "a:\n  - 'x'\n  - \"y\" # why\n  - 'w' # bee\nb: 'w' # bee\nc: \"d\" # cc\n",
        ),
    ] {
        check(doc, filter, expected)?;
    }
    Ok(())
}

#[test]
fn items_of_an_appended_sequence_keep_their_own_8711() -> Result<()> {
    let doc = "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\n";
    for (filter, expected) in [
        (".a += [.c]", "a:\n  - 'x'\n  - \"y\" # why\n  - \"d\" # cc\nb: 'w' # bee\nc: \"d\" # cc\n"),
        (".a += [.b, .c]", "a:\n  - 'x'\n  - \"y\" # why\n  - 'w' # bee\n  - \"d\" # cc\nb: 'w' # bee\nc: \"d\" # cc\n"),
        (".a = .a + [.c]", "a:\n  - 'x'\n  - \"y\" # why\n  - \"d\" # cc\nb: 'w' # bee\nc: \"d\" # cc\n"),
        (".a += .a", "a:\n  - 'x'\n  - \"y\" # why\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\n"),
    ] {
        check(doc, filter, expected)?;
    }
    Ok(())
}

#[test]
fn a_plain_first_item_leaves_a_lone_copy_plain_8711() -> Result<()> {
    let doc = "a:\n  - x\nb: 'w' # bee\nc: \"d\" # cc\n";
    for (filter, expected) in [
        (
            ".a += .c",
            "a:\n  - x\n  - d # cc\nb: 'w' # bee\nc: \"d\" # cc\n",
        ),
        (
            ".a += [.c]",
            "a:\n  - x\n  - \"d\" # cc\nb: 'w' # bee\nc: \"d\" # cc\n",
        ),
    ] {
        check(doc, filter, expected)?;
    }
    Ok(())
}

#[test]
fn an_empty_sequence_takes_the_copy_as_it_is_8711() -> Result<()> {
    let doc = "a: []\nc: \"d\" # cc\n";
    for (filter, expected) in [
        (".a += .c", "a:\n  - \"d\" # cc\nc: \"d\" # cc\n"),
        (".a += [.c]", "a:\n  - \"d\" # cc\nc: \"d\" # cc\n"),
    ] {
        check(doc, filter, expected)?;
    }
    Ok(())
}

#[test]
fn copied_sequences_and_numbers_8711() -> Result<()> {
    let doc = "a:\n  - 'x'\ns: ['s', \"t\"]\nn: 5 # five\n";
    for (filter, expected) in [
        (
            ".a += .s",
            "a:\n  - 'x'\n  - 's'\n  - \"t\"\ns: ['s', \"t\"]\nn: 5 # five\n",
        ),
        (
            ".a += [.s]",
            "a:\n  - 'x'\n  - ['s', \"t\"]\ns: ['s', \"t\"]\nn: 5 # five\n",
        ),
        (
            ".a += [.n]",
            "a:\n  - 'x'\n  - 5 # five\ns: ['s', \"t\"]\nn: 5 # five\n",
        ),
    ] {
        check(doc, filter, expected)?;
    }
    Ok(())
}

#[test]
fn a_copied_mapping_keeps_the_quoting_inside_it_8711() -> Result<()> {
    let doc = "a:\n  - 'x'\nm: {k: 'v'}\n";
    for (filter, expected) in [
        (".a += .m", "a:\n  - 'x'\n  - k: 'v'\nm: {k: 'v'}\n"),
        (".a += [.m]", "a:\n  - 'x'\n  - {k: 'v'}\nm: {k: 'v'}\n"),
    ] {
        check(doc, filter, expected)?;
    }
    Ok(())
}

/// Not yq's output: it quotes an appended number into the string `'5'`, which changes the value,
/// and writes a comment inside a flow sequence (`['x', 'd', # cc` and `]` on the next line).
#[test]
fn a_number_stays_a_number_and_a_flow_sequence_drops_the_comment_8711() -> Result<()> {
    check(
        "a:\n  - 'x'\nn: 5 # five\n",
        ".a += .n",
        "a:\n  - 'x'\n  - 5 # five\nn: 5 # five\n",
    )?;
    let flow = "a: ['x']\nc: \"d\" # cc\n";
    check(flow, ".a += .c", "a: ['x', 'd']\nc: \"d\" # cc\n")?;
    check(flow, ".a += [.c]", "a: ['x', \"d\"]\nc: \"d\" # cc\n")
}

#[test]
fn a_nested_plain_sequence_leaves_a_lone_copy_plain_8711() -> Result<()> {
    let doc = "a:\n  b:\n    c:\n      - x\nd: \"q\" # n\n";
    check(
        doc,
        ".a.b.c += .d",
        "a:\n  b:\n    c:\n      - x\n      - q # n\nd: \"q\" # n\n",
    )
}

/// An explicit `!!str` goes with a lone copy's restyling and stays on an item of a sequence.
#[test]
fn an_explicit_str_tag_is_dropped_only_from_a_lone_copy_8711() -> Result<()> {
    let doc = "a: ['x']\nc: !!str 7\n";
    check(doc, ".a += .c", "a: ['x', '7']\nc: !!str 7\n")?;
    check(doc, ".a += [.c]", "a: ['x', !!str 7]\nc: !!str 7\n")
}

/// The head and foot comments around a mapping's value belong to its key, which is not copied.
#[test]
fn what_surrounds_the_source_key_stays_there_8711() -> Result<()> {
    for (doc, filter, expected) in [
        (
            "a:\n  - 'x'\n# head c\nc: d\n# foot c\n\nz: 1\n",
            ".a += .c",
            "a:\n  - 'x'\n  - 'd'\n# head c\nc: d\n# foot c\n\nz: 1\n",
        ),
        (
            "a:\n  - 'x'\n# head c\nc: d\n# foot c\n\nz: 1\n",
            ".a += [.c]",
            "a:\n  - 'x'\n  - d\n# head c\nc: d\n# foot c\n\nz: 1\n",
        ),
        (
            "a: ['x']\n# head c\nc: d\n",
            ".a += .c",
            "a: ['x', 'd']\n# head c\nc: d\n",
        ),
        (
            "a:\n  - 'x'\ns:\n  # head item\n  - d\n",
            ".a += .s",
            "a:\n  - 'x'\n  # head item\n  - d\ns:\n  # head item\n  - d\n",
        ),
        (
            "a:\n  - b:\n      - 'x'\nc: d\n",
            ".a[-1].b = .a[-1].b + .c",
            "a:\n  - b:\n      - 'x'\n      - 'd'\nc: d\n",
        ),
    ] {
        check(doc, filter, expected)?;
    }
    // Not yq's output, which declares `&k` a second time on the copied key.
    check(
        "m: {&k foo: 1}\nn: &k bar\na: []\nr: *k\n",
        ".a += [.m]",
        "m: {&k foo: 1}\nn: &k bar\na:\n  - {foo: 1}\nr: *k\n",
    )
}

/// A style that would not read back as the same string is not given to the copy. yq's copy is
/// folded or single-quoted there and reads back changed.
#[test]
fn an_appended_string_reads_back_as_it_was_8711() -> Result<()> {
    for doc in [
        "a:\n  - >\n    x\nc: \"a\\n b\"\n",
        "a:\n  - >\n    x\nc: \"a\\n\\n\"\n",
        "a:\n  - 'x'\nc: \"p\\Nq\"\n",
        "a:\n  - x\nc: >-\n  l1\n   more\n  l3\n",
    ] {
        let (written, code) = run_yq_stdin(".a += .c", doc, &[])?;
        assert_eq!(code, 0, "{doc:?}");
        let appended = run_yq_stdin(".a[-1]", &written, &["-o=json"])?;
        let source = run_yq_stdin(".c", doc, &["-o=json"])?;
        assert_eq!(appended, source, "{doc:?} wrote {written:?}");
    }
    Ok(())
}
