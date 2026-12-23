//! #5053 (item 2): a comment block that follows another, one blank line between them, at the column of the open block
//! the first one closed, before a key that dedents past it: the first block is the last key's foot, and yq gives the
//! second to the key that owns the closed block (`a:` / `  b: 1` / `  # A` / blank / `  # B` / `c: 2` is `# B` on
//! `.a`'s key, printed at column 0 with the blank line that separates it from `c`). Two blank lines, a first block at
//! an odd column, a following key at the same level and a block at the end of the document are not moved
//! (the rows below that stay as they were). Each row is
//! a live yq v4.53.3 capture.

use anyhow::Result;

use crate::run_yq_stdin;

/// (document, filter, flags, expected output).
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    (
        "a:\n  b: 1\n  # A\n\n  # B\nc: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\nc: 2\n",
        ".",
        &["-P"],
        "a:\n  b: 1\n  # A\n# B\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\nc: 2\n",
        ".z = 1",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\nc: 2\nz: 1\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\n---\nb: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n---\nb: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n",
    ),
    (
        "a:\n  b: 1\n  # A\n  # A2\n\n  # B\nc: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n  # A2\n# B\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n  d: 3\nc: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n\n  # B\n  d: 3\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n# B\nc: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n\n  # B\nc: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # B\nc: 2\n",
    ),
    (
        "a:\n  b:\n    c: 1\n   # A\n\n    # B\nd: 2\n",
        ".",
        &[],
        "a:\n  b:\n    c: 1\n    # A\n    # B\nd: 2\n",
    ),
    (
        "a: 1\n# A\n\n# B\nc: 2\n",
        ".",
        &[],
        "a: 1\n# A\n\n# B\nc: 2\n",
    ),
    (
        "a:\n  - 1\n  # A\n\n  # B\nc: 2\n",
        ".",
        &[],
        "a:\n  - 1\n  # A\n# B\n\nc: 2\n",
    ),
    (
        "a:\n  b:\n    c: 1\n    # A\n\n # B\n\n---\nb: 2\n",
        ".",
        &[],
        "a:\n  b:\n    c: 1\n    # A\n# B\n---\nb: 2\n",
    ),
    (
        "k:\n  a:\n    b: 1\n    # A\n\n    # B\nc: 2\n",
        ".",
        &[],
        "k:\n  a:\n    b: 1\n    # A\n# B\n\nc: 2\n",
    ),
    (
        "a:\n  b:\n    c: 1\n    # A\n\n    # B\nd: 2\n",
        ".",
        &[],
        "a:\n  b:\n    c: 1\n    # A\n# B\n\nd: 2\n",
    ),
    (
        "x:\n  a:\n    b: 1\n    # A\n\n    # B\n  c: 2\n",
        ".",
        &[],
        "x:\n  a:\n    b: 1\n    # A\n  # B\n\n  c: 2\n",
    ),
    (
        "x:\n  a:\n    b: 1\n    # A\n\n    # B\n\n---\nz: 1\n",
        ".",
        &[],
        "x:\n  a:\n    b: 1\n    # A\n# B\n---\nz: 1\n",
    ),
    (
        "a:\n  b:\n    c: 1\n    # A\n\n# B\n\n---\nz: 1\n",
        ".",
        &[],
        "a:\n  b:\n    c: 1\n    # A\n# B\n---\nz: 1\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n    # B\nc: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n # B\nc: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n    # B\nc: 2\n",
        ".",
        &["-P"],
        "a:\n  b: 1\n  # A\n# B\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\nc: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n    # B\n\nc: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\n\nc: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\n  # C\nc: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\n# C\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\n  # C\n\nc: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\n# C\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\n  # C\n\n  # D\n\nc: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\n# C\n\n# D\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n  # A2\n\n  # B\n  # B2\n\n    # C\nc: 2\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n  # A2\n# B\n# B2\n\n# C\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\n  # C\nc: 2\n",
        ".",
        &["-P"],
        "a:\n  b: 1\n  # A\n# B\n\n# C\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\nc: 2\n",
        ".",
        &["-P"],
        "a:\n  b: 1\n  # A\n# B\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\n  # C\nc: 2\n",
        ".z = 1",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\n# C\n\nc: 2\nz: 1\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n---\nz: 1\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n---\nz: 1\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n    # B\n\n---\nz: 1\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n---\nz: 1\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\n  # C\n---\nz: 1\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\n# C\n---\nz: 1\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\n  # C\n\n---\nz: 1\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\n# C\n---\nz: 1\n",
    ),
    (
        "x:\n  a:\n    b: 1\n    # A\n\n    # B\n\n    # C\n\nd: 2\n",
        ".",
        &[],
        "x:\n  a:\n    b: 1\n    # A\n# B\n\n# C\n\nd: 2\n",
    ),
    (
        "x:\n  a:\n    b: 1\n    # A\n\n   # B\nc: 2\n",
        ".",
        &[],
        "x:\n  a:\n    b: 1\n    # A\n# B\n\nc: 2\n",
    ),
    (
        "a:\r\n  b: 1\r\n  # A\r\n\r\n    # B\r\nc: 2\r\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\nc: 2\n",
    ),
    (
        "a:\r\n  b: 1\r\n  # A\r\n\r\n  # B\r\n\r\n  # C\r\nc: 2\r\n",
        ".",
        &[],
        "a:\n  b: 1\n  # A\n# B\n\n# C\n\nc: 2\n",
    ),
    (
        "x:\n  a:\n    b: 1\n    # A\n\n  # B\nc: 2\n",
        ".",
        &[],
        "x:\n  a:\n    b: 1\n    # A\n  # B\nc: 2\n",
    ),
    (
        "x:\n  a:\n    b: 1\n    # A\n\n  # B\n\n  # C\nc: 2\n",
        ".",
        &[],
        "x:\n  a:\n    b: 1\n    # A\n  # B\n\n  # C\nc: 2\n",
    ),
    (
        "x:\n  a:\n    b: 1\n    # A\n\n  # B\n\nc: 2\n",
        ".",
        &[],
        "x:\n  a:\n    b: 1\n    # A\n  # B\nc: 2\n",
    ),
    // Deferred, owner, document, and detached foot blocks preserve a trailing blank line in
    // `foot_comment` without printing an extra blank line before a sibling, marker, or EOF.
    (
        "s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n    # c2\n\n- b: 2\n  u: 3\n",
        "(.s[1].b | key) | foot_comment",
        &[],
        "c2\n\n",
    ),
    (
        "s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n    # c2\n- b: 2\n  u: 3\n",
        "(.s[1].b | key) | foot_comment",
        &[],
        "c2\n",
    ),
    (
        "s:\r\n- a: 1\r\n  w:\r\n    l: x\r\n    # c1\r\n\r\n    # c2\r\n- b: 2\r\n  u: 3\r\n",
        "(.s[1].b | key) | foot_comment",
        &[],
        "c2\n\n",
    ),
    (
        "s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n    # c2\n\n    # c3\n\n- b: 2\n  u: 3\n",
        "(.s[1].b | key) | foot_comment",
        &[],
        "c2\n\nc3\n\n",
    ),
    (
        "s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n    # c2\n\n- b\n",
        ".s[1] | foot_comment",
        &[],
        "c2\n\n",
    ),
    (
        "s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n    # c2\n\n- b\n",
        ".",
        &[],
        "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n  - b\n  # c2\n",
    ),
    (
        "s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n    # c2\n\n- b\n",
        ".",
        &["-P"],
        "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n  - b\n  # c2\n",
    ),
    (
        "s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n    # c2\n\n- b: 2\n",
        ".",
        &[],
        "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n  - b: 2\n    # c2\n",
    ),
    (
        "s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n    # c2\n\n- b: 2\n",
        ".",
        &["-P"],
        "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n  - b: 2\n    # c2\n",
    ),
    (
        "s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n    # c2\n\n- b: 2\n",
        ".z = 1",
        &[],
        "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n  - b: 2\n    # c2\nz: 1\n",
    ),
    (
        "s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n    # c2\n\n- b: 2\n  u: 3\n",
        ".",
        &["-P"],
        "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n  - b: 2\n    # c2\n\n    u: 3\n",
    ),
    (
        "s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n    # c2\n\n- b: 2\n  u: 3\n",
        ".z = 1",
        &[],
        "s:\n  - a: 1\n    w:\n      l: x\n      # c1\n  - b: 2\n    # c2\n\n    u: 3\nz: 1\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\nc: 2\n",
        "(.a | key) | foot_comment",
        &[],
        "B\n\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\nc: 2\n",
        "(.a | key) | foot_comment",
        &[],
        "B\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\n---\nb: 2\n",
        "select(di == 0) | (.a | key) | foot_comment",
        &["-o=json"],
        "\"B\\n\"\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n---\nz: 1\n",
        "select(di == 0) | (.a | key) | foot_comment",
        &["-o=json"],
        "\"B\"\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\nc: 2\n",
        ".",
        &["-P"],
        "a:\n  b: 1\n  # A\n# B\n\nc: 2\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\n---\nb: 2\n",
        ".",
        &["-P"],
        "a:\n  b: 1\n  # A\n# B\n---\nb: 2\n",
    ),
    (
        "a: 1\n\n# A\n\n",
        ". | foot_comment",
        &["-o=json"],
        "\"A\\n\"\n",
    ),
    ("a: 1\n\n# A\n\n", ".", &[], "a: 1\n# A\n"),
    ("a: 1\n\n# A\n\n", ".", &["-P"], "a: 1\n# A\n"),
    (
        "a: 1\n\n# A\n\n---\nb: 2\n",
        "select(di == 0) | . | foot_comment",
        &["-o=json"],
        "\"A\\n\"\n",
    ),
    (
        "a: 1\r\n\r\n# A\r\n",
        ". | foot_comment",
        &["-o=json"],
        "\"A\\n\"\n",
    ),
    ("a: 1\r\n\r\n# A\r\n", ".", &[], "a: 1\n# A\n"),
    ("a: 1\r\n\r\n# A\r\n", ".", &["-P"], "a: 1\n# A\n"),
    (
        "j:\n  b:\n    steps:\n      - run: x\n      # t1\n\n      # t2\n\n",
        ". | foot_comment",
        &["-o=json"],
        "\"t2\\n\"\n",
    ),
    (
        "j:\n  b:\n    steps:\n      - run: x\n      # t1\n\n      # t2\n",
        ". | foot_comment",
        &["-o=json"],
        "\"t2\"\n",
    ),
    (
        "a:\n  c: 1\n\n  # C\n\n  # D\n\nd: 1\n",
        "(.a.c | key) | foot_comment",
        &["-o=json"],
        "\"C\\n\\nD\\n\"\n",
    ),
    (
        "a: 1\n# A\n\nb: 2\n",
        "(.a | key) | foot_comment",
        &["-o=json"],
        "\"A\"\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\nc: 2\n",
        "(.a.b | key) | foot_comment",
        &["-o=json"],
        "\"A\"\n",
    ),
    (
        "z: 1\n---\na: 1\n\n# A\n\n",
        "select(di == 1) | foot_comment",
        &["-o=json"],
        "\"A\\n\"\n",
    ),
    (
        "z: 1\n---\na: 1\n\n# A\n\n",
        ".",
        &["-P"],
        "z: 1\n---\na: 1\n# A\n",
    ),
    // Other foot-comment consumers (`keys`, `@yaml`, `-o=kyaml`, flow layout) strip the same
    // single trailing empty marker so no extra blank line or indented blank line is emitted.
    (
        "a:\n  b: 1\n  # A\n\n  # B\n\nc: 2\n",
        "keys",
        &[],
        "- a\n# B\n\n- c\n",
    ),
    (
        "a:\n  b: 1\n  # A\n\n  # B\nc: 2\n",
        "keys",
        &[],
        "- a\n# B\n\n- c\n",
    ),
    (
        "a:\n  c: 1\n\n  # C\n\n  # D\n\nd: 1\n",
        ".a | keys",
        &[],
        "- c\n# C\n\n# D\n",
    ),
    (
        "hello\n\n# A\n\n",
        ". | @yaml",
        &["-o=json"],
        "\"hello\\n# A\\n\"\n",
    ),
    (
        "hello\n\n# A\n",
        ". | @yaml",
        &["-o=json"],
        "\"hello\\n# A\\n\"\n",
    ),
    (
        "s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n    # c2\n\n- b\n",
        ".s[1] | @yaml",
        &["-o=json"],
        "\"b\\n# c2\\n\"\n",
    ),
    (
        "s:\n- a: 1\n  w:\n    l: x\n    # c1\n\n    # c2\n- b\n",
        ".s[1] | @yaml",
        &["-o=json"],
        "\"b\\n# c2\\n\"\n",
    ),
    (
        "a: 1\n\n# A\n\n",
        ".",
        &["-o=kyaml"],
        "{\n  a: 1,\n}\n# A\n",
    ),
    ("a: 1\n\n# A\n", ".", &["-o=kyaml"], "{\n  a: 1,\n}\n# A\n"),
    (
        "a: 1\n\n# A\n\n# B\n\n",
        ".",
        &["-o=kyaml"],
        "{\n  a: 1,\n}\n# A\n\n# B\n",
    ),
    (
        "a:\n  c: 1\n\n  # C\n\n  # D\n\nd: 1\n",
        ".a style = \"flow\"",
        &[],
        "a: {c: 1,\n  # C\n\n  # D\n}\nd: 1\n",
    ),
    (
        "a:\n  c: 1\n  # C\nd: 1\n",
        ".a style = \"flow\"",
        &[],
        "a: {c: 1,\n  # C\n}\nd: 1\n",
    ),
];

#[test]
fn test_second_foot_block_after_a_blank_belongs_to_the_outer_key_5053() -> Result<()> {
    for (doc, filter, flags, expected) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*expected, 0),
            "{doc:?} {filter} {flags:?}"
        );
    }
    Ok(())
}
