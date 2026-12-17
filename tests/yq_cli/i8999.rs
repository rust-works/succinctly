//! #8999: a mapping key's line comment whose value is a next-line flow collection (or alias /
//! commented scalar) is held in go-yaml's `emitter.key_line_comment` slot for the next eligible
//! mapping entry, or dropped at EOF — matching yq v4.53.3 across `.`, writes, slices, `sort_keys`,
//! `to_yaml`, `-P`, and comment getters.
//!
//! Every expected output below was captured live from pinned yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

fn assert_rows(rows: &[(&str, &[&str], &str, &str)]) -> Result<()> {
    for &(filter, args, doc, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!(
            (out.as_str(), code),
            (want, 0),
            "{args:?} {filter} over {doc:?}"
        );
    }
    Ok(())
}

#[test]
fn nextline_flow_key_line_comment_flushes_to_next_entry_8999() -> Result<()> {
    assert_rows(&[
        // Core #8999 repros (with and without inner head comments).
        (".", &[], "x: # lc\n  [1]\ny: 1\n", "x: [1]\ny: 1 # lc\n"),
        (
            ".",
            &[],
            "x: # lc\n  # inner\n  [1]\ny: 1\n",
            "x: [\n  # inner\n  1]\ny: 1 # lc\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  # inner1\n  # inner2\n  [1]\ny: 1\n",
            "x: [\n  # inner1\n  # inner2\n  1]\ny: 1 # lc\n",
        ),
        (".", &[], "x: # lc\n  [1]\n", "x: [1]\n"),
        (
            ".",
            &[],
            "x: # lc\n  # inner\n  [1]\n",
            "x: [\n  # inner\n  1]\n",
        ),
        // Flow mappings and empty flow collections.
        (
            ".",
            &[],
            "x: # lc\n  {a: 1}\ny: 1\n",
            "x: {a: 1}\ny: 1 # lc\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  # inner\n  {a: 1}\ny: 1\n",
            "x: {\n  # inner\n  a: 1}\ny: 1 # lc\n",
        ),
        (".", &[], "x: # lc\n  {a: 1}\n", "x: {a: 1}\n"),
        (
            ".",
            &[],
            "x: # lc\n  # inner\n  {a: 1}\n",
            "x: {\n  # inner\n  a: 1}\n",
        ),
        (".", &[], "x: # lc\n  []\ny: 1\n", "x: []\ny: 1 # lc\n"),
        (
            ".",
            &[],
            "x: # lc\n  # inner\n  []\ny: 1\n",
            "x: []\n# inner\ny: 1 # lc\n",
        ),
        (".", &[], "x: # lc\n  {}\ny: 1\n", "x: {}\ny: 1 # lc\n"),
        (
            ".",
            &[],
            "x: # lc\n  # inner\n  {}\ny: 1\n",
            "x: {\n  # inner\n}\ny: 1 # lc\n",
        ),
        (".", &[], "x: # lc\n  []\n", "x: []\n"),
        (".", &[], "x: # lc\n  {}\n", "x: {}\n"),
        // Multi-line flow collections and blank lines.
        (
            ".",
            &[],
            "x: # lc\n  [1,\n  2]\ny: 1\n",
            "x: [1, 2]\ny: 1 # lc\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  # inner\n  [1,\n  2]\ny: 1\n",
            "x: [\n  # inner\n  1, 2]\ny: 1 # lc\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  {a: 1,\n  b: 2}\ny: 1\n",
            "x: {a: 1, b: 2}\ny: 1 # lc\n",
        ),
        (".", &[], "x: # lc\n\n  [1]\ny: 1\n", "x: [1]\ny: 1 # lc\n"),
        (
            ".",
            &[],
            "x: # lc\n\n  # inner\n  [1]\ny: 1\n",
            "x: [\n  # inner\n  1]\ny: 1 # lc\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  # inner\n\n  [1]\ny: 1\n",
            "x: [\n  # inner\n  1]\ny: 1 # lc\n",
        ),
        // `-I 4` and `to_yaml`.
        (
            ".",
            &["-I", "4"],
            "x: # lc\n  # inner\n  [1]\ny: 1\n",
            "x: [\n    # inner\n    1]\ny: 1 # lc\n",
        ),
        (
            ". | to_yaml",
            &["-o=json", "-I=0"],
            "x: # lc\n  # inner\n  [1]\ny: 1\n",
            "\"x: [\\n  # inner\\n  1]\\ny: 1 # lc\\n\"\n",
        ),
        // Multi-document boundary never leaks a held key comment.
        (
            ".",
            &[],
            "x: # lc\n  [1]\n---\ny: 1\n",
            "x: [1]\n---\ny: 1\n",
        ),
    ])
}

