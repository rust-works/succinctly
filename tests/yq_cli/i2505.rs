//! #2505: an alias mark follows a plain `=` onto the shapes #2497's pass left plain: a target
//! under a parent the write created (`.c.d = .b`, `.c[0] = .b`), a comma of targets
//! (`(.c, .d) = .b`), a negative index on the source (`.c = .b[-1]`), and a source container
//! that holds an alias (`.c = .b` on `b: [*x]`).
//! Every expected output is what yq v4.53.3 prints for the same input and filter.
//!
//! The rows #2505 lists that stay plain (a constructed or computed right side, a compound
//! assignment, a later write through the anchor) are recorded in
//! `docs/compliance/yq/limitations.md` and tracked on #5249, which also copies the source's
//! comment and flow style (`tests/yq_cli/i5249.rs`).

use anyhow::Result;

use crate::run_yq_stdin;

/// (document, filter, expected output).
const ROWS: &[(&str, &str, &str)] = &[
    (
        "a: &x 1\nb: *x\n",
        ".c.d = .b",
        "a: &x 1\nb: *x\nc:\n  d: *x\n",
    ),
    (
        "a: &x 1\nb: *x\n",
        ".c[0] = .b",
        "a: &x 1\nb: *x\nc:\n  - *x\n",
    ),
    (
        "a: &x 1\nb: *x\n",
        ".c.d.e = .b",
        "a: &x 1\nb: *x\nc:\n  d:\n    e: *x\n",
    ),
    (
        "a: &x 1\nb: *x\n",
        ".c[1] = .b",
        "a: &x 1\nb: *x\nc:\n  - null\n  - *x\n",
    ),
    (
        "a: &x 1\nb: *x\n",
        ".c.d = .b | .e = .c.d",
        "a: &x 1\nb: *x\nc:\n  d: *x\ne: *x\n",
    ),
    (
        "a: &x 1\nb: [0, *x]\n",
        ".c = .b[-1]",
        "a: &x 1\nb: [0, *x]\nc: *x\n",
    ),
    (
        "a: &x 1\nb: [0, *x]\n",
        ".c = .b[-2]",
        "a: &x 1\nb: [0, *x]\nc: 0\n",
    ),
    (
        "a: &x 1\nb: [0, *x]\n",
        ".c = .b[1]",
        "a: &x 1\nb: [0, *x]\nc: *x\n",
    ),
    (
        "a: &x 1\nb: [0, *x]\n",
        ".c = .b[0]",
        "a: &x 1\nb: [0, *x]\nc: 0\n",
    ),
    (
        "a: &x 1\nb: *x\n",
        "(.c, .d) = .b",
        "a: &x 1\nb: *x\nc: *x\nd: *x\n",
    ),
    (
        "a: &x 1\nb: *x\n",
        "(.c, .d.e, .f[0]) = .b",
        "a: &x 1\nb: *x\nc: *x\nd:\n  e: *x\nf:\n  - *x\n",
    ),
    (
        "a: &x 1\nb: *x\n",
        "(.c, .d) = .a",
        "a: &x 1\nb: *x\nc: 1\nd: 1\n",
    ),
    (
        "a: &x 1\nb: *x\n",
        ".c = .b | (.d, .e) = .c",
        "a: &x 1\nb: *x\nc: *x\nd: *x\ne: *x\n",
    ),
    (
        "a: &x 1\nb:\n  - *x\n  - 2\n",
        ".c = .b",
        "a: &x 1\nb:\n  - *x\n  - 2\nc:\n  - *x\n  - 2\n",
    ),
    (
        "a: &x 1\nb:\n  p: *x\n  q: 2\n",
        ".c = .b",
        "a: &x 1\nb:\n  p: *x\n  q: 2\nc:\n  p: *x\n  q: 2\n",
    ),
    (
        "a: &x 1\nb:\n  p:\n    - *x\n    - 3\n  q: 2\n",
        ".c = .b",
        "a: &x 1\nb:\n  p:\n    - *x\n    - 3\n  q: 2\nc:\n  p:\n    - *x\n    - 3\n  q: 2\n",
    ),
    (
        "a: &x 1\nb:\n  - 2\n  - 3\n",
        ".c = .b",
        "a: &x 1\nb:\n  - 2\n  - 3\nc:\n  - 2\n  - 3\n",
    ),
    (
        "a: &x 1\nb:\n  - *x\n",
        ".c.d = .b",
        "a: &x 1\nb:\n  - *x\nc:\n  d:\n    - *x\n",
    ),
    (
        "a: &x 1\nc:\n  - *x\nb:\n  - 5\n",
        ".c = .b",
        "a: &x 1\nc:\n  - 5\nb:\n  - 5\n",
    ),
    (
        "a: &x 1\nc: *x\nb: 5\n",
        "(.c, .d) = .b",
        "a: &x 1\nc: 5\nb: 5\nd: 5\n",
    ),
    (
        "a: &x 1\nb: *x\n",
        ".c = .b | .c = 7",
        "a: &x 1\nb: *x\nc: 7\n",
    ),
    (
        "a: &x 1\nb: [*x, 0]\n",
        ".b[4] = .b[-2]",
        "a: &x 1\nb: [*x, 0, null, null, null]\n",
    ),
    (
        "a: &x 1\nb: [0, *x]\n",
        ".b[2] = .b[-1] | .b[3] = .b[-1]",
        "a: &x 1\nb: [0, *x, null, null]\n",
    ),
    (
        "a: &x 1\nc: &y 2\nb: [*x, *y]\n",
        ".b[3] = .b[-2]",
        "a: &x 1\nc: &y 2\nb: [*x, *y, null, null]\n",
    ),
    (
        "a: &x 1\nc: &y 2\nb: [*x, *y]\n",
        ".b[2] = .b[-1]",
        "a: &x 1\nc: &y 2\nb: [*x, *y, null]\n",
    ),
    (
        "a: &x 1\nb: [*x, 2]\n",
        ".b[2] = .b[-2]",
        "a: &x 1\nb: [*x, 2, 2]\n",
    ),
    // A target that already holds aliases loses them when a container replaces it.
    (
        "a: &x 1\nc: *x\nb:\n  - *x\n",
        ".c = .b",
        "a: &x 1\nc:\n  - *x\nb:\n  - *x\n",
    ),
    (
        "a: &x 1\nc:\n  - *x\n  - 1\nb:\n  - *x\n  - 2\n",
        ".c = .b",
        "a: &x 1\nc:\n  - *x\n  - 2\nb:\n  - *x\n  - 2\n",
    ),
    (
        "a: &x 1\nc:\n  p: *x\nb:\n  q: *x\n",
        ".c = .b",
        "a: &x 1\nc:\n  q: *x\nb:\n  q: *x\n",
    ),
    // A bracketed key reads the same node as the dotted one, at the root or after a step.
    (
        "a: &x 1\nb:\n  p: *x\n",
        ".c = .[\"b\"]",
        "a: &x 1\nb:\n  p: *x\nc:\n  p: *x\n",
    ),
    (
        "a: &x 1\nb:\n  p: *x\n",
        ".c = .b[\"p\"]",
        "a: &x 1\nb:\n  p: *x\nc: *x\n",
    ),
    // A step the node cannot take reads nothing, so nothing is aliased.
    (
        "a: &x 1\nb:\n  - *x\n",
        ".c = .b[\"p\"]?",
        "a: &x 1\nb:\n  - *x\nc: null\n",
    ),
    (
        "a: &x 1\nb:\n  - *x\n",
        ".c = .b.p?",
        "a: &x 1\nb:\n  - *x\nc: null\n",
    ),
    (
        "a: &x 1\nb:\n  p: *x\n",
        ".c = .b[0]?",
        "a: &x 1\nb:\n  p: *x\nc: null\n",
    ),
];

