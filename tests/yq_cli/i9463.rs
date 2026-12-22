//! #9463: a node collected into an array after a write keeps its YAML flow style, comments, tags,
//! quoting, and anchors (matching yq v4.53.3).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "n: 5\ns: [4, 6] # c\nm: {a: 1, b: [7]}\n";
const PLAIN: &str = "n: 5\ns:\n  - 4\n  - 6\n";
const RICH: &str =
    "n: 5\nq: \"hello\" # q line\nt: !!str 123 # t line\nanc: &a [1, 2] # anc line\n";
const ALIAS: &str = "n: 5\nx: &x [4, 6] # c\ny: *x\n";
const MDOC: &str = "n: 5\ns: [4, 6] # c\n---\nn: 6\ns: [1, 2] # d\n";

fn check(rows: &[(&str, &str, &[&str], &str)]) -> Result<()> {
    for (doc, filter, flags, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*want, 0),
            "`{filter}` ({flags:?})"
        );
        if !flags.contains(&"-o=json") {
            let (json, rc) = run_yq_stdin(".", &stdout, &["-o=json", "-I=0"])?;
            assert_eq!(rc, 0, "`{filter}` output must read back cleanly: {json}");
        }
    }
    Ok(())
}

#[test]
fn collect_after_write_preserves_flow_style_and_comments_9463() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &[&str], &str)] = &[
        // Issue #9463 repros
        (DOC, ".s[0] = 9 | [.s] | .[0]", &[], "[9, 6] # c\n"),
        (DOC, ".n = 1 | [.m] | .[0]", &[], "{a: 1, b: [7]}\n"),
        (DOC, ".s[0] = 9 | [select(.n == 5)] | .[0].s", &[], "[9, 6] # c\n"),
        (DOC, "[select(.n == (.s[0] = 9 | 5))] | .[0].s", &[], "[9, 6] # c\n"),
        (DOC, ".n = 1 | .s", &[], "[4, 6] # c\n"),
        // Outer `[...]` stays block style while elements keep flow style and comments
        (DOC, ".s[0] = 9 | [.s]", &[], "- [9, 6] # c\n"),
        (DOC, ".n = 1 | [.m]", &[], "- {a: 1, b: [7]}\n"),
        (DOC, ".n = 1 | [[.s]]", &[], "- - [4, 6] # c\n"),
        (DOC, ".n = 1 | [.s, .m]", &[], "- [4, 6] # c\n- {a: 1, b: [7]}\n"),
        (DOC, ".n = 1 | [.s, .m] | .[1]", &[], "{a: 1, b: [7]}\n"),
        (DOC, ".s[0] = 9 | .n = 1 | [.s, .m]", &[], "- [9, 6] # c\n- {a: 1, b: [7]}\n"),
        (DOC, ".n = 1 | [1, .s]", &[], "- 1\n- [4, 6] # c\n"),
        (DOC, ".n = 1 | [1, .s] | .[1]", &[], "[4, 6] # c\n"),
        (DOC, ".n = 1 | [.m, .s] | map(.)", &[], "- {a: 1, b: [7]}\n- [4, 6] # c\n"),
        (DOC, ".n = 1 | [.m, .s] | map(.) | .[0]", &[], "{a: 1, b: [7]}\n"),
        (DOC, ".n = 1 | [.s, .m] | reverse | .[0]", &[], "{a: 1, b: [7]}\n"),
        // Different write prefixes and metadata writes
        (DOC, "del(.n) | [.s] | .[0]", &[], "[4, 6] # c\n"),
        (DOC, "del(.s[0]) | [.s]", &[], "- [6] # c\n"),
        (DOC, ".n += 1 | [.m] | .[0]", &[], "{a: 1, b: [7]}\n"),
        (DOC, ".n |= . + 1 | [.m] | .[0]", &[], "{a: 1, b: [7]}\n"),
        (DOC, "with(.s; .[0] = 9) | [.s] | .[0]", &[], "[9, 6] # c\n"),
        (DOC, "sort_keys(.) | [.m] | .[0]", &[], "{a: 1, b: [7]}\n"),
        (DOC, ". | .s[0] = 9 | [.s] | .[0]", &[], "[9, 6] # c\n"),
        (DOC, ".s line_comment = \"hi\" | [.s] | .[0]", &[], "[4, 6] # hi\n"),
        (DOC, ".m style = \"\" | [.m] | .[0]", &[], "a: 1\nb: [7]\n"),
        (PLAIN, ".s[0] = 9 | [.s] | .[0]", &[], "- 9\n- 6\n"),
        (PLAIN, ".s style = \"flow\" | [.s] | .[0]", &[], "[4, 6]\n"),
        // Post-collect writes, computed indexing, navigation/select before collect, empty collect
        (DOC, ".n = 1 | [.m] | .[0].a = 2", &[], "- {a: 2, b: [7]}\n"),
        (DOC, ".n = 1 | [.m] | .[0].a = 2 | .[0]", &[], "{a: 2, b: [7]}\n"),
        (DOC, ".s[0] = 9 | [.s][.n - 5]", &[], "[9, 6] # c\n"),
        (DOC, ".n = 1 | .m | [.b] | .[0]", &[], "[7]\n"),
        (DOC, ".s[0] = 9 | select(.n == 5) | [.s]", &[], "- [9, 6] # c\n"),
        (DOC, ".s[0] = 9 | select(.n == 99) | [.s]", &[], "[]\n"),
        (DOC, ".s[0] = 9 | [select(.n == 999)]", &[], "[]\n"),
        (DOC, "del(.) | [.s]", &[], "[]\n"),
        // Write prefix inside `[...]`
        (DOC, "[.s[0] = 9 | .s]", &[], "- [9, 6] # c\n"),
        (DOC, "[.s[0] = 9 | .s] | .[0]", &[], "[9, 6] # c\n"),
        (DOC, "[.n = 1 | .m]", &[], "- {a: 1, b: [7]}\n"),
        (DOC, "[.s[0] = 9]", &[], "- n: 5\n  s: [9, 6] # c\n  m: {a: 1, b: [7]}\n"),
        (DOC, ".n = 1 | [.s[0] = 9]", &[], "- n: 1\n  s: [9, 6] # c\n  m: {a: 1, b: [7]}\n"),
    ];
    check(rows)
}

