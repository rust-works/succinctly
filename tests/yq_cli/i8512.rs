//! #8512: `succinctly yq` no longer inserts an extra newline ahead of `---` separators or
//! `--front-matter=process` closing fences (`write_doc_marker_newline_guard` deleted).
//!
//! Under `-0`/`--nul-output`, yq writes `---\n` directly after the previous document's NUL
//! terminator (`a: 1\0---\nb: 2\0`). Deleting the newline guard also fixes
//! `--front-matter=process` with joining encoders (`props`, `shell`, `toml`, `csv`, `base64`,
//! `uri`), which run on `Terminator::None` and previously gained a spurious blank line before
//! the closing `---` (and wrote it into files under `-i`).
//!
//! Every expected output below was captured live from `/Users/jky/.local/bin/yq` v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

#[test]
fn nul_output_multidoc_matches_yq_without_extra_linebreak_8512() -> Result<()> {
    let cases: &[(&str, &str, &[&str], &str)] = &[
        // Plain streaming projection (`.a`) and identity (`.`).
        (".a", "a: 1\n---\na: 2\n", &["-0"], "1\0---\n2\0"),
        (".", "a: 1\n---\nb: 2\n", &["-0"], "a: 1\0---\nb: 2\0"),
        // DOM path (arithmetic disables M2 streaming).
        (".a + 0", "a: 1\n---\na: 2\n", &["-0"], "1\0---\n2\0"),
        // `--eval-all` (`ea`).
        (
            ".",
            "a: 1\n---\nb: 2\n",
            &["--eval-all", "-0"],
            "a: 1\0---\nb: 2\0",
        ),
        // `--front-matter=process`.
        (
            ".",
            "---\na: 1\n---\nbody one\n",
            &["--front-matter=process", "-0"],
            "---\na: 1\0---\nbody one\n",
        ),
        // Colored (`-C`).
        (
            ".",
            "a: 1\n---\nb: 2\n",
            &["-0", "-C"],
            "\u{1b}[36ma\u{1b}[0m:\u{1b}[95m 1\u{1b}[0m\0---\n\u{1b}[36mb\u{1b}[0m:\u{1b}[95m 2\u{1b}[0m\0",
        ),
        // Empty middle document and all-empty output.
        (
            "select(.a != 2)",
            "a: 1\n---\na: 2\n---\na: 3\n",
            &["-0"],
            "a: 1\0---\na: 3\0",
        ),
        ("select(false)", "a: 1\n---\na: 2\n", &["-0"], ""),
        // `|-` and `|` block scalars on identity and scalar projection.
        (
            ".",
            "a: |-\n  hello\n---\nb: |-\n  world\n",
            &["-0"],
            "a: |-\n  hello\0---\nb: |-\n  world\0",
        ),
        (
            ".",
            "a: |\n  hello\n---\nb: |\n  world\n",
            &["-0"],
            "a: |\n  hello\0---\nb: |\n  world\0",
        ),
        (
            ".a",
            "a: |-\n  hello\n---\na: |-\n  world\n",
            &["-0"],
            "hello\0---\nworld\0",
        ),
        (
            ".a",
            "a: |\n  hello\n---\na: |\n  world\n",
            &["-0"],
            "hello\n\0---\nworld\n\0",
        ),
    ];

    for &(filter, input, flags, expected) in cases {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "filter={filter:?}, flags={flags:?}, input={input:?}, stderr={stderr:?}"
        );
    }
    Ok(())
}

#[test]
fn nul_output_inplace_matches_yq_8512() -> Result<()> {
    let cases: &[(&str, &str, &[&str], &[u8])] = &[
        (
            ".",
            "a: 1\n---\nb: 2\n",
            &["-i", "-0"],
            b"a: 1\0---\nb: 2\0",
        ),
        (".a + 0", "a: 1\n---\na: 2\n", &["-i", "-0"], b"1\0---\n2\0"),
        (
            ".",
            "---\na: 1\n---\nbody one\n",
            &["-i", "--front-matter=process", "-0"],
            b"---\na: 1\0---\nbody one\n",
        ),
    ];

    for &(filter, input, flags, expected) in cases {
        let mut file = NamedTempFile::new()?;
        file.write_all(input.as_bytes())?;
        let (_, stderr, code) = run_yq_files(filter, &[file.path()], flags)?;
        assert_eq!(
            code, 0,
            "filter={filter:?}, flags={flags:?}, stderr={stderr:?}"
        );
        let rewritten = std::fs::read(file.path())?;
        assert_eq!(
            rewritten, expected,
            "filter={filter:?}, flags={flags:?}, input={input:?}"
        );
    }
    Ok(())
}

