//! #8520: under `-i` / `ea -i` with default `--unwrapScalar`, YAML or JSON input, and plain YAML
//! output, a top-level string result that would leave the rewritten file unreadable as YAML is
//! re-rendered as `--unwrapScalar=false` would (ADR-0018 rule 4(a)), or refused without touching
//! the file if that still fails `YamlIndex::build_yq`. Top-level strings that read back as another
//! valid YAML value still match yq v4.53.3 unquoted (ADR-0018 rule 3), and stdout is untouched.
//!
//! Every expected output below was captured live from yq v4.53.3.

use std::path::PathBuf;

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_yq_files, run_yq_stdin};

fn write_file(dir: &TempDir, name: &str, content: &[u8]) -> Result<PathBuf> {
    let path = dir.path().join(name);
    std::fs::write(&path, content)?;
    Ok(path)
}

fn read_back_json(path: &std::path::Path) -> Result<String> {
    let (out, err, code) = run_yq_files(".", &[path], &["-o=json", "-I0"])?;
    assert_eq!(code, 0, "read-back failed for {}: {err}", path.display());
    Ok(out)
}

#[test]
fn unreadable_top_level_strings_under_inplace_are_quoted_and_read_back_8520() -> Result<()> {
    let dir = TempDir::new()?;
    // (name, input, filter, expected written YAML, expected JSON on read-back)
    let cases: &[(&str, &str, &str, &str, &str)] = &[
        (
            "alias_to_yaml.yaml",
            "a: [&e0 1, *e0]\n",
            ".a[1] | to_yaml",
            "|\n  *e0\n",
            "\"*e0\\n\"\n",
        ),
        (
            "lit_alias.yaml",
            "null\n",
            "\"*e0\"",
            "'*e0'\n",
            "\"*e0\"\n",
        ),
        (
            "lit_doc_end.yaml",
            "null\n",
            "\"...\"",
            "'...'\n",
            "\"...\"\n",
        ),
        (
            "lit_tab.yaml",
            "null\n",
            "\"\\tx\"",
            "\"\\tx\"\n",
            "\"\\tx\"\n",
        ),
        ("lit_at.yaml", "null\n", "\"@x\"", "'@x'\n", "\"@x\"\n"),
        ("lit_bracket.yaml", "null\n", "\"[a\"", "'[a'\n", "\"[a\"\n"),
        (
            "lit_directive.yaml",
            "null\n",
            "\"%FOO\"",
            "'%FOO'\n",
            "\"%FOO\"\n",
        ),
        // Fast-path navigation preserves the navigated scalar's own YAML style under re-render.
        (
            "nav_single.yaml",
            "a: '*e0'\n",
            ".a",
            "'*e0'\n",
            "\"*e0\"\n",
        ),
        (
            "nav_double.yaml",
            "a: \"*e0\"\n",
            ".a",
            "\"*e0\"\n",
            "\"*e0\"\n",
        ),
        (
            "nav_block_clip.yaml",
            "a: |\n  *e0\n",
            ".a",
            "|\n  *e0\n",
            "\"*e0\\n\"\n",
        ),
        (
            "nav_block_strip.yaml",
            "a: |-\n  *e0\n",
            ".a",
            "|-\n  *e0\n",
            "\"*e0\"\n",
        ),
        (
            "nav_root_scalar.yaml",
            "'*e0'\n",
            ".",
            "'*e0'\n",
            "\"*e0\"\n",
        ),
        (
            "nav_multi_doc.yaml",
            "a: '*e0'\n---\na: ok\n",
            ".a",
            "'*e0'\n---\nok\n",
            "\"*e0\"\n\"ok\"\n",
        ),
    ];

    for &(name, input, filter, want_yaml, want_json) in cases {
        let path = write_file(&dir, name, input.as_bytes())?;
        let (stdout, stderr, code) = run_yq_files(filter, &[&path], &["-i"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", "", 0),
            "{name}: {filter}"
        );
        let written = std::fs::read_to_string(&path)?;
        assert_eq!(written, want_yaml, "{name}: {filter}");
        assert_eq!(read_back_json(&path)?, want_json, "{name}: {filter}");
    }
    Ok(())
}

#[test]
fn unreadable_multi_result_inplace_refuses_and_leaves_file_untouched_8520() -> Result<()> {
    let dir = TempDir::new()?;
    for (name, input) in [
        ("mixed_yaml.yaml", "a:\n  - \"a: 1\"\n  - \"- x\"\n"),
        ("alias_and_ok.yaml", "a:\n  - \"*e0\"\n  - \"ok\"\n"),
    ] {
        let path = write_file(&dir, name, input.as_bytes())?;
        let (stdout, stderr, code) = run_yq_files(".a[]", &[&path], &["-i"])?;
        assert_eq!(stdout, "", "{name}");
        assert_ne!(code, 0, "{name}: must refuse unreadable multi-result write");
        assert!(
            stderr.contains("--unwrapScalar=false"),
            "{name}: expected clear diagnostic, got {stderr:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&path)?,
            input,
            "{name}: target file must remain untouched"
        );
    }

    // Multi-file `-i` writes into the first file (#9042), where each result of a later file is
    // separated from the one before it, so these read back, and are written as yq writes them.
    let ok_input = "a:\n  - ok\n";
    let bad_input = "a:\n  - \"a: 1\"\n  - \"- x\"\n";
    let f1 = write_file(&dir, "multi_ok.yaml", ok_input.as_bytes())?;
    let f2 = write_file(&dir, "multi_bad.yaml", bad_input.as_bytes())?;
    let (_, stderr, code) = run_yq_files(".a[]", &[&f1, &f2], &["-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&f1)?, "ok\n---\na: 1\n---\n- x\n");
    assert_eq!(std::fs::read_to_string(&f2)?, bad_input);
    Ok(())
}

#[test]
fn readable_as_other_value_strings_stay_unquoted_under_inplace_8520() -> Result<()> {
    let dir = TempDir::new()?;
    // Each string reads back as a valid YAML value (often a different type) and matches yq v4.53.3.
    let cases: &[(&str, &str, &str, &str, &str)] = &[
        (
            "mapping.yaml",
            "null\n",
            "\"a: b\"",
            "a: b\n",
            "{\"a\":\"b\"}\n",
        ),
        ("sequence.yaml", "null\n", "\"- x\"", "- x\n", "[\"x\"]\n"),
        ("anchor.yaml", "null\n", "\"&x y\"", "&x y\n", "\"y\"\n"),
        ("number.yaml", "null\n", "\"123\"", "123\n", "123\n"),
        ("comment.yaml", "null\n", "\"# c\"", "# c\n", "null\n"),
        (
            "inline_comment.yaml",
            "null\n",
            "\"x #c\"",
            "x #c\n",
            "\"x\"\n",
        ),
        ("doc_start.yaml", "null\n", "\"---\"", "---\n", "null\n"),
        (
            "explicit_key.yaml",
            "null\n",
            "\"?\"",
            "?\n",
            "{\"\":null}\n",
        ),
        (
            "spec_to_yaml.yaml",
            "spec:\n  a: 1\n",
            ".spec | to_yaml",
            "a: 1\n\n",
            "{\"a\":1}\n",
        ),
        (
            "block_clip.yaml",
            "raw: |\n  k: 1\n",
            ".raw",
            "k: 1\n\n",
            "{\"k\":1}\n",
        ),
        (
            "block_strip.yaml",
            "raw: |-\n  k: 1\n",
            ".raw",
            "k: 1\n",
            "{\"k\":1}\n",
        ),
    ];

    for &(name, input, filter, want_yaml, want_json) in cases {
        let path = write_file(&dir, name, input.as_bytes())?;
        let (stdout, stderr, code) = run_yq_files(filter, &[&path], &["-i"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", "", 0),
            "{name}: {filter}"
        );
        assert_eq!(std::fs::read_to_string(&path)?, want_yaml, "{name}");
        assert_eq!(read_back_json(&path)?, want_json, "{name}");
    }

    // Valid 0-byte YAML output (`-N` stripping the `---` preamble of an unwrapped empty string)
    // must not trigger `YamlError::EmptyInput` and get rewritten to `""\n`.
    let empty_str = write_file(&dir, "empty_no_doc.yaml", b"---\n\"\"\n")?;
    let (stdout, stderr, code) = run_yq_files(".", &[&empty_str], &["-i", "-N", "-P"])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", "", 0));
    assert_eq!(std::fs::read(&empty_str)?, b"");
    Ok(())
}

#[test]
fn explicit_unwrap_scalar_flags_and_stdout_stay_unchanged_8520() -> Result<()> {
    let dir = TempDir::new()?;

    // Explicit `--unwrapScalar=true`, `--unwrapScalar`, and `-r` disable the `-i` fallback.
    for (i, flag) in ["--unwrapScalar=true", "--unwrapScalar", "-r"]
        .iter()
        .enumerate()
    {
        let path = write_file(&dir, &format!("explicit_true_{i}.yaml"), b"null\n")?;
        let (_, stderr, code) = run_yq_files("\"*e0\"", &[&path], &["-i", flag])?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{flag}");
        assert_eq!(std::fs::read_to_string(&path)?, "*e0\n", "{flag}");
    }

    // Explicit `--unwrapScalar=false -i` quotes even strings that would read back as valid YAML.
    let path = write_file(&dir, "explicit_false.yaml", b"null\n")?;
    let (_, stderr, code) = run_yq_files("\"a: b\"", &[&path], &["-i", "--unwrapScalar=false"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&path)?, "'a: b'\n");

    // Stdout (without `-i`) keeps raw unwrapped strings on every route.
    assert_eq!(
        run_yq_stdin(".a[1] | to_yaml", "a: [&e0 1, *e0]\n", &[])?,
        ("*e0\n\n".into(), 0)
    );
    assert_eq!(run_yq_stdin("\"*e0\"", "null\n", &[])?, ("*e0\n".into(), 0));
    assert_eq!(run_yq_stdin(".a", "a: '*e0'\n", &[])?, ("*e0\n".into(), 0));
    Ok(())
}

#[test]
fn eval_all_inplace_quotes_or_refuses_unreadable_strings_8520() -> Result<()> {
    let dir = TempDir::new()?;

    // Multi-file `ea -i` writes quoted YAML into the first file and leaves the second untouched.
    let f1 = write_file(&dir, "ea1.yaml", b"a: |\n  *e0\n")?;
    let f2 = write_file(&dir, "ea2.yaml", b"b: 2\n")?;
    let (_, stderr, code) = run_yq_files("select(fi == 0) | .a", &[&f1, &f2], &["ea", "-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&f1)?, "|\n  *e0\n");
    assert_eq!(read_back_json(&f1)?, "\"*e0\\n\"\n");
    assert_eq!(std::fs::read_to_string(&f2)?, "b: 2\n");

    // Multi-file `ea -i` emitting unreadable string literals for both documents quotes both.
    let g1 = write_file(&dir, "ea_lit1.yaml", b"a: 1\n")?;
    let g2 = write_file(&dir, "ea_lit2.yaml", b"b: 2\n")?;
    let (_, stderr, code) = run_yq_files("\"*e0\"", &[&g1, &g2], &["ea", "-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&g1)?, "'*e0'\n---\n'*e0'\n");
    assert_eq!(read_back_json(&g1)?, "\"*e0\"\n\"*e0\"\n");
    assert_eq!(std::fs::read_to_string(&g2)?, "b: 2\n");

    // Single-file `ea -i` (takes the per-document rewrite route) quotes an unreadable scalar.
    let single = write_file(&dir, "ea_single.yaml", b"a: '*e0'\n")?;
    let (_, stderr, code) = run_yq_files(".a", &[&single], &["ea", "-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&single)?, "'*e0'\n");
    assert_eq!(read_back_json(&single)?, "\"*e0\"\n");

    // Single-file `ea -i` whose re-rendered output still fails refuses and leaves the file intact.
    let bad_input = "a:\n  - \"a: 1\"\n  - \"- x\"\n";
    let bad = write_file(&dir, "ea_bad.yaml", bad_input.as_bytes())?;
    let (_, stderr, code) = run_yq_files(".a[]", &[&bad], &["ea", "-i"])?;
    assert_ne!(code, 0);
    assert!(stderr.contains("--unwrapScalar=false"), "{stderr:?}");
    assert_eq!(std::fs::read_to_string(&bad)?, bad_input);

    // Single-file `ea -i` on the list route whose re-rendered output still fails refuses untouched.
    let bad_list = write_file(&dir, "ea_bad_list.yaml", b"a: 1\n")?;
    let (_, stderr, code) = run_yq_files("\"a: 1\", \"- x\"", &[&bad_list], &["ea", "-i"])?;
    assert_ne!(code, 0);
    assert!(stderr.contains("--unwrapScalar=false"), "{stderr:?}");
    assert_eq!(std::fs::read_to_string(&bad_list)?, "a: 1\n");
    Ok(())
}

#[test]
fn front_matter_process_inplace_checks_only_front_matter_8520() -> Result<()> {
    let dir = TempDir::new()?;
    // Body deliberately contains invalid YAML (`[unclosed`, `*not_an_alias`) so checking the whole
    // file instead of only the front-matter YAML would falsely fail.
    let body = "---\n# Markdown heading\n[unclosed markdown\n*not_an_alias\n";

    // Readable front-matter string succeeds untouched.
    let ok = write_file(
        &dir,
        "fm_ok.md",
        format!("---\ntitle: hello\n{body}").as_bytes(),
    )?;
    let (_, stderr, code) = run_yq_files(".title", &[&ok], &["--front-matter=process", "-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&ok)?, format!("hello\n{body}"));

    // Readable YAML text inside a front-matter block scalar stays unquoted (rule 3).
    let raw = write_file(
        &dir,
        "fm_raw.md",
        format!("---\nraw: |\n  k: 1\n{body}").as_bytes(),
    )?;
    let (_, stderr, code) = run_yq_files(".raw", &[&raw], &["--front-matter=process", "-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&raw)?, format!("k: 1\n\n{body}"));

    // Unreadable front-matter strings are re-quoted without failing on the Markdown body.
    for (name, fm_yaml, filter, want_fm, want_json) in [
        (
            "fm_identity.md",
            "'*e0'\n",
            ".",
            "---\n'*e0'\n",
            "\"*e0\"\n",
        ),
        (
            "fm_single.md",
            "title: '*e0'\n",
            ".title",
            "'*e0'\n",
            "\"*e0\"\n",
        ),
        (
            "fm_double.md",
            "title: \"*e0\"\n",
            ".title",
            "\"*e0\"\n",
            "\"*e0\"\n",
        ),
        (
            "fm_to_yaml.md",
            "a: [&e0 1, *e0]\n",
            ".a[1] | to_yaml",
            "|\n  *e0\n",
            "\"*e0\\n\"\n",
        ),
    ] {
        let path = write_file(&dir, name, format!("---\n{fm_yaml}{body}").as_bytes())?;
        let (_, stderr, code) = run_yq_files(filter, &[&path], &["--front-matter=process", "-i"])?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{name}");
        assert_eq!(
            std::fs::read_to_string(&path)?,
            format!("{want_fm}{body}"),
            "{name}"
        );
        let (extracted, err, status) =
            run_yq_files(".", &[&path], &["--front-matter=extract", "-o=json", "-I0"])?;
        assert_eq!((err.as_str(), status), ("", 0), "{name}");
        assert_eq!(extracted, want_json, "{name}");
    }

    // Still-unreadable front-matter multi-result refuses and leaves the `.md` file untouched.
    let bad_md = format!("---\na:\n  - \"a: 1\"\n  - \"- x\"\n{body}");
    let bad = write_file(&dir, "fm_bad.md", bad_md.as_bytes())?;
    let (_, stderr, code) = run_yq_files(".a[]", &[&bad], &["--front-matter=process", "-i"])?;
    assert_ne!(code, 0);
    assert!(stderr.contains("--unwrapScalar=false"), "{stderr:?}");
    assert_eq!(std::fs::read_to_string(&bad)?, bad_md);
    Ok(())
}

#[test]
fn format_gating_json_in_yaml_out_vs_other_formats_8520() -> Result<()> {
    let dir = TempDir::new()?;

    // `-p json -o yaml -i` qualifies (JSON input + YAML output).
    let j1 = write_file(&dir, "in1.json", b"{\"a\": 1}\n")?;
    let (_, stderr, code) = run_yq_files("\"*e0\"", &[&j1], &["-p", "json", "-o", "yaml", "-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&j1)?, "'*e0'\n");
    let (out, err, status) = run_yq_files(".", &[&j1], &["-p", "yaml", "-o=json", "-I0"])?;
    assert_eq!((out.as_str(), err.as_str(), status), ("\"*e0\"\n", "", 0));

    let j2 = write_file(&dir, "in2.json", b"{\"a\": \"*e0\"}\n")?;
    let (_, stderr, code) = run_yq_files(".a", &[&j2], &["-p", "json", "-o", "yaml", "-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&j2)?, "'*e0'\n");
    let (out, err, status) = run_yq_files(".", &[&j2], &["-p", "yaml", "-o=json", "-I0"])?;
    assert_eq!((out.as_str(), err.as_str(), status), ("\"*e0\"\n", "", 0));

    // `-p auto -i` on `.json` resolves `-o` to JSON (untouched); `-p auto -o yaml -i` quotes.
    let j_auto = write_file(&dir, "auto_json.json", b"{\"a\": 1}\n")?;
    let (_, stderr, code) = run_yq_files("\"*e0\"", &[&j_auto], &["-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&j_auto)?, "\"*e0\"\n");

    let j_auto_yaml = write_file(&dir, "auto_json_yaml.json", b"{\"a\": 1}\n")?;
    let (_, stderr, code) = run_yq_files("\"*e0\"", &[&j_auto_yaml], &["-o", "yaml", "-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&j_auto_yaml)?, "'*e0'\n");
    let (out, err, status) = run_yq_files(".", &[&j_auto_yaml], &["-p", "yaml", "-o=json", "-I0"])?;
    assert_eq!((out.as_str(), err.as_str(), status), ("\"*e0\"\n", "", 0));

    // `-p base64 -i`, `-p props -i`, `-o json -i`, and `-0 -i` are untouched.
    let b64 = write_file(&dir, "in.txt", b"KmUw")?; // base64("*e0")
    let (_, stderr, code) = run_yq_files(".", &[&b64], &["-p", "base64", "-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&b64)?, "*e0\n");

    let props = write_file(&dir, "in.props", b"a = *e0\n")?;
    let (_, stderr, code) = run_yq_files(".a", &[&props], &["-p", "props", "-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&props)?, "*e0\n");

    let out_json = write_file(&dir, "out_json.yaml", b"a: 1\n")?;
    let (_, stderr, code) = run_yq_files("\"*e0\"", &[&out_json], &["-o", "json", "-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&out_json)?, "\"*e0\"\n");

    let nul = write_file(&dir, "nul.yaml", b"a: hello\n")?;
    let (_, stderr, code) = run_yq_files(".a", &[&nul], &["-0", "-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read(&nul)?, b"hello\0");

    // `-i -N` on a single-document file quotes an unreadable top-level string.
    let no_doc_single = write_file(&dir, "no_doc_single.yaml", b"---\na: 1\n")?;
    let (_, stderr, code) = run_yq_files("\"*e0\"", &[&no_doc_single], &["-i", "-N"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&no_doc_single)?, "'*e0'\n");
    assert_eq!(read_back_json(&no_doc_single)?, "\"*e0\"\n");
    Ok(())
}

#[test]
fn multi_file_inplace_and_non_string_edits_8520() -> Result<()> {
    let dir = TempDir::new()?;

    // Over several files, output that does not read back is refused rather than rendered again
    // (#9042).
    let f1 = write_file(&dir, "m1.yaml", b"a: '*e0'\n")?;
    let f2 = write_file(&dir, "m2.yaml", b"a: 'a: b'\n")?;
    let f3 = write_file(&dir, "m3.yaml", b"a: 42\n")?;
    let (_, stderr, code) = run_yq_files(".a", &[&f1, &f2, &f3], &["-i"])?;
    assert_ne!(code, 0);
    assert!(stderr.contains("does not read back"), "{stderr:?}");
    assert_eq!(std::fs::read_to_string(&f1)?, "a: '*e0'\n");
    assert_eq!(std::fs::read_to_string(&f2)?, "a: 'a: b'\n");
    assert_eq!(std::fs::read_to_string(&f3)?, "a: 42\n");

    // The same through the DOM path, and `--unwrapScalar=false` writes it.
    let d1 = write_file(&dir, "d1.yaml", b"a: [&e0 1, *e0]\n")?;
    let d2 = write_file(&dir, "d2.yaml", b"a: [1, 2]\n")?;
    let (_, stderr, code) = run_yq_files(".a[1] | to_yaml", &[&d1, &d2], &["-i"])?;
    assert_ne!(code, 0);
    assert!(stderr.contains("does not read back"), "{stderr:?}");
    assert_eq!(std::fs::read_to_string(&d1)?, "a: [&e0 1, *e0]\n");
    let (_, stderr, code) = run_yq_files(
        ".a[1] | to_yaml",
        &[&d1, &d2],
        &["-i", "--unwrapScalar=false"],
    )?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&d1)?, "|\n  *e0\n---\n|\n  2\n");
    assert_eq!(std::fs::read_to_string(&d2)?, "a: [1, 2]\n");

    // Non-string `-i` edits (maps, sequences, numbers) are unaffected.
    let map = write_file(&dir, "map.yaml", b"a: 1\nb: [1, 2]\n")?;
    let (_, stderr, code) = run_yq_files(".a = 2", &[&map], &["-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&map)?, "a: 2\nb: [1, 2]\n");
    Ok(())
}
