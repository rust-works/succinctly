//! #8439: an element reached through a slice has the slice as its `parent`, as in yq v4.53.3.
//!
//! Over `a: [1, 2, 3]`, `[.a[1:][] | parent | length]` is `[2,2]`. A pipe whose position-reading
//! stage was followed by a stage that reads none (`length`, `type`, `+`, `select`), or whose
//! position read sat inside such a stage (`(parent | length)`), lost the position at the slice and
//! answered nothing. The index-key half of the issue is separate work.
//!
//! Every row was captured from yq v4.53.3 (Homebrew, `-o=json -I=0` unless noted).

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const DOC: &str = "a: [1, 2, 3]\nb: null\nm: {x: 1, y: 2}\nk: 1\ns: x\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// `parent` after a slice is the slice, whatever reads it afterwards.
#[test]
fn parent_after_a_slice_is_the_slice_8439() -> Result<()> {
    check(
        DOC,
        &[
            ("[.a[1:][] | parent | length]", "[2,2]\n"),
            (".a[1:][0] | parent | length", "2\n"),
            ("[.a[1:][] | parent | type]", "[\"!!seq\",\"!!seq\"]\n"),
            ("[.a[1:][] | parent | keys]", "[[0,1],[0,1]]\n"),
            (".a[1:][0] | parent | . + [9]", "[2,3,9]\n"),
            (".a[1:][0] | parent | map(. * 2)", "[4,6]\n"),
            (".a[1:][0] | parent | select(true)", "[2,3]\n"),
            ("[.a[2:][] | parent | length]", "[1]\n"),
            (".a[-2:][0] | parent | length", "2\n"),
            (".a[:2][1] | parent | tag", "\"!!seq\"\n"),
            (".a[1:] | .[0] | parent | length", "2\n"),
            ("[.a[1:][1:][] | parent | length]", "[1]\n"),
            ("[.a[1:][] | parent | parent | length]", "[5,5]\n"),
            ("[.a[1:][] | parent | . as $p | $p | length]", "[2,2]\n"),
            // The read inside a stage that computes.
            ("[.a[1:][] | (parent | length)]", "[2,2]\n"),
            (".a[1:][] | [parent | length]", "[2]\n[2]\n"),
            (".a[1:][] | select((parent | length) == 2)", "2\n3\n"),
            ("[.a[1:][] | [key, (parent | length)]]", "[[0,2],[1,2]]\n"),
            ("[.a[1:][] | (parent | parent | length)]", "[5,5]\n"),
            (
                "[.a[1:][] | {\"k\": key, \"p\": parent}]",
                "[{\"k\":0,\"p\":[2,3]},{\"k\":1,\"p\":[2,3]}]\n",
            ),
            (".a[1:][] | (key | tostring)", "\"0\"\n\"1\"\n"),
            ("[.a[1:][1:][] | (parent | length)]", "[1]\n"),
            // Already right before, and kept: the bare reads, and an element of the document.
            ("[.a[1:][] | parent]", "[[2,3],[2,3]]\n"),
            ("[.a[1:][] | path]", "[[\"a\",0],[\"a\",1]]\n"),
            ("[.a[1:][] | key]", "[0,1]\n"),
            ("[.a[] | parent | length]", "[3,3,3]\n"),
            ("[.a[] | (parent | length)]", "[3,3,3]\n"),
        ],
    )
}

/// A field step between the slice's element and `parent` (the rows a review of #8441 found):
/// `parent` of `.x` is the element, and its own `parent` the slice, then the document.
#[test]
fn parent_after_a_field_of_a_slice_element_8439() -> Result<()> {
    check(
        "b: [{x: 1}, {x: 2}, {x: 3}]\nk: 1\n",
        &[
            (".b[1:][0].x | parent | length", "1\n"),
            (".b | .[1:] | .[0] | .x | parent | length", "1\n"),
            (".b[(length - 2):][0].x | parent | length", "1\n"),
            (".k as $i | .b[$i:][0].x | parent | length", "1\n"),
            (".b[-1:][0].x | parent | length", "1\n"),
            (".b[1:][0] | parent | length", "2\n"),
            (".b[1:][0].x | parent | keys", "[\"x\"]\n"),
            (".b[1:][0].x | parent | parent | length", "2\n"),
            (".b[1:] | parent | keys", "[\"b\",\"k\"]\n"),
            (".b[1:][0] | parent | parent | keys", "[\"b\",\"k\"]\n"),
            ("[.b[1:][].x | parent | length]", "[1,1]\n"),
            ("[.b[1:][] | .x | (parent | length)]", "[1,1]\n"),
            // Already right before.
            (".b[1:][0].x | parent | [length]", "[1]\n"),
            (".b[1:][0].x | parent | .x", "2\n"),
        ],
    )
}

/// The same on the YAML printer, and on the route `-P` takes.
#[test]
fn parent_after_a_slice_prints_as_yq_does_8439() -> Result<()> {
    for args in [&[][..], &["-P"][..]] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr("[.a[1:][] | parent | length]", DOC, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("- 2\n- 2\n", "", 0),
            "{args:?}"
        );
    }
    Ok(())
}

/// A position read after a slice is one step per element, not a copy of the sliced sequence per
/// element: at 20000 elements every shape here takes about a second on a debug build, and the
/// bound leaves a wide margin for a loaded machine.
#[test]
fn a_position_read_after_a_slice_is_linear_8439() -> Result<()> {
    let n: usize = 20_000;
    let doc: String = std::iter::once("a:\n".to_string())
        .chain((0..n).map(|i| format!("  - {{id: {i}, v: [1, 2]}}\n")))
        .collect();
    let mut file = NamedTempFile::new()?;
    write!(file, "{doc}")?;
    for filter in [
        ".a[1:][] | (parent | length)",
        ".a[1:][] | [parent | length]",
        ".a[1:][] | select((parent | length) > 0) | .id",
        ".a[1:][] | .id | (parent | length)",
        ".a | .[1:] | .[] | (parent | length)",
    ] {
        let started = std::time::Instant::now();
        let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["-o=json", "-I=0"])?;
        let elapsed = started.elapsed();
        assert_eq!(
            (stdout.lines().count(), code),
            (n - 1, 0),
            "{filter}: {stderr}"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(30),
            "{filter} took {elapsed:?}"
        );
    }
    Ok(())
}
