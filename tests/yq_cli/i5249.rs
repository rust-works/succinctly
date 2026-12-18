//! #5249: a plain `=` from a static read of a node copies that node's trailing comment and
//! its flow style along with the value, as go-yaml's `Set` does (the comment and flow-style rows
//! #2505 left plain, and the same copy for a source with no alias in it).
//! Every expected output is what yq v4.53.3 prints for the same input and filter.
//!
//! What stays different (a scalar's own quoting, a constructed right side, a
//! compound assignment, the alias group a copy joins) is recorded in
//! `docs/compliance/yq/limitations.md`.

use anyhow::Result;

use crate::run_yq_stdin;

/// (document, filter, expected output).
const ROWS: &[(&str, &str, &str)] = &[
    (
        "a: &x 1\nb: *x # bc\n",
        ".c = .b",
        "a: &x 1\nb: *x # bc\nc: *x # bc\n",
    ),
    // The target's parent is a scalar in the document the write started from (a null `c`), so
    // there is no node there to read the target's own style from.
    (
        "b: [1, 2] # t\nc:\n",
        ".c.d = .b",
        "b: [1, 2] # t\nc:\n  d: [1, 2] # t\n",
    ),
    (
        "a: &x 1\nb: *x # bc\nc: 2 # keep\n",
        ".c = .b",
        "a: &x 1\nb: *x # bc\nc: *x # bc\n",
    ),
    (
        "a: &x 1\nb: [*x]\n",
        ".c = .b",
        "a: &x 1\nb: [*x]\nc: [*x]\n",
    ),
    (
        "a: &x 1\nb: [*x] # t\n",
        ".c = .b",
        "a: &x 1\nb: [*x] # t\nc: [*x] # t\n",
    ),
    (
        "a: &x 1\nb: {k: *x}\n",
        ".c = .b",
        "a: &x 1\nb: {k: *x}\nc: {k: *x}\n",
    ),
    (
        "a: &x 1\nb: [*x] # t\nc: [9] # cc\n",
        ".c = .b",
        "a: &x 1\nb: [*x] # t\nc: [*x] # t\n",
    ),
    (
        "b: 2 # bc\nc: 3 # cc\n",
        ".c = .b",
        "b: 2 # bc\nc: 2 # bc\n",
    ),
    ("b: 2 # bc\nc: 3\n", ".c = .b", "b: 2 # bc\nc: 2 # bc\n"),
    ("b: 2\nc: 3 # cc\n", ".c = .b", "b: 2\nc: 2 # cc\n"),
    (
        "# head\nb: 2 # bc\n# foot\nc: 3\n",
        ".c = .b",
        "# head\nb: 2 # bc\n# foot\nc: 2 # bc\n",
    ),
    (
        "b:\n  # hd\n  k: 1 # kc\nc: 3\n",
        ".c = .b",
        "b:\n  # hd\n  k: 1 # kc\nc:\n  # hd\n  k: 1 # kc\n",
    ),
    (
        "b: [1, 2] # t\nc: 3 # cc\n",
        ".c = .b",
        "b: [1, 2] # t\nc: [1, 2] # t\n",
    ),
    (
        "b:\n  - 1 # one\n  - 2\n",
        ".c = .b",
        "b:\n  - 1 # one\n  - 2\nc:\n  - 1 # one\n  - 2\n",
    ),
    (
        "b: {x: 1, y: 2}\nc:\n  - 1\n",
        ".c = .b",
        "b: {x: 1, y: 2}\nc: {x: 1, y: 2}\n",
    ),
    (
        "b: [1] # t\nc: [9] # cc\n",
        ".c = .b",
        "b: [1] # t\nc: [1] # t\n",
    ),
    ("b: [1]\nc: [9] # cc\n", ".c = .b", "b: [1]\nc: [1] # cc\n"),
    ("b: 1 # t\nc: [9] # cc\n", ".c = .b", "b: 1 # t\nc: 1 # t\n"),
    (
        "b: [1] # t\nc: 9 # cc\n",
        ".c = .b",
        "b: [1] # t\nc: [1] # t\n",
    ),
    (
        "b:\n  - 1\nc: [9] # cc\n",
        ".c = .b",
        "b:\n  - 1\nc: [1] # cc\n",
    ),
    ("b: [] # t\nc: [9]\n", ".c = .b", "b: [] # t\nc: [] # t\n"),
    ("b: {} # t\nc: 1\n", ".c = .b", "b: {} # t\nc: {} # t\n"),
    (
        "b: [1, 2] # t\n",
        ".c.d = .b",
        "b: [1, 2] # t\nc:\n  d: [1, 2] # t\n",
    ),
    (
        "b: [1, 2] # t\nd: 1 # dd\n",
        "(.c, .d) = .b",
        "b: [1, 2] # t\nd: [1, 2] # t\nc: [1, 2] # t\n",
    ),
    (
        "b:\n  - 1 # one\n  - 2\n",
        ".c = .b[0]",
        "b:\n  - 1 # one\n  - 2\nc: 1 # one\n",
    ),
    (
        "b: {k: [1,2] # kk\n}\n",
        ".c = .b.k",
        "b: {k: [1, 2] # kk\n}\nc: [1, 2] # kk\n",
    ),
    (
        "b:\n  k: [1,2]\n",
        ".c = .b",
        "b:\n  k: [1, 2]\nc:\n  k: [1, 2]\n",
    ),
    (
        "b: [1, 2] # t\n",
        ".c = .b | .d = .c",
        "b: [1, 2] # t\nc: [1, 2] # t\nd: [1, 2] # t\n",
    ),
    (
        "b: [1, 2] # t\n",
        "(.c, .b) = .b",
        "b: [1, 2] # t\nc: [1, 2] # t\n",
    ),
    // A flow node wins over a block one: yq prints a flow source over a block target as flow, and
    // keeps a non-empty flow target flow under a block source, while an empty one takes the block.
    ("b: [1]\nc:\n  - 2\n", ".c = .b", "b: [1]\nc: [1]\n"),
    (
        "b: {x: 1}\nc:\n  y: 2\n",
        ".c = .b",
        "b: {x: 1}\nc: {x: 1}\n",
    ),
    ("b: [[1]]\nc:\n  - - 9\n", ".c = .b", "b: [[1]]\nc: [[1]]\n"),
    (
        "b: [1] # t\nc:\n  - 2 # q\n",
        ".c = .b",
        "b: [1] # t\nc: [1] # t\n",
    ),
    ("b:\n  - 1\nc: [2]\n", ".c = .b", "b:\n  - 1\nc: [1]\n"),
    ("b:\n  - 1\nc: []\n", ".c = .b", "b:\n  - 1\nc:\n  - 1\n"),
    ("b: []\nc: [9]\n", ".c = .b", "b: []\nc: []\n"),
    ("b: {x: 1}\nc: {}\n", ".c = .b", "b: {x: 1}\nc: {x: 1}\n"),
    (
        "a: &x [2]\nb: [1]\nc: *x\n",
        ".c = .b",
        "a: &x [2]\nb: [1]\nc: [1]\n",
    ),
    (
        "a: &x [2]\nb:\n  - 1\nc: *x\n",
        ".c = .b",
        "a: &x [2]\nb:\n  - 1\nc:\n  - 1\n",
    ),
    // A source the write created under a new parent has no node in the presentation tree yet.
    (
        "b: 1 # t\n",
        ".x.y = 1 | .c = .x.y",
        "b: 1 # t\nx:\n  y: 1\nc: 1\n",
    ),
];

