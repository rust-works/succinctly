//! #8078: yq's `with_dtf(LAYOUT; E)` (`withDateTimeFormat`, `operator_datetime.go`, v4.53.3) reads
//! the layout over the context and returns `GetMatchingNodes(context, E)`, which is what the
//! parenthesis `(E)` returns. So a call whose layout is a literal and whose body only navigates
//! prints the document's own nodes, with their comments, anchors, alias marks and style, and its
//! paths are the body's (`with_dtf("2006"; .b) | path` is `[b]`). succinctly answered it with
//! copies, which dropped all of that (`with_dtf("2006"; .)` printed `a: 1` / `b: 1`).
//!
//! Every row was captured from yq v4.53.3 under `TZ=UTC`.

use std::process::{Command, Stdio};

use anyhow::Result;

/// The issue's input.
const AL: &str = "# head\na: &x 1 # c\nb: *x\n";
const CM: &str = "# head comment\n\n# above a\na: 1 # line a\n# above b\nb:\n  # above c\n  c: 2 # line c\n  d: [1, 2] # flow\n# foot\n";
const ANC: &str = "m: &m {k: v, j: 2} # mline\nn: *m\ns: &s\n  - 1\n  - two # two\nt: *s\nq: &q \"quoted\"\nr: *q\nx: [1, 2, 3]\n";
const MULTI: &str = "# d1\na: &p 1 # one\nb: *p\n---\n# d2\na: 2 # two\nx: [5, 6]\n";
const FLOW: &str = "{a: &f 1, b: *f, c: [x, y]} # whole\n";
const TS: &str = "t: 2026-01-02T03:04:05Z # when\nd: 2026-05-06\nfmt: \"2006\"\nx: [1, 2, 3]\na: {b: {c: 4}} # deep\n";

/// (yq arguments before the filter, input, filter, yq's stdout); each exits 0 with nothing on
/// stderr.
const ROWS: &[(&[&str], &str, &str, &str)] = &[
    // The issue's rows (`.b` is the alias row, below).
    (&[], AL, "with_dtf(\"2006\"; .)", AL),
    (&[], AL, "with_dtf(\"2006\"; .a)", "1\n"),
    // Any literal layout.
    (&[], AL, "with_dtf(null; .)", AL),
    (&[], AL, "with_dtf(1; .)", AL),
    (&[], AL, "with_dtf(\"2006\"; . | .)", AL),
    // Comments: head, line and foot, on the document and on a navigated node.
    (&[], CM, "with_dtf(\"2006\"; .)", CM),
    (
        &[],
        CM,
        "with_dtf(\"2006\"; .b)",
        "# above c\nc: 2 # line c\nd: [1, 2] # flow\n",
    ),
    (
        &[],
        CM,
        "with_dtf(\"2006\"; .[])",
        "1\n# above c\nc: 2 # line c\nd: [1, 2] # flow\n",
    ),
    (&[], AL, "with_dtf(\"2006\"; .) | head_comment", "head\n"),
    (&[], AL, "with_dtf(\"2006\"; .) | .a | line_comment", "c\n"),
    // Anchors on a map, a sequence and a scalar; flow style.
    (&[], ANC, "with_dtf(\"2006\"; .)", ANC),
    (
        &[],
        ANC,
        "with_dtf(\"2006\"; .m)",
        "&m {k: v, j: 2} # mline\n",
    ),
    (&[], ANC, "with_dtf(\"2006\"; .s)", "&s\n- 1\n- two # two\n"),
    (&[], ANC, "with_dtf(\"2006\"; .x)", "[1, 2, 3]\n"),
    (&[], AL, "with_dtf(\"2006\"; .b) | alias", "x\n"),
    (&[], FLOW, "with_dtf(\"2006\"; .)", FLOW),
    (&[], TS, "with_dtf(\"2006\"; .a)", "{b: {c: 4}} # deep\n"),
    // The body's positions.
    (&[], AL, "with_dtf(\"2006\"; .b) | path", "- b\n"),
    (&[], ANC, "with_dtf(\"2006\"; .n) | path", "- n\n"),
    (&[], ANC, "with_dtf(\"2006\"; .s[1]) | key", "1\n"),
    (
        &[],
        ANC,
        ".x[0] | with_dtf(\"2006\"; ., 0) | path",
        "- x\n- 0\n[]\n",
    ),
    // Several documents, one at a time and all at once.
    (&[], MULTI, "with_dtf(\"2006\"; .)", MULTI),
    (&["ea"], MULTI, "with_dtf(\"2006\"; .)", MULTI),
    // The #8076 whole-list shape, branch-major as `(., 0)` is.
    (
        &[],
        ANC,
        "[.x[] | with_dtf(\"2006\"; ., 0)]",
        "- 1\n- 2\n- 3\n- 0\n- 0\n- 0\n",
    ),
    // Writes through the call land where yq's do.
    (
        &[],
        AL,
        "with_dtf(\"2006\"; .a) = 5",
        "# head\na: &x 5 # c\nb: *x\n",
    ),
    (
        &[],
        AL,
        "with_dtf(\"2006\"; .b) |= \"z\"",
        "# head\na: &x 1 # c\nb: z\n",
    ),
    (
        &[],
        AL,
        "del(with_dtf(\"2006\"; .b))",
        "# head\na: &x 1 # c\n",
    ),
    (
        &[],
        CM,
        "del(with_dtf(\"2006\"; .b.c))",
        "# head comment\n\n# above a\na: 1 # line a\n# above b\nb:\n  d: [1, 2] # flow\n# foot\n",
    ),
    // A body that only navigates is the parenthesis of it: the timestamp as read.
    (&[], TS, "with_dtf(\"2006\"; .t)", "2026-01-02T03:04:05Z\n"),
    // A body that reads the layout keeps the call.
    (
        &[],
        TS,
        "with_dtf(\"2006-01-02T15:04:05Z07:00\"; .t | format_datetime(\"2006\"))",
        "2026\n",
    ),
    // JSON output expands the aliases, as yq's does.
    (
        &["-o=json"],
        AL,
        "with_dtf(\"2006\"; .)",
        "{\n  \"a\": 1,\n  \"b\": 1\n}\n",
    ),
];

