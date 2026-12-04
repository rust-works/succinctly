//! #8336: with a recursive `def` in scope the call machine ran `add`, `join`, `flatten` and
//! `reverse` as the prelude's jq-defined bodies, a `reduce` of interpreted steps per element, where
//! the shipped route has native builtins: `add` was 5x the shipped instructions, `flatten` 2.6x,
//! `reverse` 1.5x, and `join` quadratic (148x on 300,000 numbers, its fold copying the growing
//! string at each element). Each is now one native leaf, run by the existing evaluator, when it
//! is not under a path expression: an argument that answers more than once, or calls a `def`, is
//! bound first, one run of the leaf per output.
//!
//! Every expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64) with `-nc` and the
//! same program, without the `def`. Each row runs on the machine, with the `def` in scope, and on
//! the shipped evaluators (`run_jq_shipped`).

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped};

/// A recursive `def` the program never calls: its presence is what hands the program to the
/// machine.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// `(program, stdout, stderr, exit)`.
const ROWS: &[(&str, &str, &str, i32)] = &[
    ("[] | add", "null\n", "", 0),
    ("[null] | add", "null\n", "", 0),
    ("[1,null,2.5] | add", "3.5\n", "", 0),
    (
        "[1,\"a\"] | add",
        "",
        "jq: error (at <unknown>): number (1) and string (\"a\") cannot be added\n",
        5,
    ),
    (
        "[\"a\",1] | add",
        "",
        "jq: error (at <unknown>): string (\"a\") and number (1) cannot be added\n",
        5,
    ),
    ("[\"a\",null,\"b\"] | add", "\"ab\"\n", "", 0),
    ("[[1],[2]] | add", "[1,2]\n", "", 0),
    ("[{\"a\":1},{\"b\":2}] | add", "{\"a\":1,\"b\":2}\n", "", 0),
    ("{\"a\":1,\"b\":2} | add", "3\n", "", 0),
    (
        "null | add",
        "",
        "jq: error (at <unknown>): Cannot iterate over null (null)\n",
        5,
    ),
    (
        "[true,1] | add",
        "",
        "jq: error (at <unknown>): boolean (true) and number (1) cannot be added\n",
        5,
    ),
    ("[] | join(\",\")", "\"\"\n", "", 0),
    ("[null] | join(\",\")", "\"\"\n", "", 0),
    (
        "[1,null,\"a\",true,2.5] | join(\"-\")",
        "\"1--a-true-2.5\"\n",
        "",
        0,
    ),
    (
        "[1,[2]] | join(\",\")",
        "",
        "jq: error (at <unknown>): string (\"1,\") and array ([2]) cannot be added\n",
        5,
    ),
    (
        "[1,{\"a\":1}] | join(\",\")",
        "",
        "jq: error (at <unknown>): string (\"1,\") and object ({\"a\":1}) cannot be added\n",
        5,
    ),
    (
        "[\"a\",\"b\"] | join(1)",
        "",
        "jq: error (at <unknown>): string (\"a\") and number (1) cannot be added\n",
        5,
    ),
    ("[\"a\",\"b\"] | join(null)", "\"ab\"\n", "", 0),
    ("[1,2] | join(\",\",\";\")", "\"1,2\"\n\"1;2\"\n", "", 0),
    ("[[1,[2]],[[3]]] | flatten", "[1,2,3]\n", "", 0),
    ("[1,[2,[3]]] | flatten(1)", "[1,2,[3]]\n", "", 0),
    ("[1,[2,[3]]] | flatten(0)", "[1,[2,[3]]]\n", "", 0),
    (
        "[1,[2]] | flatten(-1)",
        "",
        "jq: error (at <unknown>): flatten depth must not be negative\n",
        5,
    ),
    ("[1,[2,[3]]] | flatten(1.5)", "[1,2,3]\n", "", 0),
    ("{\"a\":[1],\"b\":[[2]]} | flatten", "[1,2]\n", "", 0),
    (
        "\"abc\" | flatten",
        "",
        "jq: error (at <unknown>): Cannot iterate over string (\"abc\")\n",
        5,
    ),
    (
        "null | flatten",
        "",
        "jq: error (at <unknown>): Cannot iterate over null (null)\n",
        5,
    ),
    (
        "\"abc\" | reverse",
        "",
        "jq: error (at <unknown>): Cannot index string with number\n",
        5,
    ),
    ("null | reverse", "[]\n", "", 0),
    (
        "{\"a\":1} | reverse",
        "",
        "jq: error (at <unknown>): Cannot index object with number\n",
        5,
    ),
    ("[1,[2,3],\"x\"] | reverse", "[\"x\",[2,3],1]\n", "", 0),
    (
        "1 | reverse",
        "",
        "jq: error (at <unknown>): Cannot index number with number\n",
        5,
    ),
    // A program's own `def` of the name is its call, never the native builtin.
    ("def add: 42; [1,2] | add", "42\n", "", 0),
    (
        "def join($x): \"mine\"; [1,2] | join(\",\")",
        "\"mine\"\n",
        "",
        0,
    ),
    ("def flatten: \"f\"; [[1]] | flatten", "\"f\"\n", "", 0),
    ("def reverse: \"r\"; [1] | reverse", "\"r\"\n", "", 0),
    // A leaf runs to its end, so what a consumer stops early, or a path expression, must not reach one.
    ("[1,2] | first(join(\",\", \";\"))", "\"1,2\"\n", "", 0),
    (
        "[1,[2,[3]]] | [limit(1; flatten(0,1))]",
        "[[1,[2,[3]]]]\n",
        "",
        0,
    ),
    (
        "[1,2] | label $out | join(\",\", \";\") | ., break $out",
        "\"1,2\"\n",
        "",
        0,
    ),
    (
        "[[1],[2]] | path(add)",
        "",
        "jq: error (at <unknown>): Invalid path expression with result [1,2]\n",
        5,
    ),
    (
        "[3,1,2] | reverse |= sort",
        "",
        "jq: error (at <unknown>): Invalid path expression with result [2,1,3]\n",
        5,
    ),
    (
        "[[1,[2]]] | del(flatten)",
        "",
        "jq: error (at <unknown>): Invalid path expression with result [1,2]\n",
        5,
    ),
];

