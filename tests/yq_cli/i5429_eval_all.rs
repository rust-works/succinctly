//! ADR-0030 P2, slice 6 (#5429, #4380): `--eval-all` keeps the presentation of the nodes it
//! copies into a built array or mapping. `ea` evaluates each document through a reindexed copy of
//! its value, which carries no comment, quoting, tag, style or anchor; under the presentation gate
//! each copy's node is stamped with a handle naming its document, and the printer follows it back
//! to the source's own node. Every `want` is `yq ea FILTER FILES` captured from yq v4.53.3 with exit
//! code 0, and every output reads back with yq, unless the row says otherwise.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_files;

/// Write each of `contents` to a file of its own, in order.
fn files(contents: &[&str]) -> Result<Vec<NamedTempFile>> {
    contents
        .iter()
        .map(|content| {
            let mut file = tempfile::Builder::new().suffix(".yaml").tempfile()?;
            file.write_all(content.as_bytes())?;
            Ok(file)
        })
        .collect()
}

/// Run every `(filter, want)` row as `yq ea FILTER` over `contents`, each in a file of its own.
fn check(contents: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    let files = files(contents)?;
    let paths: Vec<&std::path::Path> = files.iter().map(NamedTempFile::path).collect();
    for (filter, want) in rows {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, &["ea"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*want, 0),
            "`ea {filter}`: {stderr}"
        );
    }
    Ok(())
}

/// One file of two documents, each with a head, line and foot comment, a flow sequence and quoting.
const TWO: &[&str] = &[
    "# head0\na: 1 # c0\nl: [x, \"y\"]\n# foot0\n---\n# head1\na: 2 # c1\nl: [p, 'q']\n# foot1\n",
];

/// Two files of one document each, each with a header comment.
const FILES: &[&str] = &[
    "# file0 head\na: 1 # c0\nl: [x, \"y\"]\n",
    "# file1 head\na: 2 # c1\nl: [p, 'q'] # lc\n# f1 foot\n",
];

/// An anchor in the first document and aliases to it in both.
const ALIAS: &[&str] = &["a: &x [1, 2] # ac\nb: *x\n---\nc: *x\nd: !!str 5\n"];

/// A scalar anchor in the first document, aliased from the second.
const SCALAR_ALIAS: &[&str] = &["a: &x 1\n---\nb: *x\n"];

/// Tags, block scalars and a flow mapping.
const TAGS: &[&str] = &["a: !t 1 # t\nb: |\n  text\nc: {x: 1}\n---\na: !!int 2\nb: >-\n  folded\n"];

/// A first file's detached header, and a later document's head, line and foot comments.
const HEADS: &[&str] = &["# head0\n\n# doc0 header\na: 1\n---\n# head1\nb: [1, 2] # lb\n# foot1\n"];

#[test]
fn test_eval_all_collects_presentation_across_documents_5429() -> Result<()> {
    check(
        TWO,
        &[
            ("[.a]", "- 1 # c0\n- 2 # c1\n"),
            ("[.l]", "- [x, \"y\"]\n- [p, 'q']\n"),
            ("[.l[]]", "- x\n- \"y\"\n- p\n- 'q'\n"),
            ("[.a, .l]", "- 1 # c0\n- [x, \"y\"]\n- 2 # c1\n- [p, 'q']\n"),
            ("[.a, 99, .l]", "- 1 # c0\n- 99\n- [x, \"y\"]\n- 2 # c1\n- 99\n- [p, 'q']\n"),
            ("[.[]]", "- 1 # c0\n- [x, \"y\"]\n- 2 # c1\n- [p, 'q']\n"),
            ("[.a] + [.l]", "- 1 # c0\n- 2 # c1\n- [x, \"y\"]\n- [p, 'q']\n"),
            ("{\"k\": [.a]}", "k:\n  - 1 # c0\n---\nk:\n  - 2 # c1\n"),
            ("[.a | select(. > 1)]", "- 2 # c1\n"),
            ("[(.a, .l) | select(true)]", "- 1 # c0\n- [x, \"y\"]\n- 2 # c1\n- [p, 'q']\n"),
            (".", "# head0\na: 1 # c0\nl: [x, \"y\"]\n# foot0\n---\n# head1\na: 2 # c1\nl: [p, 'q']\n# foot1\n"),
            ("select(di == 0)", "# head0\na: 1 # c0\nl: [x, \"y\"]\n# foot0\n"),
            ("select(di == 1)", "# head1\na: 2 # c1\nl: [p, 'q']\n# foot1\n"),
            // Recorded gap (limitations.md): yq prints the comment above the second `---` under that
            // document's own `-` (`-` / `# foot0` / `  # head1`), succinctly as the element's head.
            ("[.]", "- a: 1 # c0\n  l: [x, \"y\"]\n# foot0\n\n- # head1\n  a: 2 # c1\n  l: [p, 'q']\n  # foot1\n"),
        ],
    )
}