#[test]
fn a_with_dtf_that_only_navigates_keeps_the_nodes_8078() -> Result<()> {
    for (args, input, filter, want) in ROWS {
        let got = run_yq(args, filter, input)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (*want, "", 0),
            "{args:?} {filter} over {input:?}"
        );
    }
    Ok(())
}

/// A layout that may raise keeps the call, with yq's errors.
#[test]
fn a_layout_that_may_raise_keeps_the_call_8078() -> Result<()> {
    for (filter, want) in [
        (
            "with_dtf(env(NOPE); .b)",
            "Error: could not get date time format: value for env variable 'NOPE' not provided in env()\n",
        ),
        (
            "with_dtf($nope; .b)",
            "Error: could not get date time format: could not find layout for format_time\n",
        ),
        (
            "with_dtf(error(\"z\"); .b)",
            "Error: could not get date time format: z\n",
        ),
    ] {
        let got = run_yq(&[], filter, AL)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            ("", want, 1),
            "{filter}"
        );
    }
    Ok(())
}

/// What `(E)` answers, `with_dtf(L; E)` answers, including where both differ from yq. yq prints
/// `*x` for `.b`, which no reader can resolve on its own; succinctly never writes YAML it cannot
/// read back, so `.b` and `(.b)` print the value (CLAUDE.md, "Anchor/alias preservation").
#[test]
fn the_call_answers_as_its_parenthesis_does_8078() -> Result<()> {
    for (input, body) in [
        (AL, ".b"),
        (AL, ".a, .b"),
        (ANC, ".[]"),
        (ANC, ".n"),
        (MULTI, ".b"),
        (ANC, ".."),
    ] {
        let paren = run_yq(&[], &format!("({body})"), input)?;
        let call = run_yq(&[], &format!("with_dtf(\"2006\"; {body})"), input)?;
        assert_eq!(call, paren, "{body} over {input:?}");
    }
    assert_eq!(
        run_yq(&[], "with_dtf(\"2006\"; .b)", AL)?,
        ("1\n".to_string(), String::new(), 0)
    );
    Ok(())
}

/// An in-place write through the call keeps the file's comments and anchors, as yq's does.
#[test]
fn an_in_place_write_through_the_call_8078() -> Result<()> {
    for (input, filter, want) in [
        (
            AL,
            "with_dtf(\"2006\"; .a) = 5",
            "# head\na: &x 5 # c\nb: *x\n",
        ),
        (
            CM,
            "del(with_dtf(\"2006\"; .b))",
            "# head comment\n\n# above a\na: 1 # line a\n",
        ),
    ] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("in.yaml");
        std::fs::write(&path, input)?;
        let out = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-i", filter])
            .arg(&path)
            .env("TZ", "UTC")
            .output()?;
        assert_eq!(
            (
                String::from_utf8(out.stdout)?.as_str(),
                String::from_utf8(out.stderr)?.as_str(),
                out.status.code()
            ),
            ("", "", Some(0)),
            "{filter}"
        );
        assert_eq!(std::fs::read_to_string(&path)?, want, "{filter}");
    }
    Ok(())
}

