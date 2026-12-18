//! #9066: an `ea` run that takes the per-document route (navigation, #4380) dropped `---` between
//! the results of a later file: `ea '.[]'` over two files printed the second file's entries as one
//! document. yq separates a result when its document differs from the previous result's, or its
//! file from the first printed result's (#2427). Every expected output was captured from yq
//! v4.53.3, which prints the same with `-P`.

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_files;

const TWO_DOCS: &str = "a: 1\nb: 2\n---\na: 3\nb: 4\n";
const ONE_DOC: &str = "a: 5\nb: 6\n";
const HEADED: &str = "---\n# d head\na: 3\nb: 4\n---\n# e\na: 5\nb: 6\n";
const SEQS: &str = "- - 1\n  - 2\n- - 3\n";

fn check(filter: &str, sources: &[&str], expected: &str) -> Result<()> {
    let dir = TempDir::new()?;
    let mut paths = Vec::new();
    for (at, source) in sources.iter().enumerate() {
        let path = dir.path().join(format!("f{at}.yaml"));
        std::fs::write(&path, source)?;
        paths.push(path);
    }
    let paths: Vec<_> = paths.iter().map(std::path::PathBuf::as_path).collect();
    for args in [&["ea"][..], &["ea", "-P"][..]] {
        let (stdout, stderr, status) = run_yq_files(filter, &paths, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "{args:?} {filter} over {sources:?}"
        );
    }
    Ok(())
}

#[test]
fn every_result_of_a_later_file_is_separated_9066() -> Result<()> {
    check(
        ".[]",
        &[TWO_DOCS, ONE_DOC],
        "1\n2\n---\n3\n4\n---\n5\n---\n6\n",
    )?;
    check(
        ".[]",
        &[ONE_DOC, TWO_DOCS],
        "5\n6\n---\n1\n---\n2\n---\n3\n---\n4\n",
    )?;
    check(".[]", &[ONE_DOC, ONE_DOC], "5\n6\n---\n5\n---\n6\n")?;
    // An empty file between them prints nothing and changes nothing.
    check(".[]", &[ONE_DOC, "", ONE_DOC], "5\n6\n---\n5\n---\n6\n")?;
    check(
        ".[]",
        &[TWO_DOCS, HEADED, ONE_DOC],
        "1\n2\n---\n3\n4\n---\n3\n---\n4\n---\n5\n---\n6\n---\n5\n---\n6\n",
    )?;
    check(
        "..",
        &[ONE_DOC, ONE_DOC],
        "a: 5\nb: 6\n5\n6\n---\na: 5\nb: 6\n---\n5\n---\n6\n",
    )?;
    check(".[][]", &[SEQS, SEQS], "1\n2\n3\n---\n1\n---\n2\n---\n3\n")
}

/// The file the others are compared with is the first one that printed, not the first one read.
#[test]
fn an_origin_select_counts_from_the_first_printed_file_9066() -> Result<()> {
    check(
        "select(fi != 0) | .[]",
        &[TWO_DOCS, HEADED, ONE_DOC],
        "3\n4\n---\n5\n6\n---\n5\n---\n6\n",
    )?;
    check(
        "select(di == 1) | .[]",
        &[TWO_DOCS, HEADED, ONE_DOC],
        "3\n4\n---\n5\n---\n6\n",
    )?;
    check(
        "select(fi == 1) | .[]",
        &[ONE_DOC, TWO_DOCS],
        "1\n2\n---\n3\n4\n",
    )
}