#[test]
fn collect_after_write_scalars_flags_aliases_and_errors_9463() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &[&str], &str)] = &[
        (RICH, ".n = 1 | [.q]", &[], "- \"hello\" # q line\n"),
        (RICH, ".n = 1 | [.q] | .[0]", &[], "hello\n"),
        (RICH, ".n = 1 | [.q] | .[0]", &["--unwrapScalar=false"], "\"hello\" # q line\n"),
        (RICH, ".n = 1 | [.t]", &[], "- !!str 123 # t line\n"),
        (RICH, ".n = 1 | [.t] | .[0]", &[], "123\n"),
        (RICH, ".n = 1 | [.anc]", &[], "- &a [1, 2] # anc line\n"),
        (RICH, ".n = 1 | [.anc] | .[0]", &[], "&a [1, 2] # anc line\n"),
        (DOC, ".s[0] = 9 | [.s] | .[0]", &["-P"], "- 9\n- 6\n"),
        (DOC, ".s[0] = 9 | [.s] | .[0]", &["-o=json", "-I=0"], "[9,6]\n"),
        (ALIAS, ".x[0] = 9 | [.x, .y]", &[], "- &x [9, 6] # c\n- *x\n"),
        (ALIAS, ".y[0] = 9 | [.x] | .[0]", &[], "&x [9, 6] # c\n"),
    ];
    check(rows)?;

    // Multi-document collect after write (two flow sequences with no `---`, matching yq v4.53.3).
    let (stdout, code) = run_yq_stdin(".s[0] = 9 | [.s] | .[0]", MDOC, &[])?;
    assert_eq!((stdout.as_str(), code), ("[9, 6] # c\n[9, 2] # d\n", 0));

    // Soundness: collecting an alias without its anchor expands it rather than emitting a
    // dangling `*x` that yq cannot read back, while preserving its flow style and comment.
    let (stdout, code) = run_yq_stdin(".x[0] = 9 | [.y] | .[0]", ALIAS, &[])?;
    assert_eq!((stdout.as_str(), code), ("[9, 6] # c\n", 0));

    // Stream-context guard: tails reading `document_index` or `line` must not re-index into a
    // synthetic single-document buffer and alter document selection.
    let (stdout, code) = run_yq_stdin(".s[0] = 9 | select(document_index == 1) | [.s]", MDOC, &[])?;
    assert_eq!(code, 0);
    assert!(stdout.starts_with("[]\n"), "doc 0 must be empty: {stdout}");
    assert!(
        stdout.contains('9') && stdout.contains('2') && !stdout.contains('6'),
        "doc 1 must select its own updated sequence: {stdout}"
    );

    // Side-effect guard: a write prefix with an effect (`debug`) declines splitting so
    // the fallback cannot execute the effect twice.
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".s[0] = (debug | empty) | [.s]", DOC, &["--jq-extensions"])?;
    assert_eq!((stdout.as_str(), code), ("- - 4\n  - 6\n", 0));
    assert_eq!(stderr.matches("DEBUG:").count(), 1, "stderr: {stderr}");

    // Errors in either the write prefix or the collecting tail still fail cleanly.
    for filter in [
        ".s[0] = error(\"boom\") | [.s]",
        ".s[0] = 9 | [error(\"boom\")]",
        ".s style = \"bogus\" | [.s]",
    ] {
        let (stdout, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "`{filter}` should fail");
    }
    Ok(())
}
