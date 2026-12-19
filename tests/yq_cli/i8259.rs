//! #8259: revisit the multi-file `-i` narrowings now that #8252 writes nothing on a failed run,
//! plus the PR #8250 follow-up where `style =` drops an explicit tag that matches the node's
//! implicit tag (`!!seq`, `!!map`, `!!str`, etc.). Every oracle row is captured live from
//! `yq` v4.53.3.

use anyhow::Result;

use crate::{run_yq_file, run_yq_files, run_yq_stdin_with_stderr};

const WRAP: &str = "--unwrapScalar=false";

/// #8259 (Gate 2, lifting #8244's `input_files.len() > 1` fallback): multi-file stdout now takes
/// the per-node pipe-write route, keeping flow style and applying metadata writes as yq v4.53.3
/// does.
#[test]
fn multifile_stdout_takes_per_node_pipe_write_route_8259() -> Result<()> {
    let cases: &[(&str, &[&str], &str)] = &[
        (
            ".[] | .x = 1",
            &["a: {b: 1}\n", "c: {d: [2]}\n"],
            "{b: 1, x: 1}\n---\n{d: [2], x: 1}\n",
        ),
        (
            ".[] | .x line_comment = \"n\"",
            &["a: {b: 1}\n", "c: {d: 2}\n"],
            "{b: 1, x: null, # n\n}\n---\n{d: 2, x: null, # n\n}\n",
        ),
        (
            ".. | select(tag == \"!!seq\") | .x? = 9",
            &["a: [1]\n", "a: {b: 1}\n"],
            "[1]\n",
        ),
    ];
    for &(filter, contents, want) in cases {
        let dir = tempfile::tempdir()?;
        let mut paths = Vec::with_capacity(contents.len());
        for (i, text) in contents.iter().enumerate() {
            let path = dir.path().join(format!("f{i}.yaml"));
            std::fs::write(&path, text)?;
            paths.push(path);
        }
        let refs: Vec<&std::path::Path> = paths.iter().map(std::path::PathBuf::as_path).collect();
        let (stdout, stderr, code) = run_yq_files(filter, &refs, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter} over {contents:?}"
        );
    }

    // Failing second file on stdout prints the first file's flow result and exits 1 with one error,
    // matching yq v4.53.3.
    let dir = tempfile::tempdir()?;
    let f0 = dir.path().join("f0.yaml");
    let f1 = dir.path().join("f1.yaml");
    std::fs::write(&f0, "a: {b: 1}\n")?;
    std::fs::write(&f1, "c: [2]\n")?;
    let (stdout, stderr, code) = run_yq_files(".[] | .x = 1", &[&f0, &f1], &[])?;
    assert_eq!((stdout.as_str(), code), ("{b: 1, x: 1}\n", 1));
    assert_eq!(stderr.matches("Error:").count(), 1, "{stderr}");
    Ok(())
}