#[test]
fn held_key_comment_flush_rules_and_nesting_8999() -> Result<()> {
    assert_rows(&[
        // Flow value with its own line comment keeps it while key comment stays held.
        (
            ".",
            &[],
            "x: # lc\n  [1] # flc\ny: 1\n",
            "x: [1] # flc\ny: 1 # lc\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  # inner\n  [1] # flc\ny: 1\n",
            "x: [\n  # inner\n  1] # flc\ny: 1 # lc\n",
        ),
        // Next entry with its own line comment leaves the held comment waiting.
        (
            ".",
            &[],
            "x: # lc\n  [1]\ny: 1 # ylc\n",
            "x: [1]\ny: 1 # ylc\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  [1]\ny: 1 # ylc\nz: 2\n",
            "x: [1]\ny: 1 # ylc\nz: 2 # lc\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  [1]\ny: [2]\nz: 3\n",
            "x: [1]\ny: [2]\nz: 3 # lc\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  [1]\ny: []\nz: 3\n",
            "x: [1]\ny: []\nz: 3 # lc\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  [1]\ny: |\n  hi\n",
            "x: [1]\ny: | # lc\n  hi\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  [1]\ny:\n  a: 1\n",
            "x: [1]\ny: # lc\n  a: 1\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  [1]\ny:\n  - 2\n",
            "x: [1]\ny: # lc\n  - 2\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  [1]\ny: &anc\n  a: 2\n",
            "x: [1]\ny: # lc\n&anc\n  a: 2\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  [1]\ny:\nz: 2\n",
            "x: [1]\ny: # lc\nz: 2\n",
        ),
        // Later key with its own key comment replaces the held one.
        (
            ".",
            &[],
            "x: # lc\n  [1]\ny: # yk\n  a: 2\nz: 3\n",
            "x: [1]\ny: # yk\n  a: 2\nz: 3\n",
        ),
        (
            ".",
            &[],
            "x: # lc1\n  [1]\ny: # lc2\n  [2]\nz: 3\n",
            "x: [1]\ny: [2]\nz: 3 # lc2\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  [1]\n# yhead\ny: 1\n",
            "x: [1]\n# yhead\ny: 1 # lc\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  # inner\n  [1]\n# yhead\ny: 1\n",
            "x: [\n  # inner\n  1]\n# yhead\ny: 1 # lc\n",
        ),
        // Anchored/tagged flow values, aliases, and commented scalars.
        (
            ".",
            &[],
            "x: # lc\n  &a [1]\ny: 1\n",
            "x: &a [1]\ny: 1 # lc\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  !t [1]\ny: 1\n",
            "x: !t [1]\ny: 1 # lc\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  # inner\n  &a [1]\ny: 1\n",
            "x: &a [\n  # inner\n  1]\ny: 1 # lc\n",
        ),
        (
            ".",
            &[],
            "a: &a [1]\nx: # lc\n  *a\ny: 1\n",
            "a: &a [1]\nx: *a\ny: 1 # lc\n",
        ),
        (
            ".",
            &[],
            "a: &a 1\nx: # lc\n  [1]\ny: *a\nz: 3\n",
            "a: &a 1\nx: [1]\ny: *a\nz: 3 # lc\n",
        ),
        (
            ".",
            &[],
            "x: # lc\n  1 # vc\ny: 2\n",
            "x: 1 # vc\ny: 2 # lc\n",
        ),
        // Nested mappings, sequence items, slices, and collected sequences.
        (
            ".",
            &[],
            "outer:\n  x: # lc\n    [1]\n  y: 1\n",
            "outer:\n  x: [1]\n  y: 1 # lc\n",
        ),
        (
            ".",
            &[],
            "outer:\n  x: # lc\n    [1]\nz: 2\n",
            "outer:\n  x: [1]\nz: 2 # lc\n",
        ),
        (
            ".",
            &[],
            "outer:\n  x: # lc\n    # inner\n    [1]\nz: 2\n",
            "outer:\n  x: [\n    # inner\n    1]\nz: 2 # lc\n",
        ),
        (
            ".",
            &[],
            "- x: # lc\n    [1]\n  y: 1\n",
            "- x: [1]\n  y: 1 # lc\n",
        ),
        (
            ".",
            &[],
            "- x: # lc\n    [1]\n- 2\n- z: 3\n",
            "- x: [1]\n- 2\n- z: 3 # lc\n",
        ),
        (
            ".",
            &[],
            "a:\n  - x: # lc\n      [1]\n  - 2\nb: 3\n",
            "a:\n  - x: [1]\n  - 2\nb: 3 # lc\n",
        ),
        (
            ".[0:]",
            &[],
            "- x: # lc\n    [1]\n- y: 2\n",
            "- x: [1]\n- y: 2 # lc\n",
        ),
        (
            "[.[]]",
            &[],
            "- x: # lc\n    [1]\n- y: 2\n",
            "- x: [1]\n- y: 2 # lc\n",
        ),
        // Two-line (floated + own) key comments on flow values.
        (
            ".",
            &[],
            "a: &anc # floated\n  b: # own\n    {c: 1}\n  d: 3\n",
            "a: &anc\n  b: {c: 1}\n  d: 3 # floated\n  # own\n",
        ),
        (
            ".",
            &[],
            "a: &anc # floated\n  b: # own\n    {c: 1}\nz: 3\n",
            "a: &anc\n  b: {c: 1}\nz: 3 # floated\n\n# own\n",
        ),
        // Explicit keys with flow values.
        (".", &[], "? x # lc\n: [1]\ny: 1\n", "x: [1]\ny: 1 # lc\n"),
        (
            ".",
            &[],
            "? x # lc\n:\n  # inner\n  [1]\ny: 1\n",
            "x: [\n  # inner\n  1]\ny: 1 # lc\n",
        ),
        // Control cases stay unchanged.
        (".", &[], "x: [1] # lc\ny: 1\n", "x: [1] # lc\ny: 1\n"),
        (".", &[], "x: # lc\n  1\ny: 1\n", "x: 1 # lc\ny: 1\n"),
        (
            ".",
            &[],
            "x: # lc\n  # inner\n  1\ny: 1\n",
            "x: 1 # lc\n# inner\ny: 1\n",
        ),
        (".", &[], "x: # lc\n  - 1\ny: 1\n", "x: # lc\n  - 1\ny: 1\n"),
        (
            ".",
            &[],
            "x: # lc\n  a: 1\ny: 1\n",
            "x: # lc\n  a: 1\ny: 1\n",
        ),
        (".", &[], "x: &a # lc\n  [1]\ny: 1\n", "x: &a [1]\ny: 1\n"),
    ])
}

