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

/// A lazy `map(...)` result (`GenericResult::LazySeq`) that raises while draining writes no
/// stray `---` ahead of the failing document, whether the first or a later element fails and
/// across plain, `-C`, `-0`, `-0 -C`, `-N`, and `-o=json`. Captured live from yq v4.53.3.
#[test]
fn a_lazy_map_that_raises_writes_no_separator_8522() -> Result<()> {
    let fail_first = "- a: {b: 1}\n---\n- a: [1, 2]\n";
    let fail_second = "- a: {b: 1}\n---\n- a: {b: 2}\n- a: [1, 2]\n";

    let cases: &[(&[&str], &str)] = &[
        (&[], "- 1\n"),
        (&["-C"], "-\u{1b}[95m 1\u{1b}[0m\n"),
        (&["-0"], "- 1\0"),
        (&["-0", "-C"], "-\u{1b}[95m 1\u{1b}[0m\0"),
        (&["-N"], "- 1\n"),
        (&["-o=json"], "[\n  1\n]\n"),
    ];
    for input in [fail_first, fail_second] {
        for &(flags, expected) in cases {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr("map(.a.b)", input, flags)?;
            assert_eq!(
                (stdout.as_str(), code),
                (expected, 1),
                "flags={flags:?}, stderr={stderr:?}"
            );
            assert!(
                stderr.contains("Cannot index array"),
                "flags={flags:?}, stderr={stderr:?}"
            );
        }
    }

    // `-o=json -C` also prints only the surviving first document with color intact.
    let (json_colored_ok, _, ok_code) =
        run_yq_stdin_with_stderr("map(.a.b)", "- a: {b: 1}\n", &["-o=json", "-C"])?;
    assert_eq!(ok_code, 0);
    assert!(
        json_colored_ok.contains('\u{1b}'),
        "expected ANSI color in {json_colored_ok:?}"
    );
    for input in [fail_first, fail_second] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr("map(.a.b)", input, &["-o=json", "-C"])?;
        assert_eq!(
            (stdout.as_str(), code),
            (json_colored_ok.as_str(), 1),
            "stderr={stderr:?}"
        );
    }

    // `.[] | .a.b` over a multi-element failing second document also stops before writing `---`
    // or the surviving first element of doc 2 (yq v4.53.3 evaluates doc 2 before printing).
    for &(flags, expected) in &[(&[][..], "1\n"), (&["-C"], "1\n"), (&["-0"], "1\0")] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".[] | .a.b", fail_second, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 1),
            "flags={flags:?}, stderr={stderr:?}"
        );
    }

    // Flow sequence `map(.a.b)` also writes no stray `---` when doc 2 raises.
    let (stdout, _, code) =
        run_yq_stdin_with_stderr("map(.a.b)", "[{a: {b: 1}}]\n---\n[{a: [1, 2]}]\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("[1]\n", 1));
    Ok(())
}

/// A middle empty or filtered-out document before a failing lazy `map(...)` keeps its own
/// separator rule while the failing third document writes none. Captured from yq v4.53.3.
#[test]
fn a_lazy_map_with_middle_empty_or_skipped_doc_before_error_8522() -> Result<()> {
    let three = "- a: {b: 1}\n---\n[]\n---\n- a: [1, 2]\n";
    let two = "- a: {b: 1}\n---\n[]\n";
    for flags in [&[][..], &["-C"], &["-0"], &["-0", "-C"], &["-N"]] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr("map(.a.b)", three, flags)?;
        let (before, _, ok_code) = run_yq_stdin_with_stderr("map(.a.b)", two, flags)?;
        assert_eq!(ok_code, 0, "{flags:?}");
        assert_eq!(
            (stdout.as_str(), code),
            (before.as_str(), 1),
            "{flags:?}: {stderr}"
        );
    }
    let (stdout, _, code) = run_yq_stdin_with_stderr("map(.a.b)", three, &[])?;
    assert_eq!((stdout.as_str(), code), ("- 1\n---\n[]\n", 1));

    let (stdout, _, code) = run_yq_stdin_with_stderr("select(length > 0) | map(.a.b)", three, &[])?;
    assert_eq!((stdout.as_str(), code), ("- 1\n", 1));
    Ok(())
}

/// Under `--on-error=continue`, a failing lazy document neither leaves a double `---` before a
/// later surviving document nor emits a leading `---` when document 1 is the one that fails.
/// The surviving `map` results are new sequences with no document, so yq's printer puts no `---`
/// between them (#2427), as yq prints `- 1` / `- 3` for the two documents alone.
#[test]
fn a_lazy_map_under_on_error_continue_writes_no_stray_separator_8522() -> Result<()> {
    let middle_fails = "- a: {b: 1}\n---\n- a: [1, 2]\n---\n- a: {b: 3}\n";
    let (stdout, _, code) =
        run_yq_stdin_with_stderr("map(.a.b)", middle_fails, &["--on-error=continue"])?;
    assert_eq!((stdout.as_str(), code), ("- 1\n- 3\n", 1));

    let first_fails = "- a: [1, 2]\n---\n- a: {b: 2}\n";
    let (stdout, _, code) =
        run_yq_stdin_with_stderr("map(.a.b)", first_fails, &["--on-error=continue"])?;
    assert_eq!((stdout.as_str(), code), ("- 2\n", 1));
    Ok(())
}