/// #8259 (Gate 2): multi-file `-i` takes the per-node pipe-write route when every file succeeds,
/// and writes no file when any file fails (#8252).
#[test]
fn multifile_inplace_per_node_pipe_write_succeeds_and_fails_cleanly_8259() -> Result<()> {
    // Succeeding value write preserves flow style in every file.
    let dir = tempfile::tempdir()?;
    let f0 = dir.path().join("f0.yaml");
    let f1 = dir.path().join("f1.yaml");
    std::fs::write(&f0, "a: {b: 1}\n")?;
    std::fs::write(&f1, "c: {d: 2}\n")?;
    let (stdout, stderr, code) = run_yq_files(".[] | .x = 1", &[&f0, &f1], &["-i"])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));
    assert_eq!(
        std::fs::read_to_string(&f0)?,
        "{b: 1, x: 1}\n---\n{d: 2, x: 1}\n"
    );
    assert_eq!(std::fs::read_to_string(&f1)?, "c: {d: 2}\n");

    // Succeeding metadata write applies to both files.
    std::fs::write(&f0, "a: {b: 1}\n")?;
    std::fs::write(&f1, "c: {d: 2}\n")?;
    let (stdout, stderr, code) =
        run_yq_files(".[] | .x line_comment = \"n\"", &[&f0, &f1], &["-i"])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));
    assert_eq!(
        std::fs::read_to_string(&f0)?,
        "{b: 1, x: null, # n\n}\n---\n{d: 2, x: null, # n\n}\n"
    );
    assert_eq!(std::fs::read_to_string(&f1)?, "c: {d: 2}\n");

    // Failing second file (program error, parse error, or whole-document metadata refusal) leaves
    // every file untouched (#8252), matching yq v4.53.3.
    for (filter, second_body) in [
        (".[] | .x = 1", "c: [2]\n"),
        (".[] | .x = 1", "[\n"),
        (".[] | .x line_comment = \"n\"", "- # dash\n  a: [1]\n"),
    ] {
        let dir = tempfile::tempdir()?;
        let p0 = dir.path().join("f0.yaml");
        let p1 = dir.path().join("f1.yaml");
        std::fs::write(&p0, "a: {b: 1}\n")?;
        std::fs::write(&p1, second_body)?;
        let (stdout, _stderr, code) = run_yq_files(filter, &[&p0, &p1], &["-i"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter} {second_body:?}");
        assert_eq!(
            std::fs::read_to_string(&p0)?,
            "a: {b: 1}\n",
            "{filter} {second_body:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&p1)?,
            second_body,
            "{filter} {second_body:?}"
        );
    }
    Ok(())
}

/// #8259 (Gate 3, narrowing #8201's `NO_WRAPPED_EMPTY_LINE` from every `-i` run to `file_index > 0`):
/// single-file `-i`, `ea -i` over one file, and the first file of a succeeding plain multi-file
/// `-i` write the empty line under `--unwrapScalar=false` as yq v4.53.3 does; a failing run writes
/// nothing (#8252); and a later file (`file_index > 0`) in plain multi-file `-i` keeps main's
/// bytes because yq leaves files after the first untouched.
#[test]
fn unwrap_scalar_false_inplace_writes_the_empty_line_8259() -> Result<()> {
    // Single-file `-i` (identity and evaluated routes) matches yq v4.53.3.
    for (flags, filter, input, want) in [
        (&["-i", WRAP][..], ".", "# h\n", "# h\n\n"),
        (&["-i", WRAP][..], ".", "---\n", "---\n\n"),
        (&["-i", "-N", WRAP][..], ".", "---\n", "\n"),
        (&["-i", WRAP][..], ".", "\n", "\n\n"),
        (&["-i", WRAP][..], ".", "# h\n---\n", "# h\n---\n\n"),
        (&["-i", WRAP][..], "select(true)", "# h\n", "# h\n\n"),
        (&["-i", "-N", WRAP][..], "select(true)", "---\n", "\n"),
        (&["ea", "-i", WRAP][..], ".", "# h\n", "# h\n\n"),
    ] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("in.yaml");
        std::fs::write(&path, input)?;
        let (stdout, code) = run_yq_file(filter, path.to_str().unwrap(), flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("", 0),
            "{flags:?} {filter} {input:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&path)?,
            want,
            "{flags:?} {filter} {input:?}"
        );
    }

    // Multi-file `-i` writes every result into file 0 (#9042) and leaves file 1 alone.
    let dir = tempfile::tempdir()?;
    let f0 = dir.path().join("f0.yaml");
    let f1 = dir.path().join("f1.yaml");
    std::fs::write(&f0, "# h\n")?;
    std::fs::write(&f1, "a: 1\n")?;
    let (stdout, stderr, code) = run_yq_files(".", &[&f0, &f1], &["-i", WRAP])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));
    assert_eq!(std::fs::read_to_string(&f0)?, "# h\n\n---\na: 1\n");
    assert_eq!(std::fs::read_to_string(&f1)?, "a: 1\n");

    std::fs::write(&f0, "a: 1\n")?;
    std::fs::write(&f1, "# h\n---\n")?;
    let (stdout, stderr, code) = run_yq_files(".", &[&f0, &f1], &["-i", WRAP])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));
    assert_eq!(std::fs::read_to_string(&f0)?, "a: 1\n---\n# h\n---\n\n");
    assert_eq!(std::fs::read_to_string(&f1)?, "# h\n---\n");

    // Multi-file `-i` failing on file 1 (parse error or program error) leaves file 0 untouched.
    for (filter, second_body) in [
        (".", "[\n"),
        (
            "if file_index == 1 then error(\"boom\") else . end",
            "a: 1\n",
        ),
    ] {
        let dir = tempfile::tempdir()?;
        let p0 = dir.path().join("f0.yaml");
        let p1 = dir.path().join("f1.yaml");
        std::fs::write(&p0, "# h\n")?;
        std::fs::write(&p1, second_body)?;
        let (stdout, _stderr, code) = run_yq_files(filter, &[&p0, &p1], &["-i", WRAP])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter} {second_body:?}");
        assert_eq!(std::fs::read_to_string(&p0)?, "# h\n");
        assert_eq!(std::fs::read_to_string(&p1)?, second_body);
    }
    Ok(())
}