/// `program` with `range(0)`, which adds nothing, as the last element of the array literal it
/// starts with: the compiler folds an expression of literals to a constant, and then no builtin runs.
fn not_constant(program: &str) -> String {
    if !program.starts_with('[') {
        return program.to_string();
    }
    let mut depth = 0usize;
    for (at, c) in program.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    let comma = if at == 1 { "" } else { "," };
                    return format!("{}{comma}range(0){}", &program[..at], &program[at..]);
                }
            }
            _ => {}
        }
    }
    program.to_string()
}

#[test]
fn add_join_flatten_and_reverse_answer_as_jq_does_8336() -> Result<()> {
    for (program, stdout, stderr, exit) in ROWS {
        let with_def = format!("{DEF}{}", not_constant(program));
        let machine = run_jq_full(&["-nc", &with_def], None)?;
        assert_eq!(
            machine,
            ((*stdout).to_string(), (*stderr).to_string(), *exit),
            "machine: {program}"
        );
        let shipped = run_jq_shipped(&["-nc", &with_def], None)?;
        assert_eq!(
            shipped,
            ((*stdout).to_string(), (*stderr).to_string(), *exit),
            "shipped: {program}"
        );
    }
    Ok(())
}

/// The builtins fold a long array, where the prelude's `join` copied the string at every element.
#[test]
fn the_builtins_fold_a_long_array_8336() -> Result<()> {
    for (program, stdout) in [
        ("[range(100000)] | add", "4999950000\n"),
        (
            "[range(100000) | tostring] | join(\",\") | length",
            "588889\n",
        ),
        ("[range(100000) | [.]] | flatten | length", "100000\n"),
        ("[range(100000)] | reverse | .[0]", "99999\n"),
        ("[range(100000) | tostring] | add | length", "488890\n"),
    ] {
        let with_def = format!("{DEF}{program}");
        let (out, err, exit) = run_jq_full(&["-nc", &with_def], None)?;
        assert_eq!(
            (out.as_str(), err.as_str(), exit),
            (stdout, "", 0),
            "{program}"
        );
    }
    Ok(())
}