#[test]
fn comment_getters_keep_key_and_value_attribution_8999() -> Result<()> {
    assert_rows(&[
        (
            ".x | key | line_comment",
            &[],
            "x: # lc\n  [1]\ny: 1\n",
            "lc\n",
        ),
        (".x | line_comment", &[], "x: # lc\n  [1]\ny: 1\n", "\n"),
        (".x | head_comment", &[], "x: # lc\n  [1]\ny: 1\n", "\n"),
        (".y | line_comment", &[], "x: # lc\n  [1]\ny: 1\n", "\n"),
        (
            ".x | key | line_comment",
            &[],
            "x: # lc\n  # inner\n  [1]\ny: 1\n",
            "lc\n",
        ),
        (
            ".x | head_comment",
            &[],
            "x: # lc\n  # inner\n  [1]\ny: 1\n",
            "inner\n",
        ),
        (
            ".x | line_comment",
            &[],
            "x: # lc\n  # inner\n  [1] # flc\ny: 1\n",
            "flc\n",
        ),
        (
            ".x[0] | head_comment",
            &[],
            "x: # lc\n  # inner\n  [1]\ny: 1\n",
            "\n",
        ),
        (".x", &[], "x: # lc\n  [1]\ny: 1\n", "[1]\n"),
        (
            ".x",
            &[],
            "x: # lc\n  # inner\n  [1]\ny: 1\n",
            "# inner\n[1]\n",
        ),
    ])
}