#[test]
fn test_a_plain_assignment_copies_the_sources_comment_and_flow_style_5249() -> Result<()> {
    for &(input, filter, expected) in ROWS {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(output, expected, "filter: {filter} on {input:?}");
    }
    Ok(())
}

/// The value never changes, only how it is spelled.
#[test]
fn test_copying_presentation_leaves_the_values_alone_5249() -> Result<()> {
    for &(input, filter, _) in ROWS {
        let (plain, exit_code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        let (as_yaml, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        let (roundtrip, exit_code) = run_yq_stdin(".", &as_yaml, &["-o=json", "-I=0"])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(plain, roundtrip, "filter: {filter} on {input:?}");
    }
    Ok(())
}

/// A source a later stage rewrites: the copy is placed at its own stage (#7231), so the target keeps
/// what the node held when it was read (`c: [1] # t`), as yq prints it. The source itself keeps its
/// comment beside the scalar that overwrote it (`b: 5 # t`, #5258).
#[test]
fn test_a_source_rewritten_by_a_later_stage_keeps_the_copy_5249() -> Result<()> {
    let (output, exit_code) = run_yq_stdin(".c = .b | .b = 5", "b: [1] # t\n", &[])?;
    assert_eq!(exit_code, 0);
    assert_eq!(output, "b: 5 # t\nc: [1] # t\n");
    Ok(())
}

/// A target a later stage edits or replaces keeps the copy's presentation under the later write, as
/// in yq, since the chain is replayed a stage at a time (#7231). A target that is not a static path
/// still takes no copy: yq prints `c: [1] # t` for it (recorded in `limitations.md`). The value is
/// right in every one.
#[test]
fn test_targets_the_pass_does_not_reach_stay_plain_5249() -> Result<()> {
    for (input, filter, expected) in [
        (
            "b: [{a: 1}] # t\n",
            ".c = .b | .c[0].a = 2",
            "b: [{a: 1}] # t\nc: [{a: 2}] # t\n",
        ),
        ("b: [1] # t\n", ".c = .b | .c = 5", "b: [1] # t\nc: 5 # t\n"),
        ("b: [1] # t\nc: 3\n", ".[] = .b", "b: [1] # t\nc:\n  - 1\n"),
    ] {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(output, expected, "filter: {filter} on {input:?}");
    }
    Ok(())
}

/// A target that already holds an alias, assigned a source that holds one and that a later stage
/// edits, takes no copy, so the alias pass alone clears the alias the old target held and writes
/// the source's: the same `b: [*x]` and `c: [7]` yq prints.
#[test]
fn test_an_alias_target_over_an_edited_alias_source_5249() -> Result<()> {
    let (output, exit_code) =
        run_yq_stdin(".b = .c | .c[0] = 7", "a: &x 1\nb: [*x]\nc: [*x]\n", &[])?;
    assert_eq!(exit_code, 0);
    assert_eq!(output, "a: &x 1\nb: [*x]\nc: [7]\n");
    Ok(())
}

/// A value operand that is computed but still names one node (`.b // 0`, `select(true)`, `. `)
/// hands `=` that node, so the target takes its alias, explicit tag, quoting, comment and flow
/// style as it does for `.c = .b` (the computed-operand rows of #2505).
#[test]
fn test_a_computed_operand_naming_one_node_copies_it_5249() -> Result<()> {
    for (input, filter, expected) in [
        // A negative index is counted from the end of the array as the document had it.
        (
            "a: &x 1\nc: &y 2\nb: [*x, *y]\n",
            ".d = (.b[-1] // 0)",
            "a: &x 1\nc: &y 2\nb: [*x, *y]\nd: *y\n",
        ),
        // Two nodes with the same value: the one the operand reads is the one copied.
        (
            "x: &x 1\ny: 1\n",
            ".c = (.y // .x)",
            "x: &x 1\ny: 1\nc: 1\n",
        ),
        (
            "a: &x 1\nb: *x\n",
            ".c = (.b // 0)",
            "a: &x 1\nb: *x\nc: *x\n",
        ),
        (
            "a: &x 1\nb: *x\n",
            ".c = (.b | select(true))",
            "a: &x 1\nb: *x\nc: *x\n",
        ),
        (
            "a: &x 1\nb: *x\n",
            ".c = (.b | .)",
            "a: &x 1\nb: *x\nc: *x\n",
        ),
        (
            "a: !Foo x\nb: !!str 3\n",
            ".c = (.a // 1)",
            "a: !Foo x\nb: !!str 3\nc: !Foo x\n",
        ),
        (
            "a: !Foo x\nb: !!str 3\n",
            ".c = (.a | select(true))",
            "a: !Foo x\nb: !!str 3\nc: !Foo x\n",
        ),
        ("a: !Foo x\n", ".b = (.a | .)", "a: !Foo x\nb: !Foo x\n"),
        (
            "a: !Foo x\nb: !!str 3\n",
            ".b = (.a // 2)",
            "a: !Foo x\nb: !Foo x\n",
        ),
        (
            "a: &x \"q\" # ca\nb: *x # cb\nl: [1, 2] # cl\nm: {k: v}\n",
            ".c = (.nope // .b)",
            "a: &x \"q\" # ca\nb: *x # cb\nl: [1, 2] # cl\nm: {k: v}\nc: *x # cb\n",
        ),
        (
            "a: &x \"q\" # ca\nb: *x # cb\nl: [1, 2] # cl\nm: {k: v}\n",
            ".c = (.l // 0)",
            "a: &x \"q\" # ca\nb: *x # cb\nl: [1, 2] # cl\nm: {k: v}\nc: [1, 2] # cl\n",
        ),
        (
            "a: &x \"q\" # ca\nb: *x # cb\nl: [1, 2] # cl\nm: {k: v}\n",
            ".l = (.m // 0)",
            "a: &x \"q\" # ca\nb: *x # cb\nl: {k: v} # cl\nm: {k: v}\n",
        ),
        (
            "a: &x \"q\" # ca\nb: *x # cb\nl: [1, 2] # cl\nm: {k: v}\n",
            ".c.d = (.m // 0)",
            "a: &x \"q\" # ca\nb: *x # cb\nl: [1, 2] # cl\nm: {k: v}\nc:\n  d: {k: v}\n",
        ),
        (
            "a: &x \"q\" # ca\nb: *x # cb\nl: [1, 2] # cl\nm: {k: v}\n",
            "(.c, .d) = (.m // 0)",
            "a: &x \"q\" # ca\nb: *x # cb\nl: [1, 2] # cl\nm: {k: v}\nc: {k: v}\nd: {k: v}\n",
        ),
        (
            "a: &x \"q\" # ca\nb: *x # cb\nl: [1, 2] # cl\nm: {k: v}\n",
            ".c = (.a | select(true))",
            "a: &x \"q\" # ca\nb: *x # cb\nl: [1, 2] # cl\nm: {k: v}\nc: \"q\" # ca\n",
        ),
    ] {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(output, expected, "filter: {filter} on {input:?}");
    }
    Ok(())
}

/// A computed operand that is not a node read, or names several, keeps writing a plain value.
#[test]
fn test_a_computed_operand_that_is_not_one_node_stays_plain_5249() -> Result<()> {
    for (input, filter, expected) in [
        (
            "a: &x 1\nb: *x\n",
            ".c = (.b + 1)",
            "a: &x 1\nb: *x\nc: 2\n",
        ),
        ("a: !Foo x\n", ".b = \"lit\"", "a: !Foo x\nb: lit\n"),
        // A construction of reads is the nodes' clones, custom tag and all, as yq v4.53.3 writes
        // it (#8793).
        ("a: !Foo x\n", ".c = [.a]", "a: !Foo x\nc:\n  - !Foo x\n"),
        // An operand that falls back to a value has no node to copy.
        ("a: !Foo x\n", ".c = (.nope // 7)", "a: !Foo x\nc: 7\n"),
    ] {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(output, expected, "filter: {filter} on {input:?}");
    }
    Ok(())
}

/// A construction of reads holds copies of the nodes it reads, so an alias among them stays one in
/// its slot, nested or not; each expected output is what yq prints for the same input and filter.
#[test]
fn test_an_alias_read_into_a_construction_stays_an_alias_5249() -> Result<()> {
    const B: &str = "a: &x 1\nb: *x\n";
    const ARR: &str = "a: &x 1\nb: [*x, &y 2]\nz: 3\n";
    for (input, filter, expected) in [
        (B, ".c = [.b]", "a: &x 1\nb: *x\nc:\n  - *x\n"),
        (B, ".c = {\"z\": .b}", "a: &x 1\nb: *x\nc:\n  z: *x\n"),
        (
            B,
            ".c = [.b, .a, .b]",
            "a: &x 1\nb: *x\nc:\n  - *x\n  - 1\n  - *x\n",
        ),
        (
            B,
            ".c = {\"p\": [.b], \"q\": {\"r\": .b}}",
            "a: &x 1\nb: *x\nc:\n  p:\n    - *x\n  q:\n    r: *x\n",
        ),
        (B, ".c = ([.b])", "a: &x 1\nb: *x\nc:\n  - *x\n"),
        (
            ARR,
            ".c = [.b[0], .z, 5]",
            "a: &x 1\nb: [*x, &y 2]\nz: 3\nc:\n  - *x\n  - 3\n  - 5\n",
        ),
        // Every target of a comma and a target under a parent the write creates.
        (
            B,
            "(.c, .d) = [.b]",
            "a: &x 1\nb: *x\nc:\n  - *x\nd:\n  - *x\n",
        ),
        (B, ".c.e = [.b]", "a: &x 1\nb: *x\nc:\n  e:\n    - *x\n"),
        // The construction replaces what the target held, aliases included.
        (
            "a: &x 1\nb: *x\nc: [*x]\n",
            ".c = [1]",
            "a: &x 1\nb: *x\nc: [1]\n",
        ),
        // A later write through the element is its own node again.
        (B, ".c = [.b] | .c[0] = 9", "a: &x 1\nb: *x\nc:\n  - 9\n"),
    ] {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(output, expected, "filter: {filter} on {input:?}");
    }
    Ok(())
}

/// A construction whose slot count the tree cannot tell keeps writing plain values.
#[test]
fn test_a_construction_of_unknown_width_stays_plain_5249() -> Result<()> {
    for (input, filter, expected) in [
        // `.b[]` and a missing key yield a number of outputs the slot index cannot know.
        (
            "a: &x 1\nb: [*x]\n",
            ".c = [.b[]]",
            "a: &x 1\nb: [*x]\nc:\n  - 1\n",
        ),
        (
            "a: &x 1\nb: *x\n",
            ".c = {(\"k\"): .b}",
            "a: &x 1\nb: *x\nc:\n  k: 1\n",
        ),
    ] {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(output, expected, "filter: {filter} on {input:?}");
    }
    Ok(())
}

/// `+=` and `-=` into a target yq holds no value in take the source node itself, and `+=` onto a
/// sequence appends it; any other target computes a value with no alias in it.
#[test]
fn test_a_compound_assignment_into_an_empty_target_keeps_the_alias_5249() -> Result<()> {
    for (input, filter, expected) in [
        ("a: &x 1\nb: *x\n", ".c += .b", "a: &x 1\nb: *x\nc: *x\n"),
        ("a: &x 1\nb: *x\n", ".c -= .b", "a: &x 1\nb: *x\nc: *x\n"),
        (
            "a: &x 1\nb: *x\nc: ~\n",
            ".c += .b",
            "a: &x 1\nb: *x\nc: *x\n",
        ),
        (
            "a: &x 1\nb: *x\n",
            ".d.e += .b",
            "a: &x 1\nb: *x\nd:\n  e: *x\n",
        ),
        (
            "a: &x 1\nb: *x\nc: [1]\n",
            ".c += .b",
            "a: &x 1\nb: *x\nc: [1, *x]\n",
        ),
        (
            "a: &x 1\nb: [*x, 2]\n",
            ".c += .b[0]",
            "a: &x 1\nb: [*x, 2]\nc: *x\n",
        ),
    ] {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(output, expected, "filter: {filter} on {input:?}");
    }
    Ok(())
}

/// A target takes each result of a comma in turn, so the last member that names a node decides
/// whether the target is an alias; a member naming no node (an absent key) is skipped.
#[test]
fn test_a_comma_right_side_leaves_its_last_node_in_the_target_5249() -> Result<()> {
    const D: &str = "a: &x 1\nb: *x\nd: 5\n";
    for (filter, expected) in [
        (".c = (.a, .b)", "a: &x 1\nb: *x\nd: 5\nc: *x\n"),
        (".c = (.b, .a)", "a: &x 1\nb: *x\nd: 5\nc: 1\n"),
        (".c = (.b, .d)", "a: &x 1\nb: *x\nd: 5\nc: 5\n"),
        (".c = (.d, .b)", "a: &x 1\nb: *x\nd: 5\nc: *x\n"),
        (".c = (.nope, .b)", "a: &x 1\nb: *x\nd: 5\nc: *x\n"),
        (".c = (.b, .nope)", "a: &x 1\nb: *x\nd: 5\nc: *x\n"),
        (".c = ((.d, .b))", "a: &x 1\nb: *x\nd: 5\nc: *x\n"),
        (
            "(.c, .e) = (.d, .b)",
            "a: &x 1\nb: *x\nd: 5\nc: *x\ne: *x\n",
        ),
    ] {
        let (output, exit_code) = run_yq_stdin(filter, D, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter}");
        assert_eq!(output, expected, "filter: {filter}");
    }
    Ok(())
}

/// `+=` and `-=` into an absent or `null` target over a container alias (`b: *x` for `x: &x [1]`
/// or `x: &x {p: 1}`) or a container holding aliases (`b: [*x]`, `b: {k: *x}`) keeps the alias marks
/// and container presentation, including under created parents, negative-index reads, comma
/// targets, computed single-node reads, and constructions (captured from yq v4.53.3).
#[test]
fn test_compound_assign_container_sources_keep_aliases_and_presentation_5249() -> Result<()> {
    let cases = [
        (
            "x: &x [1]\nb: *x\n",
            ".c += .b",
            "x: &x [1]\nb: *x\nc: *x\n",
        ),
        (
            "x: &x [1]\nb: *x\n",
            ".c -= .b",
            "x: &x [1]\nb: *x\nc: *x\n",
        ),
        (
            "x: &x [1]\nb: *x\nc: null\n",
            ".c += .b",
            "x: &x [1]\nb: *x\nc: *x\n",
        ),
        (
            "x: &x [1]\nb: *x\nc: ~\n",
            ".c -= .b",
            "x: &x [1]\nb: *x\nc: *x\n",
        ),
        (
            "x: &x [1]\nb: [*x]\n",
            ".c += .b",
            "x: &x [1]\nb: [*x]\nc: [*x]\n",
        ),
        (
            "x: &x [1]\nb: [*x]\n",
            ".c -= .b",
            "x: &x [1]\nb: [*x]\nc: [*x]\n",
        ),
        (
            "x: &x [1]\nb:\n  - *x\n",
            ".c += .b",
            "x: &x [1]\nb:\n  - *x\nc:\n  - *x\n",
        ),
        (
            "x: &x 1\nb: [*x, 2]\n",
            ".c += .b",
            "x: &x 1\nb: [*x, 2]\nc: [*x, 2]\n",
        ),
        (
            "x: &x [1]\nb: [*x]\nc: null\n",
            ".c += .b",
            "x: &x [1]\nb: [*x]\nc: [*x]\n",
        ),
        (
            "x: &x {p: 1}\nb: *x\n",
            ".c += .b",
            "x: &x {p: 1}\nb: *x\nc: *x\n",
        ),
        (
            "x: &x {p: 1}\nb: *x\n",
            ".c -= .b",
            "x: &x {p: 1}\nb: *x\nc: *x\n",
        ),
        (
            "x: &x {p: 1}\nb: {k: *x}\n",
            ".c += .b",
            "x: &x {p: 1}\nb: {k: *x}\nc: {k: *x}\n",
        ),
        (
            "x: &x {p: 1}\nb:\n  k: *x\n",
            ".c += .b",
            "x: &x {p: 1}\nb:\n  k: *x\nc:\n  k: *x\n",
        ),
        (
            "x: &x 1\nb: {k: *x} # bc\n",
            ".c += .b",
            "x: &x 1\nb: {k: *x} # bc\nc: {k: *x} # bc\n",
        ),
        // Anchor declaration itself: flow style is copied, `&x` is not duplicated (ADR-0018).
        (
            "x: &x [1]\nb: *x\n",
            ".c += .x",
            "x: &x [1]\nb: *x\nc: [1]\n",
        ),
        (
            "x: &x [1]\nb: *x\n",
            ".p.c += .b",
            "x: &x [1]\nb: *x\np:\n  c: *x\n",
        ),
        (
            "x: &x [1]\nb: [*x] # bc\n",
            ".p.c += .b",
            "x: &x [1]\nb: [*x] # bc\np:\n  c: [*x] # bc\n",
        ),
        (
            "x: &x [1]\nb: [0, *x]\n",
            ".c += .b[-1]",
            "x: &x [1]\nb: [0, *x]\nc: *x\n",
        ),
        (
            "x: &x [1]\nb: *x\n",
            "(.c, .d) += .b",
            "x: &x [1]\nb: *x\nc: *x\nd: *x\n",
        ),
        (
            "x: &x [1]\nb: [*x] # bc\n",
            "(.c, .d) += .b",
            "x: &x [1]\nb: [*x] # bc\nc: [*x] # bc\nd: [*x] # bc\n",
        ),
        (
            "x: &x 1\nb: *x\nc: [0]\n",
            "(.c, .d) += .b",
            "x: &x 1\nb: *x\nc: [0, *x]\nd: *x\n",
        ),
        (
            "a: &x [1]\nb: *x\nc: null\n",
            ".c += (.b // 0)",
            "a: &x [1]\nb: *x\nc: *x\n",
        ),
        (
            "a: &x 1\nb: *x\n",
            ".c += [.b]",
            "a: &x 1\nb: *x\nc:\n  - *x\n",
        ),
        (
            "a: &x 1\nb: *x\n",
            ".c += {\"k\": .b}",
            "a: &x 1\nb: *x\nc:\n  k: *x\n",
        ),
        (
            "a: &x 1\nm:\n  k: *x\n",
            ".c += .m[\"k\"]",
            "a: &x 1\nm:\n  k: *x\nc: *x\n",
        ),
        (
            "a: &x 1\nm:\n  \"0x1\": *x\n",
            ".c += .m[0x1]",
            "a: &x 1\nm:\n  \"0x1\": *x\nc: *x\n",
        ),
        ("a: &x 1\nb: *x\n", ".c += (.b)", "a: &x 1\nb: *x\nc: *x\n"),
    ];
    for (input, filter, expected) in cases {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(output, expected, "filter: {filter} on {input:?}");
        // Every emitted YAML output must round-trip to the exact evaluated JSON value.
        let (plain, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "-o=json {filter} on {input:?}");
        let (roundtrip, code) = run_yq_stdin(".", &output, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "roundtrip {filter} on {input:?}");
        assert_eq!(
            plain, roundtrip,
            "roundtrip mismatch for {filter} on {input:?}"
        );
    }
    Ok(())
}

/// `+=` and `-=` into an absent or `null` target copy the source's quoting, tag, comment, flow
/// style and spelling, while a non-empty scalar target combines values without copying the
/// source's presentation or alias (captured from yq v4.53.3).
#[test]
fn test_compound_assign_into_empty_target_copies_presentation_5249() -> Result<()> {
    for (input, filter, expected) in [
        ("b: !Foo [1]\n", ".c += .b", "b: !Foo [1]\nc: !Foo [1]\n"),
        (
            "b: [1] # comment\n",
            ".c += .b",
            "b: [1] # comment\nc: [1] # comment\n",
        ),
        (
            "b: [1] # comment\n",
            ".c -= .b",
            "b: [1] # comment\nc: [1] # comment\n",
        ),
        ("b: '1'\n", ".c += .b", "b: '1'\nc: '1'\n"),
        ("b: '1'\n", ".c -= .b", "b: '1'\nc: '1'\n"),
        ("b: \"1\"\n", ".c += .b", "b: \"1\"\nc: \"1\"\n"),
        ("b: !Foo 1\n", ".c += .b", "b: !Foo 1\nc: !Foo 1\n"),
        ("b: !Foo 1\n", ".c -= .b", "b: !Foo 1\nc: !Foo 1\n"),
        ("b: 1 # bc\n", ".c += .b", "b: 1 # bc\nc: 1 # bc\n"),
        ("b: 1 # bc\n", ".c -= .b", "b: 1 # bc\nc: 1 # bc\n"),
        (
            "a: &x 1\nb: *x # bc\n",
            ".c += .b",
            "a: &x 1\nb: *x # bc\nc: *x # bc\n",
        ),
        (
            "c: null # cc\nb: 1 # bc\n",
            ".c += .b",
            "c: 1 # bc\nb: 1 # bc\n",
        ),
        ("c: null # cc\nb: 1\n", ".c += .b", "c: 1 # cc\nb: 1\n"),
        ("c: ~\nb: '1'\n", ".c += .b", "c: '1'\nb: '1'\n"),
        ("b: ~\n", ".c += .b", "b: ~\nc: ~\n"),
        (
            "b: [1] # t\n",
            ".c += (.b // 0)",
            "b: [1] # t\nc: [1] # t\n",
        ),
        // Existing scalar targets combine arithmetically and must not copy `*x` or `# bc`.
        (
            "c: 2\nx: &x 1\nb: *x\n",
            ".c += .b",
            "c: 3\nx: &x 1\nb: *x\n",
        ),
        (
            "c: 0\nx: &x 2\nb: *x\n",
            ".c += .b",
            "c: 2\nx: &x 2\nb: *x\n",
        ),
        (
            "c: 1 # cc\nb: 2 # bc\n",
            ".c += .b",
            "c: 3 # cc\nb: 2 # bc\n",
        ),
        (
            "c: 0 # cc\nb: 2 # bc\n",
            ".c += .b",
            "c: 2 # cc\nb: 2 # bc\n",
        ),
        (
            "c: 1 # cc\nb: 2 # bc\n",
            ".c -= .b",
            "c: -1 # cc\nb: 2 # bc\n",
        ),
    ] {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(output, expected, "filter: {filter} on {input:?}");
    }
    Ok(())
}

/// `+=` onto an existing sequence or mapping keeps alias marks on appended elements and merged
/// keys (and clears a stale alias on an overwritten key), while sequence concatenation of a
/// sequence alias never emits an unsound `*x` (captured from yq v4.53.3).
#[test]
fn test_compound_assign_onto_existing_container_targets_5249() -> Result<()> {
    let cases = [
        (
            "x: &x [1]\nb: [*x]\nc: [0]\n",
            ".c += .b",
            "x: &x [1]\nb: [*x]\nc: [0, *x]\n",
        ),
        (
            "x: &x 1\nb: [*x]\nc: [0]\n",
            ".c += .b",
            "x: &x 1\nb: [*x]\nc: [0, *x]\n",
        ),
        (
            "x: &x {p: 1}\nb: *x\nc: [0]\n",
            ".c += .b",
            "x: &x {p: 1}\nb: *x\nc: [0, *x]\n",
        ),
        (
            "x: &x 1\nb: {k: *x}\nc: [0]\n",
            ".c += .b",
            "x: &x 1\nb: {k: *x}\nc: [0, {k: *x}]\n",
        ),
        (
            "x: &x [1]\nb: [*x]\nc:\n  - 0\n",
            ".c += .b",
            "x: &x [1]\nb: [*x]\nc:\n  - 0\n  - *x\n",
        ),
        (
            "x: &x [1]\nb: [2, *x]\nc: [0]\n",
            ".c += .b",
            "x: &x [1]\nb: [2, *x]\nc: [0, 2, *x]\n",
        ),
        (
            "x: &x [1]\nb: *x\nc: [0]\n",
            ".c += [.b]",
            "x: &x [1]\nb: *x\nc: [0, *x]\n",
        ),
        (
            "x: &x 1\nb: *x\nc: [0]\n",
            ".c += {\"k\": .b}",
            "x: &x 1\nb: *x\nc: [0, {k: *x}]\n",
        ),
        ("x: &x 1\nc: [*x]\n", ".c += .c", "x: &x 1\nc: [*x, *x]\n"),
        (
            "x: &x {p: 1}\nb: {k: *x}\nc: {a: 0}\n",
            ".c += .b",
            "x: &x {p: 1}\nb: {k: *x}\nc: {a: 0, k: *x}\n",
        ),
        (
            "x: &x 1\nb: {k: *x}\nc: {a: 0}\n",
            ".c += .b",
            "x: &x 1\nb: {k: *x}\nc: {a: 0, k: *x}\n",
        ),
        (
            "x: &x 1\nb:\n  k: *x\nc:\n  a: 0\n",
            ".c += .b",
            "x: &x 1\nb:\n  k: *x\nc:\n  a: 0\n  k: *x\n",
        ),
        (
            "x: &x 1\nb: {k: *x}\nc: {k: 0}\n",
            ".c += .b",
            "x: &x 1\nb: {k: *x}\nc: {k: *x}\n",
        ),
        (
            "x: &x 1\nc: {k: *x}\nb: {k: 2}\n",
            ".c += .b",
            "x: &x 1\nc: {k: 2}\nb: {k: 2}\n",
        ),
        (
            "x: &x 1\nc: {k: *x}\nb: {k: 1}\n",
            ".c += .b",
            "x: &x 1\nc: {k: 1}\nb: {k: 1}\n",
        ),
        (
            "x: &x 1\nc: {k: *x}\n",
            ".c += {\"k\": 1}",
            "x: &x 1\nc: {k: 1}\n",
        ),
        (
            "x: &x 1\nb: *x\nc: {a: 0}\n",
            ".c += {\"k\": .b}",
            "x: &x 1\nb: *x\nc: {a: 0, k: *x}\n",
        ),
        (
            "x: &x 1\nb: {k: {m: *x}}\nc: {a: 0}\n",
            ".c += .b",
            "x: &x 1\nb: {k: {m: *x}}\nc: {a: 0, k: {m: *x}}\n",
        ),
        // Concatenating a sequence alias flattens `[0] + [1] = [0, 1]` here; must stay plain `[0, 1]`.
        (
            "x: &x [1]\nb: *x\nc: [0]\n",
            ".c += .b",
            "x: &x [1]\nb: *x\nc: [0, 1]\n",
        ),
    ];
    for (input, filter, expected) in cases {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(output, expected, "filter: {filter} on {input:?}");
        let (plain, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "-o=json {filter} on {input:?}");
        let (roundtrip, code) = run_yq_stdin(".", &output, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "roundtrip {filter} on {input:?}");
        assert_eq!(
            plain, roundtrip,
            "roundtrip mismatch for {filter} on {input:?}"
        );
    }
    Ok(())
}

/// `+=` and `-=` as one stage of a longer pipe (before or after `=`, another `+=`, or `del`)
/// keep aliases and copied presentation according to the target's state at that stage, while
/// `enforce_anchor_soundness` still drops any dangling `*x` when the anchor is deleted (ADR-0018).
#[test]
fn test_compound_assign_as_a_pipe_stage_5249() -> Result<()> {
    const SCALAR: &str = "a: &x 1\nb: *x\n";
    let cases = [
        (SCALAR, ".c += .b | .d = 1", "a: &x 1\nb: *x\nc: *x\nd: 1\n"),
        (SCALAR, ".c -= .b | .d = 1", "a: &x 1\nb: *x\nc: *x\nd: 1\n"),
        (SCALAR, ".d = 1 | .c += .b", "a: &x 1\nb: *x\nd: 1\nc: *x\n"),
        (
            SCALAR,
            ".c += .b | .d += .b",
            "a: &x 1\nb: *x\nc: *x\nd: *x\n",
        ),
        (
            SCALAR,
            ".c += .b | .d = .c",
            "a: &x 1\nb: *x\nc: *x\nd: *x\n",
        ),
        (
            SCALAR,
            ".c = .b | .d += .c",
            "a: &x 1\nb: *x\nc: *x\nd: *x\n",
        ),
        (
            SCALAR,
            ".c += .b | .d += .c",
            "a: &x 1\nb: *x\nc: *x\nd: *x\n",
        ),
        (SCALAR, ".c += .b | .c = 9", "a: &x 1\nb: *x\nc: 9\n"),
        (SCALAR, ".c += .b | .b = 9", "a: &x 1\nb: 9\nc: *x\n"),
        (
            SCALAR,
            ".d = 1 | .c += .b | .b = 9",
            "a: &x 1\nb: 9\nd: 1\nc: *x\n",
        ),
        (SCALAR, ".b = 9 | .c += .b", "a: &x 1\nb: 9\nc: 9\n"),
        (SCALAR, ".c = null | .c += .b", "a: &x 1\nb: *x\nc: *x\n"),
        // Target set to non-null `0` before `+=`: arithmetic `0 + 1`, must not keep `*x`.
        (SCALAR, ".c = 0 | .c += .b", "a: &x 1\nb: *x\nc: 1\n"),
        (
            SCALAR,
            ".c = [0] | .c += .b",
            "a: &x 1\nb: *x\nc:\n  - 0\n  - *x\n",
        ),
        // Deleting the anchor drops dangling `*x` on both `b` and `c` (ADR-0018 rule 4(a)).
        (SCALAR, ".c += .b | del(.a)", "b: 1\nc: 1\n"),
        (
            "x: &x [1]\nb: *x\n",
            ".c += .b | .d = 1",
            "x: &x [1]\nb: *x\nc: *x\nd: 1\n",
        ),
        (
            "x: &x [1]\nb: *x\n",
            ".c = null | .c += .b",
            "x: &x [1]\nb: *x\nc: *x\n",
        ),
        (
            "x: &x [1]\nb: [*x]\n",
            ".c += .b | .d = 1",
            "x: &x [1]\nb: [*x]\nc: [*x]\nd: 1\n",
        ),
        (
            "x: &x [1]\nb: [*x]\n",
            ".d = 1 | .c += .b",
            "x: &x [1]\nb: [*x]\nd: 1\nc: [*x]\n",
        ),
        (
            "x: &x [1]\nb: [*x]\n",
            ".c += .b | .b = 9",
            "x: &x [1]\nb: 9\nc: [*x]\n",
        ),
        (
            "x: &x [1]\nb: [*x]\nd: 2\n",
            ".c += .b | del(.d)",
            "x: &x [1]\nb: [*x]\nc: [*x]\n",
        ),
        (
            "x: &x [1]\nb: *x\nd: 2\n",
            ".c += .b | del(.d)",
            "x: &x [1]\nb: *x\nc: *x\n",
        ),
        (
            "x: &x [1]\nb: [0, *x]\n",
            ".d = 1 | .c += .b[-1]",
            "x: &x [1]\nb: [0, *x]\nd: 1\nc: *x\n",
        ),
        (
            "x: &x [1]\nb: [*x]\n",
            ".c += .b | .c[0] = 9",
            "x: &x [1]\nb: [*x]\nc:\n  - 9\n",
        ),
        (
            "x: &x [1]\nb: *x\n",
            ".c += .b | del(.x)",
            "b:\n  - 1\nc:\n  - 1\n",
        ),
        // Existing sequence target inside a longer pipe.
        (
            "x: &x 1\nb: *x\nc: [0]\n",
            ".c += .b | .d = 1",
            "x: &x 1\nb: *x\nc: [0, *x]\nd: 1\n",
        ),
        (
            "x: &x 1\nb: *x\nc: [0]\n",
            ".c += .b | .c += .b",
            "x: &x 1\nb: *x\nc: [0, *x, *x]\n",
        ),
        (
            "x: &x 1\nb: *x\nc: [0]\n",
            ".c += .b | .c[1] = 9",
            "x: &x 1\nb: *x\nc: [0, 9]\n",
        ),
        (
            "x: &x 1\nb: *x\nc: [0]\n",
            ".c += .b | .d = .c[1]",
            "x: &x 1\nb: *x\nc: [0, *x]\nd: *x\n",
        ),
        (
            "x: &x 1\nb: *x\nc: [0]\n",
            ".c += .b | del(.c[0])",
            "x: &x 1\nb: *x\nc: [*x]\n",
        ),
        (
            "a: &x 1\nb: [2, *x]\n",
            "del(.b[0]) | .c += .b[0]",
            "a: &x 1\nb: [*x]\nc: *x\n",
        ),
        (
            "a: &x 1\nb: [2, *x]\n",
            ".s = [0] | .s += .b[1] | del(.s[0])",
            "a: &x 1\nb: [2, *x]\ns:\n  - *x\n",
        ),
        // Negative-index reads after an earlier `+=` appends plain items must use the grown length.
        (
            "a: &x 1\ns: [*x]\n",
            ".s += 1 | .c += .s[-1]",
            "a: &x 1\ns: [*x, 1]\nc: 1\n",
        ),
        (
            "a: &x 1\ns: [*x]\n",
            ".s += 1 | .c = .s[-1]",
            "a: &x 1\ns: [*x, 1]\nc: 1\n",
        ),
        (
            "a: &x 1\ns: [*x]\n",
            ".s += [1] | .c = .s[-1]",
            "a: &x 1\ns: [*x, 1]\nc: 1\n",
        ),
        (
            "a: &x 1\ns: [*x]\n",
            ".s += 1 | .c += .s[-2]",
            "a: &x 1\ns: [*x, 1]\nc: *x\n",
        ),
        (
            "a: &x 1\ns: [*x]\n",
            ".s += 1 | .c = [.s[-1]]",
            "a: &x 1\ns: [*x, 1]\nc:\n  - 1\n",
        ),
        // Stage-created / partially-aliased mapping merge clears stale `*x` on overwritten keys.
        (
            "x: &x 1\nc: {k: *x}\n",
            ".m = {\"k\": 1} | .c += .m",
            "x: &x 1\nc: {k: 1}\nm:\n  k: 1\n",
        ),
        (
            "x: &x 1\nb: *x\nc: {k: *x}\n",
            ".m = {\"k\": 1, \"j\": .b} | .c += .m",
            "x: &x 1\nb: *x\nc: {k: 1, j: *x}\nm:\n  k: 1\n  j: *x\n",
        ),
        // Alias-free pipes: presentation and spelling survive across later writes and `del`.
        (
            "b: [1, 2] # t\n",
            ".c += .b | .d = 1",
            "b: [1, 2] # t\nc: [1, 2] # t\nd: 1\n",
        ),
        (
            "b: '1' # t\n",
            ".d = 1 | .c += .b",
            "b: '1' # t\nd: 1\nc: '1' # t\n",
        ),
        (
            "b: [1, 2] # t\n",
            ".c += .b | .b = 5",
            "b: 5 # t\nc: [1, 2] # t\n",
        ),
        (
            "b: [{a: 1}] # t\n",
            ".c += .b | .c[0].a = 2",
            "b: [{a: 1}] # t\nc: [{a: 2}] # t\n",
        ),
        (
            "b: [1] # t\n",
            ".c += .b | .c = 5",
            "b: [1] # t\nc: 5 # t\n",
        ),
        (
            "b: [1] # t\n",
            ".c += .b | .c += [2]",
            "b: [1] # t\nc: [1, 2] # t\n",
        ),
        (
            "b: [1] # t\nd: 2\n",
            ".c += .b | del(.d)",
            "b: [1] # t\nc: [1] # t\n",
        ),
        (
            "c: \"old\"\nb: '1' # bc\n",
            ".c = null | .c += .b",
            "c: '1' # bc\nb: '1' # bc\n",
        ),
        (
            "a: &x 1\nb: *x\nd: 1\n",
            ".c += .b | .d |= . + 1",
            "a: &x 1\nb: *x\nd: 2\nc: *x\n",
        ),
        (
            "c: 1 # cc\nb: 2 # bc\n",
            ".c += .b | .b = 5",
            "c: 3 # cc\nb: 5 # bc\n",
        ),
        (
            "c: 5 # cc\nb: 2 # bc\n",
            ".c -= .b | .b = 9",
            "c: 3 # cc\nb: 9 # bc\n",
        ),
        ("b: ~\n", ".c += .b | .d = 1", "b: ~\nc: ~\nd: 1\n"),
    ];
    for (input, filter, expected) in cases {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(output, expected, "filter: {filter} on {input:?}");
        let (plain, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "-o=json {filter} on {input:?}");
        let (roundtrip, code) = run_yq_stdin(".", &output, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "roundtrip {filter} on {input:?}");
        assert_eq!(
            plain, roundtrip,
            "roundtrip mismatch for {filter} on {input:?}"
        );
    }
    Ok(())
}

/// ADR-0018 rule 4(a): when a `+=` target appears before the `&x` anchor in document order,
/// `yq v4.53.3` emits a forward `*x` that `yq` itself refuses to parse back (`unknown anchor 'x'
/// referenced`). `succinctly yq` expands the forward reference so the output round-trips cleanly.
#[test]
fn test_compound_assign_forward_alias_expands_soundly_5249() -> Result<()> {
    let cases = [
        (
            "c: null\nx: &x [1]\nb: *x\n",
            ".c += .b",
            "c:\n  - 1\nx: &x [1]\nb: *x\n",
        ),
        (
            "c: null\nx: &x [1]\nb: [*x]\n",
            ".c += .b",
            "c: [[1]]\nx: &x [1]\nb: [*x]\n",
        ),
        (
            "c: [0]\nx: &x [1]\nb: [*x]\n",
            ".c += .b",
            "c: [0, [1]]\nx: &x [1]\nb: [*x]\n",
        ),
        (
            "c: [0]\nx: &x 1\nb: *x\n",
            ".c += .b | .d = 1",
            "c: [0, 1]\nx: &x 1\nb: *x\nd: 1\n",
        ),
    ];
    for (input, filter, expected) in cases {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(output, expected, "filter: {filter} on {input:?}");
        let (plain, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "-o=json {filter} on {input:?}");
        let (roundtrip, code) = run_yq_stdin(".", &output, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "roundtrip {filter} on {input:?}");
        assert_eq!(
            plain, roundtrip,
            "roundtrip mismatch for {filter} on {input:?}"
        );
    }
    Ok(())
}
