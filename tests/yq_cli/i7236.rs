//! #7236: an update that writes a closed literal through `.[]` (`.[] |= [1]`) replaces the nodes
//! it reaches, and each keeps nothing of the node it replaced, as in yq. The reconcile took the
//! iterated path for a path it could not name and paired the old sequence's elements with the new
//! one's by position, so a comment of the old element at that slot survived onto the literal's
//! (`x:` / `- 4 # c` written `.[] |= [1]` is `x:` / `- 1` in yq). A write through a named path
//! (`.x |= [1]`) was already right. Every row is yq v4.53.3's output, captured by script.

use anyhow::Result;

use crate::run_yq_stdin;

fn assert_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, expected) in rows {
        let (out, status) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(
            (out.as_str(), status),
            (expected, 0),
            "{filter} on {input:?}"
        );
    }
    Ok(())
}

/// A literal sequence or mapping written through `.[]` drops the comment of the node it replaces, at
/// any depth and over a mapping's values or a sequence's items.
#[test]
fn an_iterated_write_of_a_literal_keeps_no_old_comment_7236() -> Result<()> {
    assert_rows(&[
        (
            "x:\n  - 4 # c616\n  - 7 # c2\n",
            ".[] |= [1,2]",
            "x:\n  - 1\n  - 2\n",
        ),
        (
            "x:\n  - 4 # c616\n  - 7 # c2\n",
            ".[] = [1,2]",
            "x:\n  - 1\n  - 2\n",
        ),
        (
            "x:\n  - 4 # c616\n  - 7 # c2\n",
            ".[] |= ([1] | .)",
            "x:\n  - 1\n",
        ),
        (
            "x:\n  - 4 # c616\n  - [4, 9, 8]\n",
            ".[] |= [1]",
            "x:\n  - 1\n",
        ),
        ("z:\n  - [] # c707\n", ".[] |= [1]", "z:\n  - 1\n"),
        (
            "a:\n  b:\n    - 1 # p\n    - 2 # q\n",
            ".a[] |= [3]",
            "a:\n  b:\n    - 3\n",
        ),
        (
            "a:\n  b:\n    - 1 # p\n    - 2 # q\n",
            ".a.[] |= [3, 4]",
            "a:\n  b:\n    - 3\n    - 4\n",
        ),
        (
            "- - 4 # a\n  - 5 # b\n- - 6 # c\n",
            ".[] |= [1, 2]",
            "- - 1\n  - 2\n- - 1\n  - 2\n",
        ),
        (
            "- - 4 # a\n  - 5 # b\n- - 6 # c\n",
            ".[][] |= [9]",
            "- - - 9\n  - # a\n    - 9\n- # b\n  - - 9\n",
        ),
        (
            "x:\n  - 4 # a\ny:\n  - 5 # b\n",
            ".[] |= {\"k\": 1}",
            "x:\n  k: 1\ny:\n  k: 1\n",
        ),
    ])
}

/// The same writes through a named path, which the iterated one now agrees with.
#[test]
fn a_named_write_of_a_literal_agrees_with_the_iterated_one_7236() -> Result<()> {
    assert_rows(&[
        (
            "x:\n  - 4 # c616\n  - 7 # c2\n",
            ".x |= [1,2]",
            "x:\n  - 1\n  - 2\n",
        ),
        (
            "x:\n  - 4 # c616\n  - 7 # c2\ny: 1 # k\n",
            ".x |= ([1] | .)",
            "x:\n  - 1\ny: 1 # k\n",
        ),
    ])
}

/// What does not change: a scalar written through `.[]` keeps its own comment, and a body that
/// reads the node it updates keeps each element's.
#[test]
fn a_scalar_or_a_body_that_reads_the_node_keeps_its_comments_7236() -> Result<()> {
    assert_rows(&[
        ("- 1 # p\n- 2 # q\n", ".[] |= 3", "- 3 # p\n- 3 # q\n"),
        (
            "a: 1 # p\nb: 2 # q\n",
            ".[] |= \"s\"",
            "a: s # p\nb: s # q\n",
        ),
        (
            "x:\n  - 4 # c616\n  - 7 # c2\n",
            ".[] |= . + [1]",
            "x:\n  - 4 # c616\n  - 7 # c2\n  - 1\n",
        ),
        (
            "x:\n  - 4 # c616\n  - 7 # c2\n",
            ".[] |= map(.)",
            "x:\n  - 4 # c616\n  - 7 # c2\n",
        ),
        (
            "x:\n  - 4 # c616\n  - 7 # c2\n",
            ".[] |= [.[0]]",
            "x:\n  - 4 # c616\n",
        ),
        (
            "x:\n  - 4 # c616\n  - 7 # c2\n",
            ".[] |= (.[0] = 9)",
            "x:\n  - 9 # c616\n  - 7 # c2\n",
        ),
    ])
}