#[test]
fn writes_pretty_and_dom_route_match_yq_8999() -> Result<()> {
    assert_rows(&[
        // Writes on basic flow sequence.
        (
            ".y = 2",
            &[],
            "x: # lc\n  [1]\ny: 1\n",
            "x: [1]\ny: 2 # lc\n",
        ),
        (
            ".x[0] = 5",
            &[],
            "x: # lc\n  [1]\ny: 1\n",
            "x: [5]\ny: 1 # lc\n",
        ),
        (
            "del(.x[0])",
            &[],
            "x: # lc\n  [1]\ny: 1\n",
            "x: []\ny: 1 # lc\n",
        ),
        ("del(.y)", &[], "x: # lc\n  [1]\ny: 1\n", "x: [1]\n"),
        (
            ".z = 9",
            &[],
            "x: # lc\n  [1]\ny: 1\n",
            "x: [1]\ny: 1 # lc\nz: 9\n",
        ),
        (
            ".z = 9",
            &[],
            "x: # lc\n  [1]\ny: 1 # ylc\n",
            "x: [1]\ny: 1 # ylc\nz: 9 # lc\n",
        ),
        // Writes with inner head comments.
        (
            ".y = 2",
            &[],
            "x: # lc\n  # inner\n  [1]\ny: 1\n",
            "x: [\n  # inner\n  1]\ny: 2 # lc\n",
        ),
        (
            ".x[0] = 5",
            &[],
            "x: # lc\n  # inner\n  [1]\ny: 1\n",
            "x: [\n  # inner\n  5]\ny: 1 # lc\n",
        ),
        (
            "del(.x[0])",
            &[],
            "x: # lc\n  # inner\n  [1]\ny: 1\n",
            "x: []\n# inner\ny: 1 # lc\n",
        ),
        (
            "del(.y)",
            &[],
            "x: # lc\n  # inner\n  [1]\ny: 1\n",
            "x: [\n  # inner\n  1]\n",
        ),
        // Flow map writes.
        (
            ".y = 2",
            &[],
            "x: # lc\n  {a: 1}\ny: 1\n",
            "x: {a: 1}\ny: 2 # lc\n",
        ),
        (
            ".x.a = 5",
            &[],
            "x: # lc\n  # inner\n  {a: 1}\ny: 1\n",
            "x: {\n  # inner\n  a: 5}\ny: 1 # lc\n",
        ),
        (
            "del(.x.a)",
            &[],
            "x: # lc\n  # inner\n  {a: 1}\ny: 1\n",
            "x: {\n  # inner\n}\ny: 1 # lc\n",
        ),
        // Kind-changing and copy writes.
        (".x = 5", &[], "x: # lc\n  [1]\ny: 1\n", "x: 5 # lc\ny: 1\n"),
        (
            ".x = {\"a\": 1}",
            &[],
            "x: # lc\n  [1]\ny: 1\n",
            "x: # lc\n  a: 1\ny: 1\n",
        ),
        (
            ".x = .s",
            &[],
            "s: [1]\nx: # lc\n  - 9\ny: 1\n",
            "s: [1]\nx: [1]\ny: 1 # lc\n",
        ),
        (
            ".x = .s",
            &[],
            "s: [1]\nx: # lc\n  - 9\n",
            "s: [1]\nx: [1]\n",
        ),
        (
            ".x += [2]",
            &[],
            "x: # lc\n  [1]\ny: 1\n",
            "x: [1, 2]\ny: 1 # lc\n",
        ),
        (
            ".x += [2]",
            &[],
            "x: # lc\n  []\ny: 1\n",
            "x: # lc\n  - 2\ny: 1\n",
        ),
        ("del(.x)", &[], "x: # lc\n  [1]\ny: 1\n", "y: 1\n"),
        // Style and comment metadata writes.
        (
            ".x style = \"\"",
            &[],
            "x: # lc\n  [1]\ny: 1\n",
            "x: # lc\n  - 1\ny: 1\n",
        ),
        (
            ".x style = \"flow\"",
            &[],
            "x: # lc\n  - 1\ny: 1\n",
            "x: [1]\ny: 1 # lc\n",
        ),
        (
            ".x line_comment = \"flc\"",
            &[],
            "x: # lc\n  [1]\ny: 1\n",
            "x: [1] # flc\ny: 1 # lc\n",
        ),
        (
            "(.x | key) line_comment = \"\"",
            &[],
            "x: # lc\n  [1]\ny: 1\n",
            "x: [1]\ny: 1\n",
        ),
        // `sort_keys`, `-P`, and DOM identity (`--arg`).
        (
            "sort_keys(.)",
            &[],
            "b: 1\na: # lc\n  [1]\n",
            "a: [1]\nb: 1 # lc\n",
        ),
        (
            "sort_keys(.)",
            &[],
            "b: # lc\n  [1]\na: 1\n",
            "a: 1\nb: [1]\n",
        ),
        (
            ".",
            &["-P"],
            "x: # lc\n  [1]\ny: 1\n",
            "x: # lc\n  - 1\ny: 1\n",
        ),
        (
            ".",
            &["-P"],
            "x: # lc\n  # inner\n  [1]\ny: 1\n",
            "x: # lc\n  # inner\n  - 1\ny: 1\n",
        ),
        (
            ".",
            &["-P"],
            "x: # lc\n  [1] # flc\ny: 1\n",
            "x: # lc\n  - 1\ny: 1 # flc\n",
        ),
        (
            ".",
            &["--arg", "k", "v"],
            "x: # lc\n  # inner\n  [1]\ny: 1\n",
            "x: [\n  # inner\n  1]\ny: 1 # lc\n",
        ),
        (
            ".",
            &["--arg", "k", "v"],
            "a: &anc # floated\n  b: # own\n    {c: 1}\n  d: 3\n",
            "a: &anc\n  b: {c: 1}\n  d: 3 # floated\n  # own\n",
        ),
        (
            ".",
            &["--arg", "k", "v"],
            "a: &anc # floated\n  b: # own\n    {c: 1}\nz: 3\n",
            "a: &anc\n  b: {c: 1}\nz: 3 # floated\n\n# own\n",
        ),
    ])
}

