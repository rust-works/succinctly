//! #8790: remainder of #8751 for comments on textless null and tag-only documents after a BOM,
//! under `--header-preprocess=false`, above a later document's `---`, after a header or `---`
//! marker (including `to_yaml` and `@yaml`), and in non-first documents. Every yq expectation was
//! captured live from yq v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin};

const BOM: &str = "\u{feff}";

fn yq(filter: &str, doc: &str, extra: &[&str]) -> Result<String> {
    let (out, code) = run_yq_stdin(filter, doc, extra)?;
    assert_eq!(code, 0, "{filter} {extra:?} over {doc:?}");
    Ok(out)
}

#[test]
fn bom_textless_documents_put_comments_below_on_foot_8790() -> Result<()> {
    let doc = format!("{BOM}&a\n# c\n");
    assert_eq!(yq(".a = 1", &doc, &[])?, "&a\na: 1\n# c\n");
    assert_eq!(yq(".", &doc, &[])?, "\n");
    assert_eq!(yq(". | head_comment", &doc, &[])?, "\n");
    assert_eq!(yq(". | foot_comment", &doc, &[])?, "c\n");

    // Multi-block foot keeps blank lines.
    assert_eq!(
        yq(". | foot_comment", &format!("{BOM}&a\n# c\n\n# d\n"), &[])?,
        "c\n\nd\n"
    );
    // Tag-only and marker-only documents after BOM.
    for body in ["!foo\n# c\n", "---\n# c\n", "%TAG ! t:\n---\n# c\n"] {
        let input = format!("{BOM}{body}");
        assert_eq!(yq(".", &input, &[])?, "\n", "{body:?}");
        assert_eq!(yq(". | foot_comment", &input, &[])?, "c\n", "{body:?}");
    }
    // A comment block separated by a blank line above `&a` stays on the document head;
    // a comment directly above `&a`, `!foo`, or `---` with no blank line is dropped when
    // comments follow and moved to foot otherwise.
    let led = format!("{BOM}# h\n\n&a\n# c\n");
    assert_eq!(yq(". | head_comment", &led, &[])?, "h\n");
    assert_eq!(yq(". | foot_comment", &led, &[])?, "c\n");
    assert_eq!(yq(".a = 1", &led, &[])?, "# h\n&a\na: 1\n# c\n");
    let adj_anchor = format!("{BOM}# h\n&a\n# c\n");
    assert_eq!(yq(". | head_comment", &adj_anchor, &[])?, "\n");
    assert_eq!(yq(". | foot_comment", &adj_anchor, &[])?, "c\n");
    assert_eq!(yq(".a = 1", &adj_anchor, &[])?, "&a\na: 1\n# c\n");
    let adj_tag = format!("{BOM}# h\n!foo\n# c\n");
    assert_eq!(yq(". | head_comment", &adj_tag, &[])?, "\n");
    assert_eq!(yq(". | foot_comment", &adj_tag, &[])?, "c\n");
    let above_marker = format!("{BOM}# h\n---\n# c\n");
    assert_eq!(yq(". | head_comment", &above_marker, &[])?, "\n");
    assert_eq!(yq(". | foot_comment", &above_marker, &[])?, "c\n");
    assert_eq!(yq(".a = 1", &above_marker, &[])?, "a: 1\n# c\n");
    assert_eq!(
        yq(". | foot_comment", &format!("{BOM}# h\n---\n"), &[])?,
        "h\n"
    );
    assert_eq!(
        yq(". | foot_comment", &format!("{BOM}# h\n&a\n"), &[])?,
        "h\n"
    );
    assert_eq!(
        yq(".a = 1", &format!("{BOM}# h1\n\n# h2\n&a\n# c\n"), &[])?,
        "# h1\n&a\na: 1\n# c\n"
    );
    // A comment-only document after BOM stays empty (not turned into a foot comment).
    assert_eq!(
        yq(". | foot_comment", &format!("{BOM}# only\n"), &[])?,
        "\n"
    );
    assert_eq!(yq(".a = 1", &format!("{BOM}# only\n"), &[])?, "a: 1\n");
    Ok(())
}