/// Another write in the pipe does not turn the iterated one back to the positional pairing.
#[test]
fn an_iterated_write_after_another_write_drops_the_comments_too_7236() -> Result<()> {
    assert_rows(&[(
        "x:\n  - 4 # c616\n  - 7 # c2\ny: 1\n",
        ".y = 2 | .[] |= [1]",
        "x:\n  - 1\ny:\n  - 1\n",
    )])
}

/// A `del` in the pipe renumbers the items the iterated write reaches, which is read as it is for a
/// write at an index; the optional `.[]?`, a step below the iterated one, and a pipe that grows the
/// sequence take the same route.
#[test]
fn an_iterated_write_beside_a_del_or_below_a_step_drops_the_comments_7236() -> Result<()> {
    assert_rows(&[
        (
            "- [1] # p\n- [2] # q\n",
            "del(.[0]) | .[] |= [7]",
            "- [7] # q\n",
        ),
        (
            "- [1] # p\n- [2] # q\n",
            ".[] |= [7] | del(.[0])",
            "- [7] # q\n",
        ),
        (
            "- [1] # p\n- [2] # q\n- [3] # r\n",
            "del(.[1]) | .[] |= [7]",
            "- [7] # p\n- [7] # r\n",
        ),
        (
            "a:\n  - [1] # p\n  - [2] # q\n",
            "del(.a[0]) | .a[] |= [7]",
            "a:\n  - [7] # q\n",
        ),
        (
            "- [1] # p\n- [2] # q\n",
            ".[]? |= [7]",
            "- [7] # p\n- [7] # q\n",
        ),
        (
            "- {a: 1} # p\n- {a: 2} # q\n",
            ".[].a |= [9]",
            "- {a: [9]} # p\n- {a: [9]} # q\n",
        ),
        (
            "a: [1, 2] # p\n",
            ".a += [4] | .a[] |= [1]",
            "a: [[1], [1], [1]] # p\n",
        ),
        (
            "a: [1, 2] # p\n",
            ".a[] |= [1] | .a += [4]",
            "a: [[1], [1], 4] # p\n",
        ),
    ])
}

/// Chained iterated writes and multi-value iterated assignments replay a stage at a time, so an
/// intermediate kind change drops flow style and holds its line comment as in yq (#7236).
#[test]
fn chained_iterated_writes_and_multi_value_bodies_replay_by_stage_7236() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        ("- [1] # p\n- 2 # q\n", ".[] |= \"a\" | .[] |= [2,3]", "- - 2\n  - 3\n- # p\n  - 2\n  - 3\n"),
        ("a: [1] # p\nb: 2 # q\n", ".[] |= \"a\" | .[] |= [2,3]", "a:\n  - 2\n  - 3\nb: # p\n  - 2\n  - 3\n"),
        ("a:\n  - [9] # p\n  - 8 # q\n", ".a[] |= \"x\" | .a[] |= [1, 2]", "a:\n  - - 1\n    - 2\n  - # p\n    - 1\n    - 2\n"),
        ("a: [9] # p\nb: [8] # q\n", ".a |= \"x\" | .[] |= [1, 2]", "a:\n  - 1\n  - 2\nb: [1, 2] # q\n"),
        ("- [1] # p\n- [2] # q\n", ".[] |= \"a\" | del(.[0]) | .[] |= [2, 3]", "- - 2\n  - 3\n"),
        ("a: [1, 2] # p\nb: {c: 1} # q\n", ".[] = (3, [4])", "a:\n  - 4\nb: # p\n  - 4\n"),
        ("a: [1, 2] # p\nb: {c: 1} # q\n", ".[] = ([4], 3)", "a: 3 # p\nb: 3 # q\n"),
        ("- [1, 2] # p\n- {c: 1} # q\n", ".[] = (3, [4])", "- - 4\n- # p\n  - 4\n"),
    ];
    assert_rows(rows)
}

/// A closed-literal write landing on an alias node rebinds it and drops `*alias`, even when the
/// anchor and alias end with equal values (#7236).
#[test]
fn a_literal_write_rebinds_an_alias_node_7236() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        ("a: &x\n  - 1 # p\nb: *x\n", ".[] |= [5]", "a: &x\n  - 5\nb:\n  - 5\n"),
        ("a: &x\n  - 1 # p\nb: *x\n", ".[] = [5]", "a: &x\n  - 5\nb:\n  - 5\n"),
        ("a: &x [1] # p\nb: *x # aliasc\nc: 9\n", ".[] |= [5]", "a: &x [5] # p\nb:\n  - 5\nc: # aliasc\n  - 5\n"),
        ("a: &x 1 # p\nb: *x\n", ".[] |= 5", "a: &x 5 # p\nb: 5\n"),
        ("a: &x\n  m: 1 # p\nb: *x\n", ".[] |= {\"k\": 1}", "a: &x\n  k: 1\nb:\n  k: 1\n"),
        ("a: &x\n  - 1 # p\nb: *x\n", ".a |= [5]", "a: &x\n  - 5\nb: *x\n"),
        ("a: &x 1\nb: *x\nc: *x\n", ".b |= 5 | .b = .c", "a: &x 1\nb: *x\nc: *x\n"),
        ("a: &x\n  - 1\nb: *x\n", "(.[] | select(length == 1)) |= [9]", "a: &x\n  - 9\nb: *x\n"),
    ];
    assert_rows(rows)
}