/// ADR-0018 rule 4(a): when a two-line held key comment lands on a block scalar, only the first
/// comment line sits on the block header and the continuation line follows the body with no
/// leading blank line (which would become a trailing newline in keep-chomping `|+`/`>+` scalars),
/// matching across streaming and DOM routes and reading back cleanly (yq v4.53.3 puts `# own`
/// inside the block body, corrupting the scalar value to `"# own\nhi\n"`).
#[test]
fn two_line_held_key_comment_on_block_scalar_reads_back_8999() -> Result<()> {
    let top_doc = "a: &anc # floated\n  b: # own\n    [1]\nz: |\n  hi\n";
    let top_want = "a: &anc\n  b: [1]\nz: | # floated\n  hi\n# own\n";
    let top_write_want = "a: &anc\n  b: [1]\nz: | # floated\n  hi\n# own\nw: 1\n";

    let nested_doc = "a: &anc # floated\n  b: # own\n    [1]\n  c: |\n    hi\n";
    let nested_want = "a: &anc\n  b: [1]\n  c: | # floated\n    hi\n  # own\n";
    let nested_write_want = "a: &anc\n  b: [1]\n  c: | # floated\n    hi\n  # own\nw: 1\n";

    let lit_keep_doc = "a: &anc # floated\n  b: # own\n    [1]\nz: |+\n  hi\n\n";
    let lit_keep_want = "a: &anc\n  b: [1]\nz: |+ # floated\n  hi\n\n# own\n";
    let lit_keep_write_want = "a: &anc\n  b: [1]\nz: |+ # floated\n  hi\n\n# own\nw: 1\n";

    let folded_keep_doc = "a: &anc # floated\n  b: # own\n    [1]\nz: >+\n  hi\n\n";
    let folded_keep_want = "a: &anc\n  b: [1]\nz: >+ # floated\n  hi\n\n# own\n";
    let folded_keep_write_want = "a: &anc\n  b: [1]\nz: >+ # floated\n  hi\n\n# own\nw: 1\n";

    let lit_keep_sib_doc = "a: &anc # floated\n  b: # own\n    [1]\nz: |+\n  hi\n\nw: 1\n";
    let lit_keep_sib_want = "a: &anc\n  b: [1]\nz: |+ # floated\n  hi\n\n# own\nw: 1\n";
    let lit_keep_sib_write_want = "a: &anc\n  b: [1]\nz: |+ # floated\n  hi\n\n# own\nw: 2\n";

    let nl_only_doc = "a: &anc # floated\n  b: # own\n    [1]\nz: |+\n  \n\n";
    let nl_only_want = "a: &anc\n  b: [1]\nz: |+ # floated\n\n\n# own\n";
    let nl_only_write_want = "a: &anc\n  b: [1]\nz: |+ # floated\n\n\n# own\nw: 1\n";

    let scalar_doc = "a: &anc # floated\n  b: # own\n    [1]\nz: 1\n";

    let cases: &[(&str, &[&str], &str, &str, &str)] = &[
        // Clipped `|` at root and nested.
        (
            ".",
            &[],
            top_doc,
            top_want,
            "{\"a\":{\"b\":[1]},\"z\":\"hi\\n\"}\n",
        ),
        (
            ".",
            &["--arg", "k", "v"],
            top_doc,
            top_want,
            "{\"a\":{\"b\":[1]},\"z\":\"hi\\n\"}\n",
        ),
        (
            ".w = 1",
            &[],
            top_doc,
            top_write_want,
            "{\"a\":{\"b\":[1]},\"z\":\"hi\\n\",\"w\":1}\n",
        ),
        (
            ".",
            &[],
            nested_doc,
            nested_want,
            "{\"a\":{\"b\":[1],\"c\":\"hi\\n\"}}\n",
        ),
        (
            ".",
            &["--arg", "k", "v"],
            nested_doc,
            nested_want,
            "{\"a\":{\"b\":[1],\"c\":\"hi\\n\"}}\n",
        ),
        (
            ".w = 1",
            &[],
            nested_doc,
            nested_write_want,
            "{\"a\":{\"b\":[1],\"c\":\"hi\\n\"},\"w\":1}\n",
        ),
        // Keep-chomping `|+` with trailing blank line.
        (
            ".",
            &[],
            lit_keep_doc,
            lit_keep_want,
            "{\"a\":{\"b\":[1]},\"z\":\"hi\\n\\n\"}\n",
        ),
        (
            ".",
            &["--arg", "k", "v"],
            lit_keep_doc,
            lit_keep_want,
            "{\"a\":{\"b\":[1]},\"z\":\"hi\\n\\n\"}\n",
        ),
        (
            ".w = 1",
            &[],
            lit_keep_doc,
            lit_keep_write_want,
            "{\"a\":{\"b\":[1]},\"z\":\"hi\\n\\n\",\"w\":1}\n",
        ),
        // Keep-chomping `>+` with trailing blank line.
        (
            ".",
            &[],
            folded_keep_doc,
            folded_keep_want,
            "{\"a\":{\"b\":[1]},\"z\":\"hi\\n\\n\"}\n",
        ),
        (
            ".",
            &["--arg", "k", "v"],
            folded_keep_doc,
            folded_keep_want,
            "{\"a\":{\"b\":[1]},\"z\":\"hi\\n\\n\"}\n",
        ),
        (
            ".w = 1",
            &[],
            folded_keep_doc,
            folded_keep_write_want,
            "{\"a\":{\"b\":[1]},\"z\":\"hi\\n\\n\",\"w\":1}\n",
        ),
        // Keep-chomping `|+` with a following sibling.
        (
            ".",
            &[],
            lit_keep_sib_doc,
            lit_keep_sib_want,
            "{\"a\":{\"b\":[1]},\"z\":\"hi\\n\\n\",\"w\":1}\n",
        ),
        (
            ".",
            &["--arg", "k", "v"],
            lit_keep_sib_doc,
            lit_keep_sib_want,
            "{\"a\":{\"b\":[1]},\"z\":\"hi\\n\\n\",\"w\":1}\n",
        ),
        (
            ".w = 2",
            &[],
            lit_keep_sib_doc,
            lit_keep_sib_write_want,
            "{\"a\":{\"b\":[1]},\"z\":\"hi\\n\\n\",\"w\":2}\n",
        ),
        // Newline-only keep-chomping `|+`.
        (
            ".",
            &[],
            nl_only_doc,
            nl_only_want,
            "{\"a\":{\"b\":[1]},\"z\":\"\\n\\n\"}\n",
        ),
        (
            ".",
            &["--arg", "k", "v"],
            nl_only_doc,
            nl_only_want,
            "{\"a\":{\"b\":[1]},\"z\":\"\\n\\n\"}\n",
        ),
        (
            ".w = 1",
            &[],
            nl_only_doc,
            nl_only_write_want,
            "{\"a\":{\"b\":[1]},\"z\":\"\\n\\n\",\"w\":1}\n",
        ),
        // DOM write producing a keep-chomping `|+` block scalar.
        (
            ".z = \"hi\\n\\n\"",
            &[],
            scalar_doc,
            lit_keep_want,
            "{\"a\":{\"b\":[1]},\"z\":\"hi\\n\\n\"}\n",
        ),
        (
            ".z = \"hi\\n\\n\" | .w = 1",
            &[],
            scalar_doc,
            lit_keep_write_want,
            "{\"a\":{\"b\":[1]},\"z\":\"hi\\n\\n\",\"w\":1}\n",
        ),
    ];
    for &(filter, args, doc, want_yaml, want_json) in cases {
        let (rendered, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!(
            (rendered.as_str(), code),
            (want_yaml, 0),
            "{args:?} {filter} over {doc:?}"
        );
        let (readback, rb_code) = run_yq_stdin(".", &rendered, &["-o=json", "-I=0"])?;
        assert_eq!(
            (readback.as_str(), rb_code),
            (want_json, 0),
            "read-back of {rendered:?}"
        );
    }
    Ok(())
}
