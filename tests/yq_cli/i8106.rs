//! #8106: yq builds a slice's result as a copy, so a key rename of a member reached by navigating
//! into that result (`(.s[0:1][0].a | key) = "q"`) changes nothing in the document. A rename of a
//! member reached without a slice still renames. Every yq row is a live yq v4.53.3 capture, run
//! over a file and over stdin.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};

/// A sequence of mappings, a string and a mapping holding a sequence of mappings.
const DOC: &str =
    "s:\n  - a: 1\n    b: 2\n  - a: 3\n    c: 4\nstr: hello\nm:\n  a:\n    - x: 1\n    - y: 2\n";
/// `DOC` as yq prints it unchanged in JSON.
const SAME: &str =
    "{\"s\":[{\"a\":1,\"b\":2},{\"a\":3,\"c\":4}],\"str\":\"hello\",\"m\":{\"a\":[{\"x\":1},{\"y\":2}]}}\n";

const JSON: &[&str] = &["-o", "json", "-I0"];

/// Every row over a file and over stdin.
fn check(rows: &[(&str, &str, &[&str], &str)]) -> Result<()> {
    for (filter, input, args, want) in rows {
        let mut file = NamedTempFile::new()?;
        file.write_all(input.as_bytes())?;
        let path = file.path().to_str().expect("utf-8 temp path");
        let (out, code) = run_yq_file(filter, path, args)?;
        assert_eq!(
            (out.as_str(), code),
            (*want, 0),
            "{filter} {args:?} over {input:?}"
        );
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(
            (out.as_str(), code),
            (*want, 0),
            "{filter} {args:?} over stdin {input:?}"
        );
    }
    Ok(())
}

/// A member reached by an index, an iteration or a key after a slice is a copy: nothing is renamed.
#[test]
fn test_rename_into_a_slice_result_renames_nothing_8106() -> Result<()> {
    check(&[
        ("(.s[0:1][0].a | key) = \"q\"", DOC, JSON, SAME),
        ("(.s[0:1][0].a | key) |= \"q\"", DOC, JSON, SAME),
        ("(.s[0:1][0].a | key) |= \"m_\" + .", DOC, JSON, SAME),
        ("(.s[0:1][].a | key) = \"q\"", DOC, JSON, SAME),
        ("(.s[0:1] | .[0].a | key) = \"q\"", DOC, JSON, SAME),
        ("(.s[0:1] | .[0].a | key) |= \"q\"", DOC, JSON, SAME),
        ("(.s[0:1][0] | .a | key) = \"q\"", DOC, JSON, SAME),
        ("(.s[0:1]? | .[0].a | key) = \"q\"", DOC, JSON, SAME),
        ("(.s[0:1][0]?.a | key) = \"q\"", DOC, JSON, SAME),
        ("(.m.a[0:1][0].x | key) = \"q\"", DOC, JSON, SAME),
        ("(.s[0:1][0:1][0].a | key) = \"q\"", DOC, JSON, SAME),
        // A member the copy lacks is not created in the document.
        ("(.s[0:1][0].zz | key) = \"q\"", DOC, JSON, SAME),
        // A name the copy's mapping already has is no collision in the document.
        ("(.s[0:1][0].a | key) = \"b\"", DOC, JSON, SAME),
    ])
}

/// A slice that does not start at the front used to fail with `cannot be resolved to paths`.
#[test]
fn test_rename_into_a_later_slice_renames_nothing_8106() -> Result<()> {
    check(&[
        ("(.s[1:][0].a | key) = \"q\"", DOC, JSON, SAME),
        ("(.s[1:][0] | key) = \"q\"", DOC, JSON, SAME),
        ("(.s[-1:][0].c | key) = \"q\"", DOC, JSON, SAME),
    ])
}

/// A target reached without a slice is still renamed. (A comma of targets, `(.s[0:1][0].a, .str |
/// key) = "q"`, renames nothing here before and after #8106, where yq renames `str`.)
#[test]
fn test_rename_without_a_slice_still_renames_8106() -> Result<()> {
    check(&[
        (
            "(.s[0].a | key) = \"q\"",
            DOC,
            JSON,
            "{\"s\":[{\"q\":1,\"b\":2},{\"a\":3,\"c\":4}],\"str\":\"hello\",\"m\":{\"a\":[{\"x\":1},{\"y\":2}]}}\n",
        ),
        (
            "(.s[] | .a | key) = \"q\"",
            DOC,
            JSON,
            "{\"s\":[{\"q\":1,\"b\":2},{\"q\":3,\"c\":4}],\"str\":\"hello\",\"m\":{\"a\":[{\"x\":1},{\"y\":2}]}}\n",
        ),
    ])
}

/// The document keeps its comments when nothing is renamed, and a control rename keeps them too.
#[test]
fn test_rename_into_a_slice_keeps_the_presentation_8106() -> Result<()> {
    let doc = "# head\ns:\n  - a: 1 # ca\n    b: 2\n  - a: 3\nstr: hello # cs\n";
    check(&[
        ("(.s[0:1][0].a | key) = \"q\"", doc, &[], doc),
        (
            "(.s[0].a | key) = \"q\"",
            doc,
            &[],
            "# head\ns:\n  - q: 1 # ca\n    b: 2\n  - a: 3\nstr: hello # cs\n",
        ),
    ])
}

/// Every document of `eval-all`, and a file rewritten in place, are left as they are.
#[test]
fn test_rename_into_a_slice_eval_all_and_in_place_8106() -> Result<()> {
    let multi = "s:\n  - a: 1\n---\ns:\n  - a: 2\n";
    let ea: &[&str] = &["ea", "-o", "json", "-I0"];
    check(&[
        (
            "(.s[0:1][0].a | key) = \"q\"",
            multi,
            ea,
            "{\"s\":[{\"a\":1}]}\n{\"s\":[{\"a\":2}]}\n",
        ),
        (
            "(.s[0].a | key) = \"q\"",
            multi,
            ea,
            "{\"s\":[{\"q\":1}]}\n{\"s\":[{\"q\":2}]}\n",
        ),
    ])?;
    let mut file = NamedTempFile::new()?;
    file.write_all(DOC.as_bytes())?;
    let path = file.path().to_str().expect("utf-8 temp path");
    let (out, code) = run_yq_file("(.s[0:1][0].a | key) = \"q\"", path, &["-i"])?;
    assert_eq!((out.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(path)?, DOC);
    Ok(())
}

/// A rename of the slice's own key is still refused, where yq renames `s`: this change only drops
/// renames, it adds none.
#[test]
fn test_rename_of_a_slice_itself_is_still_refused_8106() -> Result<()> {
    for filter in [
        "(.s[0:1] | key) = \"q\"",
        "(.s | .[0:1] | key) = \"q\"",
        "(.s[0:1][0:1] | key) = \"q\"",
        "(.str[1:] | key) = \"q\"",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
        assert!(
            err.contains("cannot be resolved to paths"),
            "{filter}: {err}"
        );
    }
    Ok(())
}
