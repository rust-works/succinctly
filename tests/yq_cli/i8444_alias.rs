//! #8444 (part B): a slice of an alias node in yq mode.
//!
//! yq slices an unexploded alias node's own content, which is empty (#7111). The literal-bound slice
//! already did that here; a computed bound (`.k as $i | .a[$i:]`, `.a[(length - 1):]`), a read after
//! the slice (`.a[1:] | length`, `.a[1:][0]`), and an alias inside a sequence read the anchored
//! value instead. yq's slice result also keeps the sliced node's own path, so a `del` whose path ends
//! in a slice of an alias removes the alias position. This deleted the anchor's node instead,
//! through #1351's alias redirect. Every row was captured from yq v4.53.3 (Homebrew).

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const AL: &str = "x: &s [1, 2, 3]\na: *s\nk: 1\n";
const SEQ: &str = "x: &s [1, 2, 3]\nl: [*s, *s]\n";

fn check(rows: &[(&str, &str, &str)], args: &[&str]) -> Result<()> {
    for (filter, doc, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// A slice of an alias is an empty sequence whatever its bounds, and a read after it reads that.
#[test]
fn a_slice_of_an_alias_is_empty_8444() -> Result<()> {
    check(
        &[
            (".a[1:]", AL, "[]\n"),
            (".a[(length - 2):]", AL, "[]\n"),
            (".k as $i | .a[$i:]", AL, "[]\n"),
            (".a[1:] | length", AL, "0\n"),
            (".k as $i | .a[$i:] | length", AL, "0\n"),
            (".a[1:][0]", AL, "null\n"),
            (".a[1:] | .[0]", AL, "null\n"),
            (".k as $i | .a[$i:][0]", AL, "null\n"),
            ("[.a[1:][]]", AL, "[]\n"),
            (".k as $i | [.a[$i:][]]", AL, "[]\n"),
            (".a | (.[0:1] | length)", AL, "0\n"),
            (".k as $i | .a | (.[$i:] | length)", AL, "0\n"),
            ("1 as $i | [.l[] | .[$i:]]", SEQ, "[[],[]]\n"),
            ("[.l[] | .[1:]]", SEQ, "[[],[]]\n"),
            ("[.l[] | .[1:] | length]", SEQ, "[0,0]\n"),
            (
                "1 as $i | .l[0][$i:]",
                "x: &s [1, 2, 3]\nl: [*s, 5]\n",
                "[]\n",
            ),
            (".p[1:]", "m: &m {list: [1, 2]}\np: *m\n", "[]\n"),
            ("1 as $i | .p[$i:]", "m: &m {list: [1, 2]}\np: *m\n", "[]\n"),
            // Indexing and iteration still read through the alias, and the anchor is no alias.
            (".a[1]", AL, "2\n"),
            ("[.a[]]", AL, "[1,2,3]\n"),
            (".x[(length - 1):]", AL, "[3]\n"),
            ("explode(.) | .a[1:]", AL, "[2,3]\n"),
        ],
        &["-o=json", "-I=0"],
    )?;
    // An alias to a string: the computed bound and the read after it, as for the literal slice.
    check(
        &[
            (".s[1:]", "t: &t hello\ns: *t\n", "[]\n"),
            ("1 as $i | .s[$i:]", "t: &t hello\ns: *t\n", "[]\n"),
            (".s[1:] | length", "t: &t hello\ns: *t\n", "0\n"),
        ],
        &[],
    )?;
    // yq raises on a negative index below the empty slice, as for any other empty sequence.
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".k as $i | .a[$i:][-1]", AL, &["-o=json", "-I=0"])?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{stderr}");
    Ok(())
}

/// A `del` whose path ends in a slice of an alias removes the alias position; one that goes on below
/// the slice, and a slice store, leave the document as it was.
#[test]
fn a_slice_delete_through_an_alias_removes_the_alias_8444() -> Result<()> {
    let gone = "x: &s [1, 2, 3]\nk: 1\n";
    let same = AL;
    check(
        &[
            ("del(.a[1:])", AL, gone),
            (".k as $i | del(.a[$i:])", AL, gone),
            ("del(.a[1:][0:])", AL, gone),
            ("del(.a[1:]?)", AL, gone),
            ("del(.a[1:], .k)", AL, "x: &s [1, 2, 3]\n"),
            ("del(.a)", AL, gone),
            (
                "del(.l[0][1:])",
                "x: &s [1, 2, 3]\nl: [*s, 5]\n",
                "x: &s [1, 2, 3]\nl: [5]\n",
            ),
            ("del(.s[1:])", "t: &t hello\ns: *t\n", "t: &t hello\n"),
            (
                ".k as $i | del(.b[$i:])",
                "a: &s [1, 2, 3]\nb: *s\nk: 1\n",
                "a: &s [1, 2, 3]\nk: 1\n",
            ),
            // A path through the alias to a key below it still reaches the anchor (#1351).
            (
                "del(.p.list[1:])",
                "m: &m {list: [1, 2]}\np: *m\n",
                "m: &m {}\np: *m\n",
            ),
            (
                "del(.p.list[1])",
                "m: &m {list: [1, 2]}\np: *m\n",
                "m: &m {list: [1]}\np: *m\n",
            ),
            // Below the slice, and a store: nothing changes.
            ("del(.a[1:][0])", AL, same),
            (".k as $i | del(.a[$i:][0])", AL, same),
            (".a[1:] = [9]", AL, same),
            (".k as $i | .a[$i:] = [9]", AL, same),
            (".a[1:][0] = 9", AL, same),
            (".k as $i | .a[$i:][0] |= 9", AL, same),
            (".a[1:] += [9]", AL, same),
            (".a[1:][0:] = [9]", AL, same),
            // A plain index through the alias writes the anchor (#1351).
            (".a[1] = 9", AL, "x: &s [1, 9, 3]\na: *s\nk: 1\n"),
            ("del(.a[1])", AL, "x: &s [1, 3]\na: *s\nk: 1\n"),
        ],
        &[],
    )?;
    // `-i` writes the same file yq does.
    let text = "x: &x [5, 6]\nc: *x\nk: 1\n";
    for filter in ["del(.c[0:1])", ".k as $i | del(.c[$i:])"] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{text}")?;
        let (_, stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
        assert_eq!(code, 0, "{filter}: {stderr}");
        assert_eq!(
            std::fs::read_to_string(file.path())?,
            "x: &x [5, 6]\nk: 1\n",
            "{filter}"
        );
    }
    Ok(())
}

/// A slice `del` of the anchor's own position deletes it, as in yq, but never leaves an alias with
/// no anchor: yq prints `b: *s`, which it cannot read back, and the soundness rule writes the value.
#[test]
fn a_slice_delete_of_the_anchor_keeps_the_document_readable_8444() -> Result<()> {
    check(
        &[(
            "del(.a[1:])",
            "a: &s [1, 2, 3]\nb: *s\n",
            "b:\n  - 1\n  - 2\n  - 3\n",
        )],
        &[],
    )
}
