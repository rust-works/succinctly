//! #8494: `alias` answers a node's `Value`, which is `""` for every empty node. `succinctly yq`
//! answered `"null"` for the ones with no text at all (a bare `-`, `? k`, an empty document, an
//! `a:` or `!!null` that ends the text), so a `select(alias == "null")` also chose them: `del` removed nodes yq keeps.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

fn assert_rows(args: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    for (doc, filter, expected) in rows {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!(
            (out.as_str(), code),
            (*expected, 0),
            "`{filter}` over {doc:?}"
        );
    }
    Ok(())
}

#[test]
fn alias_of_an_empty_node_is_the_empty_string_8494() -> Result<()> {
    let items = "a:\n  - 1\n  -\n  - 3\n";
    assert_rows(
        JSON,
        &[
            (items, ".a | .[] | alias", "\"1\"\n\"\"\n\"3\"\n"),
            (items, ".a[1] | alias", "\"\"\n"),
            (items, ".a[1:] | .[0] | alias", "\"\"\n"),
            (items, ".a | reverse | .[] | alias", "\"3\"\n\"\"\n\"1\"\n"),
            (items, ".a | map(alias)", "[\"1\",\"\",\"3\"]\n"),
            // Every way to write a node with no text, beside `~` and `null`, which have one.
            (
                "- \n- # c\n- &x\n- !!null\n- ~\n- null\n",
                "[.[] | alias]",
                "[\"\",\"\",\"\",\"\",\"~\",\"null\"]\n",
            ),
            ("? a\n? b\n", "[.[] | alias]", "[\"\",\"\"]\n"),
            ("a: !!null", ".a | alias", "\"\"\n"),
            ("a:", ".a | alias", "\"\"\n"),
            (
                "- - \n- -\n",
                "[.. | alias]",
                "[\"\",\"\",\"\",\"\",\"\"]\n",
            ),
            // Empty documents.
            ("--- \n", "alias", "\"\"\n"),
            ("# c\n", "alias", "\"\"\n"),
            ("a: 1\n---\n---\nb: 2\n", "alias", "\"\"\n\"\"\n\"\"\n"),
            // An alias of an empty node is still its anchor's name.
            ("- &x\n- *x\n", "[.[] | alias]", "[\"\",\"x\"]\n"),
        ],
    )
}

#[test]
fn alias_of_an_absent_or_null_scalar_stays_null_8494() -> Result<()> {
    assert_rows(
        JSON,
        &[
            ("a: 1\n", ".b | alias", "\"null\"\n"),
            ("a: 1\n", ".b.c | alias", "\"null\"\n"),
            ("[1]\n", ".[5] | alias", "\"null\"\n"),
            ("a: null\n", ".a | alias", "\"null\"\n"),
        ],
    )
}

#[test]
fn writes_select_empty_nodes_by_alias_as_yq_does_8494() -> Result<()> {
    let doc = "a:\n  - 1\n  -\n  - 3\nb:\nc: null\n";
    assert_rows(
        &[],
        &[
            (
                doc,
                r#"del(.a[] | select(alias == ""))"#,
                "a:\n  - 1\n  - 3\nb:\nc: null\n",
            ),
            (
                doc,
                r#"(.a[] | select(alias == "")) = "e""#,
                "a:\n  - 1\n  - e\n  - 3\nb:\nc: null\n",
            ),
            // Only `c` is spelled `null`: the empty item and `b:` are not.
            (
                doc,
                r#"del(.. | select(alias == "null"))"#,
                "a:\n  - 1\n  -\n  - 3\nb:\n",
            ),
        ],
    )
}
