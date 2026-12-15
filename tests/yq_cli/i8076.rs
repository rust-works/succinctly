//! #8076: yq's `with_dtf(LAYOUT; E)` evaluates `E` once over the **whole** context it is handed
//! (`withDateTimeFormat`, `operator_datetime.go`, v4.53.3: it sets the layout and returns
//! `d.GetMatchingNodes(context, E)`), so `E`'s stages run over the list as if they stood in the
//! pipe: a union in `E` is branch-major over the list (`[.x[] | with_dtf("2006"; . + 0, 0)]` is
//! `[1,2,3,0,0,0]`, as `[.x[] | (. + 0, 0)]` is), and a stage after an empty `select` in `E`
//! answers once over the empty list. #8028 covered a body that starts with a once-stage; this
//! covers the rest of the bodies the context-list walk owns.
//!
//! Since #8078 a body that only navigates under a literal layout (`., 0`, `"x"`, `[.]`) is the
//! parenthesis of it and never reaches the call, so the rows here use a body that keeps the call
//! (`. + 0`, `tostring`, `[.] + []`); one row pins the parenthesis.
//!
//! Every row was captured from yq v4.53.3 under `TZ=UTC X=hi`, over `x: [1, 2, 3]`.

use std::process::{Command, Stdio};

use anyhow::Result;

const XS: &str = "x: [1, 2, 3]\n";

