//! #8682: a first document with no text for its `null` (a lone `&a`, `!!null`, or a `---` behind a
//! `%TAG`) holds the comments below it as its foot comment. Expected values are yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin;

const INPUTS: [&str; 3] = ["%TAG ! t:\n---\n# c\n", "&a\n# c\n", "!!null\n# c\n"];

#[test]
fn the_comment_is_not_printed_with_the_null_document_8682() -> Result<()> {
    for input in INPUTS.iter().copied().chain(["%TAG ! t:\n# b\n---\n"]) {
        let (out, code) = run_yq_stdin(".", input, &[])?;
        assert_eq!((out.as_str(), code), ("\n", 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn a_comment_in_the_header_is_still_printed_8682() -> Result<()> {
    for (input, want) in [
        ("# a\n%TAG ! t:\n---\n# c\n", "# a\n"),
        ("---\n# c\n", "---\n# c\n"),
        ("# b\n---\n", "# b\n---\n"),
    ] {
        let (out, code) = run_yq_stdin(".", input, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{input:?}");
    }
    Ok(())
}

#[test]
fn the_comment_is_the_documents_foot_8682() -> Result<()> {
    for input in INPUTS {
        for (filter, want) in [(". | head_comment", "\n"), (". | foot_comment", "c\n")] {
            let (out, code) = run_yq_stdin(filter, input, &[])?;
            assert_eq!((out.as_str(), code), (want, 0), "{filter} over {input:?}");
        }
    }
    Ok(())
}

#[test]
fn the_foot_keeps_its_blank_lines_8682() -> Result<()> {
    let input = "&a\n\n# c\n# d\n\n# e\n";
    for (filter, want) in [
        (". | foot_comment", "c\nd\n\ne\n"),
        (".a = 1", "&a\na: 1\n# c\n# d\n\n# e\n"),
        ("[.]", "- &a\n# c\n# d\n\n# e\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}
