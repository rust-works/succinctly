//! #8506: under `--eval-all`, a filter that computes a value from a navigation printed `---` between
//! its results over one document (`.a | .[] | . + 1`). yq prints a `---` where the document a result
//! comes from changes, so over one document it prints none. Captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

const ONE: &str = "a: [1, 2]\n";

/// The five rows of the issue, each over one document: no separator between the results.
#[test]
fn computed_results_of_one_document_print_no_separator_8506() -> Result<()> {
    for (filter, expected) in [
        (".a | .[]", "1\n2\n"),
        (".a | .[] | line", "1\n1\n"),
        (".a | .[] | tag", "!!int\n!!int\n"),
        (".a | .[] | . + 1", "2\n3\n"),
        (".a | map(line) | .[]", "1\n1\n"),
        (".a | .[] | . * 2", "2\n4\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, ONE, &["--eval-all"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

/// A stream of several documents that one file holds keeps its separator between the results,
/// as does the navigation that the cursor route prints.
#[test]
fn results_of_several_documents_keep_their_separator_8506() -> Result<()> {
    let (stdout, code) = run_yq_stdin(".a | .[]", "a: [1]\n---\na: [3]\n", &["--eval-all"])?;
    assert_eq!((stdout.as_str(), code), ("1\n---\n3\n", 0));
    let (stdout, code) = run_yq_stdin(".", "a: 1\n---\nb: 2\n", &["--eval-all"])?;
    assert_eq!((stdout.as_str(), code), ("a: 1\n---\nb: 2\n", 0));
    Ok(())
}