/// (filter, yq's `-o json -I0` stdout) over [`XS`], each with exit status 0 and nothing on stderr.
const ROWS: &[(&str, &str)] = &[
    // The issue's rows.
    ("[.x[] | with_dtf(\"2006\"; now, now)] | length", "2\n"),
    ("[.x[] | with_dtf(\"2006\"; . + 0, 0)]", "[1,2,3,0,0,0]\n"),
    (
        "[.x[] | with_dtf(\"2006\"; select(. > 5) | (strenv(X) + \"a\"))]",
        "[\"hia\"]\n",
    ),
    (
        "[.x[] | with_dtf(\"2006\"; select(. > 1) | (strenv(X) + \"a\"))]",
        "[\"hia\",\"hia\"]\n",
    ),
    // More unions in the body, and stages before and after it.
    (
        "[.x[] | with_dtf(\"2006\"; (\"x\" | tostring), \"y\")]",
        "[\"x\",\"x\",\"x\",\"y\",\"y\",\"y\"]\n",
    ),
    ("[.x[] | with_dtf(\"2006\"; . + 1, 0)]", "[2,3,4,0,0,0]\n"),
    (
        "[.x[] | with_dtf(\"2006\"; (., 0) | . + 1)]",
        "[2,3,4,1,1,1]\n",
    ),
    (
        "[.x[] | with_dtf(\"2006\"; (1, 2) | (. + 0, 10))]",
        "[1,1,1,2,2,2,10,10,10,10,10,10]\n",
    ),
    (
        "[.x[] | with_dtf(\"2006\"; select(. > 1) | (., 0))]",
        "[2,3,0,0]\n",
    ),
    (
        "[.x[] | with_dtf(\"2006\"; . as $q | $q, 0)]",
        "[1,2,3,0,0,0]\n",
    ),
    (
        "[.x[] | with_dtf(\"2006\"; (. + 0, 0)) | (., 5)]",
        "[1,2,3,0,0,0,5,5,5,5,5,5]\n",
    ),
    (
        "[.x[] | with_dtf(\"2006\"; ., 0) | select(. > 0)]",
        "[1,2,3]\n",
    ),
    // Nested scopes, and one scope after another.
    (
        "[.x[] | with_dtf(\"2006\"; with_dtf(\"2006\"; . + 0, 0))]",
        "[1,2,3,0,0,0]\n",
    ),
    (
        "[.x[] | with_dtf(\"2006\"; (. + 0, 0) | with_dtf(\"2006\"; . + 0, 9))]",
        "[1,2,3,0,0,0,9,9,9,9,9,9]\n",
    ),
    (
        "[.x[] | with_dtf(\"2006\"; . + 0, 0) | with_dtf(\"2006\"; . + 0, 9)]",
        "[1,2,3,0,0,0,9,9,9,9,9,9]\n",
    ),
    // A once-stage in a branch is built once over the list.
    (
        "[.x[] | with_dtf(\"2006\"; now, now) | format_datetime(\"2006\")]",
        "[2026,2026]\n",
    ),
    (
        "[.x[] | with_dtf(\"Jan 2006\"; now, now) | tostring | length]",
        "[20,20]\n",
    ),
    // A stage after the body's empty `select` answers once.
    (
        "[.x[] | with_dtf(\"2006\"; select(. > 5) | \"a\")]",
        "[\"a\"]\n",
    ),
    ("[.x[] | with_dtf(\"2006\"; select(. > 5) | [.])]", "[[]]\n"),
    (
        "[.x[] | with_dtf(\"2006\"; select(. > 5) | (. + 1))]",
        "[]\n",
    ),
    (
        "[.x[] | with_dtf(\"2006\"; select(. > 1) | [.])]",
        "[[2],[3]]\n",
    ),
    // The body runs under the layout: `format_datetime` reads `2001` with it.
    (
        "[.x[] | with_dtf(\"2006\"; \"2001\" | format_datetime(\"Jan 2006\"), 0)]",
        "[\"Jan 2001\",\"Jan 2001\",\"Jan 2001\",0,0,0]\n",
    ),
    (
        "[.x[] | with_dtf(\"2006\"; (\"2001\", \"2002\") | format_datetime(\"Jan 2006\"))]",
        "[\"Jan 2001\",\"Jan 2001\",\"Jan 2001\",\"Jan 2002\",\"Jan 2002\",\"Jan 2002\"]\n",
    ),
    // The layout holds inside the scope and not after it: under `2006`, `"2001"` is a timestamp
    // and `+ "1h"` adds an hour; outside, it is a string and `+` appends.
    (
        "[.x[] | with_dtf(\"2006\"; (\"2001\", \"2002\") | . + \"1h\")]",
        "[\"2001\",\"2001\",\"2001\",\"2002\",\"2002\",\"2002\"]\n",
    ),
    (
        "[.x[] | with_dtf(\"2006\"; \"2001\", \"2002\") | . + \"1h\"]",
        "[\"20011h\",\"20011h\",\"20011h\",\"20021h\",\"20021h\",\"20021h\"]\n",
    ),
    // A later stage that reads no position leaves the scope taken.
    (
        "[.x[] | with_dtf(\"2006\"; . + 0, 0) | (., 7)]",
        "[1,2,3,0,0,0,7,7,7,7,7,7]\n",
    ),
    (
        "[.x[] | (with_dtf(\"2006\"; . + 0, 0), 5)]",
        "[1,2,3,0,0,0,5,5,5]\n",
    ),
    (
        "[.x[] | with_dtf(\"2006\"; . + 0, 0) | document_index]",
        "[0,0,0,0,0,0]\n",
    ),
    // A reader after the call keeps the per-node call, also where the empty-context rule asks
    // the stages before a re-emitting one again: `7` answers once over the empty list.
    (
        "[.x[] | with_dtf(\"2006\"; select(. > 5) | \"a\") | 7 | path]",
        "[[]]\n",
    ),
    // Every layout that reads no node: a literal, a `$name`, `strenv(NAME)`.
    (
        "\"2006\" as $f | [.x[] | with_dtf($f; ., 0)]",
        "[1,2,3,0,0,0]\n",
    ),
    ("[.x[] | with_dtf(strenv(NOPE); ., 0)]", "[1,2,3,0,0,0]\n"),
    // Over an empty context, as since #8075.
    (
        "[.x[] | select(false) | with_dtf(\"2006\"; . + 0, 0)]",
        "[0]\n",
    ),
    (
        "[.x[] | select(false) | with_dtf(\"2006\"; (\"x\" | tostring), \"y\")]",
        "[\"x\",\"y\"]\n",
    ),
    // A body that only navigates is the parenthesis of it (#8078), the issue's own row.
    ("[.x[] | with_dtf(\"2006\"; ., 0)]", "[1,2,3,0,0,0]\n"),
    // A body that reads no list answers the same per node (unchanged).
    (
        "[.x[] | with_dtf(\"2006\"; tostring)]",
        "[\"1\",\"2\",\"3\"]\n",
    ),
    ("[.x[] | with_dtf(\"2006\"; . + 1)]", "[2,3,4]\n"),
    ("[.x[] | with_dtf(\"2006\"; [. + 0])]", "[[1],[2],[3]]\n"),
    (
        "[.x[] | with_dtf(\"2006\"; [. + 0, 0])]",
        "[[1,0],[2,0],[3,0]]\n",
    ),
    (
        "[.x[] | with_dtf(\"2006\"; {\"a\": (., 0)})]",
        "[{\"a\":1},{\"a\":0},{\"a\":2},{\"a\":0},{\"a\":3},{\"a\":0}]\n",
    ),
    // An update runs its right side per node in yq too.
    (".x[] |= with_dtf(\"2006\"; . + 0, 0)", "{\"x\":[1,2,3]}\n"),
];