#[test]
fn header_preprocess_false_puts_comments_below_on_foot_8790() -> Result<()> {
    let off = &["--header-preprocess=false"];
    assert_eq!(yq(". | foot_comment", "&a\n# c\n", off)?, "c\n");
    assert_eq!(yq(". | head_comment", "&a\n# c\n", off)?, "\n");
    assert_eq!(yq(".a = 1", "&a\n# c\n", off)?, "&a\na: 1\n# c\n");
    assert_eq!(yq(".", "&a\n# c\n", off)?, "\n");
    for doc in ["!foo\n# c\n", "---\n# c\n", "%TAG ! t:\n---\n# c\n"] {
        assert_eq!(yq(". | foot_comment", doc, off)?, "c\n", "{doc:?}");
        assert_eq!(yq(".", doc, off)?, "\n", "{doc:?}");
    }
    assert_eq!(yq(". | foot_comment", "&a\n# c\n\n# d\n", off)?, "c\n\nd\n");
    assert_eq!(
        yq(".a = 1", "# h\n\n&a\n# c\n", off)?,
        "# h\n&a\na: 1\n# c\n"
    );
    assert_eq!(yq(". | head_comment", "# h\n&a\n# c\n", off)?, "\n");
    assert_eq!(yq(". | foot_comment", "# h\n&a\n# c\n", off)?, "c\n");
    assert_eq!(yq(".a = 1", "# h\n&a\n# c\n", off)?, "&a\na: 1\n# c\n");
    assert_eq!(yq(". | head_comment", "# h\n---\n# c\n", off)?, "\n");
    assert_eq!(yq(". | foot_comment", "# h\n---\n# c\n", off)?, "c\n");
    assert_eq!(yq(".a = 1", "# h\n---\n# c\n", off)?, "a: 1\n# c\n");
    assert_eq!(yq(". | foot_comment", "# h\n---\n", off)?, "h\n");
    // Comment-only input under `--header-preprocess=false` still keeps its header comments.
    assert_eq!(yq(".", "# h\n# c\n", off)?, "# h\n# c\n");
    assert_eq!(yq(". | foot_comment", "# h\n# c\n", off)?, "\n");
    Ok(())
}

#[test]
fn detached_comment_above_later_marker_stays_on_closing_empty_doc_8790() -> Result<()> {
    for doc in [
        "%TAG ! t:\n---\n\n# c\n\n---\na: 1\n",
        "%TAG ! t:\n---\n# c\n\n---\na: 1\n",
        "%TAG ! t:\n---\n\n# c\n---\na: 1\n",
        "&a\n\n# c\n\n---\na: 1\n",
        "!foo\n\n# c\n\n---\na: 1\n",
        "!!null\n\n# c\n\n---\na: 1\n",
    ] {
        assert_eq!(yq(".", doc, &[])?, "\n---\na: 1\n", "{doc:?}");
        assert_eq!(
            yq("select(di == 1) | head_comment", doc, &[])?,
            "\n",
            "{doc:?}"
        );
    }
    assert_eq!(
        yq(".b = 2", "%TAG ! t:\n---\n\n# c\n\n---\na: 1\n", &[])?,
        "b: 2\n# c\n---\na: 1\nb: 2\n"
    );
    assert_eq!(
        yq(".b = 2", "&a\n\n# c\n\n---\na: 1\n", &[])?,
        "&a\nb: 2\n# c\n---\na: 1\nb: 2\n"
    );
    assert_eq!(
        yq(".", &format!("{BOM}---\n\n# c\n\n---\na: 1\n"), &[])?,
        "\n---\na: 1\n"
    );
    assert_eq!(
        yq(
            ".",
            "---\n\n# c\n\n---\na: 1\n",
            &["--header-preprocess=false"]
        )?,
        "\n---\na: 1\n"
    );
    // ADR-0018 rule 4(b): yq drops `# d` when `# c` sits directly under `%TAG`'s `---`;
    // succinctly preserves both blocks rather than discarding a comment.
    assert_eq!(
        yq(". | foot_comment", "%TAG ! t:\n---\n# c\n\n# d\n", &[])?,
        "c\n\nd\n"
    );
    Ok(())
}

