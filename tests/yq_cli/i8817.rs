//! #8817: block-level and flow-level Unicode line breaks (U+0085 NEL, U+2028 LS, U+2029 PS) are
//! treated uniformly as physical line breaks, matching pinned yq v4.53.3 (go-yaml v3).
//!
//! Every expected output and refusal below was captured live from pinned yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const JSON_ARGS: &[&str] = &["-o=json", "-I=0"];
const BREAKS: [&str; 3] = ["\u{0085}", "\u{2028}", "\u{2029}"];

#[test]
fn leading_and_structural_unicode_breaks_match_yq_8817() -> Result<()> {
    for brk in BREAKS {
        let clipped_x = if brk == "\u{0085}" {
            "{\"a\":\"x\\n\",\"b\":2}\n"
        } else if brk == "\u{2028}" {
            "{\"a\":\"x\\u2028\",\"b\":2}\n"
        } else {
            "{\"a\":\"x\\u2029\",\"b\":2}\n"
        };
        let cases = [
            // 1. Leading U+2028/U+2029 and repeated U+0085 before unquoted keys.
            (format!("{brk}k: 1\n"), "{\"k\":1}\n"),
            (format!("{brk}{brk}k: 1\n"), "{\"k\":1}\n"),
            (format!("  {brk}k: 1\n"), "{\"k\":1}\n"),
            (format!("  {brk}  k: 1\n"), "{\"k\":1}\n"),
            // 2. Leading Unicode break before non-plain tokens, comments, blank lines, and markers.
            (format!("{brk}# comment: 1\n"), "null\n"),
            (format!("{brk}\"a: b\"\n"), "\"a: b\"\n"),
            (format!("{brk}'a: b'\n"), "\"a: b\"\n"),
            (format!("{brk}{{a: 1}}\n"), "{\"a\":1}\n"),
            (format!("{brk}[1, 2]\n"), "[1,2]\n"),
            (format!("{brk}\nk: 1\n"), "{\"k\":1}\n"),
            (format!("a: 1\n{brk}\nb: 2\n"), "{\"a\":1,\"b\":2}\n"),
            (format!("a: 1\n--- {brk}k: 1\n"), "{\"a\":1}\n{\"k\":1}\n"),
            (format!("---{brk}a: 1\n"), "{\"a\":1}\n"),
            (
                format!("a: 1{brk}...{brk}---{brk}b: 2\n"),
                "{\"a\":1}\n{\"b\":2}\n",
            ),
            // 3. Block-level sibling, dedent, nesting, explicit keys/values, tags, anchors, aliases.
            (format!("a: 1{brk}b: 2\n"), "{\"a\":1,\"b\":2}\n"),
            (
                format!("outer:\n  a: 1{brk}b: 2\n"),
                "{\"outer\":{\"a\":1},\"b\":2}\n",
            ),
            (
                format!("a:\n  c: 1\n  {brk}d: 2\n"),
                "{\"a\":{\"c\":1},\"d\":2}\n",
            ),
            (format!("a:{brk}b: 1\n"), "{\"a\":null,\"b\":1}\n"),
            (format!("a:{brk}  b: 1\n"), "{\"a\":{\"b\":1}}\n"),
            (format!("? k\n: a{brk}b: 1\n"), "{\"k\":\"a\",\"b\":1}\n"),
            (format!("!!str{brk}k: 1\n"), "{\"k\":1}\n"),
            (
                format!("!<tag:yaml.org,2002:str>{brk}k: 1\n"),
                "{\"k\":1}\n",
            ),
            (format!("&a{brk}k: 1\n"), "{\"k\":1}\n"),
            (format!("k: &a 1{brk}m: *a\n"), "{\"k\":1,\"m\":1}\n"),
            (format!("k: &a{brk}  1{brk}m: *a\n"), "{\"k\":1,\"m\":1}\n"),
            (format!("!!str{brk}&a x\n"), "\"x\"\n"),
            (format!("k: !!str{brk}  &a x\n"), "{\"k\":\"x\"}\n"),
            // Sequences and compact mappings across Unicode breaks.
            (format!("- 1{brk}- 2\n"), "[1,2]\n"),
            (format!("- a\n{brk}- b\n"), "[\"a\",\"b\"]\n"),
            (format!("- a: 1{brk}  b: 2\n"), "[{\"a\":1,\"b\":2}]\n"),
            (format!("- a: 1{brk}- b: 2\n"), "[{\"a\":1},{\"b\":2}]\n"),
            (format!("- |{brk}  x: 1\n"), "[\"x: 1\\n\"]\n"),
            // Block scalars terminated by a dedent after a Unicode break.
            (format!("a: |-\n  x{brk}b: 2\n"), "{\"a\":\"x\",\"b\":2}\n"),
            (format!("a: |\n  x{brk}b: 2\n"), clipped_x),
            (format!("a: |{brk}  x{brk}b: 2\n"), clipped_x),
            // 4. Flow mapping and sequence entries with Unicode breaks and comments.
            (format!("{{{brk}k: 1}}\n"), "{\"k\":1}\n"),
            (format!("[{brk}k: 1]\n"), "[{\"k\":1}]\n"),
            (format!("{{a: 1,{brk}b: 2}}\n"), "{\"a\":1,\"b\":2}\n"),
            (format!("[1,{brk}2]\n"), "[1,2]\n"),
            (
                format!("{{a: 1{brk}# c{brk}, b: 2}}\n"),
                "{\"a\":1,\"b\":2}\n",
            ),
            (format!("[1{brk}# c{brk}, 2]\n"), "[1,2]\n"),
            // Quoted values with backslash line continuation across Unicode breaks.
            (format!("k: \"a\\{brk}  b\"\n"), "{\"k\":\"ab\"}\n"),
            // Directives terminated by Unicode breaks:
            // Under default --header-preprocess=true, yq's header slurp consumes leading `%YAML`
            // lines to ASCII `\n` (just like leading `#` comments), so the whole line becomes a
            // slurped header leaving a null document; `%TAG` is not slurped.
            (format!("%YAML 1.2{brk}---{brk}a: 1\n"), "null\n"),
            (format!("---\n%YAML 1.2{brk}a: 1\n"), "null\n"),
            (format!("  %YAML 1.2{brk}---{brk}a: 1\n"), "null\n"),
            (format!("---\n  %YAML 1.2{brk}a: 1\n"), "null\n"),
            (
                format!("%TAG !e! tag:example.com,2000:{brk}---{brk}!e!foo{brk}a: 1\n"),
                "{\"a\":1}\n",
            ),
            // Unicode-break-only lines between leading `---` markers stay in the head document.
            (format!("---\n{brk}---\na: 1\n"), "{\"a\":1}\n"),
            (format!("---\n  {brk}---\na: 1\n"), "{\"a\":1}\n"),
            // Indented `--- ` with ASCII space after `---` is still a head marker.
            (format!("  --- {brk}a: 1\n"), "{\"a\":1}\n"),
        ];

        for (doc, expected) in cases {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", &doc, JSON_ARGS)?;
            assert_eq!(
                (stdout.as_str(), code),
                (expected, 0),
                "doc={doc:?} stderr={stderr:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn comments_and_header_preprocess_with_unicode_breaks_match_yq_8817() -> Result<()> {
    for brk in BREAKS {
        // Inline and post-content comments end at Unicode breaks.
        for (doc, expected) in [
            (format!("a: 1 # c{brk}b: 2\n"), "{\"a\":1,\"b\":2}\n"),
            (format!("a: 1\n# c{brk}b: 2\n"), "{\"a\":1,\"b\":2}\n"),
            (
                format!("a: |\n  x\n{brk}# c{brk}b: 1\n"),
                "{\"a\":\"x\\n\",\"b\":1}\n",
            ),
            // A leading Unicode break prevents the comment from being slurped as a header line.
            (format!("{brk}# c{brk}b: 2\n"), "{\"b\":2}\n"),
            // Default --header-preprocess=true slurps a top-of-stream `#` line to `\n`,
            // keeping #8703 compatibility.
            (format!("# c{brk}b: 2\n"), "null\n"),
        ] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", &doc, JSON_ARGS)?;
            assert_eq!(
                (stdout.as_str(), code),
                (expected, 0),
                "default doc={doc:?} stderr={stderr:?}"
            );
        }

        // With --header-preprocess=false, go-yaml sees leading comments and `%YAML` directly and
        // stops at the Unicode line break.
        for (doc, expected_json, expected_yaml) in [
            (format!("# c{brk}b: 2\n"), "{\"b\":2}\n", "# c\nb: 2\n"),
            (
                format!("# h1\n# c{brk}b: 2\n"),
                "{\"b\":2}\n",
                "# h1\n# c\nb: 2\n",
            ),
            (format!("  # c{brk}b: 2\n"), "{\"b\":2}\n", "# c\nb: 2\n"),
            (format!("---\n# c{brk}k: 1\n"), "{\"k\":1}\n", "# c\nk: 1\n"),
            (
                format!("%YAML 1.1{brk}---{brk}a: 1\n"),
                "{\"a\":1}\n",
                "a: 1\n",
            ),
        ] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(
                ".",
                &doc,
                &["--header-preprocess=false", "-o=json", "-I=0"],
            )?;
            assert_eq!(
                (stdout.as_str(), code),
                (expected_json, 0),
                "no-header json doc={doc:?} stderr={stderr:?}"
            );
            let (stdout, stderr, code) =
                run_yq_stdin_with_stderr(".", &doc, &["--header-preprocess=false"])?;
            assert_eq!(
                (stdout.as_str(), code),
                (expected_yaml, 0),
                "no-header yaml doc={doc:?} stderr={stderr:?}"
            );
        }

        // Under --header-preprocess=false, a comment-only line ending in a Unicode break still
        // prints verbatim, while `%YAML 1.2` is rejected by go-yaml (only 1.1 is accepted).
        let comment_only = format!("# c{brk}\n");
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(".", &comment_only, &["--header-preprocess=false"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (comment_only.as_str(), 0),
            "no-header comment-only doc={comment_only:?} stderr={stderr:?}"
        );

        let yaml_12 = format!("%YAML 1.2{brk}---{brk}a: 1\n");
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(
            ".",
            &yaml_12,
            &["--header-preprocess=false", "-o=json", "-I=0"],
        )?;
        assert_eq!(
            (stdout.as_str(), code),
            ("", 1),
            "no-header %YAML 1.2 must fail: {stderr:?}"
        );

        // BOM-prefixed comments followed by a Unicode line break and content must not be
        // collapsed to an empty document by `holds_no_content` / `settle_bom_source`.
        for (doc, args, expected) in [
            (format!("\u{feff}# c{brk}k: 1\n"), JSON_ARGS, "{\"k\":1}\n"),
            (format!("\u{feff}# c{brk}k: 1\n"), &[][..], "# c\nk: 1\n"),
            (
                format!("\u{feff}# c{brk}k: 1\n"),
                &["--header-preprocess=false", "-o=json", "-I=0"][..],
                "{\"k\":1}\n",
            ),
            (
                format!("\u{feff}---\n# c{brk}k: 1\n"),
                JSON_ARGS,
                "{\"k\":1}\n",
            ),
            (format!("\u{feff}# c{brk}\n"), JSON_ARGS, "null\n"),
            (format!("\u{feff}# c{brk}\n"), &[][..], "\n"),
        ] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", &doc, args)?;
            assert_eq!(
                (stdout.as_str(), code),
                (expected, 0),
                "bom doc={doc:?} args={args:?} stderr={stderr:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn invalid_block_and_json_shapes_with_unicode_breaks_are_refused_8817() -> Result<()> {
    for brk in BREAKS {
        for doc in [
            // Unindented continuation of a plain scalar across a Unicode break.
            format!("a: x{brk}y\n"),
            format!("- x{brk}y\n"),
            // Stray text after a comment ended by a Unicode break.
            format!("a: |\n  x\n# c{brk}z\n"),
            format!("a: |\n  x\n{brk}# c{brk}z\n"),
            // Duplicate properties across a Unicode break.
            format!("k: !!str{brk}  !!str x\n"),
            format!("k: &a{brk}  &b x\n"),
            // Block scalar header in sequence item followed by dedented key.
            format!("- |{brk}b: 1\n"),
            // Indented `---<BRK>` is not a header marker to yq's RE2 `\s` slurp and is refused.
            format!("  ---{brk}  a: 1\n"),
            format!("  ---{brk}a: 1\n"),
            // Quoted implicit keys spanning a Unicode break (including backslash continuation).
            format!("'a{brk}b': 1\n"),
            format!("\"a{brk}b\": 1\n"),
            format!("\"a\\{brk}b\": 1\n"),
        ] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(".", &doc, JSON_ARGS)?;
            assert_eq!(
                (stdout.as_str(), code),
                ("", 1),
                "doc={doc:?} stderr={stderr:?}"
            );
            assert!(
                stderr.contains("YAML parse error"),
                "doc={doc:?}: expected YAML parse error, got {stderr:?}"
            );
        }

        // Strict JSON mode (`-p=json`) refuses raw Unicode line breaks outside strings.
        for json_doc in [
            format!("{{{brk}\"a\": 1}}\n"),
            format!("{brk}{{\"a\": 1}}\n"),
            format!("{{\r\n{brk}\"a\": 1}}\r\n"),
        ] {
            let (stdout, stderr, code) =
                run_yq_stdin_with_stderr(".", &json_doc, &["-p=json", "-o=json", "-I=0"])?;
            assert_eq!(
                (stdout.as_str(), code),
                ("", 1),
                "json_doc={json_doc:?} stderr={stderr:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn line_column_and_yaml_writes_across_unicode_breaks_match_yq_8817() -> Result<()> {
    for brk in BREAKS {
        // Line and column numbering match go-yaml across all three Unicode breaks.
        for (doc, expr, expected) in [
            (
                format!("a: 1{brk}b: 2\n"),
                "[.a | line, .a | column, .b | line, .b | column]",
                "[1,4,2,4]\n",
            ),
            (
                format!("{brk}k: 1\n"),
                "[.k | line, .k | column]",
                "[2,4]\n",
            ),
            (format!("a: {brk}\n"), "[.a | line, .a | column]", "[1,3]\n"),
            (format!("a: {brk}"), "[.a | line, .a | column]", "[1,3]\n"),
            (
                format!("a: 1\n--- {brk}\n"),
                "[line, column]",
                "[1,1]\n[4,1]\n",
            ),
            (
                format!("a: 1\n--- {brk}"),
                "[line, column]",
                "[1,1]\n[3,1]\n",
            ),
            (
                format!("? a{brk}# foot{brk}"),
                "[.a | line, .a | column]",
                "[2,2]\n",
            ),
            (
                format!("? a{brk}# foot{brk}{brk}"),
                "[.a | line, .a | column]",
                "[4,1]\n",
            ),
        ] {
            let (stdout, code) = run_yq_stdin(expr, &doc, JSON_ARGS)?;
            assert_eq!((stdout.as_str(), code), (expected, 0), "{doc:?} | {expr}");
        }

        // YAML output and writes (`del`, `=`, `-P`) preserve structure cleanly.
        let doc = format!("a: 1{brk}b: 2\n");
        let (out, code) = run_yq_stdin("del(.a)", &doc, &[])?;
        assert_eq!((out.as_str(), code), ("b: 2\n", 0), "del(.a) on {doc:?}");

        let (out, code) = run_yq_stdin(".b = 9", &doc, &[])?;
        assert_eq!(
            (out.as_str(), code),
            ("a: 1\nb: 9\n", 0),
            ".b = 9 on {doc:?}"
        );

        let (out, code) = run_yq_stdin(".", &format!("{{{brk}a: 1,{brk}b: 2}}\n"), &["-P"])?;
        assert_eq!(
            (out.as_str(), code),
            ("a: 1\nb: 2\n", 0),
            "-P on flow {brk:?}"
        );
    }

    // Non-break UTF-8 sharing lead bytes 0xC2 / 0xE2 stays ordinary text.
    for (doc, expected) in [
        (
            "a\u{00A9}: 1\nb\u{2014}: 2\n",
            "{\"a\u{00A9}\":1,\"b\u{2014}\":2}\n",
        ),
        ("k: &a\u{00A9} 1\nm: *a\u{00A9}\n", "{\"k\":1,\"m\":1}\n"),
        (
            "{a\u{00A0}: 1, b\u{2013}: 2}\n",
            "{\"a\u{00A0}\":1,\"b\u{2013}\":2}\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(".", doc, JSON_ARGS)?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{doc:?}");
    }
    Ok(())
}
