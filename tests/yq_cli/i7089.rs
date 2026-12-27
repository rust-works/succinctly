//! #7089: behind a byte-order mark, the block under the first `---` that a blank line detaches from
//! the body is the foot of the first key, item or scalar (the document's foot for a scalar), and is
//! dropped before a flow collection, where the block above the marker stays the head. It was placed
//! in the head with the block above (`# c1` / `---` / `# c2` / blank / `a: 1` was `c1\nc2\n` on `.a`'s key's
//! head). Blocks after the first under the marker stay the head, and a `%TAG` directive above it counts as
//! something above. A marker at the very start, a block with no blank line under it, and a file with no
//! mark are pinned unchanged.
//!
//! Every row is yq v4.53.3's output for `F` (the head and foot comment of the document and of every
//! key and item, `-o=json -I0`), `.` and `-o=props .`.

use anyhow::Result;

use crate::{run_yq_files, run_yq_stdin};

const F: &str = r#"[head_comment, foot_comment] + [.. | select(tag=="!!map") | keys[] | [head_comment, foot_comment]] + [.. | select(tag=="!!seq") | .[] | [head_comment, foot_comment]]"#;

#[test]
fn the_block_under_a_first_marker_is_the_first_nodes_foot_after_a_byte_order_mark() -> Result<()> {
    let rows: [(bool, &str, [&str; 3]); 54] = [
        (
            true,
            "# c1\n---\n# c2\n\na: 1\n",
            [
                "[\"\",\"\",[\"c1\",\"c2\"],[]]\n",
                "# c1\na: 1\n# c2\n",
                "# c1\na = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n\na: 1 # one\n",
            [
                "[\"\",\"\",[\"c1\",\"c2\"],[]]\n",
                "# c1\na: 1 # one\n# c2\n",
                "# c1 one\na = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n\na:\n  b: 1\n",
            [
                "[\"\",\"\",[\"c1\",\"c2\"],[\"\",\"\"],[]]\n",
                "# c1\na:\n  b: 1\n# c2\n",
                "a.b = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n- 1\n",
            [
                "[\"\",\"\",[],[\"c1\",\"c2\"]]\n",
                "# c1\n- 1\n# c2\n",
                "# c1\n0 = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n5\n",
            ["[\"c1\",\"c2\",[],[]]\n", "5\n", "5\n"],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n{a: 1}\n",
            [
                "[\"c1\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n{a: 1}\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "\n---\n# c1\n\na: 1\n",
            ["[\"\",\"\",[\"\",\"c1\"],[]]\n", "a: 1\n# c1\n", "a = 1\n"],
        ),
        (
            true,
            "\n---\n# c1\n\na: 1 # one\n",
            [
                "[\"\",\"\",[\"\",\"c1\"],[]]\n",
                "a: 1 # one\n# c1\n",
                "# one\na = 1\n",
            ],
        ),
        (
            true,
            "\n---\n# c1\n\na:\n  b: 1\n",
            [
                "[\"\",\"\",[\"\",\"c1\"],[\"\",\"\"],[]]\n",
                "a:\n  b: 1\n# c1\n",
                "a.b = 1\n",
            ],
        ),
        (
            true,
            "\n---\n# c1\n\n- 1\n",
            ["[\"\",\"\",[],[\"\",\"c1\"]]\n", "- 1\n# c1\n", "0 = 1\n"],
        ),
        (
            true,
            "\n---\n# c1\n\n5\n",
            ["[\"\",\"c1\",[],[]]\n", "5\n", "5\n"],
        ),
        (
            true,
            "\n---\n# c1\n\n{a: 1}\n",
            ["[\"\",\"\",[\"\",\"\"],[]]\n", "{a: 1}\n", "a = 1\n"],
        ),
        (
            false,
            "# c1\n---\n# c2\n\na: 1\n",
            [
                "[\"c1\\nc2\\n\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n---\n# c2\n\na: 1\n",
                "# c1\n# c2\n\na = 1\n",
            ],
        ),
        (
            false,
            "# c1\n---\n# c2\n\na: 1 # one\n",
            [
                "[\"c1\\nc2\\n\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n---\n# c2\n\na: 1 # one\n",
                "# c1\n# c2\n\n# one\na = 1\n",
            ],
        ),
        (
            false,
            "# c1\n---\n# c2\n\na:\n  b: 1\n",
            [
                "[\"c1\\nc2\\n\",\"\",[\"\",\"\"],[\"\",\"\"],[]]\n",
                "# c1\n---\n# c2\n\na:\n  b: 1\n",
                "# c1\n# c2\n\na.b = 1\n",
            ],
        ),
        (
            false,
            "# c1\n---\n# c2\n\n- 1\n",
            [
                "[\"c1\\nc2\\n\",\"\",[],[\"\",\"\"]]\n",
                "# c1\n---\n# c2\n\n- 1\n",
                "# c1\n# c2\n\n0 = 1\n",
            ],
        ),
        (
            false,
            "# c1\n---\n# c2\n\n5\n",
            [
                "[\"c1\\nc2\\n\",\"\",[],[]]\n",
                "# c1\n---\n# c2\n\n5\n",
                "# c1\n# c2\n\n5\n",
            ],
        ),
        (
            false,
            "# c1\n---\n# c2\n\n{a: 1}\n",
            [
                "[\"c1\\nc2\\n\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n---\n# c2\n\n{a: 1}\n",
                "# c1\n# c2\n\na = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\na: 1\n",
            [
                "[\"\",\"\",[\"c1\\nc2\",\"\"],[]]\n",
                "# c1\n# c2\na: 1\n",
                "# c1\n# # c2\na = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\na: 1 # one\n",
            [
                "[\"\",\"\",[\"c1\\nc2\",\"\"],[]]\n",
                "# c1\n# c2\na: 1 # one\n",
                "# c1\n# # c2 one\na = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\na:\n  b: 1\n",
            [
                "[\"\",\"\",[\"c1\\nc2\",\"\"],[\"\",\"\"],[]]\n",
                "# c1\n# c2\na:\n  b: 1\n",
                "a.b = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n- 1\n",
            [
                "[\"\",\"\",[],[\"c1\\nc2\",\"\"]]\n",
                "# c1\n# c2\n- 1\n",
                "# c1\n# # c2\n0 = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n5\n",
            ["[\"c1\\nc2\",\"\",[],[]]\n", "5\n", "5\n"],
        ),
        (
            true,
            "# c1\n---\n# c2\n{a: 1}\n",
            [
                "[\"c1\\nc2\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n# c2\n{a: 1}\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "---\n# c1\n\na: 1\n",
            [
                "[\"\",\"\",[\"c1\\n\",\"\"],[]]\n",
                "# c1\na: 1\n",
                "# c1\n# \na = 1\n",
            ],
        ),
        (
            true,
            "---\n# c1\n\na: 1 # one\n",
            [
                "[\"\",\"\",[\"c1\\n\",\"\"],[]]\n",
                "# c1\na: 1 # one\n",
                "# c1\n#  one\na = 1\n",
            ],
        ),
        (
            true,
            "---\n# c1\n\na:\n  b: 1\n",
            [
                "[\"\",\"\",[\"c1\\n\",\"\"],[\"\",\"\"],[]]\n",
                "# c1\na:\n  b: 1\n",
                "a.b = 1\n",
            ],
        ),
        (
            true,
            "---\n# c1\n\n- 1\n",
            [
                "[\"\",\"\",[],[\"c1\\n\",\"\"]]\n",
                "# c1\n- 1\n",
                "# c1\n# \n0 = 1\n",
            ],
        ),
        (
            true,
            "---\n# c1\n\n5\n",
            ["[\"c1\\n\",\"\",[],[]]\n", "5\n", "5\n"],
        ),
        (
            true,
            "---\n# c1\n\n{a: 1}\n",
            [
                "[\"c1\\n\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n{a: 1}\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n# c3\n\na: 1\n",
            [
                "[\"\",\"\",[\"c1\\nc3\\n\",\"c2\"],[]]\n",
                "# c1\n# c3\na: 1\n# c2\n",
                "# c1\n# # c3\n# \na = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n# c3\n\na: 1 # one\n",
            [
                "[\"\",\"\",[\"c1\\nc3\\n\",\"c2\"],[]]\n",
                "# c1\n# c3\na: 1 # one\n# c2\n",
                "# c1\n# # c3\n#  one\na = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n# c3\n\na:\n  b: 1\n",
            [
                "[\"\",\"\",[\"c1\\nc3\\n\",\"c2\"],[\"\",\"\"],[]]\n",
                "# c1\n# c3\na:\n  b: 1\n# c2\n",
                "a.b = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n# c3\n\n- 1\n",
            [
                "[\"\",\"\",[],[\"c1\\nc3\\n\",\"c2\"]]\n",
                "# c1\n# c3\n- 1\n# c2\n",
                "# c1\n# # c3\n# \n0 = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n# c3\n\n5\n",
            ["[\"c1\\nc3\\n\",\"c2\",[],[]]\n", "5\n", "5\n"],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n# c3\n\n{a: 1}\n",
            [
                "[\"c1\\nc3\\n\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n# c3\n{a: 1}\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n# c3\n\n# c4\n\na: 1\n",
            [
                "[\"\",\"\",[\"c1\\nc3\\n\\nc4\\n\",\"c2\"],[]]\n",
                "# c1\n# c3\n\n# c4\na: 1\n# c2\n",
                "# c1\n# # c3\n# \n# # c4\n# \na = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n# c3\n\n# c4\n\na: 1 # one\n",
            [
                "[\"\",\"\",[\"c1\\nc3\\n\\nc4\\n\",\"c2\"],[]]\n",
                "# c1\n# c3\n\n# c4\na: 1 # one\n# c2\n",
                "# c1\n# # c3\n# \n# # c4\n#  one\na = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n# c3\n\n# c4\n\na:\n  b: 1\n",
            [
                "[\"\",\"\",[\"c1\\nc3\\n\\nc4\\n\",\"c2\"],[\"\",\"\"],[]]\n",
                "# c1\n# c3\n\n# c4\na:\n  b: 1\n# c2\n",
                "a.b = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n# c3\n\n# c4\n\n- 1\n",
            [
                "[\"\",\"\",[],[\"c1\\nc3\\n\\nc4\\n\",\"c2\"]]\n",
                "# c1\n# c3\n\n# c4\n- 1\n# c2\n",
                "# c1\n# # c3\n# \n# # c4\n# \n0 = 1\n",
            ],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n# c3\n\n# c4\n\n5\n",
            ["[\"c1\\nc3\\n\\nc4\\n\",\"c2\",[],[]]\n", "5\n", "5\n"],
        ),
        (
            true,
            "# c1\n---\n# c2\n\n# c3\n\n# c4\n\n{a: 1}\n",
            [
                "[\"c1\\nc3\\n\\nc4\\n\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n# c3\n\n# c4\n{a: 1}\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "\n---\n# c1\n\n# c2\n\na: 1\n",
            [
                "[\"\",\"\",[\"c2\\n\",\"c1\"],[]]\n",
                "# c2\na: 1\n# c1\n",
                "# c2\n# \na = 1\n",
            ],
        ),
        (
            true,
            "\n---\n# c1\n\n# c2\n\na: 1 # one\n",
            [
                "[\"\",\"\",[\"c2\\n\",\"c1\"],[]]\n",
                "# c2\na: 1 # one\n# c1\n",
                "# c2\n#  one\na = 1\n",
            ],
        ),
        (
            true,
            "\n---\n# c1\n\n# c2\n\na:\n  b: 1\n",
            [
                "[\"\",\"\",[\"c2\\n\",\"c1\"],[\"\",\"\"],[]]\n",
                "# c2\na:\n  b: 1\n# c1\n",
                "a.b = 1\n",
            ],
        ),
        (
            true,
            "\n---\n# c1\n\n# c2\n\n- 1\n",
            [
                "[\"\",\"\",[],[\"c2\\n\",\"c1\"]]\n",
                "# c2\n- 1\n# c1\n",
                "# c2\n# \n0 = 1\n",
            ],
        ),
        (
            true,
            "\n---\n# c1\n\n# c2\n\n5\n",
            ["[\"c2\\n\",\"c1\",[],[]]\n", "5\n", "5\n"],
        ),
        (
            true,
            "\n---\n# c1\n\n# c2\n\n{a: 1}\n",
            [
                "[\"c2\\n\",\"\",[\"\",\"\"],[]]\n",
                "# c2\n{a: 1}\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "%TAG ! tag:example.com,2000:\n---\n# c\n\na: 1\n",
            ["[\"\",\"\",[\"\",\"c\"],[]]\n", "a: 1\n# c\n", "a = 1\n"],
        ),
        (
            true,
            "%TAG ! tag:example.com,2000:\n---\n# c\n\na: 1 # one\n",
            [
                "[\"\",\"\",[\"\",\"c\"],[]]\n",
                "a: 1 # one\n# c\n",
                "# one\na = 1\n",
            ],
        ),
        (
            true,
            "%TAG ! tag:example.com,2000:\n---\n# c\n\na:\n  b: 1\n",
            [
                "[\"\",\"\",[\"\",\"c\"],[\"\",\"\"],[]]\n",
                "a:\n  b: 1\n# c\n",
                "a.b = 1\n",
            ],
        ),
        (
            true,
            "%TAG ! tag:example.com,2000:\n---\n# c\n\n- 1\n",
            ["[\"\",\"\",[],[\"\",\"c\"]]\n", "- 1\n# c\n", "0 = 1\n"],
        ),
        (
            true,
            "%TAG ! tag:example.com,2000:\n---\n# c\n\n5\n",
            ["[\"\",\"c\",[],[]]\n", "5\n", "5\n"],
        ),
        (
            true,
            "%TAG ! tag:example.com,2000:\n---\n# c\n\n{a: 1}\n",
            ["[\"\",\"\",[\"\",\"\"],[]]\n", "{a: 1}\n", "a = 1\n"],
        ),
    ];
    for (bom, text, want) in rows {
        let input = if bom {
            format!("\u{feff}{text}")
        } else {
            text.to_string()
        };
        let runs: [(&str, &[&str]); 3] =
            [(F, &["-o=json", "-I0"]), (".", &[]), (".", &["-o=props"])];
        for ((filter, args), want) in runs.into_iter().zip(want) {
            let (stdout, code) = run_yq_stdin(filter, &input, args)?;
            assert_eq!(code, 0, "{text:?}: {stdout}");
            assert_eq!(stdout, want, "{filter} {args:?} of {text:?} (bom: {bom})");
        }
    }
    Ok(())
}

// Family 4 (slice 3): the head comment of a scalar root after a byte-order mark.
//
// After a mark yq sets no header aside, so the comment ahead of a document's content is the head of
// its first node, and yq's encoder writes a head comment for a collection and not for a scalar root.
// `# lead` / `5` is `5` under `-P .`, `. = 6` is `6` whatever the root was (a mapping or sequence that
// had the comment included), and `.a = 1` over the scalar leaves `5`; the comment stayed as the head
// here. A plain `.` prints none either, `head_comment` still reads it, and a result that is a
// collection keeps it. Rows are yq v4.53.3's output on the input behind a mark.

fn assert_rows_after_bom(rows: &[(&str, &[&str], &str, &str)]) -> Result<()> {
    for &(input, flags, filter, expected) in rows {
        let (out, status) = run_yq_stdin(filter, &format!("\u{feff}{input}"), flags)?;
        assert_eq!(
            (out.as_str(), status),
            (expected, 0),
            "{filter} {flags:?} on {input:?}"
        );
    }
    Ok(())
}

/// A scalar result written as the first document's root drops the comment the mark left on the node.
#[test]
fn a_scalar_root_after_a_bom_writes_no_head_comment_7089() -> Result<()> {
    assert_rows_after_bom(&[
        ("# lead\n5\n", &["-P"], ".", "5\n"),
        ("# lead\n5\n", &[], ". = 6", "6\n"),
        ("# lead\n5\n", &[], ". |= 6", "6\n"),
        ("# lead\n5\n", &[], ".a = 1", "5\n"),
        ("# lead\n5\n", &[], ". style=\"double\"", "5\n"),
        ("# lead\n\"s\"\n", &["-P"], ".", "s\n"),
        ("# lead\n\"s\"\n", &[], ". = 6", "6\n"),
        ("# lead\nnull\n", &["-P"], ".", "null\n"),
        ("# lead\ntrue\n", &["-P"], ".", "true\n"),
        ("# l1\n\n# l2\n5\n", &["-P"], ".", "5\n"),
        ("# a\n# b\n5\n", &["-P"], ".", "5\n"),
        ("\n# lead\n5\n", &["-P"], ".", "5\n"),
        ("# lead\n---\n5\n", &["-P"], ".", "5\n"),
        ("# lead\n5\n# foot\n", &["-P"], ".", "5\n"),
        ("# lead\n5 # line\n", &["-P"], ".", "5\n"),
        ("# lead\n[1]\n", &[], ". = 6", "6\n"),
        ("# lead\n{a: 1}\n", &[], ". = 6", "6\n"),
        ("# lead\n- 1\n", &[], ". |= 6", "6\n"),
        ("# lead\na: 1\n", &["-P"], ". = 6", "6\n"),
    ])
}

/// What agrees: a plain read prints no comment for a scalar, a collection result keeps it, and the
/// metadata of a read reads it.
#[test]
fn a_collection_result_keeps_the_head_comment_and_a_read_prints_none_7089() -> Result<()> {
    assert_rows_after_bom(&[
        ("# lead\n5\n", &[], ".", "5\n"),
        ("# lead\n\"s\"\n", &[], ".", "s\n"),
        (
            "# lead\n5\n",
            &["-o=json", "-I0"],
            "[head_comment, foot_comment]",
            "[\"lead\",\"\"]\n",
        ),
        ("# lead\n{a: 1}\n", &[], ".a = 2", "# lead\n{a: 2}\n"),
        ("# lead\n[1]\n", &[], ". = [7]", "# lead\n[7]\n"),
        ("# lead\n[1]\n", &[], ". = {\"b\": 2}", "# lead\nb: 2\n"),
        ("# lead\na: 1\n", &["-P"], ".", "# lead\na: 1\n"),
        ("# lead\n- 1\n", &[], ".[0] = 9", "# lead\n- 9\n"),
        ("# lead\nnull\n", &[], ".a = 1", "# lead\na: 1\n"),
    ])
}

// Family 3: behind a byte-order mark (or `--header-preprocess=false`), a scalar or flow-collection
// root whose leading comments include a blank-line-detached block above an attached block joins the
// attached block directly onto the detached document-head block with no newline (`# c1` / blank /
// `# c2` / `5` or `{a: 1}` -> `c1# c2`), because go-yaml places the detached block(s) on the
// document node and the attached block on the root content node, and yq concatenates the two.
// Earlier detached blocks stay blank-separated (`# c1` / blank / `# c2` / blank / `# c3` ->
// `c1\n\nc2# c3`); a blank line before the root, a leading `---`, a block map or sequence, or an
// input without a byte-order mark keeps them separate. Every row is captured from yq v4.53.3.

#[test]
fn scalar_and_flow_root_two_block_head_comment_joins_without_newline_7089() -> Result<()> {
    let rows: &[(bool, &str, [&str; 4])] = &[
        // All 5 two-block gluing shapes from scripts/yq-bom-leading-block-sweep.py (CBC, CCBC,
        // CBCC, CBBC, BCBC) on scalar, flow map and flow sequence.
        (
            true,
            "# c1\n\n# c2\n5\n",
            ["[\"c1# c2\",\"\",[],[]]\n", "5\n", "5\n", "5\n"],
        ),
        (
            true,
            "# c1\n\n# c2\n{a: 1}\n",
            [
                "[\"c1# c2\",\"\",[\"\",\"\"],[]]\n",
                "# c1# c2\n{a: 1}\n",
                "# c1# c2\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "# c1\n\n# c2\n[1, 2]\n",
            [
                "[\"c1# c2\",\"\",[],[\"\",\"\"],[\"\",\"\"]]\n",
                "# c1# c2\n[1, 2]\n",
                "# c1# c2\n- 1\n- 2\n",
                "0 = 1\n1 = 2\n",
            ],
        ),
        (
            true,
            "# c1\n# c2\n\n# c3\n5\n",
            ["[\"c1\\nc2# c3\",\"\",[],[]]\n", "5\n", "5\n", "5\n"],
        ),
        (
            true,
            "# c1\n# c2\n\n# c3\n{a: 1}\n",
            [
                "[\"c1\\nc2# c3\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n# c2# c3\n{a: 1}\n",
                "# c1\n# c2# c3\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "# c1\n\n# c2\n# c3\n5\n",
            ["[\"c1# c2\\nc3\",\"\",[],[]]\n", "5\n", "5\n", "5\n"],
        ),
        (
            true,
            "# c1\n\n# c2\n# c3\n{a: 1}\n",
            [
                "[\"c1# c2\\nc3\",\"\",[\"\",\"\"],[]]\n",
                "# c1# c2\n# c3\n{a: 1}\n",
                "# c1# c2\n# c3\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "# c1\n\n\n# c2\n5\n",
            ["[\"c1# c2\",\"\",[],[]]\n", "5\n", "5\n", "5\n"],
        ),
        (
            true,
            "# c1\n\n\n# c2\n{a: 1}\n",
            [
                "[\"c1# c2\",\"\",[\"\",\"\"],[]]\n",
                "# c1# c2\n{a: 1}\n",
                "# c1# c2\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "\n# c1\n\n# c2\n5\n",
            ["[\"c1# c2\",\"\",[],[]]\n", "5\n", "5\n", "5\n"],
        ),
        (
            true,
            "\n# c1\n\n# c2\n{a: 1}\n",
            [
                "[\"c1# c2\",\"\",[\"\",\"\"],[]]\n",
                "# c1# c2\n{a: 1}\n",
                "# c1# c2\na: 1\n",
                "a = 1\n",
            ],
        ),
        // Three blocks: detached blocks keep their blank line, only the attached block glues.
        (
            true,
            "# c1\n\n# c2\n\n# c3\n5\n",
            ["[\"c1\\n\\nc2# c3\",\"\",[],[]]\n", "5\n", "5\n", "5\n"],
        ),
        (
            true,
            "# c1\n\n# c2\n\n# c3\n{a: 1}\n",
            [
                "[\"c1\\n\\nc2# c3\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n\n# c2# c3\n{a: 1}\n",
                "# c1\n\n# c2# c3\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "# c1\n# c1b\n\n# c2\n# c2b\n\n# c3\n# c3b\n{a: 1}\n",
            [
                "[\"c1\\nc1b\\n\\nc2\\nc2b# c3\\nc3b\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n# c1b\n\n# c2\n# c2b# c3\n# c3b\n{a: 1}\n",
                "# c1\n# c1b\n\n# c2\n# c2b# c3\n# c3b\na: 1\n",
                "a = 1\n",
            ],
        ),
        // Controls that must NOT glue: trailing blank detaches the last block too.
        (
            true,
            "# c1\n\n# c2\n\n5\n",
            ["[\"c1\\n\\nc2\",\"\",[],[]]\n", "5\n", "5\n", "5\n"],
        ),
        (
            true,
            "# c1\n\n# c2\n\n{a: 1}\n",
            [
                "[\"c1\\n\\nc2\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n\n# c2\n{a: 1}\n",
                "# c1\n\n# c2\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "# c1\n\n# c2\n\n# c3\n\n{a: 1}\n",
            [
                "[\"c1\\n\\nc2\\n\\nc3\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n\n# c2\n\n# c3\n{a: 1}\n",
                "# c1\n\n# c2\n\n# c3\na: 1\n",
                "a = 1\n",
            ],
        ),
        // Explicit `---` marker: all blocks belong to the content node, so no glue.
        (
            true,
            "---\n# c1\n\n# c2\n5\n",
            ["[\"c1\\n\\nc2\",\"\",[],[]]\n", "5\n", "5\n", "5\n"],
        ),
        (
            true,
            "---\n# c1\n\n# c2\n{a: 1}\n",
            [
                "[\"c1\\n\\nc2\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n\n# c2\n{a: 1}\n",
                "# c1\n\n# c2\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "# c1\n\n# c2\n---\n5\n",
            ["[\"c1\\n\\nc2\",\"\",[],[]]\n", "5\n", "5\n", "5\n"],
        ),
        (
            true,
            "# c1\n\n# c2\n---\n{a: 1}\n",
            [
                "[\"c1\\n\\nc2\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n\n# c2\n{a: 1}\n",
                "# c1\n\n# c2\na: 1\n",
                "a = 1\n",
            ],
        ),
        // Block map and block sequence: detached block is document head, attached is first child's.
        (
            true,
            "# c1\n\n# c2\na: 1\n",
            [
                "[\"c1\",\"\",[\"c2\",\"\"],[]]\n",
                "# c1\n# c2\na: 1\n",
                "# c1\n# c2\na: 1\n",
                "# c2\na = 1\n",
            ],
        ),
        (
            true,
            "# c1\n\n# c2\n- 1\n",
            [
                "[\"c1\",\"\",[],[\"c2\",\"\"]]\n",
                "# c1\n# c2\n- 1\n",
                "# c1\n# c2\n- 1\n",
                "# c2\n0 = 1\n",
            ],
        ),
        // Without a byte-order mark: header preprocessing slurps both blocks together, no glue.
        (
            false,
            "# c1\n\n# c2\n5\n",
            [
                "[\"c1\\n\\nc2\",\"\",[],[]]\n",
                "# c1\n\n# c2\n5\n",
                "# c1\n\n# c2\n5\n",
                "# c1\n\n# c2\n5\n",
            ],
        ),
        (
            false,
            "# c1\n\n# c2\n{a: 1}\n",
            [
                "[\"c1\\n\\nc2\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n\n# c2\n{a: 1}\n",
                "# c1\n\n# c2\na: 1\n",
                "# c1\n\n# c2\na = 1\n",
            ],
        ),
        // Comment spelling edge cases: no space, tab, bare `#`, indentation, trailing space, CRLF.
        (
            true,
            "#c1\n\n#c2\n{a: 1}\n",
            [
                "[\"#c1#c2\",\"\",[\"\",\"\"],[]]\n",
                "#c1#c2\n{a: 1}\n",
                "#c1#c2\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "#\tc1\n\n#\tc2\n{a: 1}\n",
            [
                "[\"#\\tc1#\\tc2\",\"\",[\"\",\"\"],[]]\n",
                "#\tc1#\tc2\n{a: 1}\n",
                "#\tc1#\tc2\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "#\n\n# c2\n{a: 1}\n",
            [
                "[\"## c2\",\"\",[\"\",\"\"],[]]\n",
                "## c2\n{a: 1}\n",
                "## c2\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "# c1\n\n#\n{a: 1}\n",
            [
                "[\"c1#\",\"\",[\"\",\"\"],[]]\n",
                "# c1#\n{a: 1}\n",
                "# c1#\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "#\n\n#\n{a: 1}\n",
            [
                "[\"##\",\"\",[\"\",\"\"],[]]\n",
                "##\n{a: 1}\n",
                "##\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "  # c1\n\n  # c2\n{a: 1}\n",
            [
                "[\"c1# c2\",\"\",[\"\",\"\"],[]]\n",
                "# c1# c2\n{a: 1}\n",
                "# c1# c2\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "  # c1\n\n  # c2\na: 1\n",
            [
                "[\"c1\",\"\",[\"c2\",\"\"],[]]\n",
                "# c1\n# c2\na: 1\n",
                "# c1\n# c2\na: 1\n",
                "# c2\na = 1\n",
            ],
        ),
        (
            true,
            "# c1 \n\n# c2\n{a: 1}\n",
            [
                "[\"c1 # c2\",\"\",[\"\",\"\"],[]]\n",
                "# c1 # c2\n{a: 1}\n",
                "# c1 # c2\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "# c1\r\n\r\n# c2\r\n{a: 1}\r\n",
            [
                "[\"c1\\n\\nc2\",\"\",[\"\",\"\"],[]]\n",
                "# c1\n\n# c2\n{a: 1}\n",
                "# c1\n\n# c2\na: 1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "# c1\r\n\r\n# c2\n{a: 1}\n",
            [
                "[\"c1# c2\",\"\",[\"\",\"\"],[]]\n",
                "# c1# c2\n{a: 1}\n",
                "# c1# c2\na: 1\n",
                "a = 1\n",
            ],
        ),
        // Quoted scalar, foot comment, and second document tails.
        (
            true,
            "# c1\n\n# c2\n'hi'\n",
            ["[\"c1# c2\",\"\",[],[]]\n", "hi\n", "hi\n", "hi\n"],
        ),
        (
            true,
            "# c1\n\n# c2\n{a: 1}\n# f1\n",
            [
                "[\"c1# c2\",\"f1\",[\"\",\"\"],[]]\n",
                "# c1# c2\n{a: 1}\n# f1\n",
                "# c1# c2\na: 1\n# f1\n",
                "a = 1\n",
            ],
        ),
        (
            true,
            "# c1\n\n# c2\n5\n# f1\n",
            ["[\"c1# c2\",\"f1\",[],[]]\n", "5\n", "5\n", "5\n"],
        ),
        (
            true,
            "# c1\n\n# c2\n{a: 1}\n---\n# t1\n\n# t2\nb: 2\n",
            [
                "[\"c1# c2\",\"t1\",[\"\",\"\"],[]]\n[\"\",\"\",[\"t2\",\"\"],[]]\n",
                "# c1# c2\n{a: 1}\n# t1\n---\n# t2\nb: 2\n",
                "# c1# c2\na: 1\n# t1\n---\n# t2\nb: 2\n",
                "a = 1\n# t2\nb = 2\n",
            ],
        ),
    ];
    for &(bom, text, want) in rows {
        let input = if bom {
            format!("\u{feff}{text}")
        } else {
            text.to_string()
        };
        let runs: [(&str, &[&str]); 4] = [
            (F, &["-o=json", "-I0"]),
            (".", &[]),
            (".", &["-P"]),
            (".", &["-o=props"]),
        ];
        for ((filter, args), want) in runs.into_iter().zip(want) {
            let (stdout, code) = run_yq_stdin(filter, &input, args)?;
            assert_eq!(code, 0, "{text:?}: {stdout}");
            assert_eq!(stdout, want, "{filter} {args:?} of {text:?} (bom: {bom})");
        }
    }
    Ok(())
}

#[test]
fn scalar_and_flow_root_two_block_head_writes_unwrap_and_no_header_7089() -> Result<()> {
    let rows: &[(bool, &str, &[&str], &str, &str)] = &[
        // `--unwrapScalar=false` prints the glued head comment above a scalar root.
        (
            true,
            "# c1\n\n# c2\n5\n",
            &["--unwrapScalar=false"],
            ".",
            "# c1# c2\n5\n",
        ),
        (
            true,
            "# c1\n\n# c2\n5\n",
            &["--unwrapScalar=false", "-P"],
            ".",
            "# c1# c2\n5\n",
        ),
        (
            true,
            "# c1\n\n# c2\n\n# c3\n5\n",
            &["--unwrapScalar=false"],
            ".",
            "# c1\n\n# c2# c3\n5\n",
        ),
        // Writes keep the glued head on collection results and drop it on scalar results.
        (
            true,
            "# c1\n\n# c2\n{a: 1}\n",
            &[],
            ".a = 2",
            "# c1# c2\n{a: 2}\n",
        ),
        (true, "# c1\n\n# c2\n{a: 1}\n", &[], ". = 6", "6\n"),
        (
            true,
            "# c1\n\n# c2\n[1, 2]\n",
            &[],
            ".[0] = 9",
            "# c1# c2\n[9, 2]\n",
        ),
        (true, "# c1\n\n# c2\n5\n", &[], ". = [7]", "# c1# c2\n- 7\n"),
        (true, "# c1\n\n# c2\n5\n", &[], ". = 6", "6\n"),
        (true, "# c1\n\n# c2\n5\n", &[], ".a = 1", "5\n"),
        (
            true,
            "# c1\n\n# c2\nnull\n",
            &[],
            ".a = 1",
            "# c1# c2\na: 1\n",
        ),
        // Empty flow collections, block scalar, and anchored/tagged flow roots.
        (
            true,
            "# c1\n\n# c2\n{}\n",
            &["-o=json", "-I0"],
            F,
            "[\"c1# c2\",\"\",[],[]]\n",
        ),
        (true, "# c1\n\n# c2\n{}\n", &[], ".", "# c1# c2\n{}\n"),
        (
            true,
            "# c1\n\n# c2\n[]\n",
            &["-o=json", "-I0"],
            F,
            "[\"c1# c2\",\"\",[],[]]\n",
        ),
        (true, "# c1\n\n# c2\n[]\n", &[], ".", "# c1# c2\n[]\n"),
        (
            true,
            "# c1\n\n# c2\n|\n  hi\n",
            &["-o=json", "-I0"],
            F,
            "[\"c1# c2\",\"\",[],[]]\n",
        ),
        (
            true,
            "# c1\n\n# c2\n&x {a: 1}\n",
            &[],
            ".",
            "# c1# c2\n&x {a: 1}\n",
        ),
        (
            true,
            "# c1\n\n# c2\n!!map {a: 1}\n",
            &[],
            ".",
            "# c1# c2\n!!map {a: 1}\n",
        ),
        (
            true,
            "# c1\n\n&x\n# c2\n{a: 1}\n",
            &[],
            ".",
            "# c1# c2\n&x {a: 1}\n",
        ),
        // `--header-preprocess=false` without a BOM follows the same rule.
        (
            false,
            "# c1\n\n# c2\n5\n",
            &["--header-preprocess=false", "-o=json", "-I0"],
            F,
            "[\"c1# c2\",\"\",[],[]]\n",
        ),
        (
            false,
            "# c1\n\n# c2\n{a: 1}\n",
            &["--header-preprocess=false"],
            ".",
            "# c1# c2\n{a: 1}\n",
        ),
        (
            false,
            "# c1\n\n# c2\n{a: 1}\n",
            &["--header-preprocess=false", "-P"],
            ".",
            "# c1# c2\na: 1\n",
        ),
        (
            false,
            "# c1\n\n# c2\n5\n",
            &["--header-preprocess=false", "--unwrapScalar=false"],
            ".",
            "# c1# c2\n5\n",
        ),
    ];
    for &(bom, text, flags, filter, expected) in rows {
        let input = if bom {
            format!("\u{feff}{text}")
        } else {
            text.to_string()
        };
        let (out, status) = run_yq_stdin(filter, &input, flags)?;
        assert_eq!(
            (out.as_str(), status),
            (expected, 0),
            "{filter} {flags:?} on {text:?} (bom: {bom})"
        );
    }
    Ok(())
}

/// Collections built from a BOM-prefixed scalar root keep the head comment the mark left on the
/// node (`[.]` -> `# lead` / `- 5`, `{"x": .}` -> `x: 5` / `# lead`), while inputs without a mark
/// drop it. Rows are captured live from yq v4.53.3.
#[test]
fn collection_built_from_bom_scalar_root_keeps_head_comment_7089() -> Result<()> {
    let rows: &[(bool, &str, &[&str], &str, &str)] = &[
        (true, "# lead\n5\n", &[], "[.]", "# lead\n- 5\n"),
        (true, "# lead\n5\n", &["-P"], "[.]", "# lead\n- 5\n"),
        (true, "# lead\n5\n", &["-N"], "[.]", "# lead\n- 5\n"),
        (true, "# lead\n5\n", &["-o=json", "-I0"], "[.]", "[5]\n"),
        (
            true,
            "# lead\n5\n",
            &["--unwrapScalar=false"],
            "[.]",
            "# lead\n- 5\n",
        ),
        (true, "# lead\n5\n", &[], "[., 6]", "# lead\n- 5\n- 6\n"),
        (true, "# lead\n5\n", &[], "[., 5]", "# lead\n- 5\n- 5\n"),
        (true, "# lead\n5\n", &[], "{\"x\": .}", "x: 5\n# lead\n"),
        (true, "# lead\n5\n", &["-P"], "{\"x\": .}", "x: 5\n# lead\n"),
        (true, "# lead\n5\n", &[], ". | [.]", "# lead\n- 5\n"),
        (true, "# lead\n5\n", &[], "[1, .]", "- 1\n# lead\n- 5\n"),
        (
            true,
            "# lead\n5\n",
            &[],
            "{\"a\": 1, \"x\": .}",
            "a: 1\nx: 5\n# lead\n",
        ),
        (true, "# lead\n5\n", &[], "[. + 1]", "# lead\n- 6\n"),
        (true, "# lead\n5\n", &[], "[.] | to_yaml", "# lead\n- 5\n\n"),
        (
            true,
            "# lead\n5\n",
            &[],
            "{\"x\": .} | to_yaml",
            "x: 5\n# lead\n\n",
        ),
        (true, "# lead\n5\n", &[], "{\"x\": .} | .x", "5\n"),
        (true, "# lead\n5\n", &[], "[.] | .[0]", "5\n"),
        (true, "# lead\n5\n", &["-o=props"], "[.]", "# lead\n0 = 5\n"),
        (
            true,
            "# lead\n5\n",
            &["-o=kyaml"],
            "[.]",
            "[\n  # lead\n  5,\n]\n",
        ),
        (true, "# lead\n\"s\"\n", &[], "[.]", "# lead\n- \"s\"\n"),
        (true, "# lead\n\"s\"\n", &["-P"], "[.]", "# lead\n- s\n"),
        (
            true,
            "# lead\n\"s\"\n",
            &[],
            "{\"x\": .}",
            "x: \"s\"\n# lead\n",
        ),
        (
            true,
            "# lead\n\"s\"\n",
            &["-P"],
            "{\"x\": .}",
            "x: s\n# lead\n",
        ),
        (true, "# lead\ntrue\n", &[], "[.]", "# lead\n- true\n"),
        (true, "# lead\nnull\n", &[], "[.]", "# lead\n- null\n"),
        (
            true,
            "# lead\nnull\n",
            &[],
            "{\"x\": .}",
            "x: null\n# lead\n",
        ),
        (
            true,
            "# lead\n5\n# foot\n",
            &[],
            "[.]",
            "# lead\n- 5\n# foot\n",
        ),
        (
            true,
            "# lead\n5 # line\n",
            &[],
            "[.]",
            "# lead\n- 5 # line\n",
        ),
        (
            true,
            "# lead\n5 # line\n",
            &[],
            "{\"x\": .}",
            "x: 5 # line\n# lead\n",
        ),
        (true, "# lead\n---\n5\n", &[], "[.]", "# lead\n- 5\n"),
        (true, "---\n# lead\n5\n", &[], "[.]", "# lead\n- 5\n"),
        (true, "# lead\n\n5\n", &[], "[.]", "# lead\n- 5\n"),
        (true, "# c1\n\n# c2\n5\n", &[], "[.]", "# c1# c2\n- 5\n"),
        (
            true,
            "# c1\n\n# c2\n5\n",
            &[],
            "{\"x\": .}",
            "x: 5\n# c1# c2\n",
        ),
        (
            true,
            "# c1\n---\n# c2\n\n5\n",
            &[],
            "[.]",
            "# c1\n- 5\n# c2\n",
        ),
        (
            true,
            "# lead\n5\n",
            &["-o=json", "-I0"],
            "[.] | head_comment",
            "\"\"\n",
        ),
        // Non-BOM controls: header preprocessing leaves the constructed collection bare.
        (false, "# lead\n5\n", &[], "[.]", "- 5\n"),
        (false, "# lead\n5\n", &["-P"], "[.]", "- 5\n"),
        (false, "# lead\n5\n", &[], "{\"x\": .}", "x: 5\n"),
        (false, "# lead\n5\n", &[], "[., 6]", "- 5\n- 6\n"),
        (false, "# lead\nnull\n", &[], "[.]", "- null\n"),
        (false, "# lead\nnull\n", &[], "{\"x\": .}", "x: null\n"),
    ];
    for &(bom, text, flags, filter, expected) in rows {
        let input = if bom {
            format!("\u{feff}{text}")
        } else {
            text.to_string()
        };
        let (out, status) = run_yq_stdin(filter, &input, flags)?;
        assert_eq!(
            (out.as_str(), status),
            (expected, 0),
            "{filter} {flags:?} on {text:?} (bom: {bom})"
        );
    }
    Ok(())
}

/// Behind a byte-order mark, a YAML text holding only comments and blank lines (no `---` or `...`
/// line) decodes to no document at all, matching the synthesized empty document across reads,
/// writes, constructions, and metadata getters. Non-BOM inputs and `--header-preprocess=false`
/// keep their comments. Rows are captured live from yq v4.53.3.
#[test]
fn comment_only_bom_document_is_empty_7089() -> Result<()> {
    let rows: &[(bool, &str, &[&str], &str, &str)] = &[
        (true, "# lead\n", &[], ".", "\n"),
        (true, "# lead\n", &["-P"], ".", "\n"),
        (true, "# lead\n", &["--unwrapScalar=false"], ".", "\n"),
        (true, "# lead\n", &["-N"], ".", "\n"),
        (true, "# lead\n", &["-o=props"], ".", "\n"),
        (true, "# lead\n", &["-o=json", "-I0"], ".", "null\n"),
        (true, "# lead\n", &[], ".a = 1", "a: 1\n"),
        (true, "# lead\n", &[], ".[0] = 1", "- 1\n"),
        (true, "# lead\n", &[], ". * {\"z\": 1}", "z: 1\n"),
        (true, "# lead\n", &[], ". *+ {\"z\": 1}", "z: 1\n"),
        (true, "# lead\n", &[], ". = 5", "5\n"),
        (true, "# lead\n", &[], ". = {\"a\": 1}", "a: 1\n"),
        (true, "# lead\n", &[], ". = [1]", "- 1\n"),
        (true, "# lead\n", &[], "[.]", "-\n"),
        (true, "# lead\n", &[], "{\"x\": .}", "x:\n"),
        (
            true,
            "# lead\n",
            &["-o=json", "-I0"],
            "head_comment",
            "\"\"\n",
        ),
        (true, "# lead\n", &["-o=json", "-I0"], "tag", "\"!!null\"\n"),
        (true, "# lead\n", &["-o=json", "-I0"], "line", "0\n"),
        (true, "# lead\n", &["-o=json", "-I0"], "column", "0\n"),
        (true, "# a\n# b\n", &[], ".a = 1", "a: 1\n"),
        (true, "# c1\n\n# c2\n", &[], ".a = 1", "a: 1\n"),
        (true, "# lead", &[], ".a = 1", "a: 1\n"),
        (true, "# lead\n\n", &[], ".a = 1", "a: 1\n"),
        (true, "\n# lead\n", &[], ".a = 1", "a: 1\n"),
        (true, "# lead\n\t\n#2\n", &[], ".a = 1", "a: 1\n"),
        (true, "\u{feff}# lead\n", &[], ".a = 1", "a: 1\n"),
        (true, "# lead\n---\n", &[], ".", "\n"),
        // Non-BOM and `--header-preprocess=false` controls keep their comments.
        (false, "# lead\n", &[], ".", "# lead\n"),
        (false, "# lead\n", &[], ".a = 1", "# lead\na: 1\n"),
        (
            false,
            "# lead\n",
            &["--header-preprocess=false"],
            ".",
            "# lead\n",
        ),
        (
            false,
            "# lead\n",
            &["--header-preprocess=false"],
            ".a = 1",
            "# lead\na: 1\n",
        ),
    ];
    for &(bom, text, flags, filter, expected) in rows {
        let input = if bom {
            format!("\u{feff}{text}")
        } else {
            text.to_string()
        };
        let (out, status) = run_yq_stdin(filter, &input, flags)?;
        assert_eq!(
            (out.as_str(), status),
            (expected, 0),
            "{filter} {flags:?} on {text:?} (bom: {bom})"
        );
    }
    let (out, status) = run_yq_stdin(".", "\u{feff}# lead\n", &["-e"])?;
    assert_eq!((out.as_str(), status), ("\n", 1));
    // Inputs yq rejects are not cleared as comment-only documents.
    for bad in ["# lead\n...\n", "# lead\n\t\n"] {
        let (_, status) = run_yq_stdin(".", &format!("\u{feff}{bad}"), &[])?;
        assert_ne!(status, 0, "expected error on {bad:?}");
    }
    Ok(())
}

/// Multi-file runs treat BOM comment-only files like empty files (so a run of only empty,
/// BOM-only, and BOM comment-only files emits one empty document, while a non-BOM comment-only
/// file keeps its document). Rows are captured live from yq v4.53.3.
#[test]
fn multi_file_comment_only_bom_documents_are_empty_7089() -> Result<()> {
    let dir = tempfile::TempDir::new()?;
    let write = |name: &str, bytes: &[u8]| -> Result<std::path::PathBuf> {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes)?;
        Ok(path)
    };
    let bom_c = write("bom_c.yaml", "\u{feff}# lead\n".as_bytes())?;
    let bom_c2 = write("bom_c2.yaml", "\u{feff}# other\n".as_bytes())?;
    let empty = write("empty.yaml", b"")?;
    let bom_only = write("bom_only.yaml", "\u{feff}".as_bytes())?;
    let a1 = write("a1.yaml", b"a: 1\n")?;
    let non_bom_c = write("non_bom_c.yaml", b"# lead\n")?;
    for (files, filter, want) in [
        ([&bom_c, &bom_c2], ".", "\n"),
        ([&bom_c, &bom_c2], ".a = 1", "a: 1\n"),
        ([&empty, &bom_c], ".", "\n"),
        ([&bom_c, &a1], ".", "a: 1\n"),
        ([&bom_c, &bom_only], ".", "\n"),
        ([&non_bom_c, &a1], ".", "# lead\n---\na: 1\n"),
    ] {
        let refs = [files[0].as_path(), files[1].as_path()];
        let (out, err, status) = run_yq_files(filter, &refs, &[])?;
        assert_eq!(
            (out.as_str(), status),
            (want, 0),
            "{filter} {refs:?}: {err}"
        );
    }
    Ok(())
}

/// A BOM-prefixed `null` root merged into a mapping or sequence keeps its leading comment (and
/// foot comment), matching yq v4.53.3 (fixed by #7240 and pinned here for #7089).
#[test]
fn bom_null_root_merged_keeps_head_comment_7089() -> Result<()> {
    let rows: &[(bool, &str, &[&str], &str, &str)] = &[
        (
            true,
            "# lead\nnull\n",
            &[],
            ". * {\"z\": 1}",
            "# lead\nz: 1\n",
        ),
        (
            true,
            "# lead\nnull\n",
            &["-P"],
            ". * {\"z\": 1}",
            "# lead\nz: 1\n",
        ),
        (
            true,
            "# lead\nnull\n",
            &[],
            ". *+ {\"z\": 1}",
            "# lead\nz: 1\n",
        ),
        (
            true,
            "# lead\nnull\n",
            &[],
            ". *n {\"z\": 1}",
            "# lead\nz: 1\n",
        ),
        (
            true,
            "# lead\nnull\n",
            &[],
            ". *? {\"z\": 1}",
            "# lead\n{}\n",
        ),
        (true, "# lead\nnull\n", &[], ". * [1]", "# lead\n- 1\n"),
        (true, "# lead\nnull\n", &[], ".a = 1", "# lead\na: 1\n"),
        (true, "# lead\nnull\n", &[], ".[0] = 1", "# lead\n- 1\n"),
        (true, "# lead\n~\n", &[], ". * {\"z\": 1}", "# lead\nz: 1\n"),
        (
            true,
            "# c1\n\n# c2\nnull\n",
            &[],
            ". * {\"z\": 1}",
            "# c1# c2\nz: 1\n",
        ),
        (
            true,
            "# lead\nnull\n# foot\n",
            &[],
            ". * {\"z\": 1}",
            "# lead\nz: 1\n# foot\n",
        ),
        (
            false,
            "# lead\nnull\n",
            &[],
            ". * {\"z\": 1}",
            "# lead\nz: 1\n",
        ),
        (
            false,
            "# lead\nnull\n",
            &[],
            ". *+ {\"z\": 1}",
            "# lead\nz: 1\n",
        ),
    ];
    for &(bom, text, flags, filter, expected) in rows {
        let input = if bom {
            format!("\u{feff}{text}")
        } else {
            text.to_string()
        };
        let (out, status) = run_yq_stdin(filter, &input, flags)?;
        assert_eq!(
            (out.as_str(), status),
            (expected, 0),
            "{filter} {flags:?} on {text:?} (bom: {bom})"
        );
    }
    Ok(())
}

/// Behind a byte-order mark, a blank-separated first block directly under the first `---` stays
/// the first node's foot even when a later block sits directly above the node (`# c1` / `---` /
/// `# c2` / blank / `# c3` / `a: 1`), a blank line directly after `---` keeps the block in the
/// head, and a blank line before `---` keeps the trailing line break on the head above `---`
/// across mappings, sequences, scalars and flow roots. Every row is captured from yq v4.53.3.
#[test]
fn first_marker_attached_second_block_and_blank_before_marker_7089() -> Result<()> {
    #[rustfmt::skip]
    const ROWS: &[(&str, [&str; 3])] = &[
        ("# c1\n---\n# c2\n\n# c3\na: 1\n", ["[\"\",\"\",[\"c1\\nc3\",\"c2\"],[]]\n", "# c1\n# c3\na: 1\n# c2\n", "# c1\n# # c3\na = 1\n"]),
        ("# c1\n---\n# c2\n\n# c3\na: 1 # one\n", ["[\"\",\"\",[\"c1\\nc3\",\"c2\"],[]]\n", "# c1\n# c3\na: 1 # one\n# c2\n", "# c1\n# # c3 one\na = 1\n"]),
        ("# c1\n---\n# c2\n\n# c3\na:\n  b: 1\n", ["[\"\",\"\",[\"c1\\nc3\",\"c2\"],[\"\",\"\"],[]]\n", "# c1\n# c3\na:\n  b: 1\n# c2\n", "a.b = 1\n"]),
        ("# c1\n---\n# c2\n\n# c3\n- 1\n", ["[\"\",\"\",[],[\"c1\\nc3\",\"c2\"]]\n", "# c1\n# c3\n- 1\n# c2\n", "# c1\n# # c3\n0 = 1\n"]),
        ("# c1\n---\n# c2\n\n# c3\n5\n", ["[\"c1\\nc3\",\"c2\",[],[]]\n", "5\n", "5\n"]),
        ("# c1\n---\n# c2\n\n# c3\n{a: 1}\n", ["[\"c1\\nc3\",\"\",[\"\",\"\"],[]]\n", "# c1\n# c3\n{a: 1}\n", "a = 1\n"]),
        ("\n---\n# c1\n\n# c2\na: 1\n", ["[\"\",\"\",[\"c2\",\"c1\"],[]]\n", "# c2\na: 1\n# c1\n", "# c2\na = 1\n"]),
        ("\n---\n# c1\n\n# c2\n5\n", ["[\"c2\",\"c1\",[],[]]\n", "5\n", "5\n"]),
        ("\n---\n# c1\n\n# c2\n{a: 1}\n", ["[\"c2\",\"\",[\"\",\"\"],[]]\n", "# c2\n{a: 1}\n", "a = 1\n"]),
        ("# c1\n---\n# c2\n\n# c3\n\n# c4\na: 1\n", ["[\"\",\"\",[\"c1\\nc3\\n\\nc4\",\"c2\"],[]]\n", "# c1\n# c3\n\n# c4\na: 1\n# c2\n", "# c1\n# # c3\n# \n# # c4\na = 1\n"]),
        ("# c1\n---\n# c2\n# c3\n\n# c4\na: 1\n", ["[\"\",\"\",[\"c1\\nc4\",\"c2\\nc3\"],[]]\n", "# c1\n# c4\na: 1\n# c2\n# c3\n", "# c1\n# # c4\na = 1\n"]),
        ("# c1\n---\n\n# c2\n\na: 1\n", ["[\"\",\"\",[\"c1\\nc2\\n\",\"\"],[]]\n", "# c1\n# c2\na: 1\n", "# c1\n# # c2\n# \na = 1\n"]),
        ("# c1\n---\n\n# c2\n\n# c3\na: 1\n", ["[\"\",\"\",[\"c1\\nc2\\n\\nc3\",\"\"],[]]\n", "# c1\n# c2\n\n# c3\na: 1\n", "# c1\n# # c2\n# \n# # c3\na = 1\n"]),
        ("# c1\n--- # m\n# c2\n\n# c3\na: 1\n", ["[\"\",\"\",[\"c1\\nm\\nc2\\n\\nc3\",\"\"],[]]\n", "# c1\n# m\n# c2\n\n# c3\na: 1\n", "# c1\n# # m\n# # c2\n# \n# # c3\na = 1\n"]),
        ("---\n# c1\n\n# c2\na: 1\n", ["[\"\",\"\",[\"c1\\n\\nc2\",\"\"],[]]\n", "# c1\n\n# c2\na: 1\n", "# c1\n# \n# # c2\na = 1\n"]),
        ("# c1\n\n---\n# c2\n\na: 1\n", ["[\"\",\"\",[\"c1\\n\",\"c2\"],[]]\n", "# c1\na: 1\n# c2\n", "# c1\n# \na = 1\n"]),
        ("# c1\n\n---\n# c2\n\na: 1 # one\n", ["[\"\",\"\",[\"c1\\n\",\"c2\"],[]]\n", "# c1\na: 1 # one\n# c2\n", "# c1\n#  one\na = 1\n"]),
        ("# c1\n\n---\n# c2\n\n- 1\n", ["[\"\",\"\",[],[\"c1\\n\",\"c2\"]]\n", "# c1\n- 1\n# c2\n", "# c1\n# \n0 = 1\n"]),
        ("# c1\n\n---\n# c2\n\n5\n", ["[\"c1\\n\",\"c2\",[],[]]\n", "5\n", "5\n"]),
        ("# c1\n\n---\n# c2\n\n{a: 1}\n", ["[\"c1\\n\",\"\",[\"\",\"\"],[]]\n", "# c1\n{a: 1}\n", "a = 1\n"]),
        ("# c1\n\n---\n5\n", ["[\"c1\\n\",\"\",[],[]]\n", "5\n", "5\n"]),
        ("# c1\n\n---\n# c2\n\n# c3\na: 1\n", ["[\"\",\"\",[\"c1\\n\\nc3\",\"c2\"],[]]\n", "# c1\n\n# c3\na: 1\n# c2\n", "# c1\n# \n# # c3\na = 1\n"]),
        ("# c1\n\n# c1b\n\n---\n# c2\n\na: 1\n", ["[\"\",\"\",[\"c1\\n\\nc1b\\n\",\"c2\"],[]]\n", "# c1\n\n# c1b\na: 1\n# c2\n", "# c1\n# \n# # c1b\n# \na = 1\n"]),
    ];
    for &(text, want) in ROWS {
        let input = format!("\u{feff}{text}");
        let runs: [(&str, &[&str]); 3] =
            [(F, &["-o=json", "-I0"]), (".", &[]), (".", &["-o=props"])];
        for ((filter, args), want) in runs.into_iter().zip(want) {
            let (stdout, code) = run_yq_stdin(filter, &input, args)?;
            assert_eq!(
                (stdout.as_str(), code),
                (want, 0),
                "{filter} {args:?} on {text:?}"
            );
        }
    }
    let (stdout, code) = run_yq_stdin(F, "\u{feff}# c1\n&x\na: 1\n", &["-o=json", "-I0"])?;
    assert_eq!(
        (stdout.as_str(), code),
        ("[\"\",\"\",[\"c1\",\"\"],[]]\n", 0)
    );
    Ok(())
}

/// Constructed mappings place a copied BOM scalar root's head and foot comments in `value_head`
/// and `value_foot` (matching YAML, `-o=props`, and `-o=kyaml` in yq v4.53.3), and `*` with a
/// `null` right operand (`{"z": 1} * .`) leaves the left node untouched without copying the `null`
/// root's comments.
#[test]
fn bom_scalar_mapping_construction_and_null_right_merge_7089() -> Result<()> {
    const P: &[&str] = &["-o=props"];
    const K: &[&str] = &["-o=kyaml"];
    #[rustfmt::skip]
    const BOM_ROWS: &[(&str, &[&str], &str, &str)] = &[
        ("# lead\n5\n# foot\n", &[], "{\"x\": .}", "x: 5\n# foot\n\n# lead\n"),
        ("# lead\n5\n# foot\n", &["-P"], "{\"x\": .}", "x: 5\n# foot\n\n# lead\n"),
        ("# lead\n5\n# foot\n", &[], "{\"x\": .} | to_yaml", "x: 5\n# foot\n\n# lead\n\n"),
        ("# lead\n5\n# foot\n", P, "{\"x\": .}", "# lead\nx = 5\n"),
        ("# lead\n5\n# foot\n", K, "{\"x\": .}", "{\n  # lead\n  x: 5,\n  # foot\n}\n"),
        ("# lead\n5\n", &[], "{\"x\": ., \"b\": 2}", "x: 5\n# lead\nb: 2\n"),
        ("# lead\n5\n# foot\n", &[], "{\"x\": ., \"b\": 2}", "x: 5\n# foot\n\n# lead\nb: 2\n"),
        ("# lead\n5\n", P, "{\"x\": .}", "# lead\nx = 5\n"),
        ("# lead\n5\n", K, "{\"x\": .}", "{\n  # lead\n  x: 5,\n}\n"),
        ("# lead\n5\n", &[], "{\"x\": .} | to_props", "# lead\nx = 5\n\n"),
        ("# lead\n5\n", P, "{\"a\": 1, \"x\": .}", "a = 1\n\n# lead\nx = 5\n"),
        ("# lead\n5\n", K, "{\"a\": 1, \"x\": .}", "{\n  a: 1,\n  # lead\n  x: 5,\n}\n"),
        ("# lead\n5\n", P, "{\"x\": ., \"b\": 2}", "# lead\nx = 5\nb = 2\n"),
        ("# lead\n5\n", K, "{\"x\": ., \"b\": 2}", "{\n  # lead\n  x: 5,\n  b: 2,\n}\n"),
        ("# lead\n5 # line\n", P, "{\"x\": .}", "# lead line\nx = 5\n"),
        ("# lead\n5 # line\n", K, "{\"x\": .}", "{\n  # lead\n  x: 5, # line\n}\n"),
        ("# c1\n\n# c2\n5\n", P, "{\"x\": .}", "# c1# c2\nx = 5\n"),
        ("# c1\n\n# c2\n5\n", K, "{\"x\": .}", "{\n  # c1# c2\n  x: 5,\n}\n"),
        ("# lead\nnull\n", &[], "{\"z\": 1} * .", "z: 1\n"),
        ("# lead\nnull\n", &[], "{\"z\": 1} *+ .", "z: 1\n"),
        ("# lead\nnull\n", &[], "{\"z\": 1} *n .", "z: 1\n"),
        ("# lead\nnull\n", &[], "{\"z\": 1} *? .", "z: 1\n"),
        ("# lead\nnull\n# foot\n", &[], "{\"z\": 1} * .", "z: 1\n"),
        ("# lead\nnull\n", &[], "{} * .", "{}\n"),
        ("# lead\nnull\n", &[], "[1] * .", "- 1\n"),
    ];
    assert_rows_after_bom(BOM_ROWS)?;
    #[rustfmt::skip]
    const CONTROLS: &[(&str, &[&str], &str, &str)] = &[
        ("# lead\n5\n# foot\n", &[], "{\"x\": .}", "x: 5\n# foot\n"),
        ("# lead\n5\n# foot\n", P, "{\"x\": .}", "x = 5\n"),
        ("# lead\n5\n# foot\n", K, "{\"x\": .}", "{\n  x: 5,\n  # foot\n}\n"),
        ("# lead\nnull\n", &[], "{\"z\": 1} * .", "z: 1\n"),
    ];
    for &(input, flags, filter, expected) in CONTROLS {
        let (out, status) = run_yq_stdin(filter, input, flags)?;
        assert_eq!((out.as_str(), status), (expected, 0), "{filter} {flags:?}");
    }
    let dir = tempfile::TempDir::new()?;
    let map_file = dir.path().join("a.yaml");
    let null_file = dir.path().join("b.yaml");
    std::fs::write(&map_file, b"z: 1\n")?;
    std::fs::write(&null_file, "\u{feff}# lead\nnull\n".as_bytes())?;
    let refs = [map_file.as_path(), null_file.as_path()];
    let (out, err, status) = run_yq_files(". as $item ireduce ({}; . * $item)", &refs, &["ea"])?;
    assert_eq!((out.as_str(), status), ("z: 1\n", 0), "{err}");
    let (out, err, status) = run_yq_files("select(fi == 0) * select(fi == 1)", &refs, &["ea"])?;
    assert_eq!((out.as_str(), status), ("z: 1\n", 0), "{err}");
    Ok(())
}

/// Behind a byte-order mark (or `--header-preprocess=false`), a comment-only document with a `---`
/// marker places its comments in the document's foot comment rather than its head, matching
/// yq v4.53.3 across reads, writes, constructions, and encoders.
#[test]
fn comment_only_bom_document_with_marker_places_comments_in_foot_7089() -> Result<()> {
    const HF: &str = "[head_comment, foot_comment]";
    const J: &[&str] = &["-o=json", "-I0"];
    #[rustfmt::skip]
    const BOM_ROWS: &[(&str, &[&str], &str, &str)] = &[
        ("# lead\n---\n", J, HF, "[\"\",\"lead\"]\n"),
        ("# lead\n---\n", &[], ".a = 1", "a: 1\n# lead\n"),
        ("# lead\n---\n", &["-P"], ".a = 1", "a: 1\n# lead\n"),
        ("# lead\n---\n", &[], ".[0] = 1", "- 1\n# lead\n"),
        ("# lead\n---\n", &[], ". * {\"z\": 1}", "z: 1\n# lead\n"),
        ("# lead\n---\n", &[], "{\"z\": 1} * .", "z: 1\n"),
        ("# lead\n---\n", &[], ". = 5", "5\n"),
        ("# lead\n---\n", &[], ". = {\"a\": 1}", "a: 1\n# lead\n"),
        ("# lead\n---\n", &[], ". = [1]", "- 1\n# lead\n"),
        ("# lead\n---\n", &[], "[.]", "-\n# lead\n"),
        ("# lead\n---\n", &[], "{\"x\": .}", "x:\n# lead\n"),
        ("# lead\n---\n", &[], "{\"x\": ., \"b\": 2}", "x:\n# lead\n\nb: 2\n"),
        ("# lead\n---\n", &["-P"], ".", "\n"),
        ("# lead\n---\n", &["--unwrapScalar=false"], ".", "\n# lead\n"),
        ("# lead\n---\n", &["-o=props"], ".a = 1", "a = 1\n"),
        ("# lead\n---\n", &["-o=kyaml"], ".a = 1", "{\n  a: 1,\n}\n# lead\n"),
        ("# lead\n\n---\n", J, HF, "[\"\",\"lead\\n\"]\n"),
        ("# lead\n\n---\n", &[], ".a = 1", "a: 1\n# lead\n"),
        ("# a\n# b\n---\n", J, HF, "[\"\",\"a\\nb\"]\n"),
        ("# a\n\n# b\n---\n", J, HF, "[\"\",\"a\\n\\nb\"]\n"),
        ("# a\n\n# b\n---\n", &[], ".a = 1", "a: 1\n# a\n\n# b\n"),
        ("---\n# below\n", J, HF, "[\"\",\"below\"]\n"),
        ("---\n# below\n", &[], ".a = 1", "a: 1\n# below\n"),
        ("---\n# below\n\n", J, HF, "[\"\",\"below\\n\"]\n"),
        ("# lead\n---\n# below\n", J, HF, "[\"\",\"below\"]\n"),
        ("# lead\n---\n# below\n", &[], ".a = 1", "a: 1\n# below\n"),
        ("# lead\n---\n# c1\n\n# c2\n", J, HF, "[\"\",\"c1\"]\n"),
        ("# lead\n---\n\n# below\n", J, HF, "[\"\",\"lead\\nbelow\"]\n"),
        ("# lead\n---\n\n# below\n", &[], ".a = 1", "a: 1\n# lead\n# below\n"),
        ("# lead\n\n---\n\n# below\n", J, HF, "[\"\",\"lead\\n\\nbelow\"]\n"),
        ("# lead\n\n---\n\n# below\n", &[], ".a = 1", "a: 1\n# lead\n\n# below\n"),
    ];
    assert_rows_after_bom(BOM_ROWS)?;
    #[rustfmt::skip]
    const CONTROLS: &[(&[&str], &str, &str)] = &[
        (&[], ".a = 1", "# lead\n---\na: 1\n"),
        (&["--header-preprocess=false", "-o=json", "-I0"], HF, "[\"\",\"lead\"]\n"),
        (&["--header-preprocess=false"], ".a = 1", "a: 1\n# lead\n"),
    ];
    for &(flags, filter, expected) in CONTROLS {
        let (out, status) = run_yq_stdin(filter, "# lead\n---\n", flags)?;
        assert_eq!((out.as_str(), status), (expected, 0), "{filter} {flags:?}");
    }
    Ok(())
}

/// Behind a byte-order mark (or `--header-preprocess=false`), a detached block under the first
/// `---` combines with a body foot comment or second document as go-yaml does: on a mapping entry
/// with a value, the body foot attaches to the value (`# f1\n\n# c2`); on a nested block value, a
/// dedented body foot replaces `c2` on the key; on a scalar root, `doc.FootComment` glues ahead of
/// `content.FootComment` with no newline (`t1# c2`, `f1# c2`); and the first-node no-foot quirk
/// only fires on line 1 when no header is preprocessed. Every row is captured from yq v4.53.3.
#[test]
fn first_marker_foot_combines_with_body_foot_and_second_document_7089() -> Result<()> {
    const Q: &str = "[head_comment, foot_comment, (.a | key | head_comment), (.a | key | foot_comment), (.a | foot_comment)]";
    const J: &[&str] = &["-o=json", "-I0"];
    const NO_HP: &[&str] = &["--header-preprocess=false", "-o=json", "-I0"];
    type Row = (
        bool,
        &'static str,
        &'static [&'static str],
        &'static str,
        &'static str,
    );
    #[rustfmt::skip]
    const ROWS: &[Row] = &[
        (true, "# c1\n---\n# c2\n\na: 1\n# f1\n", J, Q, "[\"\",\"\",\"c1\",\"c2\",\"f1\"]\n"),
        (true, "# c1\n---\n# c2\n\na: 1\n# f1\n", &[], ".", "# c1\na: 1\n# f1\n\n# c2\n"),
        (true, "# c1\n---\n# c2\n\na: 1\n# f1\n", &["-P"], ".", "# c1\na: 1\n# f1\n\n# c2\n"),
        (true, "# c1\n---\n# c2\n\na: 1\n# f1\n", &["-o=props"], ".", "# c1\na = 1\n"),
        (true, "# c1\n---\n# c2\n\na: 1\n# f1\n", &["-o=kyaml"], ".", "{\n  # c1\n  a: 1,\n  # f1\n}\n"),
        (true, "# c1\n---\n# c2\n\na: 1\n# f1\n", &[], ".z = 2", "# c1\na: 1\n# f1\n\n# c2\n\nz: 2\n"),
        (true, "# c1\n---\n# c2\n\na: 1\n# f1\n\n# f2\n", &[], ".", "# c1\na: 1\n# f1\n\n# c2\n# f2\n"),
        (true, "# c1\n---\n# c2\n\na: 1\n# f1\n\nb: 2\n", &[], ".", "# c1\na: 1\n# f1\n\n# c2\n\nb: 2\n"),
        (true, "# c1\n---\n# c2\n\na: 1\n# f1\n\n# f2\nb: 2\n", &[], ".", "# c1\na: 1\n# f1\n\n# c2\n\n# f2\nb: 2\n"),
        (true, "# c1\n---\n# c2\n\na: 1\n# f1\n---\nb: 2\n", &[], ".", "# c1\na: 1\n# c2\n# f1\n---\nb: 2\n"),
        (true, "# c1\n---\n# c2\n\na: 1\n# f1\n\n---\nb: 2\n", &[], ".", "# c1\na: 1\n# f1\n\n# c2\n---\nb: 2\n"),
        (true, "# c1\n---\n# c2\n\na: 1 # one\n# f1\n", J, Q, "[\"\",\"\",\"c1\",\"c2\",\"f1\"]\n"),
        (true, "# c1\n---\n# c2\n\na: 1 # one\n# f1\n", &[], ".", "# c1\na: 1 # one\n# f1\n\n# c2\n"),
        (true, "\n---\n# c1\n\na: 1 # one\n# f1\n", &[], ".", "a: 1 # one\n# f1\n\n# c1\n"),
        (true, "# c1\n---\n# c2\n\na: \"hi\"\n# f1\n", &[], ".", "# c1\na: \"hi\"\n# f1\n\n# c2\n"),
        (true, "# c1\n---\n# c2\n\na: [1]\n# f1\n", &["-P"], ".", "# c1\na:\n  - 1\n# c2\n\n# f1\n"),
        (true, "# c1\n---\n# c2\n\na:\n  1\n# f1\n", &[], ".", "# c1\na: 1\n# f1\n\n# c2\n"),
        (true, "# c1\n---\n# c2\n\n? a\n: 1\n# f1\n", &[], ".", "# c1\na: 1\n# f1\n\n# c2\n"),
        (true, "# c1\n---\n# c2\n\n? a\n:\n# f1\n", J, Q, "[\"\",\"f1\",\"c1\",\"c2\",\"\"]\n"),
        (true, "# c1\n---\n# c2\n\n? a\n:\n# f1\n", &[], ".", "# c1\na:\n# c2\n# f1\n"),
        (true, "# c1\n---\n# c2\n\n? a\n:\n# f1\n\nb: 2\n", &[], ".", "# c1\na:\n# c2\n\n# f1\nb: 2\n"),
        (true, "# c1\n---\n# c2\n\n- a: 1\n  # f1\n", &[], ".", "# c1\n- a: 1\n  # f1\n\n  # c2\n"),
        (true, "# c1\n---\n# c2\n\na:\n# f1\n", J, Q, "[\"\",\"f1\",\"c1\",\"c2\",\"\"]\n"),
        (true, "# c1\n---\n# c2\n\na:\n# f1\n", &[], ".", "# c1\na:\n# c2\n# f1\n"),
        (true, "# c1\n---\n# c2\n\na:\n  b: 1\n# f1\n", J, F, "[\"\",\"\",[\"c1\",\"f1\"],[\"\",\"\"],[]]\n"),
        (true, "# c1\n---\n# c2\n\na:\n  b: 1\n# f1\n", &[], ".", "# c1\na:\n  b: 1\n# f1\n"),
        (true, "# c1\n---\n# c2\n\na:\n  b: 1\n# f1\n\n# f2\n", &[], ".", "# c1\na:\n  b: 1\n# f1\n# f2\n"),
        (true, "# c1\n---\n# c2\n\na:\n  b: 1\n# f1\n\nc: 2\n", &[], ".", "# c1\na:\n  b: 1\n# f1\n\nc: 2\n"),
        (true, "# c1\n---\n# c2\n\na:\n  b: 1\n  # f1\n", &[], ".", "# c1\na:\n  b: 1\n  # f1\n# c2\n"),
        (true, "# c1\n---\n# c2\n\na:\n  b: 1\n---\n# t1\n\n# t2\nb: 2\n", &[], ".", "# c1\na:\n  b: 1\n# c2\n# t1\n---\n# t2\nb: 2\n"),
        (true, "a: 1 # one\n# f1\n", J, F, "[\"\",\"f1\",[\"\",\"\"],[]]\n"),
        (true, "# c1\na: 1 # one\n# f1\n", J, F, "[\"\",\"\",[\"c1\",\"f1\"],[]]\n"),
        (true, "\na: 1 # one\n# f1\n", J, F, "[\"\",\"\",[\"\",\"f1\"],[]]\n"),
        (true, "---\na: 1 # one\n# f1\n", J, F, "[\"\",\"\",[\"\",\"f1\"],[]]\n"),
        (false, "# c1\na: 1 # one\n# f1\n", J, F, "[\"c1\",\"f1\",[\"\",\"\"],[]]\n"),
        (false, "# c1\na: 1 # one\n# f1\n", NO_HP, F, "[\"\",\"\",[\"c1\",\"f1\"],[]]\n"),
        (true, "# c1\n---\n# c2\n\n5\n# f1\n", J, F, "[\"c1\",\"c2\\nf1\",[],[]]\n"),
        (true, "# c1\n---\n# c2\n\n5\n\n# f1\n", J, F, "[\"c1\",\"f1# c2\",[],[]]\n"),
        (true, "# c1\n---\n# c2\n\n5\n# f1\n\n# f2\n", J, F, "[\"c1\",\"f2# c2\\nf1\",[],[]]\n"),
        (true, "# c1\n---\n# c2\n\n5\n\n# f1\n\n# f2\n", J, F, "[\"c1\",\"f1\\n\\nf2# c2\",[],[]]\n"),
        (true, "# c1\n---\n# c2\n\n5\n---\n# t1\n\n# t2\nb: 2\n", J, F, "[\"c1\",\"t1# c2\",[],[]]\n[\"\",\"\",[\"t2\",\"\"],[]]\n"),
        (true, "# c1\n---\n# c2\n\n5\n# f1\n---\nb: 2\n", J, F, "[\"c1\",\"f1# c2\",[],[]]\n[\"\",\"\",[\"\",\"\"],[]]\n"),
        (true, "# c1\n---\n# c2\n\n5\n# f1\n---\n# t1\n\n# t2\nb: 2\n", J, F, "[\"c1\",\"t1# c2\",[],[]]\n[\"\",\"\",[\"t2\",\"\"],[]]\n"),
        (true, "# c1\n---\n# c2\n\n5\n# f1\n\n---\nb: 2\n", J, F, "[\"c1\",\"c2\\nf1\",[],[]]\n[\"\",\"\",[\"\",\"\"],[]]\n"),
        (true, "# c1\n---\n# c2\n\n5\n\n# f1\n\n---\nb: 2\n", J, F, "[\"c1\",\"f1\\nc2\",[],[]]\n[\"\",\"\",[\"\",\"\"],[]]\n"),
        (true, "# c1\n---\n# c2\n\n5\n...\n# t1\n", J, F, "[\"c1\",\"t1# c2\",[],[]]\n"),
        (true, "# c1\n---\n# c2\n\n5\n# f1\n\n# f2\n---\n# t1\n\n# t2\nb: 2\n", J, F, "[\"c1\",\"t1# c2\\nf1\",[],[]]\n[\"\",\"\",[\"t2\",\"\"],[]]\n"),
        (true, "5\n# f1\n\n# f2\n", J, F, "[\"\",\"f2# f1\",[],[]]\n"),
        (true, "# c1\n---\n# c2\n\n5\n\n# f1\n", &[], "[.]", "# c1\n- 5\n# f1# c2\n"),
        (true, "5\n# f1\n\n# f2\n", &[], "[.]", "- 5\n# f2# f1\n"),
        (true, "# c1\n---\n# c2\n\n5\n\n# f1\n\n---\nb: 2\n", &[], "[.]", "# c1\n- 5\n# f1\n# c2\n- b: 2\n"),
        (true, "# c1\n---\n# c2\n\n5\n# f1\n\n# f2\n", &[], "[.]", "# c1\n- 5\n# f2# c2\n# f1\n"),
        (true, "5\r\n# f1\r\n\r\n# f2\r\n", J, F, "[\"\",\"f2\\nf1\",[],[]]\n"),
        (true, "5\r\n# f1\r\n\r\n# f2\n", J, F, "[\"\",\"f2# f1\",[],[]]\n"),
        (true, "# c1\r\n---\r\n# c2\r\n\r\n5\r\n\r\n# f1\r\n", J, F, "[\"c1\\n\",\"f1\\nc2\",[],[]]\n"),
        (true, "# c1\r\n---\r\n# c2\r\n\r\n5\r\n---\r\n# t1\r\n\r\n# t2\r\nb: 2\r\n", J, F, "[\"c1\\n\",\"t1# c2\",[],[]]\n[\"\",\"\",[\"t2\\n\",\"\"],[]]\n"),
        (true, "5 # inline\n# f1\n\n# f2\n", J, F, "[\"\",\"f1\\n\\nf2\",[],[]]\n"),
        (false, "5 # inline\n# f1\n\n# f2\n", J, F, "[\"\",\"f1\\n\\nf2\",[],[]]\n"),
        (true, "# c1\n---\n# c2\n\n5 # inline\n# f1\n\n# f2\n", J, F, "[\"c1\",\"f2# c2\\nf1\",[],[]]\n"),
        (true, "# c1\n---\n# c2\n\n{a: 1}\n---\n# t1\n\n# t2\nb: 2\n", J, F, "[\"c1\",\"t1\",[\"\",\"\"],[]]\n[\"\",\"\",[\"t2\",\"\"],[]]\n"),
        (false, "# c1\n---\n# c2\n\n5\n---\n# t1\n\n# t2\nb: 2\n", NO_HP, F, "[\"c1\",\"t1# c2\",[],[]]\n[\"\",\"\",[\"t2\",\"\"],[]]\n"),
    ];
    for &(bom, text, flags, filter, expected) in ROWS {
        let input = if bom {
            format!("\u{feff}{text}")
        } else {
            text.to_string()
        };
        let (out, status) = run_yq_stdin(filter, &input, flags)?;
        assert_eq!(
            (out.as_str(), status),
            (expected, 0),
            "{filter} {flags:?} on {text:?}"
        );
    }
    Ok(())
}

/// `--unwrapScalar=false` prints scalar root foot comments on reads, writes (including collection
/// roots rewritten to a scalar), later documents, and `-i`, matching yq v4.53.3.
#[test]
fn unwrap_scalar_false_prints_scalar_root_foot_comments_7089() -> Result<()> {
    const W: &[&str] = &["--unwrapScalar=false"];
    #[rustfmt::skip]
    const ROWS: &[(bool, &str, &str, &str)] = &[
        (true, "# lead\n5\n# foot\n", ".", "# lead\n5\n# foot\n"),
        (true, "# lead\n5\n# foot\n", ". = 6", "# lead\n6\n# foot\n"),
        (true, "5\n# foot\n", ".", "5\n# foot\n"),
        (true, "# c1\n---\n# c2\n\n5\n", ".", "# c1\n5\n# c2\n"),
        (true, "# c1\n---\n# c2\n\n5\n# f1\n", ".", "# c1\n5\n# c2\n# f1\n"),
        (true, "# c1\n---\n# c2\n\n5\n\n# f1\n", ".", "# c1\n5\n# f1# c2\n"),
        (true, "# c1\n---\n# c2\n\n5\n---\n# t1\n\n# t2\nb: 2\n", ".", "# c1\n5\n# t1# c2\n---\n# t2\nb: 2\n"),
        (true, "# c1\n---\n# c2\n\n5\n---\n# t1\n\n# t2\n6\n# f2\n", ".", "# c1\n5\n# t1# c2\n---\n# t2\n6\n# f2\n"),
        (true, "# c1\n---\n# c2\n\n5\n---\n# t1\n\n# t2\n6\n# f2\n", ". = 7", "# c1\n7\n# t1# c2\n---\n# t2\n7\n# f2\n"),
        (true, "# lead\n[1]\n# foot\n", ". = 6", "# lead\n6\n# foot\n"),
        (true, "# lead\n{a: 1}\n# foot\n", ". = 6", "# lead\n6\n# foot\n"),
        (true, "# lead\na: 1\n# foot\n", ". = 6", "6\n"),
        (false, "1\n---\n# lead\n5\n# f\n", ".", "1\n---\n# lead\n5\n# f\n"),
        (false, "1\n---\n# lead\n5\n# f\n", ". = 6", "6\n---\n# lead\n6\n# f\n"),
        (false, "1\n---\n# lead\n", ".", "1\n# lead\n---\n\n"),
        (false, "1\n---\n# lead\n", ". = 6", "6\n# lead\n---\n6\n"),
    ];
    for &(bom, text, filter, expected) in ROWS {
        let input = if bom {
            format!("\u{feff}{text}")
        } else {
            text.to_string()
        };
        let (out, status) = run_yq_stdin(filter, &input, W)?;
        assert_eq!(
            (out.as_str(), status),
            (expected, 0),
            "{filter} on {text:?}"
        );
    }
    let dir = tempfile::TempDir::new()?;
    let path = dir.path().join("scalar.yaml");
    for &(text, flags, filter, want) in &[
        (
            "# lead\n5\n# foot\n",
            &["-i", "--unwrapScalar=false"][..],
            ".",
            "# lead\n5\n# foot\n",
        ),
        (
            "# lead\n5\n# foot\n",
            &["-i", "--unwrapScalar=false"][..],
            ". = 6",
            "# lead\n6\n# foot\n",
        ),
        (
            "# c1\n---\n# c2\n\n5\n",
            &["-i", "--unwrapScalar=false"][..],
            ".",
            "# c1\n5\n# c2\n",
        ),
        ("# lead\n5\n# foot\n", &["-i"][..], ". = 6", "6\n"),
    ] {
        std::fs::write(&path, format!("\u{feff}{text}"))?;
        let (out, err, status) = run_yq_files(filter, &[path.as_path()], flags)?;
        assert_eq!((out.as_str(), status), ("", 0), "{filter} {flags:?}: {err}");
        assert_eq!(std::fs::read_to_string(&path)?, want, "{filter} {flags:?}");
    }
    Ok(())
}