#[test]
fn front_matter_process_with_joining_encoders_matches_yq_8512() -> Result<()> {
    let cases: &[(&str, &str, &[&str], &str)] = &[
        (
            ".",
            "---\na: 1\n---\nbody one\n",
            &["--front-matter=process", "-o", "props"],
            "a = 1\n---\nbody one\n",
        ),
        (
            ".",
            "---\na: 1\n---\nbody one\n",
            &["--front-matter=process", "-o", "shell"],
            "a=1\n---\nbody one\n",
        ),
        (
            ".",
            "---\na: 1\n---\nbody one\n",
            &["--front-matter=process", "-o", "toml"],
            "a = 1\n---\nbody one\n",
        ),
        (
            ".",
            "---\n- [a, b]\n- [1, 2]\n---\nbody one\n",
            &["--front-matter=process", "-o", "csv"],
            "a,b\n1,2\n---\nbody one\n",
        ),
        // `base64` and `uri` emit no trailing newline, so the closing `---` follows directly.
        (
            ".",
            "---\nhello\n---\nbody one\n",
            &["--front-matter=process", "-o", "base64"],
            "aGVsbG8=---\nbody one\n",
        ),
        (
            ".",
            "---\nhello world\n---\nbody one\n",
            &["--front-matter=process", "-o", "uri"],
            "hello+world---\nbody one\n",
        ),
        (
            ".a",
            "---\na: hello\n---\nbody one\n",
            &["--front-matter=process", "-o", "base64"],
            "aGVsbG8=---\nbody one\n",
        ),
        (
            ".a",
            "---\na: hello world\n---\nbody one\n",
            &["--front-matter=process", "-o", "uri"],
            "hello+world---\nbody one\n",
        ),
    ];

    for &(filter, input, flags, expected) in cases {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "filter={filter:?}, flags={flags:?}, input={input:?}, stderr={stderr:?}"
        );
    }
    Ok(())
}

#[test]
fn front_matter_process_inplace_with_joining_encoders_no_blank_line_8512() -> Result<()> {
    let cases: &[(&str, &str, &[&str], &[u8])] = &[
        (
            ".",
            "---\na: 1\n---\nbody one\n",
            &["-i", "--front-matter=process", "-o", "props"],
            b"a = 1\n---\nbody one\n",
        ),
        (
            ".",
            "---\na: 1\n---\nbody one\n",
            &["-i", "--front-matter=process", "-o", "toml"],
            b"a = 1\n---\nbody one\n",
        ),
        (
            ".",
            "---\na: 1\n---\nbody one\n",
            &["-i", "--front-matter=process", "-o", "shell"],
            b"a=1\n---\nbody one\n",
        ),
        (
            ".",
            "---\n- [a, b]\n- [1, 2]\n---\nbody one\n",
            &["-i", "--front-matter=process", "-o", "csv"],
            b"a,b\n1,2\n---\nbody one\n",
        ),
        (
            ".",
            "---\nhello\n---\nbody one\n",
            &["-i", "--front-matter=process", "-o", "base64"],
            b"aGVsbG8=---\nbody one\n",
        ),
        (
            ".",
            "---\nhello world\n---\nbody one\n",
            &["-i", "--front-matter=process", "-o", "uri"],
            b"hello+world---\nbody one\n",
        ),
    ];

    for &(filter, input, flags, expected) in cases {
        let mut file = NamedTempFile::new()?;
        file.write_all(input.as_bytes())?;
        let (_, stderr, code) = run_yq_files(filter, &[file.path()], flags)?;
        assert_eq!(
            code, 0,
            "filter={filter:?}, flags={flags:?}, stderr={stderr:?}"
        );
        let rewritten = std::fs::read(file.path())?;
        assert_eq!(
            rewritten, expected,
            "filter={filter:?}, flags={flags:?}, input={input:?}"
        );
    }
    Ok(())
}