/// Key-line comments over `null` writes, `select(...)`-filtered writes, and exact sequence reorders
/// (`reverse`, slices, `[.[1], .[0]]`) including through `.[]` (#7236).
#[test]
fn select_filtered_writes_null_key_comments_and_reorders_7236() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        ("y0: # c8\n  - 1\n", ".y0 |= null", "y0: null # c8\n"),
        ("a: # c1\n  - 1\nb: # c2\n  k: 2\n", ".[] |= null", "a: null # c1\nb: null # c2\n"),
        ("y0: # c8\n  x: 1\nz:\n", ".y0 = .z", "y0: # c8\nz:\n"),
        ("y0: # c8\n  x: 1\nt: ~\n", ".y0 = .t", "y0: ~ # c8\nt: ~\n"),
        ("a:\n  - 1 # p\n  - 2 # q\nb:\n  - 3 # r\n", "(.[] | select(length == 2)) |= [9]", "a:\n  - 9\nb:\n  - 3 # r\n"),
        ("a:\n  - 1 # p\n  - 2 # q\nb:\n  - 3 # r\n", "(.[] | select(length == 2)) = [9]", "a:\n  - 9\nb:\n  - 3 # r\n"),
        ("a:\n  - 1 # p\n  - 2 # q\nb:\n  - 3 # r\n", "(.[] | select(length == 1)) |= [3]", "a:\n  - 1 # p\n  - 2 # q\nb:\n  - 3\n"),
        ("a:\n  - 1 # p\nb:\n  - 2 # q\n", "(.[] | select(length > 5)) |= [9]", "a:\n  - 1 # p\nb:\n  - 2 # q\n"),
        ("a:\n  - 1 # p\nb: 2 # q\n", "(.[] | select(kind == \"seq\")) |= [9]", "a:\n  - 9\nb: 2 # q\n"),
        ("- - 1 # p\n  - 2 # q\n- - 3 # r\n", "(.[] | select(length > 1)) |= [9]", "- - 9\n- - 3 # r\n"),
        ("a: [1, 2] # p\nb: [3] # q\n", "(.[] | select(length == 2)) |= \"a\" | (.[] | select(. == \"a\")) |= [9]", "a:\n  - 9\nb: [3] # q\n"),
        ("- [1] # p\n- [2] # q\n", "(.[] | select(length >= 1)) |= \"a\" | (.[] | select(. == \"a\")) |= [2, 3]", "- - 2\n  - 3\n- # p\n  - 2\n  - 3\n"),
        ("- 1 # p\n- 2 # q\n", "select(length == 2) |= [9]", "- 9\n"),
        ("a:\n  - 1 # p\n  - 2 # q\nb:\n  - 3 # r\n  - 4 # s\n", ".[] |= reverse", "a:\n  - 2 # q\n  - 1 # p\nb:\n  - 4 # s\n  - 3 # r\n"),
        ("a:\n  - 1 # p\n  - 1 # q\n", ".[] |= reverse", "a:\n  - 1 # q\n  - 1 # p\n"),
        ("a:\n  - 1 # p\n  - 2 # q\n  - 3 # r\n", ".[] |= .[1:]", "a:\n  - 2 # q\n  - 3 # r\n"),
        ("- 1 # p\n- 1 # q\n", ". |= [.[1], .[0]]", "- 1 # q\n- 1 # p\n"),
        ("a:\n  - 1 # p\n  - 1 # q\n", ".a = [.a[1], .a[0]]", "a:\n  - 1 # q\n  - 1 # p\n"),
        ("- - 1 # p\n  - 1 # q\n- - 3 # r\n  - 3 # s\n", ".[] |= [.[1], .[0]]", "- - 1 # q\n  - 1 # p\n- - 3 # s\n  - 3 # r\n"),
        ("- 1 # p\n- 2 # q\n", ". |= [.[5], .[0]]", "- null\n- 1 # p\n"),
        ("a:\n  - 1 # p\n  - 2 # q\nb:\n  - 3 # r\n  - 4 # s\n  - 5 # t\n", "(.[] | select(length == 2)) |= reverse", "a:\n  - 2 # q\n  - 1 # p\nb:\n  - 3 # r\n  - 4 # s\n  - 5 # t\n"),
        ("a:\n  - 1 # p\n  - 2 # q\n", "((.a, .a) | select(length == 2)) |= reverse", "a:\n  - 1 # p\n  - 2 # q\n"),
    ];
    assert_rows(rows)
}