/// `succinctly jq -c <program>` over `input` in a file (a file is read through the document's
/// index, where stdin is not), killed and failed once it has run for
/// `limit`: a regression of the cost these two pins guard is a quadratic walk, which a plain run
/// would sit in for minutes or hours.
fn run_bounded(program: &str, input: String, limit: std::time::Duration) -> Result<String> {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::Instant;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("input.json");
    std::fs::write(&path, input)?;
    let mut child = std::process::Command::new(crate::succinctly_bin())
        .args(["jq", "-c", program])
        .arg(&path)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let out = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        s
    });
    let err = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            let (out, err) = (
                out.join().unwrap_or_default(),
                err.join().unwrap_or_default(),
            );
            assert!(status.success(), "{program}: {status:?} {err:?}");
            return Ok(out);
        }
        if started.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{program}: still running after {limit:?}: the walk is quadratic again");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// `join` over a document array of 60,000 numbers: the prelude's body copied its growing string
/// at every element (152 G instructions in a release build at 40,000, where one native pass is
/// 0.2 G; about 110 s in a debug build at 60,000, a few seconds native), so the bound is far above
/// the linear cost and far below the quadratic one.
#[test]
fn join_over_a_document_array_is_linear_8336() -> Result<()> {
    let n = 60_000;
    let input = format!(
        "[{}]",
        (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(",")
    );
    let out = run_bounded(
        &format!("{DEF}join(\",\") | length"),
        input,
        std::time::Duration::from_secs(40),
    )?;
    assert_eq!(out, "348889\n");
    Ok(())
}

/// `reverse` over a document array of 2,200,000 elements, past the 2^21 elements an array index
/// covers (`array_index::MAX_INDEXED_ELEMENTS`): the prelude's `[.[length - 1 - range(0;length)]]`
/// read each element by position, a walk of the array each (212 s on an Apple M4 at 3,000,000;
/// 0.6 s native).
#[test]
fn reverse_over_an_array_past_the_index_ceiling_is_linear_8336() -> Result<()> {
    let n = 2_200_000;
    let input = format!("[{}0]", "0,".repeat(n - 1));
    let out = run_bounded(
        &format!("{DEF}reverse | length"),
        input,
        std::time::Duration::from_secs(120),
    )?;
    assert_eq!(out, "2200000\n");
    Ok(())
}

/// A value built past the native stack goes through `add`, `flatten` and `reverse` on the call
/// machine as it went through the prelude's fold, which never walked it (#8336): a small array
/// is folded on the machine's own stack, where the native leaf's bridge refused it past about
/// 250,000 levels (`nesting depth exceeds limit of the native stack`). jq 1.7.1 answers at 100,000
/// levels and segfaults from 200,000. An array of more than 32 elements still takes the bridge
/// (`docs/compliance/jq/limitations.md`, "Building").
#[test]
fn a_small_array_holding_a_very_deep_value_is_folded_not_refused_8336() -> Result<()> {
    for builtin in ["add", "flatten", "reverse"] {
        for depth in [100_000, 1_000_000] {
            let program = format!("{DEF}reduce range({depth}) as $i (0; [.]) | {builtin} | length");
            let (out, err, exit_code) = run_jq_full(&["-nc", &program], None)?;
            assert_eq!(
                (out.as_str(), err.as_str(), exit_code),
                ("1\n", "", 0),
                "{builtin} at {depth} levels"
            );
        }
    }
    Ok(())
}