/// A call the parser keeps (a layout that is not a literal, or a body that does more than navigate)
/// still names its body's paths in path position, so a write through it lands where yq's does. The
/// right side of `|=` runs after the scope has closed, under the default layout, as in yq: the hour
/// is added to the RFC 3339 timestamp although `L` is `2006`. `L` is `2006` in [`run_tool`].
#[test]
fn a_kept_call_in_path_position_8078() -> Result<()> {
    let t = |new: &str| TS.replace("2026-01-02T03:04:05Z", new);
    for (filter, want) in [
        ("with_dtf(strenv(L); .t) = 5", t("5")),
        (
            "with_dtf(strenv(L); .t) |= . + \"1h\"",
            t("2026-01-02T04:04:05Z"),
        ),
        (
            "with_dtf(strenv(L); .t) += \"1h\"",
            t("2026-01-02T04:04:05Z"),
        ),
        (
            "with_dtf(strenv(L); .t) |= format_datetime(\"2006\")",
            t("2026"),
        ),
        (
            "with_dtf(strenv(L); .x[]) |= . + 1",
            TS.replace("[1, 2, 3]", "[2, 3, 4]"),
        ),
        (
            "del(with_dtf(strenv(L); .a))",
            TS.replace("a: {b: {c: 4}} # deep\n", ""),
        ),
        (
            "del(with_dtf(strenv(L); .a.b))",
            TS.replace("{b: {c: 4}}", "{}"),
        ),
        (
            "with(with_dtf(strenv(L); .a); .z = 1)",
            TS.replace("{b: {c: 4}}", "{b: {c: 4}, z: 1}"),
        ),
        ("with_dtf(strenv(L); .nope) = 1", format!("{TS}nope: 1\n")),
        // A layout read from the document, or bound to a variable.
        ("with_dtf(.fmt; .t) = 5", t("5")),
        (
            ".fmt as $f | with_dtf($f; .t) |= . + \"1h\"",
            t("2026-01-02T04:04:05Z"),
        ),
        // The first of several layouts.
        ("with_dtf(.x[]; .a.b.c) = 9", TS.replace("{c: 4}", "{c: 9}")),
        // A literal layout over a body that does more than navigate.
        ("with_dtf(\"2006\"; .t | select(true)) = 5", t("5")),
        (
            "with_dtf(\"2006\"; .t | select(true)) |= . + \"1h\"",
            t("2026-01-02T04:04:05Z"),
        ),
    ] {
        let got = run_yq(&[], filter, TS)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (want.as_str(), "", 0),
            "{filter}"
        );
    }
    // A layout that answers nothing raises before any path is named.
    for filter in [
        "with_dtf(.nope[]; .a) = 1",
        "with_dtf(.nope[]; .a) |= 1",
        "del(with_dtf(.nope[]; .a))",
    ] {
        let got = run_yq(&[], filter, TS)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (
                "",
                "Error: could not get date time format: could not find layout for format_time\n",
                1
            ),
            "{filter}"
        );
    }
    Ok(())
}

/// `succinctly jq` is unchanged: its parser takes no part in the rewrite.
#[test]
fn jq_mode_is_unchanged_8078() -> Result<()> {
    let got = run_tool(
        "jq",
        &["-c"],
        "with_dtf(\"2006\"; .a, .b)",
        "{\"a\":1,\"b\":[2]}",
    )?;
    assert_eq!(got, ("1\n[2]\n".to_string(), String::new(), 0));
    Ok(())
}

fn run_yq(args: &[&str], filter: &str, stdin: &str) -> Result<(String, String, i32)> {
    run_tool("yq", args, filter, stdin)
}

fn run_tool(tool: &str, args: &[&str], filter: &str, stdin: &str) -> Result<(String, String, i32)> {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg(tool)
        .args(args)
        .arg(filter)
        .env("TZ", "UTC")
        .env("L", "2006")
        .env_remove("NOPE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(stdin.as_bytes())?;
    let output = child.wait_with_output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        output.status.code().unwrap_or(-1),
    ))
}