/// A comma expression whose lazy branch raises on doc 2 writes no stray `---` and suppresses
/// all branches of that document regardless of branch order, matching yq v4.53.3 across YAML
/// and JSON output.
#[test]
fn a_comma_with_failing_lazy_branch_writes_no_separator_8522() -> Result<()> {
    let input = "- a: {b: 1}\n---\n- a: [1, 2]\n";

    let (stdout, _, code) = run_yq_stdin_with_stderr("map(.a.b), .[0].a", input, &[])?;
    assert_eq!((stdout.as_str(), code), ("- 1\n{b: 1}\n", 1));

    let (stdout, _, code) =
        run_yq_stdin_with_stderr("map(.a.b), .[0].a", input, &["-o=json", "-I=0"])?;
    assert_eq!((stdout.as_str(), code), ("[1]\n{\"b\":1}\n", 1));

    // Symmetric order: an earlier succeeding branch must not print (or write `---`) when a later
    // lazy `map` branch raises on the same document.
    let (stdout, _, code) = run_yq_stdin_with_stderr(".[0].a, map(.a.b)", input, &[])?;
    assert_eq!((stdout.as_str(), code), ("{b: 1}\n- 1\n", 1));

    let (stdout, _, code) = run_yq_stdin_with_stderr(".[0].a, map(.a.b)", input, &["-C"])?;
    assert_eq!(
        (stdout.as_str(), code),
        (
            "{\u{1b}[36mb\u{1b}[0m:\u{1b}[95m 1\u{1b}[0m}\n-\u{1b}[95m 1\u{1b}[0m\n",
            1
        )
    );

    let (stdout, _, code) =
        run_yq_stdin_with_stderr(".[0].a, map(.a.b)", input, &["-o=json", "-I=0"])?;
    assert_eq!((stdout.as_str(), code), ("{\"b\":1}\n[1]\n", 1));

    // A node-only `LazySeq` (`reverse`) alongside a failing `map` exercises both arms of
    // `LazySeq::settle_atomic`.
    let (stdout, _, code) = run_yq_stdin_with_stderr("reverse, map(.a.b)", input, &[])?;
    assert_eq!((stdout.as_str(), code), ("- a: {b: 1}\n- 1\n", 1));

    let (stdout, _, code) = run_yq_stdin_with_stderr("select(false), map(.a.b)", input, &[])?;
    assert_eq!((stdout.as_str(), code), ("- 1\n", 1));
    Ok(())
}

/// Deferring `---` until output reaches the sink must still emit separators for empty scalars
/// (`""`) and empty documents, which write zero body bytes before their terminator.
/// Captured live from yq v4.53.3 (#8522, #8512).
#[test]
fn empty_scalar_and_empty_document_still_get_separators_8522() -> Result<()> {
    for &(flags, expected) in &[
        (&[][..], "1\n---\n\n"),
        (&["-C"], "1\n---\n\n"),
        (&["-0"], "1\0---\n\0"),
        (&["-0", "-C"], "1\0---\n\0"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(".a", "a: 1\n---\na: \"\"\n", flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "flags={flags:?}, stderr={stderr:?}"
        );
    }

    for &(flags, expected) in &[
        (&[][..], "\n---\n\n"),
        (&["-C"], "\n---\n\n"),
        (&["-0"], "\0---\n\0"),
        (&["-0", "-C"], "\0---\n\0"),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(".a", "a: \"\"\n---\na: \"\"\n", flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "flags={flags:?}, stderr={stderr:?}"
        );
    }

    for filter in [".", "select(true)"] {
        for &(flags, expected) in &[
            (&[][..], "a: 1\n---\n\n"),
            (
                &["-C"],
                "\u{1b}[36ma\u{1b}[0m:\u{1b}[95m 1\u{1b}[0m\n---\n\n",
            ),
            (&["-0"], "a: 1\0---\n\0"),
            (
                &["-0", "-C"],
                "\u{1b}[36ma\u{1b}[0m:\u{1b}[95m 1\u{1b}[0m\0---\n\0",
            ),
        ] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "a: 1\n---\n\n", flags)?;
            assert_eq!(
                (stdout.as_str(), code),
                (expected, 0),
                "filter={filter}, flags={flags:?}, stderr={stderr:?}"
            );
        }
    }

    // Evaluated header-only document exercises `ColorSink::end_header_only_result`.
    for &(flags, expected) in &[
        (&[][..], "# c\n"),
        (&["-C"], "\u{1b}[90m# c\n\u{1b}[0m"),
        (&["-0"], "# c\0"),
        (&["-0", "-C"], "\u{1b}[90m# c\n\u{1b}[0m\0"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr("select(true)", "# c\n", flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (expected, 0),
            "flags={flags:?}, stderr={stderr:?}"
        );
    }
    Ok(())
}
