//! #7089: BOM-detached first-marker foot comments with property-only empty mapping values,
//! first documents written on their `---` marker line (marker comments, tags, anchors, and block
//! scalars, including `--unwrapScalar=false`), and `--header-preprocess=false` preserving a
//! leading UTF-8 BOM in comment-only and blank-only inputs.
//!
//! Every expected output is captured live from pinned yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_files, run_yq_stdin};

type Row = (
    bool,
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

fn assert_rows(rows: &[Row]) -> Result<()> {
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

/// Property-only empty mapping values (`a: &x`, `a: !!str`, `a: &x !!str`, `a: !custom`,
/// `- a: &x`, `? a\n: &x`, `a:\n  &x`) under a BOM-detached first-marker foot replace `c2` on the
/// key rather than attaching `# f1` to the empty value, and line-1 valueless-key lookahead does
/// not fire below line 1.
#[test]
fn property_only_empty_mapping_value_replaces_first_marker_foot_7089() -> Result<()> {
    const Q: &str = "[head_comment, foot_comment, (.a | key | head_comment), (.a | key | foot_comment), (.a | foot_comment)]";
    const F: &str = "[head_comment, foot_comment] + [.. | select(tag==\"!!map\") | keys[] | [., head_comment, foot_comment]]";
    const J: &[&str] = &["-o=json", "-I0"];
    const NO_HP: &[&str] = &["--header-preprocess=false"];
    #[rustfmt::skip]
    const ROWS: &[Row] = &[
        (true, "# c1\n---\n# c2\n\na: &x\n# f1\n", J, Q, "[\"\",\"\",\"c1\",\"f1\",\"\"]\n"),
        (true, "# c1\n---\n# c2\n\na: &x\n# f1\n", &[], ".", "# c1\na: &x\n# f1\n"),
        (false, "# c1\n---\n# c2\n\na: &x\n# f1\n", NO_HP, ".", "# c1\na: &x\n# f1\n"),
        (true, "# c1\n---\n# c2\n\na: !!str\n# f1\n", &["-P"], ".", "# c1\na: \"\"\n# f1\n"),
        (true, "# c1\n---\n# c2\n\na: &x !!str\n# f1\n", &[], ".", "# c1\na: &x !!str\n# f1\n"),
        (true, "# c1\n---\n# c2\n\na: !custom\n# f1\n", &[], ".", "# c1\na: !custom\n# f1\n"),
        (true, "# c1\n---\n# c2\n\na: &x\n# f1\n\n# f2\n", J, Q, "[\"\",\"f2\",\"c1\",\"f1\",\"\"]\n"),
        (true, "# c1\n---\n# c2\n\na: &x\n# f1\n\nb: 2\n", J, F, "[\"\",\"\",[\"a\",\"c1\",\"f1\"],[\"b\",\"\",\"\"]]\n"),
        (true, "# c1\n---\n# c2\n\na: &x\n# f1\nb: 2\n", &[], ".", "# c1\na: &x\n# c2\n\n# f1\nb: 2\n"),
        (true, "# c1\n---\n# c2\n\na: &x\n# f1\n\n# f2\nb: 2\n", J, F, "[\"\",\"\",[\"a\",\"c1\",\"f1\"],[\"b\",\"f2\",\"\"]]\n"),
        (true, "# c1\n---\n# c2\n\na: &x\n# f1\n---\nb: 2\n", &[], ".", "# c1\na: &x\n# c2\n# f1\n---\nb: 2\n"),
        (true, "# c1\n---\n# c2\n\na: &x\n# f1\n\n---\nb: 2\n", &[], ".", "# c1\na: &x\n# f1\n---\nb: 2\n"),
        (true, "# c1\n---\n# c2\n\na: &x 1\n# f1\n", J, Q, "[\"\",\"\",\"c1\",\"c2\",\"f1\"]\n"),
        (true, "# c1\n---\n# c2\n\n- a: &x\n  # f1\n", J, F, "[\"\",\"\",[\"a\",\"\",\"f1\"]]\n"),
        (true, "# c1\n---\n# c2\n\n- a: &x\n  # f1\n\n  # f2\n", J, F, "[\"\",\"f2\",[\"a\",\"\",\"f1\"]]\n"),
        (true, "# c1\n---\n# c2\n\n- a: &x\n  # f1\n\n- b: 2\n", J, F, "[\"\",\"\",[\"a\",\"\",\"f1\"],[\"b\",\"\",\"\"]]\n"),
        (true, "# c1\n---\n# c2\n\n- a:\n  # f1\n", J, F, "[\"\",\"f1\",[\"a\",\"\",\"c2\"]]\n"),
        (true, "# c1\n---\n# c2\n\n? a\n: &x\n# f1\n", J, Q, "[\"\",\"\",\"c1\",\"f1\",\"\"]\n"),
        (true, "# c1\n---\n# c2\n\n? a\n: &x\n# f1\n\n# f2\n", J, Q, "[\"\",\"f2\",\"c1\",\"f1\",\"\"]\n"),
        (true, "# c1\n---\n# c2\n\na:\n  &x\n# f1\n", J, Q, "[\"\",\"\",\"c1\",\"f1\",\"\"]\n"),
        (true, "# c1\n---\n# c2\n\na:\n  &x\n# f1\n\n# f2\n", J, Q, "[\"\",\"f2\",\"c1\",\"f1\",\"\"]\n"),
        (true, "# c1\n---\n# c2\n\na:\n  b: &x\n  # f1\n", &[], ".", "# c1\na:\n  b: &x\n  # f1\n# c2\n"),
        (true, "# c1\n---\n# c2\n\na:\n  b: &x\n# f1\n", &[], ".", "# c1\na:\n  b: &x\n# f1\n"),
        // Controls: line 1 (with or without BOM) keeps the valueless-key rule; line 2 does not.
        (false, "a: &x\n# f1\n\nb: 2\n", J, F, "[\"\",\"\",[\"a\",\"\",\"\"],[\"b\",\"f1\\n\",\"\"]]\n"),
        (true, "a: &x\n# f1\n\nb: 2\n", J, F, "[\"\",\"\",[\"a\",\"\",\"\"],[\"b\",\"f1\\n\",\"\"]]\n"),
        (true, "\na: &x\n# f1\n\nb: 2\n", J, F, "[\"\",\"\",[\"a\",\"\",\"f1\"],[\"b\",\"\",\"\"]]\n"),
    ];
    assert_rows(ROWS)
}

/// First documents written on their `---` marker line after a BOM (`--- # c`, `--- !!map`,
/// `--- !!str x`, `--- &a`, `--- |`, `--- >`) match yq across reads, `--unwrapScalar=false`,
/// `-P`, `-o=json`, `-o=props`, metadata getters, and writes; non-BOM controls stay unchanged.
#[test]
fn first_document_on_marker_line_after_bom_7089() -> Result<()> {
    const HF: &str = "[head_comment, foot_comment]";
    const M: &str = "[head_comment, foot_comment, line_comment, tag, anchor]";
    const J: &[&str] = &["-o=json", "-I0"];
    const W: &[&str] = &["--unwrapScalar=false"];
    const NO_HP: &[&str] = &["--header-preprocess=false"];
    #[rustfmt::skip]
    const ROWS: &[Row] = &[
        (true, "--- # c\na: 1\n", &[], ".", "# c\na: 1\n"),
        (true, "--- # c\na: 1\n", &["-P"], ".", "# c\na: 1\n"),
        (true, "--- # c\na: 1\n", &["-o=props"], ".", "# c\na = 1\n"),
        (true, "--- # c\na: 1\n", &[], ".b = 2", "# c\na: 1\nb: 2\n"),
        (false, "--- # c\na: 1\n", NO_HP, ".", "# c\na: 1\n"),
        (true, "--- # c\n5\n", W, ".", "# c\n5\n"),
        (true, "--- # c\n5\n", W, ". = 6", "# c\n6\n"),
        (true, "--- # c\n{a: 1}\n", &[], ".", "# c\n{a: 1}\n"),
        (true, "# lead\n--- # c\na: 1\n", &[], ".", "# lead\n# c\na: 1\n"),
        (true, "--- # c\n\na: 1\n", &[], ".", "# c\na: 1\n"),
        (true, "--- # c\n", &[], ".", "\n"),
        (true, "--- # c\n", W, ".", "\n# c\n"),
        (true, "--- # c\n", J, HF, "[\"\",\"c\"]\n"),
        (true, "--- # c\n", &[], ".b = 3", "b: 3\n# c\n"),
        (true, "# lead\n--- # c\n", J, HF, "[\"\",\"lead\\nc\"]\n"),
        (true, "# lead\n\n--- # c\n", J, HF, "[\"\",\"lead\\n\\nc\"]\n"),
        (true, "--- # c\n# below\n", J, HF, "[\"\",\"c\\nbelow\"]\n"),
        (true, "--- # c\n\n# below\n", J, HF, "[\"\",\"c\\n\\nbelow\"]\n"),
        (true, "--- # c\n---\nb: 2\n", W, ".", "\n# c\n---\nb: 2\n"),
        (true, "--- # c\n\n---\nb: 2\n", J, HF, "[\"\",\"c\\n\"]\n[\"\",\"\"]\n"),
        (true, "--- # c\n--- # d\nb: 2\n", W, ".", "\n# c\n---\n# d\nb: 2\n"),
        (true, "--- !!map\na: 1\n", &[], ".", "!!map\na: 1\n"),
        (true, "--- !!map\na: 1\n", &["-P"], ".", "a: 1\n"),
        (true, "--- !!map\na: 1\n", &[], ".b = 2", "!!map\na: 1\nb: 2\n"),
        (true, "--- &a\na: 1\n", &[], ".b = 2", "&a\na: 1\nb: 2\n"),
        (true, "--- &a !!map\na: 1\n", &[], ".", "&a !!map\na: 1\n"),
        (true, "# lead\n--- !!map\na: 1\n", &[], ".", "!!map\n# lead\na: 1\n"),
        (true, "# lead\n--- &a\na: 1\n", &[], ".", "&a\n# lead\na: 1\n"),
        (true, "--- !!str x\n", W, ".", "!!str x\n"),
        (true, "# lead\n--- !!str x\n", &["-P"], ".", "x\n"),
        (true, "# lead\n--- !!str x\n", W, ".", "# lead\n!!str x\n"),
        (true, "# lead\n--- !!str x\n", &[], ". = 6", "6\n"),
        (true, "--- |\n  x\n", &[], ".", "x\n\n"),
        (true, "--- |\n  x\n", J, ".", "\"x\\n\"\n"),
        (true, "--- |\n  x\n", &["-o=props"], ".", "x\n\n"),
        (true, "--- |\n  x\n", W, ".", "|\n  x\n"),
        (true, "--- |\n  x\n", &[], ". = 6", "6\n"),
        (false, "--- |\n  x\n", NO_HP, ".", "x\n\n"),
        (true, "--- >\n  x\n", W, ".", ">\n  x\n\n"),
        (true, "--- |-\n  x\n", W, ".", "|-\n  x\n"),
        (true, "--- |+\n  x\n\n", W, ".", "|+\n  x\n\n"),
        (true, "--- | # c\n  x\n", J, M, "[\"\",\"\",\"c\",\"!!str\",\"\"]\n"),
        (true, "# lead\n--- |\n  x\n", &["-P"], ".", "x\n\n"),
        (true, "# lead\n--- |\n  x\n", W, ".", "# lead\n|\n  x\n"),
        (true, "# lead\n--- >\n  x\n", W, ".", "# lead\n>\n  x\n\n"),
        (true, "# lead\n--- |\n  x\n# foot\n", W, ".", "# lead\n|\n  x\n# foot\n"),
        (true, "# lead\n--- |\n  x\n# f1\n\n# f2\n", W, ".", "# lead\n|\n  x\n# f2# f1\n"),
        (true, "--- |\n# c\n", W, ".", "\"\"\n# c\n"),
        (true, "# lead\n--- |\n# c\n", W, ".", "# lead\n\"\"\n# c\n"),
        (true, "--- |\n  x\n---\nb: 2\n", W, ".", "|\n  x\n---\nb: 2\n"),
        (true, "--- !!str |\n  x\n", W, ".", "!!str |\n  x\n"),
        (true, "--- &a |\n  x\n", W, ".", "&a |\n  x\n"),
        (false, "--- # c\na: 1\n", &[], ".", "---\n# ca: 1\n"),
        (false, "--- !!map\na: 1\n", &[], ".", "---\n1\n"),
        (false, "a: 1\n--- |\n# c\n", W, ".", "a: 1\n---\n\"\"\n# c\n"),
    ];
    assert_rows(ROWS)?;
    for bad in ["--- |\n  x\n", "--- >\n  x\n"] {
        let (_, code) = run_yq_stdin(".", bad, &[])?;
        assert_ne!(code, 0, "expected parse error without BOM on {bad:?}");
    }
    Ok(())
}

/// Under `--header-preprocess=false`, a BOM followed only by comments and/or blanks preserves the
/// BOM bytes in the empty document's head comment (`# \u{feff}...`) across reads, writes,
/// `head_comment`, `--unwrapScalar=false`, and multi-file runs.
#[test]
fn header_preprocess_false_preserves_bom_in_comment_only_input_7089() -> Result<()> {
    const HF: &str = "[head_comment, foot_comment]";
    const HP: &[&str] = &["--header-preprocess=false"];
    const HP_J: &[&str] = &["--header-preprocess=false", "-o=json", "-I0"];
    const HP_W: &[&str] = &["--header-preprocess=false", "--unwrapScalar=false"];
    #[rustfmt::skip]
    const ROWS: &[Row] = &[
        (true, "# lead\n", HP, ".", "# \u{feff}# lead\n"),
        (true, "# lead\n", &["--header-preprocess=false", "-P"], ".", "# \u{feff}# lead\n"),
        (true, "# lead\n", HP_J, ".", "null\n"),
        (true, "# lead\n", HP_W, ".", "# \u{feff}# lead\n\n"),
        (true, "# lead\n", HP_J, HF, "[\"\u{feff}# lead\",\"\"]\n"),
        (true, "# lead\n", HP, ".a = 1", "# \u{feff}# lead\na: 1\n"),
        (true, "# lead\n", HP, ". = 6", "# \u{feff}# lead\n6\n"),
        (true, "# a\n# b\n", HP_J, HF, "[\"\u{feff}# a\\nb\",\"\"]\n"),
        (true, "# a\n\n# b\n", HP_J, HF, "[\"\u{feff}# a\\n\\nb\",\"\"]\n"),
        (true, "# lead\n\n", HP_J, HF, "[\"\u{feff}# lead\\n\",\"\"]\n"),
        (true, "\n# lead\n", HP_J, HF, "[\"\u{feff}\\nlead\",\"\"]\n"),
        (true, "  # lead\n", HP, ".", "# \u{feff}  # lead\n"),
        (true, "# lead", HP, ".", "# \u{feff}# lead\n"),
        (true, "", HP, ".", "# \u{feff}\n"),
        (true, "", HP_J, HF, "[\"\u{feff}\",\"\"]\n"),
        (true, "", HP, ".a = 1", "# \u{feff}\na: 1\n"),
        (true, "\n\n", HP, ".", "# \u{feff}\n\n"),
        (true, "\u{feff}# lead\n", HP, ".", "# \u{feff}\u{feff}# lead\n"),
        (true, "# lead\n---\n", HP, ".a = 1", "a: 1\n# lead\n"),
        (true, "# lead\na: 1\n", HP, ".", "# lead\na: 1\n"),
        (true, "# lead\n5\n", HP_W, ".", "# lead\n5\n"),
    ];
    assert_rows(ROWS)?;
    for bad in ["# lead\n...\n", "# lead\n\t\n"] {
        let (_, code) = run_yq_stdin(".", &format!("\u{feff}{bad}"), HP)?;
        assert_ne!(code, 0, "expected error on {bad:?}");
    }
    let dir = tempfile::TempDir::new()?;
    let (a, bom_c, bom_only, empty) = (
        dir.path().join("a.yaml"),
        dir.path().join("bom_c.yaml"),
        dir.path().join("bom_only.yaml"),
        dir.path().join("empty.yaml"),
    );
    std::fs::write(&a, b"a: 1\n")?;
    std::fs::write(&bom_c, "\u{feff}# lead\n".as_bytes())?;
    std::fs::write(&bom_only, "\u{feff}".as_bytes())?;
    std::fs::write(&empty, b"")?;
    for (flags, files, want) in [
        (
            &["--header-preprocess=false", "ea"][..],
            [&a, &bom_c],
            "a: 1\n---\n# \u{feff}# lead\n",
        ),
        (HP, [&empty, &bom_only], "# \u{feff}\n"),
        (HP, [&bom_only, &empty], "# \u{feff}\n"),
    ] {
        let refs = [files[0].as_path(), files[1].as_path()];
        let (out, err, code) = run_yq_files(".", &refs, flags)?;
        assert_eq!((out.as_str(), code), (want, 0), "{flags:?} {refs:?}: {err}");
    }
    Ok(())
}