#[test]
fn test_eval_all_collects_presentation_across_files_5429() -> Result<()> {
    check(
        FILES,
        &[
            ("[.]", "- a: 1 # c0\n  l: [x, \"y\"]\n- # file1 head\n  a: 2 # c1\n  l: [p, 'q'] # lc\n  # f1 foot\n"),
            ("[.a]", "- 1 # c0\n- 2 # c1\n"),
            ("[.l]", "- [x, \"y\"]\n- [p, 'q'] # lc\n"),
            ("[.l[]]", "- x\n- \"y\"\n- p\n- 'q'\n"),
            ("[.a, .l]", "- 1 # c0\n- [x, \"y\"]\n- 2 # c1\n- [p, 'q'] # lc\n"),
            ("{\"x\": .l}", "x: [x, \"y\"]\n---\nx: [p, 'q'] # lc\n"),
            ("select(fi == 1)", "# file1 head\na: 2 # c1\nl: [p, 'q'] # lc\n# f1 foot\n"),
        ],
    )
}

#[test]
fn test_eval_all_keeps_resolvable_aliases_across_documents_5429() -> Result<()> {
    check(
        ALIAS,
        &[
            (
                "[.]",
                "- a: &x [1, 2] # ac\n  b: *x\n- c: *x\n  d: !!str 5\n",
            ),
            ("[.a]", "- &x [1, 2] # ac\n"),
            ("[.d]", "- !!str 5\n"),
            ("[.[]]", "- &x [1, 2] # ac\n- *x\n- *x\n- !!str 5\n"),
            ("[.a, .c]", "- &x [1, 2] # ac\n- *x\n"),
            // yq prints `- *x`, which no reader resolves: the alias is written as its value.
            ("[.b]", "- - 1\n  - 2\n"),
            // yq prints `- *x`, as above.
            ("[.c]", "- - 1\n  - 2\n"),
        ],
    )
}

#[test]
fn test_eval_all_scalar_alias_across_documents_5429() -> Result<()> {
    check(
        SCALAR_ALIAS,
        &[
            ("[.]", "- a: &x 1\n- b: *x\n"),
            ("[.a, .b]", "- &x 1\n- *x\n"),
            // yq prints `- *x`, which no reader resolves: the alias is written as its value.
            ("[.b]", "- 1\n"),
        ],
    )
}

#[test]
fn test_eval_all_keeps_tags_and_styles_5429() -> Result<()> {
    check(
        TAGS,
        &[
            (
                "[.]",
                "- a: !t 1 # t\n  b: |\n    text\n  c: {x: 1}\n- a: !!int 2\n  b: >-\n    folded\n",
            ),
            (
                "[.a, .b, .c]",
                "- !t 1 # t\n- |\n  text\n- {x: 1}\n- !!int 2\n- >-\n  folded\n",
            ),
            (
                "[.[]]",
                "- !t 1 # t\n- |\n  text\n- {x: 1}\n- !!int 2\n- >-\n  folded\n",
            ),
        ],
    )
}

#[test]
fn test_eval_all_document_heads_5429() -> Result<()> {
    check(
        HEADS,
        &[
            ("[.]", "- a: 1\n- # head1\n  b: [1, 2] # lb\n  # foot1\n"),
            ("[.b]", "- [1, 2] # lb\n"),
        ],
    )
}

/// A mapping asked for more members than `ea_presentation`'s walk limit (8) is listed beside its
/// source once, rather than walked for each member, which was quadratic in its width: the members
/// past the limit keep their presentation, positionally and, where a merge key makes the two
/// mappings differ in length, by key.
#[test]
fn test_eval_all_wide_mapping_keeps_every_member_5429() -> Result<()> {
    let wide: String = (0..12).map(|i| format!("k{i}: {i} # c{i}\n")).collect();
    let want: String = (0..12).map(|i| format!("- {i} # c{i}\n")).collect();
    check(
        &[&format!("{wide}---\nx: [a, \"b\"] # cx\n")],
        &[("[.[]]", &format!("{want}- [a, \"b\"] # cx\n"))],
    )?;
    check(
        &["base: &b {p: 1, q: 2}\nm:\n  <<: *b\n  a: 1 # ca\n  b: \"2\"\n  c: 3 # cc\n  d: 4\n  e: 5 # ce\n  f: 6\n  g: 7\n  h: 8 # ch\n  i: 9\n"],
        &[(
            "[.m[]]",
            "- 1\n- 2\n- 1 # ca\n- \"2\"\n- 3 # cc\n- 4\n- 5 # ce\n- 6\n- 7\n- 8 # ch\n- 9\n",
        )],
    )
}
