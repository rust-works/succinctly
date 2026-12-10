//! #8618: yq counts `line` from the first content line only where it preprocesses a header: the
//! first file of an `--eval-all` run, and front matter without a byte-order mark.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin};

const FILTER: &str = "[..|[line,column]]";

fn file(text: &str) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new()?;
    file.write_all(text.as_bytes())?;
    Ok(file)
}

#[test]
fn eval_all_numbers_the_first_file_from_its_content_8618() -> Result<()> {
    let first = "# h\n# i\nk: 1\n";
    for (inputs, expected) in [
        (vec![first], "[[1,1],[1,4]]\n"),
        (
            vec!["# h\n# i\nk: 1\n---\nm: 2\n"],
            "[[1,1],[1,4],[3,1],[3,4]]\n",
        ),
        // A later file keeps the lines it has.
        (
            vec![first, "# a\n# b\nz: 0\n"],
            "[[1,1],[1,4],[3,1],[3,4]]\n",
        ),
        (vec!["--- text\nmore\n"], "[[1,1]]\n"),
    ] {
        let files = inputs
            .iter()
            .map(|text| file(text))
            .collect::<Result<Vec<_>>>()?;
        let paths: Vec<_> = files.iter().map(NamedTempFile::path).collect();
        let (out, _, code) = run_yq_files(FILTER, &paths, &["ea", "-o=json", "-I=0"])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{inputs:?}");
    }
    Ok(())
}

#[test]
fn eval_all_counts_every_line_with_no_header_preprocessing_8618() -> Result<()> {
    let input = file("# h\n# i\nk: 1\n")?;
    let args = ["ea", "--header-preprocess=false", "-o=json", "-I=0"];
    let (out, _, code) = run_yq_files(FILTER, &[input.path()], &args)?;
    assert_eq!((out.as_str(), code), ("[[3,1],[3,4]]\n", 0));
    Ok(())
}

#[test]
fn front_matter_numbers_like_a_file_8618() -> Result<()> {
    let extract: &[&str] = &["--front-matter=extract", "-o=json", "-I=0"];
    let off: &[&str] = &[
        "--header-preprocess=false",
        "--front-matter=extract",
        "-o=json",
        "-I=0",
    ];
    for (input, args, expected) in [
        (
            "--- # c\n# d\nz: 0\n---\nbody\n",
            extract,
            "[[1,1],[1,4]]\n",
        ),
        ("---\n# d\nz: 0\n---\nbody\n", extract, "[[1,1],[1,4]]\n"),
        ("---\n# d\nz: 0\n---\nbody\n", off, "[[3,1],[3,4]]\n"),
        (
            "\u{feff}---\n# d\nz: 0\n---\nbody\n",
            extract,
            "[[3,1],[3,4]]\n",
        ),
        ("\u{feff}---\nz: 0\n---\nbody\n", extract, "[[2,1],[2,4]]\n"),
    ] {
        let (out, code) = run_yq_stdin(FILTER, input, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{input:?} {args:?}");
    }
    Ok(())
}