#[test]
fn a_with_dtf_body_runs_over_the_whole_list_8076() -> Result<()> {
    for (filter, want) in ROWS {
        let got = run(&["-o", "json", "-I0"], filter, XS)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (*want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// The body reads its nodes where they stand: `key` and `path` inside it are the member's, as in
/// yq — including over a missing key (`a: {}`) since #4931.
#[test]
fn the_body_reads_the_nodes_positions_8076() -> Result<()> {
    for (filter, stdin, want) in [
        (
            "[.a.x | with_dtf(\"2006\"; key, 0)]",
            "a: {x: 5}\n",
            "[\"x\",0]\n",
        ),
        (
            "[.a.x | with_dtf(\"2006\"; path, 0)]",
            "a: {x: 5}\n",
            "[[\"a\",\"x\"],0]\n",
        ),
        (
            "[.a.x | with_dtf(\"2006\"; key, 0)]",
            "a: {}\n",
            "[\"x\",0]\n",
        ),
        (
            "[.a.x | with_dtf(\"2006\"; path, 0)]",
            "a: {}\n",
            "[[\"a\",\"x\"],0]\n",
        ),
    ] {
        let got = run(&["-o", "json", "-I0"], filter, stdin)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (want, "", 0),
            "{filter} over {stdin:?}"
        );
    }
    Ok(())
}

/// An error in a branch ends the call and prints nothing of what came before, as in yq.
#[test]
fn an_error_in_the_body_discards_the_list_8076() -> Result<()> {
    let got = run(
        &["-o", "json", "-I0"],
        ".x[0] | with_dtf(\"2006\"; . + 0, error(\"e\"))",
        XS,
    )?;
    assert_eq!(
        (got.0.as_str(), got.1.as_str(), got.2),
        ("", "Error: e\n", 1)
    );
    Ok(())
}

/// A layout's own error is the call's, read once for the list.
#[test]
fn a_layout_error_is_reported_once_8076() -> Result<()> {
    let got = run(
        &["-o", "json", "-I0"],
        "[.x[] | with_dtf(env(NOPE); ., 0)]",
        XS,
    )?;
    assert_eq!(
        (got.0.as_str(), got.1.as_str(), got.2),
        (
            "",
            "Error: could not get date time format: value for env variable 'NOPE' not provided in env()\n",
            1
        )
    );
    Ok(())
}

const TWO_DOCS: &str = "x: [1, 2]\nn: a\n---\nx: [3]\nn: b\n";

/// Under `--eval-all` a collect `[E]` over the documents runs `E` over each document's own node
/// (`collectTogether`), so the call sees one document's members at a time, and a body that
/// collects (`[.]`) at the top sees the documents' own `EvaluateTogether` flag. (flags, filter,
/// yq's stdout) over [`TWO_DOCS`].
const LIST_ROWS: &[(&[&str], &str, &str)] = &[
    (
        &["ea", "-o", "json", "-I0"],
        "[.x[] | with_dtf(\"2006\"; . + 0, 0)]",
        "[1,2,0,0,3,0]\n",
    ),
    (
        &["ea", "-o", "json", "-I0"],
        "[.x[] | with_dtf(\"2006\"; select(. > 5) | \"a\")]",
        "[\"a\",\"a\"]\n",
    ),
    (
        &["ea", "-o", "json", "-I0"],
        "with_dtf(\"2006\"; [.] + [])",
        "[{\"x\":[1,2],\"n\":\"a\"},{\"x\":[3],\"n\":\"b\"}]\n",
    ),
    (
        &["-o", "json", "-I0"],
        "[.x[] | with_dtf(\"2006\"; . + 0, 0)]",
        "[1,2,0,0]\n[3,0]\n",
    ),
];

#[test]
fn eval_all_and_documents_8076() -> Result<()> {
    for (flags, filter, want) in LIST_ROWS {
        let got = run(flags, filter, TWO_DOCS)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (*want, "", 0),
            "{flags:?} {filter}"
        );
    }
    Ok(())
}

/// Recorded in `docs/compliance/yq/limitations.md`, each row with what it prints here:
/// - a call followed by a stage that reads where a node stands, after the call or after the walk
///   stage that holds it, keeps the per-node call (yq: `[["x",0],["x",0],[],[]]`,
///   `[["x",0],["x",0],[]]`, `[[],[]]`, `[["x",0],["x",1],["x",2],[],[],[]]` and `0 1 2`);
/// - a `map` body reads the call per member (the parser's `map` rewrite does not look into a
///   `with_dtf`; yq: `[2,3,4,0,0,0]`). Since #8111 a write's right side and a call on the
///   owned-value route, here the document root's, read it over the whole list, as yq does.
/// - since #8119 a call inside a collect in a union branch, whose answers the reader never sees,
///   is not declined, and answers as yq and the bare-union control below do (`[[2,3,4,0,0,0],5]`).
///   A body that only navigates (`., 0`) is the parenthesis of it since #8078, and answers alike.
#[test]
fn recorded_differences_hold_8076() -> Result<()> {
    for (filter, here) in [
        (
            "[.x[] | ([.[] | with_dtf(\"2006\"; . + 1, 0)], 5) | select(path | length >= 0)]",
            "[[2,3,4,0,0,0],5]\n",
        ),
        (
            "[.x[] | ([.[] | (. + 1, 0)], 5) | select(path | length >= 0)]",
            "[[2,3,4,0,0,0],5]\n",
        ),
        (
            "[.x[] | ([.[] | with_dtf(\"2006\"; ., 0)], 5) | select(path | length >= 0)]",
            "[[1,2,3,0,0,0],5]\n",
        ),
    ] {
        let got = run(&["-o", "json", "-I0"], filter, "x: [[1, 2, 3]]\n")?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (here, "", 0),
            "{filter}"
        );
    }
    for (filter, here) in [
        // #8672: now branch-major, matching yq v4.53.3.
        (
            "[.x[0] | with_dtf(\"2006\"; ., . + 1) | (., 7) | path]",
            "[[\"x\",0],[\"x\",0],[],[]]\n",
        ),
        // #8959: computed union branch preserves node position, matching yq v4.53.3.
        (
            "[.x[0] | (with_dtf(\"2006\"; ., . + 1), 5) | path]",
            "[[\"x\",0],[\"x\",0],[]]\n",
        ),
        (
            "[.x[] | with_dtf(\"2006\"; select(. > 5) | \"a\") | (., 7) | path]",
            "[[]]\n",
        ),
        (
            "[.x[] | with_dtf(\"2006\"; . + 1, 0) | path]",
            "[[\"x\",0],[\"x\",0],[\"x\",1],[\"x\",1],[\"x\",2],[\"x\",2]]\n",
        ),
        (
            ".x[] | with_dtf(\"2006\"; . + 1, 0) | key",
            "0\n0\n1\n1\n2\n2\n",
        ),
        (".x | map(with_dtf(\"2006\"; . + 1, 0))", "[2,0,3,0,4,0]\n"),
        // #8111: the owned-value route walks the list too, so these answer as yq does.
        (
            ".y = [.x[] | with_dtf(\"2006\"; . + 1, 0)] | .y",
            "[2,3,4,0,0,0]\n",
        ),
        ("[with_dtf(\"2006\"; .x[] | (. + 1, 0))]", "[2,3,4,0,0,0]\n"),
    ] {
        let got = run(&["-o", "json", "-I0"], filter, XS)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (here, "", 0),
            "{filter}"
        );
    }
    // #8078: under a literal layout a body that only navigates (`., 0`) is the parenthesis of it,
    // which answers these as yq v4.53.3 does.
    for (filter, yq) in [
        (
            "[.x[] | with_dtf(\"2006\"; ., 0) | path]",
            "[[\"x\",0],[\"x\",1],[\"x\",2],[],[],[]]\n",
        ),
        (".x[] | with_dtf(\"2006\"; ., 0) | key", "0\n1\n2\n"),
        (".x | map(with_dtf(\"2006\"; ., 0))", "[1,2,3,0,0,0]\n"),
        ("[with_dtf(\"2006\"; .x[] | (., 0))]", "[1,2,3,0,0,0]\n"),
    ] {
        let got = run(&["-o", "json", "-I0"], filter, XS)?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (yq, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// `succinctly jq` keeps jq's per-value pipe for its `with_dtf` extension (jq 1.7.1 has no
/// `with_dtf`): the body runs once per input.
#[test]
fn jq_mode_reads_with_dtf_per_value_8076() -> Result<()> {
    for (filter, want) in [
        ("[.[] | with_dtf(\"2006\"; ., 0)]", "[1,0,2,0,3,0]\n"),
        (
            "[.[] | with_dtf(\"2006\"; \"x\", \"y\")]",
            "[\"x\",\"y\",\"x\",\"y\",\"x\",\"y\"]\n",
        ),
        ("[.[] | with_dtf(\"2006\"; select(. > 5) | \"a\")]", "[]\n"),
    ] {
        let got = run_tool("jq", &["-c"], filter, "[1,2,3]")?;
        assert_eq!(
            (got.0.as_str(), got.1.as_str(), got.2),
            (want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

fn run(args: &[&str], filter: &str, stdin: &str) -> Result<(String, String, i32)> {
    run_tool("yq", args, filter, stdin)
}

fn run_tool(tool: &str, args: &[&str], filter: &str, stdin: &str) -> Result<(String, String, i32)> {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg(tool)
        .args(args)
        .arg(filter)
        .env("TZ", "UTC")
        .env("X", "hi")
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