#[test]
fn test_alias_mark_follows_a_plain_assignment_onto_the_residual_shapes_2505() -> Result<()> {
    for &(input, filter, expected) in ROWS {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(output, expected, "filter: {filter} on {input:?}");
    }
    Ok(())
}

/// The value never changes, only how it is spelled: `-o=json` expands every alias.
#[test]
fn test_alias_mark_propagation_leaves_the_values_alone_2505() -> Result<()> {
    for &(input, filter, _) in ROWS {
        let (plain, exit_code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        let (yaml_as_json, exit_code) = run_yq_stdin(filter, input, &["-o=yaml"])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        // The same program printed as JSON and as YAML names the same document.
        let (roundtrip, exit_code) = run_yq_stdin(".", &yaml_as_json, &["-o=json", "-I=0"])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(plain, roundtrip, "filter: {filter} on {input:?}");
    }
    Ok(())
}

/// Real yq prints `*x` with no `&x` left anywhere for these, which it cannot read back
/// (ADR-0018 rule 4(a)); a `*name` is written only while its `&name` survives, as for
/// `.a = .b` on this document (#2497), so every alias drops to its value.
#[test]
fn test_alias_mark_dropped_when_the_write_destroys_the_anchor_2505() -> Result<()> {
    let (output, exit_code) = run_yq_stdin("(.a, .c) = .b", "a: &x 1\nb: *x\n", &[])?;
    assert_eq!(exit_code, 0);
    assert_eq!(output, "a: 1\nb: 1\nc: 1\n");
    Ok(())
}

/// A negative index in the first assignment of a chain is counted from the end of the array as
/// the document had it, so a later stage that grows the array does not move the element the copy
/// aliases: `d` is `*y`, as in yq (#5249; it printed `d: 2` before the operand was resolved to
/// the node it names).
#[test]
fn test_negative_index_source_aliases_the_element_read_when_a_later_stage_grows_the_array_2505(
) -> Result<()> {
    let (output, exit_code) = run_yq_stdin(
        ".d = .b[-1] | .b[2] = 1",
        "a: &x 1\nc: &y 2\nb: [*x, *y]\n",
        &[],
    )?;
    assert_eq!(exit_code, 0);
    assert_eq!(output, "a: &x 1\nc: &y 2\nb: [*x, *y, 1]\nd: *y\n");
    Ok(())
}

/// Computed single-node reads inside array/object constructions and comma right sides keep
/// their alias marks (and array comments/flow style) in the first assignment of a pipe, while
/// dynamic keys, empty filters, and comma-in-array elements stay plain.
/// Rows match yq v4.53.3 except the "stay plain" limitation rows (dynamic key, empty filter,
/// comma-in-array, absent fallback end, iterator-alt), the duplicate-anchor `.a` rows (which
/// avoid duplicating `&x`), and the anchor-soundness cases below (where yq emits a dangling or
/// forward `*x`).
#[test]
fn test_alias_mark_kept_for_computed_reads_in_constructions_and_commas_2505() -> Result<()> {
    const SCALAR: &str = "a: &x 1\nb: *x\n";
    const MAPPING: &str = "a: &x {p: 1}\nb: *x\n";
    const WITH_D: &str = "a: &x 1\nb: *x\nd: 2\n";
    let cases = [
        (SCALAR, ".c = [(.b // 0)]", "a: &x 1\nb: *x\nc:\n  - *x\n"),
        (SCALAR, ".c = [.b // 0]", "a: &x 1\nb: *x\nc:\n  - *x\n"),
        (SCALAR, ".c = ([(.b // 0)])", "a: &x 1\nb: *x\nc:\n  - *x\n"),
        (
            SCALAR,
            ".c = [([(.b // 0)])]",
            "a: &x 1\nb: *x\nc:\n  - - *x\n",
        ),
        (
            SCALAR,
            ".c = [(.b | select(true))]",
            "a: &x 1\nb: *x\nc:\n  - *x\n",
        ),
        (SCALAR, ".c = [(.b | .)]", "a: &x 1\nb: *x\nc:\n  - *x\n"),
        (
            SCALAR,
            ".c = [(.nope // (.b // 0))]",
            "a: &x 1\nb: *x\nc:\n  - *x\n",
        ),
        (
            SCALAR,
            ".c = [9, (.b // 0)]",
            "a: &x 1\nb: *x\nc:\n  - 9\n  - *x\n",
        ),
        (
            SCALAR,
            r#".c = {"z": (.b // 0)}"#,
            "a: &x 1\nb: *x\nc:\n  z: *x\n",
        ),
        (
            SCALAR,
            r#".c = ({"z": (.b // 0)})"#,
            "a: &x 1\nb: *x\nc:\n  z: *x\n",
        ),
        (
            SCALAR,
            r#".c = {"k": 9, "z": (.b // 0)}"#,
            "a: &x 1\nb: *x\nc:\n  k: 9\n  z: *x\n",
        ),
        (
            SCALAR,
            r#".c = {"p": [(.b // 0)], "q": {"r": (.b | select(true))}}"#,
            "a: &x 1\nb: *x\nc:\n  p:\n    - *x\n  q:\n    r: *x\n",
        ),
        (
            MAPPING,
            ".c = [(.b // 0)]",
            "a: &x {p: 1}\nb: *x\nc:\n  - *x\n",
        ),
        (
            MAPPING,
            r#".c = {"z": (.b // 0)}"#,
            "a: &x {p: 1}\nb: *x\nc:\n  z: *x\n",
        ),
        (
            "a: &x 1\nm:\n  k: *x\n",
            r#".c = [(.m["k"] // 0)]"#,
            "a: &x 1\nm:\n  k: *x\nc:\n  - *x\n",
        ),
        (
            "a: &x 1\nm:\n  \"0x1\": *x\n",
            ".c = [(.m[0x1] // 0)]",
            "a: &x 1\nm:\n  \"0x1\": *x\nc:\n  - *x\n",
        ),
        (
            "a: &x 1\nc: &y 2\nb: [*x, *y]\n",
            ".d = [(.b[-1] // 0)]",
            "a: &x 1\nc: &y 2\nb: [*x, *y]\nd:\n  - *y\n",
        ),
        (
            "a: &x 1\nb: *x # bc\n",
            ".c = [(.b // 0)]",
            "a: &x 1\nb: *x # bc\nc:\n  - *x # bc\n",
        ),
        (
            "a: &x 1\nb: [*x] # bc\n",
            ".c = [(.b // 0)]",
            "a: &x 1\nb: [*x] # bc\nc:\n  - [*x] # bc\n",
        ),
        (SCALAR, ".c += [(.b // 0)]", "a: &x 1\nb: *x\nc:\n  - *x\n"),
        (
            SCALAR,
            r#".c += {"z": (.b // 0)}"#,
            "a: &x 1\nb: *x\nc:\n  z: *x\n",
        ),
        (
            SCALAR,
            "(.c, .d) = [(.b // 0)]",
            "a: &x 1\nb: *x\nc:\n  - *x\nd:\n  - *x\n",
        ),
        (
            SCALAR,
            ".c.e = [(.b // 0)]",
            "a: &x 1\nb: *x\nc:\n  e:\n    - *x\n",
        ),
        (
            SCALAR,
            ".c = [(.b // 0)] | .d = 1",
            "a: &x 1\nb: *x\nc:\n  - *x\nd: 1\n",
        ),
        (
            SCALAR,
            ".c = [(.b // 0)] | .c[0] = 9",
            "a: &x 1\nb: *x\nc:\n  - 9\n",
        ),
        (
            "a: &x 1\nb: *x\nc: [*x]\n",
            ".c = [(.a | select(true))]",
            "a: &x 1\nb: *x\nc: [1]\n",
        ),
        (
            "a: &x 1\nb: *x\nc:\n  z: *x\n",
            r#".c = {"z": (.a | select(true))}"#,
            "a: &x 1\nb: *x\nc:\n  z: 1\n",
        ),
        (
            WITH_D,
            ".c = (.d, (.b // 0))",
            "a: &x 1\nb: *x\nd: 2\nc: *x\n",
        ),
        (
            WITH_D,
            ".c = ((.b // 0), .d)",
            "a: &x 1\nb: *x\nd: 2\nc: 2\n",
        ),
        (
            WITH_D,
            ".c = ((.d, (.b // 0)))",
            "a: &x 1\nb: *x\nd: 2\nc: *x\n",
        ),
        (
            WITH_D,
            ".c = (.d, (.a, (.b // 0)))",
            "a: &x 1\nb: *x\nd: 2\nc: *x\n",
        ),
        (
            SCALAR,
            ".c = ((.nope // .a), (.nope // .b))",
            "a: &x 1\nb: *x\nc: *x\n",
        ),
        (
            SCALAR,
            ".c = (.b, (.a | select(true)))",
            "a: &x 1\nb: *x\nc: 1\n",
        ),
        (
            WITH_D,
            "(.c, .e) = (.d, (.b // 0))",
            "a: &x 1\nb: *x\nd: 2\nc: *x\ne: *x\n",
        ),
        (SCALAR, ".c = (1, (.b // 0))", "a: &x 1\nb: *x\nc: *x\n"),
        (
            "a: &x 1\nb: [*x]\n",
            ".c = [(.b[0x0] // 0)]",
            "a: &x 1\nb: [*x]\nc:\n  - *x\n",
        ),
        // Duplicate object keys overwrite any earlier alias slot under that key.
        (
            SCALAR,
            r#".c = {"z": (.b // 0), "z": 1}"#,
            "a: &x 1\nb: *x\nc:\n  z: 1\n",
        ),
        (
            WITH_D,
            r#".c = {"z": (.b // 0), "z": .d}"#,
            "a: &x 1\nb: *x\nd: 2\nc:\n  z: 2\n",
        ),
        (
            SCALAR,
            r#".c = {"z": {"k": (.b // 0)}, "z": {"k": 1}}"#,
            "a: &x 1\nb: *x\nc:\n  z:\n    k: 1\n",
        ),
        // A computed key and a comma inside the array are spelled out.
        (
            SCALAR,
            r#".c = {("k"): (.b // 0)}"#,
            "a: &x 1\nb: *x\nc:\n  k: *x\n",
        ),
        (
            SCALAR,
            ".c = [(.a, (.b // 0))]",
            "a: &x 1\nb: *x\nc:\n  - 1\n  - *x\n",
        ),
        // An empty filter and a computed read of unknown width stay plain.
        (
            SCALAR,
            ".c = [(.a | select(false)), (.b // 0)]",
            "a: &x 1\nb: *x\nc:\n  - 1\n",
        ),
        (SCALAR, ".c = [(.b)]", "a: &x 1\nb: *x\nc:\n  - *x\n"),
        (
            SCALAR,
            ".c = (.b, (.nope // .nope))",
            "a: &x 1\nb: *x\nc: 1\n",
        ),
        (
            "a: &x 1\nb: [*x]\n",
            ".c = [.b[] // 0]",
            "a: &x 1\nb: [*x]\nc:\n  - 1\n",
        ),
        // Negative index source followed by a deletion that shrinks the array.
        (
            "a: &x 1\nc: &y 2\nb: [*x, *y]\n",
            ".d = .b[-1] | del(.b[0])",
            "a: &x 1\nc: &y 2\nb: [*y]\nd: *y\n",
        ),
    ];
    for (input, filter, expected) in cases {
        let (output, exit_code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(exit_code, 0, "filter: {filter} on {input:?}");
        assert_eq!(output, expected, "filter: {filter} on {input:?}");
        let (plain, exit_code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(exit_code, 0, "-o=json filter: {filter} on {input:?}");
        let (roundtrip, exit_code) = run_yq_stdin(".", &output, &["-o=json", "-I=0"])?;
        assert_eq!(exit_code, 0, "roundtrip filter: {filter} on {input:?}");
        assert_eq!(
            plain, roundtrip,
            "roundtrip mismatch: {filter} on {input:?}"
        );
    }
    Ok(())
}

/// Anchor soundness and flag compatibility for computed single-node reads inside constructions
/// (ADR-0018 rule 4(a)): deleting the anchor drops dangling `*x`, and a target before `&x`
/// expands the forward `*x` to its value.
#[test]
fn test_alias_mark_construction_computed_soundness_and_flags_2505() -> Result<()> {
    for (input, filter, args, expected) in [
        (
            "a: &x 1\nb: *x\n",
            ".c = [(.b // 0)] | del(.a)",
            &[][..],
            "b: 1\nc:\n  - 1\n",
        ),
        (
            "c: null\na: &x 1\nb: *x\n",
            ".c = [(.b // 0)]",
            &[][..],
            "c:\n  - 1\na: &x 1\nb: *x\n",
        ),
        (
            "a: &x 1\nb: *x\n",
            ".c = [(.b // 0)]",
            &["-P"][..],
            "a: &x 1\nb: *x\nc:\n  - *x\n",
        ),
        (
            "a: &x 1\nb: *x\n",
            ".c = [(.b // 0)]",
            &["-N"][..],
            "a: &x 1\nb: *x\nc:\n  - *x\n",
        ),
    ] {
        let (output, exit_code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(exit_code, 0, "filter: {filter} args: {args:?}");
        assert_eq!(output, expected, "filter: {filter} args: {args:?}");
    }
    Ok(())
}
