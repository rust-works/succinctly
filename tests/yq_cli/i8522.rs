//! #8522: on the streaming route a document whose result raises wrote its `---` before raising,
//! leaving a separator with no document after it. yq writes none: the run stops after the last
//! document it printed. Captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// The last of three documents raises (`[5][1:]` is empty, so `.[-1]` is out of range).
const THREE: &str = "a: [1, 2]\n---\na: [3, 4]\n---\na: [5]\n";

/// The same run over the first two documents, which do not raise.
const TWO: &str = "a: [1, 2]\n---\na: [3, 4]\n";

#[test]
fn a_document_that_raises_writes_no_separator_8522() -> Result<()> {
    for filter in [
        ".a[1:] | .[-1]",
        ".a[1:][-1]",
        ".a | .[1:] | .[-1]",
        ".a[-2]",
        ".a | .[-2]",
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, THREE, &[])?;
        let (before, _, _) = run_yq_stdin_with_stderr(filter, TWO, &[])?;
        assert_eq!(stdout, before, "{filter}");
        assert!(!stdout.ends_with("---\n"), "{filter}: {stdout:?}");
        assert!(stderr.starts_with("Error: index ["), "{filter}: {stderr}");
        assert_eq!(code, 1, "{filter}");
    }
    let (stdout, _, code) = run_yq_stdin_with_stderr(".a[1:] | .[-1]", THREE, &[])?;
    assert_eq!((stdout.as_str(), code), ("2\n---\n4\n", 1));
    Ok(())
}

/// `-0`, `-N` and `-o=json` print what they print over the two documents that do not raise.
#[test]
fn a_document_that_raises_writes_no_separator_under_any_output_flag_8522() -> Result<()> {
    for flags in [&["-0"][..], &["-N"], &["-o=json"], &["-0", "-N"]] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".a[1:] | .[-1]", THREE, flags)?;
        let (before, _, _) = run_yq_stdin_with_stderr(".a[1:] | .[-1]", TWO, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (before.as_str(), 1),
            "{flags:?}: {stderr}"
        );
    }
    let (stdout, _, _) = run_yq_stdin_with_stderr(".a[1:] | .[-1]", THREE, &["-N"])?;
    assert_eq!(stdout, "2\n4\n");
    Ok(())
}

/// A document that produces nothing still writes no separator, and the next one that prints
/// still gets one.
#[test]
fn a_document_with_no_output_before_one_that_raises_8522() -> Result<()> {
    let doc = "a: [1, 2]\n---\nb: 0\n---\na: [3, 4]\n---\na: [5]\n";
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr("select(has(\"a\")) | .a[1:] | .[-1]", doc, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (
            "2\n---\n4\n",
            "Error: index [-1] out of range, array size is 0\n",
            1
        )
    );
    // Without the `select`, the second document raises at once: `null`'s slice is empty.
    let (stdout, _, code) = run_yq_stdin_with_stderr(".a[1:] | .[-1]", doc, &[])?;
    assert_eq!((stdout.as_str(), code), ("2\n", 1));
    Ok(())
}