#[test]
fn tag_only_first_doc_after_header_or_marker_prints_no_extra_blank_line_8790() -> Result<()> {
    let head_doc = "# h\n!foo\n# c\n";
    let marker_doc = "---\n!foo\n# c\n";
    let both_doc = "# h\n---\n!foo\n# c\n";

    for (extra, filter, head_want, marker_want) in [
        (&[][..], ".", "# h\n", "---\n"),
        (&["-P"][..], ".", "# h\n", "---\n"),
        (&["ea"][..], ".", "# h\n", "---\n"),
        (&[][..], ". tag = \"!!str\"", "# h\n", "---\n"),
        (&["-N"][..], ".", "# h\n", ""),
        (&["-N", "-P"][..], ".", "# h\n", ""),
        (&["-N", "ea"][..], ".", "# h\n", ""),
        (&["-N"][..], ". tag = \"!!str\"", "# h\n", ""),
        (&["-0"][..], ".", "# h\0", "---\0"),
        (&["-0", "-P"][..], ".", "# h\0", "---\0"),
    ] {
        assert_eq!(
            yq(filter, head_doc, extra)?,
            head_want,
            "head {extra:?} {filter}"
        );
        assert_eq!(
            yq(filter, marker_doc, extra)?,
            marker_want,
            "marker {extra:?} {filter}"
        );
    }
    assert_eq!(yq(".", both_doc, &[])?, "# h\n---\n");
    assert_eq!(yq(".", both_doc, &["-N"])?, "# h\n");
    // `--unwrapScalar=false` still prints the tagged/anchored node and its foot comment.
    assert_eq!(
        yq(".", head_doc, &["--unwrapScalar=false"])?,
        "# h\n!foo\n# c\n"
    );
    assert_eq!(
        yq(".", "# h\n&a\n# c\n", &["--unwrapScalar=false"])?,
        "# h\n&a\n# c\n"
    );
    // In-place (`-i`) matches stdout for both head-comment and marker documents, including
    // `--unwrapScalar=false` on `# h\n!!null\n# c\n`, `# h\n&a\n# c\n`, and `# h\n!foo\n# c\n`.
    for (input, extra, filter, want) in [
        (head_doc, &["-i"][..], ".", "# h\n"),
        (marker_doc, &["-i"][..], ".", "---\n"),
        (marker_doc, &["-i", "-N"][..], ".", ""),
        (head_doc, &["-i"][..], ". tag = \"!!str\"", "# h\n"),
        (
            "# h\n!!null\n# c\n",
            &["-i", "--unwrapScalar=false"][..],
            ".",
            "# h\n!!null\n# c\n",
        ),
        (
            "# h\n&a\n# c\n",
            &["-i", "--unwrapScalar=false"][..],
            ".",
            "# h\n&a\n# c\n",
        ),
        (
            head_doc,
            &["-i", "--unwrapScalar=false"][..],
            ".",
            "# h\n!foo\n# c\n",
        ),
    ] {
        let mut file = NamedTempFile::new()?;
        file.write_all(input.as_bytes())?;
        let (out, err, code) = run_yq_files(filter, &[file.path()], extra)?;
        assert_eq!(code, 0, "{extra:?} {filter}: {err}");
        assert!(out.is_empty(), "unexpected stdout for -i: {out:?}");
        let got = std::fs::read_to_string(file.path())?;
        assert_eq!(got, want, "-i {extra:?} {filter} over {input:?}");
    }
    Ok(())
}

#[test]
fn to_yaml_and_at_yaml_keep_header_of_textless_first_doc_8790() -> Result<()> {
    for (doc, raw_want, json_want) in [
        ("# h\n!foo\n# c\n", "# h\n\n", "\"# h\\n\"\n\n"),
        ("# h\n!!null\n# c\n", "# h\n\n", "\"# h\\n\"\n\n"),
        ("# h\n&a\n# c\n", "# h\n\n", "\"# h\\n\"\n\n"),
        ("---\n!foo\n# c\n", "---\n\n", "\"---\\n\"\n\n"),
        ("---\n!!null\n# c\n", "---\n\n", "\"---\\n\"\n\n"),
        (
            "# h\n---\n!foo\n# c\n",
            "# h\n---\n\n",
            "\"# h\\n---\\n\"\n\n",
        ),
    ] {
        for op in ["to_yaml", "@yaml"] {
            assert_eq!(
                yq(&format!(". | {op}"), doc, &[])?,
                raw_want,
                "{op} over {doc:?}"
            );
            assert_eq!(
                yq(&format!(". | {op} | to_json"), doc, &[])?,
                json_want,
                "{op} | to_json over {doc:?}"
            );
        }
    }
    assert_eq!(yq(". | to_yaml", "---\n!foo\n# c\n", &["-N"])?, "\n");
    // Wrapped mode (`-o=json`) keeps the full wrapped scalar representation.
    assert_eq!(
        yq(". | to_yaml", "# h\n!foo\n# c\n", &["-o=json", "-I=0"])?,
        "\"# h\\n!foo\\n# c\\n\"\n"
    );
    Ok(())
}