/// #8259 (Gate 1, verifying #8199's `ea`-only scope must stay): without `--eval-all`,
/// `(.zz[] | select(. == 1)) = (.b | key | error(.))` over `b: 2` and `zz: {a: 1}` exits 1 and
/// leaves both files untouched, matching yq v4.53.3 (where the second document raises `aborted`).
#[test]
fn unread_rhs_skip_stays_eval_all_only_for_non_ea_inplace_8259() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f0 = dir.path().join("f0.yaml");
    let f1 = dir.path().join("f1.yaml");
    std::fs::write(&f0, "b: 2\n")?;
    std::fs::write(&f1, "zz:\n  a: 1\n")?;
    let (stdout, stderr, code) = run_yq_files(
        "(.zz[] | select(. == 1)) = (.b | key | error(.))",
        &[&f0, &f1],
        &["-i"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "Error: b", 1)
    );
    assert_eq!(std::fs::read_to_string(&f0)?, "b: 2\n");
    assert_eq!(std::fs::read_to_string(&f1)?, "zz:\n  a: 1\n");
    Ok(())
}

/// #8259 (PR #8250 follow-up): setting a style other than `"tagged"` clears go-yaml's
/// `TaggedStyle`, dropping any explicit tag that matches the node's implicit/resolved tag while
/// keeping custom tags, `!!binary`, `!!merge`, `!!set`, `!!omap`, and mismatched core tags.
/// Every row is captured live from yq v4.53.3.
#[test]
fn style_assignment_drops_implicit_explicit_tags_8259() -> Result<()> {
    let cases: &[(&str, &str, &str)] = &[
        // !!seq
        ("s: !!seq [1, 2]\n", ".s style = \"flow\"", "s: [1, 2]\n"),
        (
            "s: !!seq\n  - 1\n  - 2\n",
            ".s style = \"flow\"",
            "s: [1, 2]\n",
        ),
        ("s: !!seq [1, 2]\n", ".s style = \"\"", "s:\n  - 1\n  - 2\n"),
        (
            "s: !!seq [1, 2]\n",
            ".s style = \"double\"",
            "s:\n  - 1\n  - 2\n",
        ),
        (
            "s: !!seq [1, 2]\n",
            ".s style = \"tagged\"",
            "s: !!seq\n  - 1\n  - 2\n",
        ),
        ("!!seq [1, 2]\n", ". style = \"flow\"", "[1, 2]\n"),
        ("!!seq [1, 2]\n", ". style = \"\"", "- 1\n- 2\n"),
        (
            "s: !<tag:yaml.org,2002:seq> [1, 2]\n",
            ".s style = \"flow\"",
            "s: [1, 2]\n",
        ),
        (
            "s: &a !!seq [1, 2]\n",
            ".s style = \"flow\"",
            "s: &a [1, 2]\n",
        ),
        (
            "s: !!seq [1, 2] # c\n",
            ".s style = \"flow\"",
            "s: [1, 2] # c\n",
        ),
        // !!map
        ("m: !!map {a: 1}\n", ".m style = \"flow\"", "m: {a: 1}\n"),
        ("m: !!map\n  a: 1\n", ".m style = \"flow\"", "m: {a: 1}\n"),
        ("m: !!map {a: 1}\n", ".m style = \"\"", "m:\n  a: 1\n"),
        ("!!map {a: 1}\n", ". style = \"flow\"", "{a: 1}\n"),
        (
            "m: !<tag:yaml.org,2002:map> {a: 1}\n",
            ".m style = \"flow\"",
            "m: {a: 1}\n",
        ),
        // !!str
        ("s: !!str hi\n", ".s style = \"double\"", "s: \"hi\"\n"),
        ("s: !!str hi\n", ".s style = \"single\"", "s: 'hi'\n"),
        ("s: !!str hi\n", ".s style = \"\"", "s: hi\n"),
        ("s: !!str hi\n", ".s style = \"literal\"", "s: |-\n  hi\n"),
        ("s: !!str hi\n", ".s style = \"folded\"", "s: >-\n  hi\n"),
        ("s: !!str hi\n", ".s style = \"tagged\"", "s: !!str hi\n"),
        ("s: !!str 123\n", ".s style = \"double\"", "s: \"123\"\n"),
        ("s: !!str 123\n", ".s style = \"single\"", "s: '123'\n"),
        ("s: !!str 123\n", ".s style = \"\"", "s: \"123\"\n"),
        ("s: !!str 123\n", ".s style = \"flow\"", "s: \"123\"\n"),
        ("s: !!str \"123\"\n", ".s style = \"\"", "s: \"123\"\n"),
        ("s: !!str \"123\"\n", ".s style = \"flow\"", "s: \"123\"\n"),
        ("s: !!str 123\n", ".s style = \"tagged\"", "s: !!str 123\n"),
        (
            "s: !!str 2020-01-01\n",
            ".s style = \"\"",
            "s: \"2020-01-01\"\n",
        ),
        (
            "s: !!str \"2020-01-01\"\n",
            ".s style = \"\"",
            "s: \"2020-01-01\"\n",
        ),
        (
            "s: !!str 2020-01-01\n",
            ".s style = \"flow\"",
            "s: \"2020-01-01\"\n",
        ),
        ("s: !!str yes\n", ".s style = \"\"", "s: yes\n"),
        ("s: !!str \"yes\"\n", ".s style = \"\"", "s: yes\n"),
        ("s: !!str ~\n", ".s style = \"\"", "s: \"~\"\n"),
        ("s: !!str <<\n", ".s style = \"\"", "s: \"<<\"\n"),
        ("s: !!str\n", ".s style = \"\"", "s: \"\"\n"),
        ("s: !!str \"a: b\"\n", ".s style = \"\"", "s: 'a: b'\n"),
        // !!int, !!float, !!bool, !!null, !!timestamp (dropped when resolved tag matches, kept otherwise)
        ("n: !!int 1\n", ".n style = \"\"", "n: 1\n"),
        ("n: !!int 1\n", ".n style = \"double\"", "n: \"1\"\n"),
        ("n: !!int \"1\"\n", ".n style = \"\"", "n: 1\n"),
        ("n: !!int \"1\"\n", ".n style = \"double\"", "n: \"1\"\n"),
        ("n: !!int 0x10\n", ".n style = \"\"", "n: 0x10\n"),
        ("n: !!int 0x10\n", ".n style = \"double\"", "n: \"0x10\"\n"),
        ("n: !!int 0\n", ".n style = \"\"", "n: 0\n"),
        ("n: !!int -0\n", ".n style = \"\"", "n: !!int -0\n"),
        (
            "n: !!int -0\n",
            ".n style = \"double\"",
            "n: !!int \"-0\"\n",
        ),
        ("n: !!int abc\n", ".n style = \"\"", "n: !!int abc\n"),
        (
            "n: !!int abc\n",
            ".n style = \"double\"",
            "n: !!int \"abc\"\n",
        ),
        ("n: !!int \"\"\n", ".n style = \"\"", "n: !!int\n"),
        ("n: !!int \"\"\n", ".n style = \"flow\"", "n: !!int\n"),
        // u64-only `!!int` (> i64::MAX) is stored as a string here; keeping `!!int` prevents
        // silently turning it into a quoted `!!str` (yq v4.53.3 emits `n: 18446744073709551615`).
        (
            "n: !!int 18446744073709551615\n",
            ".n style = \"\"",
            "n: !!int 18446744073709551615\n",
        ),
        ("n: !!float 1.5\n", ".n style = \"\"", "n: 1.5\n"),
        ("n: !!float 1.5\n", ".n style = \"double\"", "n: \"1.5\"\n"),
        ("n: !!float 1.0\n", ".n style = \"\"", "n: 1.0\n"),
        ("n: !!float -0\n", ".n style = \"\"", "n: -0\n"),
        ("n: !!float .inf\n", ".n style = \"\"", "n: .inf\n"),
        ("n: !!float 1\n", ".n style = \"\"", "n: !!float 1\n"),
        (
            "n: !!float 1\n",
            ".n style = \"double\"",
            "n: !!float \"1\"\n",
        ),
        ("b: !!bool true\n", ".b style = \"\"", "b: true\n"),
        ("b: !!bool true\n", ".b style = \"double\"", "b: \"true\"\n"),
        ("b: !!bool yes\n", ".b style = \"\"", "b: !!bool yes\n"),
        (
            "b: !!bool yes\n",
            ".b style = \"double\"",
            "b: !!bool \"yes\"\n",
        ),
        ("b: !!bool abc\n", ".b style = \"\"", "b: !!bool abc\n"),
        ("x: !!null ~\n", ".x style = \"\"", "x: ~\n"),
        ("x: !!null ~\n", ".x style = \"double\"", "x: \"~\"\n"),
        ("x: !!null\n", ".x style = \"\"", "x:\n"),
        ("x: !!null\n", ".x style = \"double\"", "x: \"\"\n"),
        ("x: !!null abc\n", ".x style = \"\"", "x: !!null abc\n"),
        (
            "t: !!timestamp 2020-01-01\n",
            ".t style = \"\"",
            "t: 2020-01-01\n",
        ),
        (
            "t: !!timestamp 2020-01-01\n",
            ".t style = \"double\"",
            "t: \"2020-01-01\"\n",
        ),
        (
            "t: !!timestamp \"2020-01-01\"\n",
            ".t style = \"\"",
            "t: 2020-01-01\n",
        ),
        (
            "t: !!timestamp '2020-01-01'\n",
            ".t style = \"\"",
            "t: 2020-01-01\n",
        ),
        (
            "t: !!timestamp \"2020-01-01\"\n",
            ".t style = \"flow\"",
            "t: 2020-01-01\n",
        ),
        (
            "t: !!timestamp abc\n",
            ".t style = \"\"",
            "t: !!timestamp abc\n",
        ),
        // Custom tags, non-implicit YAML tags, and mismatched container tags stay explicit.
        (
            "s: !foo [1, 2]\n",
            ".s style = \"flow\"",
            "s: !foo [1, 2]\n",
        ),
        (
            "s: !foo [1, 2]\n",
            ".s style = \"\"",
            "s: !foo\n  - 1\n  - 2\n",
        ),
        (
            "m: !foo {a: 1}\n",
            ".m style = \"flow\"",
            "m: !foo {a: 1}\n",
        ),
        ("s: !foo hi\n", ".s style = \"double\"", "s: !foo \"hi\"\n"),
        ("s: !foo \"hi\"\n", ".s style = \"\"", "s: !foo hi\n"),
        ("s: !foo \"123\"\n", ".s style = \"\"", "s: !foo 123\n"),
        ("s: !foo \"123\"\n", ".s style = \"flow\"", "s: !foo 123\n"),
        (
            "s: !foo \"a: b\"\n",
            ".s style = \"flow\"",
            "s: !foo 'a: b'\n",
        ),
        ("s: !foo \"\"\n", ".s style = \"\"", "s: !foo\n"),
        ("s: !foo \"\"\n", ".s style = \"flow\"", "s: !foo\n"),
        (
            "b: !!binary aGVsbG8=\n",
            ".b style = \"\"",
            "b: !!binary aGVsbG8=\n",
        ),
        (
            "b: !!binary aGVsbG8=\n",
            ".b style = \"double\"",
            "b: !!binary \"aGVsbG8=\"\n",
        ),
        (
            "b: !!binary \"123\"\n",
            ".b style = \"\"",
            "b: !!binary 123\n",
        ),
        (
            "b: !!binary \"123\"\n",
            ".b style = \"flow\"",
            "b: !!binary 123\n",
        ),
        ("a: !!merge <<\n", ".a style = \"\"", "a: !!merge <<\n"),
        (
            "s: !!set {a: null}\n",
            ".s style = \"flow\"",
            "s: !!set {a: null}\n",
        ),
        (
            "o: !!omap [{a: 1}]\n",
            ".o style = \"flow\"",
            "o: !!omap [{a: 1}]\n",
        ),
        (
            "s: !!map [1, 2]\n",
            ".s style = \"flow\"",
            "s: !!map [1, 2]\n",
        ),
        (
            "m: !!seq {a: 1}\n",
            ".m style = \"flow\"",
            "m: !!seq {a: 1}\n",
        ),
        (
            "s: !!str [1, 2]\n",
            ".s style = \"flow\"",
            "s: !!str [1, 2]\n",
        ),
        // Tag reads and chained tag/style writes.
        (
            "s: !!seq [1, 2]\n",
            ".s style = \"flow\" | .s | tag",
            "!!seq\n",
        ),
        (
            "s: !!seq [1, 2]\n",
            ".s style = \"flow\" | .s tag = \"!!seq\"",
            "s: [1, 2]\n",
        ),
        (
            "s: !foo [1, 2]\n",
            ".s tag = \"!!seq\" | .s style = \"flow\"",
            "s: [1, 2]\n",
        ),
        // Per-node pipe-write route with explicit tags (previously refused in #8244).
        ("s: !!seq [1, 2]\n", ".[] | . style = \"flow\"", "[1, 2]\n"),
        ("s: !!seq [1, 2]\n", ".[] | . style = \"\"", "- 1\n- 2\n"),
        (
            "s: !!seq [1, 2]\n",
            ".[] | . style = \"tagged\"",
            "!!seq\n- 1\n- 2\n",
        ),
        (
            "s: !!seq [1, 2]\n",
            ".. | select(tag == \"!!seq\") | . style = \"flow\"",
            "[1, 2]\n",
        ),
        ("m: !!map {a: 1}\n", ".[] | . style = \"flow\"", "{a: 1}\n"),
        ("m: !!map {a: 1}\n", ".[] | . style = \"\"", "a: 1\n"),
        (
            "s: !foo [1, 2]\n",
            ".[] | . style = \"flow\"",
            "!foo [1, 2]\n",
        ),
        (
            "s: !foo [1, 2]\n",
            ".[] | . style = \"\"",
            "!foo\n- 1\n- 2\n",
        ),
    ];
    for &(input, filter, want) in cases {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}