#[test]
fn non_first_tag_only_or_textless_doc_owns_its_foot_comment_8790() -> Result<()> {
    for doc in [
        "a: 1\n---\n!foo\n# c\n",
        "a: 1\n---\n!!null\n# c\n",
        "a: 1\n---\n&a\n# c\n",
        "a: 1\n---\n!!str\n# c\n",
        "a: 1\n---\n&a !!str\n# c\n",
        "a: 1\n---\n# h\n!foo\n# c\n",
    ] {
        assert_eq!(yq(".", doc, &[])?, "a: 1\n---\n\n", "{doc:?}");
        assert_eq!(
            yq("select(di == 0) | foot_comment", doc, &[])?,
            "\n",
            "{doc:?}"
        );
        assert_eq!(
            yq("select(di == 1) | foot_comment", doc, &[])?,
            "c\n",
            "{doc:?}"
        );
        assert_eq!(
            yq("select(di == 1) | head_comment", doc, &[])?,
            "\n",
            "{doc:?}"
        );
    }
    // Followed by a third document, with or without a blank line before `---`.
    for doc in [
        "a: 1\n---\n!foo\n# c\n---\nb: 2\n",
        "a: 1\n---\n!foo\n\n# c\n\n---\nb: 2\n",
    ] {
        assert_eq!(yq(".", doc, &[])?, "a: 1\n---\n\n---\nb: 2\n", "{doc:?}");
        assert_eq!(
            yq("select(di == 2) | head_comment", doc, &[])?,
            "\n",
            "{doc:?}"
        );
    }
    assert_eq!(
        yq(
            "select(di == 1) | foot_comment",
            "a: 1\n---\n!foo\n# c\n---\nb: 2\n",
            &[]
        )?,
        "c\n"
    );
    // A blank-separated comment above the tag still reaches back onto doc 0's foot.
    let split = "a: 1\n---\n# h\n\n!foo\n# c\n";
    assert_eq!(yq(".", split, &[])?, "a: 1\n# h\n---\n\n");
    assert_eq!(yq("select(di == 0) | foot_comment", split, &[])?, "h\n");
    assert_eq!(yq("select(di == 1) | foot_comment", split, &[])?, "c\n");
    // A first document that is itself textless followed by a tag-only second document.
    assert_eq!(
        yq(
            "select(di == 1) | foot_comment",
            "&a\n---\n!foo\n# c\n",
            &[]
        )?,
        "c\n"
    );
    // Writing onto the non-first `&a` document prints its foot comment under the new mapping.
    assert_eq!(
        yq("select(di == 1) | .b = 2", "a: 1\n---\n&a\n# c\n", &[])?,
        "&a\nb: 2\n# c\n"
    );
    // In a 3-document stream, a comment directly above a non-first tag/anchor joins the foot.
    for doc in [
        "a: 1\n---\n# h\n!foo\n# c\n---\nb: 2\n",
        "a: 1\n---\n# h\n&a\n# c\n---\nb: 2\n",
        "&a\n---\n# h\n!foo\n# c\n---\nb: 2\n",
    ] {
        assert_eq!(
            yq("select(di == 1) | foot_comment", doc, &[])?,
            "h\nc\n",
            "{doc:?}"
        );
    }
    assert_eq!(
        yq(
            "select(di == 1) | .x = 1",
            "a: 1\n---\n# h\n&a\n# c\n---\nb: 2\n",
            &[]
        )?,
        "&a\nx: 1\n# h\n# c\n"
    );
    Ok(())
}
