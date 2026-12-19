//! #8267: the rest of #8021. yq answers more than a constant once over an empty context: a string
//! interpolation, `1 + 1`, `1 == 1`, `(1, .x)`, a binding's body and a constant behind a `select`
//! are each still a node with no parent after a stage that matched nothing, so
//! `deleteChildOperator`'s back-to-front walk (#1865) stops there. The path walk yielded no target
//! for them, so `succinctly yq` deleted the targets before them, and `-i` dropped them from the file.
//!
//! Every yq row is captured from yq v4.53.3.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

const MAP: &str = "a: 1\ne: []\no: {}\nc: [1, 2]\nb: 2\n";
const KEPT: &str = r#"{"a":1,"e":[],"o":{},"c":[1,2],"b":2}"#;
const NO_A: &str = r#"{"e":[],"o":{},"c":[1,2],"b":2}"#;
const NO_B: &str = r#"{"a":1,"e":[],"o":{},"c":[1,2]}"#;

/// Runs `succinctly <args>` with `input` on stdin: (stdout, code).
fn run(args: &[&str], input: &str) -> Result<(String, i32)> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // A small input; a write error (the child exited early) shows in the status below.
    let _ = child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(input.as_bytes());
    let output = child.wait_with_output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        output.status.code().unwrap_or(-1),
    ))
}

/// (filter, yq's `-o=json -I0` output) over [`MAP`].
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    // The issue's rows: an interpolation, and a constant behind a trailing `select`.
    (r#"del(.a, (.e[] | "x\(.)"))"#, KEPT),
    (r#"del(.a, (.e[] | "x\(now)"))"#, KEPT),
    (r#"del(.a, (.e[] | "x\(.)"), .b)"#, NO_B),
    (r#"del((.e[] | "x\(.)"), .a)"#, NO_A),
    (r#"del(.a, (.e[] | "x\(.)" | select(true)))"#, KEPT),
    ("del((.c[-1], (.a | select(false) | 1 | select(true))), .b)", NO_B),
    ("del(.a, (.e[] | 1 | select(true)))", KEPT),
    ("del(.a, (.e[] | 1 | select(. == 1)), .b)", NO_B),
    ("del(.a, ((.e[] | 1) | select(true)))", KEPT),
    // Operators over constants, a comma of a constant and navigation, a binding's body.
    ("del(.a, (.e[] | 1 + 1))", KEPT),
    (r#"del(.a, (.e[] | "a" + "b"), .b)"#, NO_B),
    ("del(.a, (.e[] | 1 == 1))", KEPT),
    ("del(.a, (.e[] | (1, .x)))", KEPT),
    ("del(.a, (.e[] | (.x, 1)), .b)", NO_B),
    ("del(.a, (.e[] | . as $x | 1))", KEPT),
    ("del(.a, (.e[] | 1 as $x | $x))", KEPT),
    ("del(.a, (.e[] | 1 as $x | $x), .b)", NO_B),
    ("del(.c[0], (.e[] | 1 + 1), .c[1])", r#"{"a":1,"e":[],"o":{},"c":[1],"b":2}"#),
    // A target that answers nothing either way may stand in the list.
    (r#"del(.a, (.zz[] | $v), (.e[] | "x\(.)"))"#, KEPT),
    // Look-alikes that answer nothing over the empty list, in yq as here: no stop.
    ("del(.a, (.e[] | 1 | select(false)))", NO_A),
    ("del(.a, (.e[] | 1 | select(. == 2)))", NO_A),
    ("del(.a, (.e[] | 1 + .x))", NO_A),
    ("del(.a, (.e[] | (.x, .y)))", NO_A),
    // Remainder #1: variables after an empty stage (scalar, literal container, live slot, root, absent/unbound).
    (r#""q" as $v | del(.a, (.e[] | $v))"#, KEPT),
    (r#""q" as $v | del(.a, (.e[] | $v), .b)"#, NO_B),
    (r#""q" as $v | del(.a, (.e[] | $v | select(true)))"#, KEPT),
    (r#""q" as $v | del(.a, (.e[] | $v | select(false)))"#, NO_A),
    (r#""q" as $v | del(.a, (.e[] | $v | tostring))"#, KEPT),
    (r#""q" as $v | del(.a, (.e[] | $v | upcase))"#, KEPT),
    (r#""q" as $v | del(.a, (.e[] | $v | .sub))"#, NO_A),
    (r#"{"sub": 1} as $v | del(.a, (.e[] | $v))"#, KEPT),
    (r#"{"sub": 1} as $v | del(.a, (.e[] | $v | .sub))"#, NO_A),
    (r#"{"sub": 1} as $v | del(.a, (.e[] | $v.sub))"#, NO_A),
    ("[1, 2] as $v | del(.a, (.e[] | $v))", KEPT),
    ("[1, 2] as $v | del(.a, (.e[] | $v | .[]))", NO_A),
    ("[1, 2] as $v | del(.a, (.e[] | $v | .[0]))", NO_A),
    ("[] as $v | del(.a, (.e[] | $v | .[]))", NO_A),
    (".b as $v | del(.a, (.e[] | $v))", r#"{"e":[],"o":{},"c":[1,2]}"#),
    (".b as $v | del(.a, (.e[] | $v), .c[0])", r#"{"e":[],"o":{},"c":[2]}"#),
    (".b as $v | del(.a, (.e[] | $v | select(true)))", r#"{"e":[],"o":{},"c":[1,2]}"#),
    (".b as $v | del(.a, (.e[] | $v | select(false)))", NO_A),
    (".b as $v | del(.a, (.e[] | $v | tostring))", r#"{"e":[],"o":{},"c":[1,2]}"#),
    (". as $v | del(.a, (.e[] | $v))", KEPT),
    (". as $v | del(.a, (.e[] | $v), .b)", NO_B),
    (". as $v | del(.a, (.e[] | $v | .b))", NO_A),
    (".missing as $v | del(.a, (.e[] | $v))", NO_A),
    ("select(false) as $v | del(.a, (.e[] | $v))", NO_A),
    ("del(.a, (.e[] | $v))", NO_A),
    ("del(.a, (.e[] | ($v, 1)))", KEPT),
    ("del(.a, (.e[] | ($v, .b)))", NO_A),
    (r#""q" as $v | del(line, .a, (.e[] | $v))"#, KEPT),
    (r#"{"sub": 1} as $v | del(line, .a, (.e[] | $v))"#, KEPT),
    // Remainder #3: once-answered stage followed by stages other than `select` (stops vs container steps).
    ("del(.a, (.e[] | 1 + 1 | tostring))", KEPT),
    ("del(.a, (.e[] | 1 + 1 | tostring), .b)", NO_B),
    ("del(.a, (.e[] | 1 | . + 1))", KEPT),
    ("del(.a, (.e[] | 1 | . + 1 | tostring))", KEPT),
    (r#"del(.a, (.e[] | "x" | upcase))"#, KEPT),
    (r#"del(.a, (.e[] | "x" | downcase))"#, KEPT),
    (r#"del(.a, (.e[] | "x" | length))"#, KEPT),
    ("del(.a, (.e[] | [1, 2] | length))", KEPT),
    ("del(.a, (.e[] | [1, 2] | .[0:1]))", KEPT),
    ("del(.a, (.e[] | [1, 2] | reverse))", KEPT),
    ("del(.a, (.e[] | [1] | map(. + 1)))", KEPT),
    (r#"del(.a, (.e[] | "x\(.)" | tostring))"#, KEPT),
    (r#"del(.a, (.e[] | "x\(.)" | upcase))"#, KEPT),
    (r#"del(.a, (.e[] | "x\(.)" | length))"#, KEPT),
    (r#"del(.a, (.e[] | "x\(.)" | . + "y" | upcase))"#, KEPT),
    (r#"del(.a, (.e[] | "x\(.)" | tostring), (.e[] | "x\(.)"))"#, KEPT),
    (r#"del(.a, (.e[] | "x\(.)"), (.c[] | [.]))"#, r#"{"a":1,"e":[],"o":{},"c":[],"b":2}"#),
    (r#"del(.a, (.e[] | "x\(.)" | select(false) | tostring))"#, NO_A),
    ("del(.a, (.e[] | 1 | tostring | select(false)))", NO_A),
    // Stepping into a temporary container gives a detached child with a parent: no stop (deletes `.a`).
    ("del(.a, (.e[] | [1] | .[0]))", NO_A),
    ("del(.a, (.e[] | [1, 2] | .[]))", NO_A),
    ("del(.a, (.e[] | [] | .[]))", NO_A),
    (r#"del(.a, (.e[] | {"a": 1} | .a))"#, NO_A),
    (r#"del(.a, (.e[] | "a,b" | split(",") | .[0]))"#, NO_A),
    ("del(.a, (.e[] | [1, 2] | .[0:1] | .[0]))", NO_A),
    (r#"del(.a, (.e[] | {"b": 1} | (.b + 1)))"#, NO_A),
    (r#"del(.a, (.e[] | {"b": 1} | (1 + .b)))"#, KEPT),
    ("del(.a, (.e[] | [1] | .[0] | parent))", KEPT),
    (r#"del(.a, (.e[] | {"a": 1} | .a | parent))"#, KEPT),
    // Fallback route (`line`) mirrors direct walker on trailing stages.
    ("del(line, .a, (.e[] | 1 + 1 | tostring))", KEPT),
    ("del(line, .a, (.e[] | [1, 2] | length))", KEPT),
    (r#"del(line, .a, (.e[] | "x" | upcase))"#, KEPT),
    ("del(line, .a, (.e[] | 1 | . + 1))", KEPT),
    (r#"del(line, .a, (.e[] | "x\(.)" | tostring))"#, KEPT),
    ("del(line, .a, (.e[] | 1 + 1 | tostring | select(false)))", NO_A),
    ("del(line, .a, (.e[] | [1, 2] | .[]))", NO_A),
    (r#"del(line, .a, (.e[] | {"b": 1} | (1 + .b)))"#, KEPT),
    // Remainder #4: `. as $x | $x`, `"x\(now)"`, `"x\(.)" // .b`, and empty-context `as` / `//` provenance.
    ("del(.a, (.e[] | . as $x | $x))", NO_A),
    ("del(.a, (.c[] | . as $x | $x))", r#"{"e":[],"o":{},"c":[],"b":2}"#),
    (r#"del(.a, (.e[] | "x\(now)"), .b)"#, NO_B),
    (r#"del(.a, (.e[] | ("x\(.)" // .b)))"#, KEPT),
    (r#"del(.a, (.e[] | ("x\(.)" // .b)), .c[0])"#, r#"{"a":1,"e":[],"o":{},"c":[2],"b":2}"#),
    (r#"del(.a, (.e[] | ("\(.)" // .b)))"#, KEPT),
    ("del(.a, (.e[] | (false // .b)))", KEPT),
    ("del(.a, (.e[] | (null // .b)))", KEPT),
    ("del(.a, (.e[] | (false // 1)))", KEPT),
    ("del(.a, (.e[] | (.x // 1)))", NO_A),
    (r#"del(.a, (.e[] | (.x // "x\(.)")))"#, NO_A),
    ("del(.a, (.e[] | ((1 | select(false)) // .b)))", NO_A),
    ("del(.a, (.e[] | ((1 | select(false)) // 1)))", NO_A),
    ("del(.a, (.e[] | ((false | select(true)) // .b)))", KEPT),
    ("del(.a, (.e[] | ((false | select(false)) // 1)))", NO_A),
    (r#"del(.a, (.e[] | (false // ({"k": 1} | .k))))"#, NO_A),
    (r#"del(.a, (.e[] | (true // ({"k": 1} | .k))))"#, KEPT),
    (r#"del(.a, (.e[] | ({"b": 1} | (false // .b))))"#, NO_A),
    (r#"del(.a, (.e[] | ({"b": 1} | (true // .b))))"#, KEPT),
    (".b as $v | del(.a, (.e[] | (false // $v)))", r#"{"e":[],"o":{},"c":[1,2]}"#),
    (".b as $v | del(.a, (.e[] | (true // $v)))", KEPT),
    (".b as $v | del(.a, (.e[] | ((false | select(true)) // $v)))", r#"{"e":[],"o":{},"c":[1,2]}"#),
    (".b as $v | del(.a, (.e[] | ((1 | select(false)) as $w | ($w, $v))))", r#"{"e":[],"o":{},"c":[1,2]}"#),
    (".b as $v | del(.a, (.e[] | (($v | select(true)) as $w | $w)))", r#"{"e":[],"o":{},"c":[1,2]}"#),
    (".b as $v | del(.a, (.e[] | (($v | select(true)) == 2)))", r#"{"e":[],"o":{},"c":[1,2]}"#),
    (".b as $v | del(.a, (.e[] | ($v + 1)))", r#"{"e":[],"o":{},"c":[1,2]}"#),
    (".b as $v | del(.a, (.e[] | (1 + $v)))", KEPT),
    (".b as $v | del(.a, (.e[] | ($v and true)))", r#"{"e":[],"o":{},"c":[1,2]}"#),
    (".b as $v | del(.a, (.e[] | (true and $v)))", KEPT),
    ("del(.a, (.e[] | ((1 | select(true)) as $w | $w)))", KEPT),
    ("del(.a, (.e[] | ((1 | select(false)) as $w | $w)))", NO_A),
    (r#"del(.a, (.e[] | ((1 | select(true)) as $w | {"k": $w} | .k)))"#, NO_A),
    (r#"del(line, .a, (.e[] | ("x\(.)" // .b)))"#, KEPT),
    (r#""q" as $v | del(line, .a, (.e[] | (false // $v)))"#, KEPT),
    (r#"{"k": 1} as $v | del(line, .a, (.e[] | (false // $v)))"#, KEPT),
    // Direct walker binary ops with empty left operand fall back to `right`'s slot/parent.
    (".b as $v | del(.a, (.e[] | 1 | (select(false) or $v)))", r#"{"e":[],"o":{},"c":[1,2]}"#),
    (".b as $v | del(.a, (.e[] | 1 | (select(false) == $v)))", r#"{"e":[],"o":{},"c":[1,2]}"#),
    (".b as $v | del(.a, (.e[] | 1 | (select(false) + $v)))", r#"{"e":[],"o":{},"c":[1,2]}"#),
    (r#"del(.a, (.e[] | {"b": 1} | (select(false) + .b)))"#, NO_A),
    (r#"del(.a, (.e[] | {"b": 1} | ((. | select(false)) or .b)))"#, NO_A),
    (".b as $v | del(line, .a, (.e[] | 1 | (select(false) and $v)))", KEPT),
    (".b as $v | del(line, .a, (.e[] | ((1 | select(false)) or $v)))", NO_A),
    ("del(line, .a, (.e[] | 1 | (. + 1)))", KEPT),
    ("del(line, .a, (.e[] | 1 | (. == 1)))", KEPT),
    ("del(line, .a, (.e[] | 1 | (. or false)))", KEPT),
    ("del(line, .a, (.e[] | 1 | (select(false) == 1)))", KEPT),
    // Binary ops with `key` after an empty stage (empty-left vs empty-right).
    ("del(line, .a, (.e[] | (3 == key)))", KEPT),
    ("del(line, .a, (.e[] | (3 == key) | tostring))", KEPT),
    ("del(line, .a, (.e[] | (key == 3)))", NO_A),
    ("del(line, .a, (.e[] | (1 + key)))", NO_A),
    ("del(line, .a, (.e[] | (key + 1)))", NO_A),
    ("del(line, .a, (.e[] | (3 or key)))", KEPT),
    ("del(line, .a, (.e[] | (key or 3)))", NO_A),
    ("del(line, .a, (.e[] | (3 == 3) | tostring))", KEPT),
    ("del(line, .a, [1])", KEPT),
    ("del(line, .a, (. | [.]))", KEPT),
    (r#""q" as $v | del(line, .a, ($v | [.]))"#, KEPT),
    ("del(line, .a, (.e[] | [1]))", KEPT),
    ("del(line, .a, (.e[] | [1] | select(false)))", NO_A),
    // Empty-context `IndexExpr` (dotless and dotted) and `SliceExpr` targets.
    (r#"del(.a, (.e[] | (false // ({"a": 1} + {"k": 2})["k" + ""])))"#, NO_A),
    (r#"del(.a, (.e[] | (false // ({"a": 1} + {"k": 2})["k" + ""]?)))"#, NO_A),
    (r#"del(.a, (.e[] | (false // ({"a": 1} + {"k": 2}).["k" + ""])))"#, NO_A),
    (r#"del(.a, (.e[] | ({"a": 1} + {"k": 2})["k" + ""]))"#, NO_A),
    (r#"del(.a, (.e[] | ({"a": 1} + {"k": 2}).["k" + ""]))"#, NO_A),
    (r#"del(.a, (.e[] | ({"a": 1} + {"k": 2})["k" + ""] | parent))"#, KEPT),
    (r#"del(.a, (.e[] | ({"a": 1} + {"k": 2})["k" + ""]? | parent))"#, KEPT),
    (r#"del(.a, (.e[] | (false // ({"a": 1} + {"k": 2})["k" + ""] | parent)))"#, KEPT),
    ("del(.a, (.e[] | ([1, 2] + [3])[0:1 + 0]))", KEPT),
    ("del(.a, (.e[] | ([1, 2] + [3])[0:1 + 0][0]))", NO_A),
    ("del(.a, (.e[] | (false // ([1, 2] + [3])[0:1 + 0])))", KEPT),
    ("del(.a, (.e[] | (false // ([1, 2] + [3])[0:1 + 0]?)))", KEPT),
    ("del(line, .a, (.e[] | (false // ([1, 2] + [3])[0:1 + 0])))", KEPT),
    ("del(line, .a, (.e[] | (false // ([1, 2] + [3])[0:1 + 0]?)))", KEPT),
    ("[1, 2] as $v | del(.a, (.e[] | ($v + [3])[0:1 + 0]))", KEPT),
    ("[1, 2] as $v | del(.a, (.e[] | (false // $v[0:1 + 0])))", KEPT),
    ("[1, 2] as $v | del(line, .a, (.e[] | (false // $v[0:1 + 0])))", KEPT),
    // String interpolation over non-empty nodes and in-place padding inside `del()`.
    (r#"del(.a, (.c[] | "x\(.)"))"#, KEPT),
    (r#"del(.a, (.c[0] | "x\(.)"), .b)"#, NO_B),
    (r#"del(.a, (.c[0] | "x\(.)" | parent))"#, NO_A),
    (r#"del(.a, "x\(.c[5])")"#, r#"{"a":1,"e":[],"o":{},"c":[1,2,null,null,null,null],"b":2}"#),
    (r#"del(.a, (.e[] | "x\(.c[5])"))"#, KEPT),
    (r#"del(.a, ("x\(.missing)" | select(. == "x")))"#, KEPT),
    (r#"del(.a, ("x\(.missing)" | select(. == "xnull")))"#, NO_A),
    (r#"del(.a, (.e[] | "x\(.missing)" | select(. == "x")))"#, KEPT),
    (r#"del(.a, (.e[] | "x\(.missing)" | select(. == "xnull")))"#, NO_A),
];

#[test]
fn test_del_stops_at_a_once_answered_tail_after_an_empty_stage_8267() -> Result<()> {
    for (filter, expected) in ROWS {
        let (stdout, code) = run(&["yq", "-o=json", "-I0", filter], MAP)?;
        assert_eq!(
            (stdout.as_str(), code),
            (&*format!("{expected}\n"), 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Remainder #2: a comma inside another pipe (direct walker and fallback `line` route), including
/// missing parent, non-empty inner list, fan-out prefix, nested sub-pipes, and raising tails.
#[test]
fn test_del_comma_inside_pipe_8267() -> Result<()> {
    let top_doc = "top:\n  a: 1\n  e: []\n  c: [1, 2]\nb: 2\n";
    let top_nonempty = "top:\n  a: 1\n  e: [9]\n  c: [1, 2]\nb: 2\n";
    let top_missing = "b: 2\n";
    let items_doc = "items:\n  - a: 1\n    e: []\n  - a: 2\n    e: []\nb: 9\n";
    let nested_doc = "top:\n  sub:\n    a: 1\n    e: []\nb: 2\n";

    let kept_top = r#"{"top":{"a":1,"e":[],"c":[1,2]},"b":2}"#;
    let no_top_a = r#"{"top":{"e":[],"c":[1,2]},"b":2}"#;
    let no_top_b = r#"{"top":{"a":1,"e":[],"c":[1,2]}}"#;

    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (top_doc, "del(.top | (.a, (.e[] | 1)))", kept_top),
        (top_nonempty, "del(.top | (.a, (.e[] | 1)))", r#"{"top":{"a":1,"e":[9],"c":[1,2]},"b":2}"#),
        (top_missing, "del(.top | (.a, (.e[] | 1)))", r#"{"b":2}"#),
        (top_missing, "del(.b, (.top | (.a, (.e[] | 1))))", r#"{"b":2}"#),
        (top_missing, "del((.top | (.a, (.e[] | 1))), .b)", "{}"),
        (top_doc, r#"del(.top | (.a, (.e[] | "x\(.)")))"#, kept_top),
        (top_nonempty, r#"del(.top | (.a, (.e[] | "x\(.)")))"#, r#"{"top":{"a":1,"e":[9],"c":[1,2]},"b":2}"#),
        (top_missing, r#"del(.b, (.top | (.a, (.e[] | "x\(.)"))))"#, r#"{"b":2}"#),
        (top_doc, "del(.top | (.a, (.e[] | 1 | select(true))))", kept_top),
        (top_doc, "del(.top | (.a, (.e[] | 1 | select(false))))", no_top_a),
        (top_doc, r#""q" as $v | del(.top | (.a, (.e[] | $v)))"#, kept_top),
        (top_doc, ".b as $v | del(.top | (.a, (.e[] | $v)))", r#"{"top":{"e":[],"c":[1,2]}}"#),
        (top_doc, "del(.top | (.a, (.e[] | $v)))", no_top_a),
        (top_doc, "del((.top | (.a, (.e[] | 1))), .b)", no_top_b),
        (top_doc, r#"del((.top | (.a, (.e[] | "x\(.)"))), .b)"#, no_top_b),
        (top_doc, r#"del(.b, (.top | (.a, (.e[] | "x\(.)"))))"#, kept_top),
        (top_doc, r#"del(.top | (.a, (.e[] | "x\(.)"), .c[0]))"#, r#"{"top":{"a":1,"e":[],"c":[2]},"b":2}"#),
        (top_doc, "del(.top | (.a, (.e[] | 1 + 1 | tostring)))", kept_top),
        (top_doc, r#"del(.top | (.a, (.e[] | ("x\(.)" // .c[0]))))"#, kept_top),
        // Fallback route (`line`) distributing comma inside pipe.
        (top_doc, "del(line, (.top | (.a, (.e[] | 1))))", kept_top),
        (top_doc, "del(line, .b, (.top | (.a, (.e[] | 1))))", kept_top),
        (top_doc, "del(line, (.top | (.a, (.e[] | 1))), .b)", no_top_b),
        (top_doc, "del(line, (.top | (.a, (.e[] | 1 + 1 | tostring))))", kept_top),
        (top_doc, "del(line, (.top | (.a, (.e[] | 1 | select(false)))))", no_top_a),
        (top_doc, "del(.top | (line, .a, (.e[] | 1)))", kept_top),
        (top_doc, "del(.b, (.top | (line, .a, (.e[] | 1))))", kept_top),
        (top_missing, "del(.top | (line, .a, (.e[] | 1)))", r#"{"b":2}"#),
        (top_missing, "del(.b, (.top | (line, .a, (.e[] | 1))))", r#"{"b":2}"#),
        (top_doc, "del(.top | ((.e[] | 1), line))", r#"{"b":2}"#),
        (top_doc, "del(.top | ((.e[] | 1), .a, line))", r#"{"b":2}"#),
        (nested_doc, "del(.top | (.sub | (.a, (.e[] | 1))))", r#"{"top":{"sub":{"a":1,"e":[]}},"b":2}"#),
        (nested_doc, "del(line, (.top | (.sub | (.a, (.e[] | 1)))))", r#"{"top":{"sub":{"a":1,"e":[]}},"b":2}"#),
        // Fan-out prefix before comma inside pipe.
        (items_doc, "del(.items[] | (.a, (.e[] | 1)))", r#"{"items":[{"a":1,"e":[]},{"a":2,"e":[]}],"b":9}"#),
        (items_doc, r#"del(.items[] | (.a, (.e[] | "x\(.)")))"#, r#"{"items":[{"a":1,"e":[]},{"a":2,"e":[]}],"b":9}"#),
        (items_doc, "del(.b, (.items[] | ((.e[] | 1), .a)))", r#"{"items":[{"e":[]},{"e":[]}],"b":9}"#),
    ];

    for (doc, filter, expected) in rows {
        let (stdout, code) = run(&["yq", "-o=json", "-I0", filter], doc)?;
        assert_eq!(
            (stdout.as_str(), code),
            (&*format!("{expected}\n"), 0),
            "{filter}"
        );
    }

    // Raising trailing stage inside a comma-in-pipe, after a once-answered stage, or in dotted
    // `IndexExpr` / `SliceExpr` bounds over an empty context propagates.
    for (doc, filter) in [
        (top_doc, r#"del(.top | (.a, (.e[] | error("boom"))))"#),
        (MAP, r#"del(.a, (.e[] | 1 | error("boom")))"#),
        (MAP, r#"del(.a, (.e[] | "x\(.)" | error("boom")))"#),
        (MAP, r#"del(.a, (.e[] | (false // error("boom"))))"#),
        (
            MAP,
            r#"del(.a, (.e[] | ({"a": 1} + {"k": 2}).[error("boom")]))"#,
        ),
        (MAP, r#"del(.a, (.e[] | ([1, 2] + [3])[error("boom"):1]))"#),
    ] {
        let (stdout, code) = run(&["yq", "-o=json", "-I0", filter], doc)?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
    }

    // Stored `null` with comma inside pipe vivifies `n: []` and stops at `1` on the direct walker,
    // and beside a `line` of the document root, which the same walker answers (#9131).
    let null_doc = "b: 2\nn: null\n";
    let (stdout, code) = run(
        &["yq", "-o=json", "-I0", "del(.b, (.n[] | (.a, 1)))"],
        null_doc,
    )?;
    assert_eq!((stdout.as_str(), code), ("{\"b\":2,\"n\":[]}\n", 0));
    let (stdout, code) = run(
        &["yq", "-o=json", "-I0", "del(line, .b, (.n[] | (.a, 1)))"],
        null_doc,
    )?;
    assert_eq!((stdout.as_str(), code), ("{\"b\":2,\"n\":[]}\n", 0));

    // Nested document container variable after empty stage: `$v` deletes `.x`, `$v | .sub` does not.
    let nested_var_doc = "x:\n  sub: 10\na: 1\ne: []\nb: 2\n";
    for (filter, expected) in [
        (".x as $v | del(.a, (.e[] | $v))", r#"{"e":[],"b":2}"#),
        (
            ".x as $v | del(.a, (.e[] | $v | .sub))",
            r#"{"x":{"sub":10},"e":[],"b":2}"#,
        ),
        (
            ".x as $v | del(.a, (.e[] | $v.sub))",
            r#"{"x":{"sub":10},"e":[],"b":2}"#,
        ),
    ] {
        let (stdout, code) = run(&["yq", "-o=json", "-I0", filter], nested_var_doc)?;
        assert_eq!(
            (stdout.as_str(), code),
            (&*format!("{expected}\n"), 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Per document, and over `--eval-all`'s list: `.e` is empty in the first document only.
#[test]
fn test_del_stop_is_per_document_8267() -> Result<()> {
    let two = "a: 1\ne: []\nb: 2\n---\na: 10\ne: [1]\nb: 20\n";
    let two_top = "top:\n  a: 1\n  e: []\nb: 2\n---\ntop:\n  a: 10\n  e: [1]\nb: 20\n";
    for mode in [&[][..], &["ea"][..]] {
        for (doc, filter, want) in [
            (
                two,
                "del(.a, (.e[] | 1 | select(true)))",
                "{\"a\":1,\"e\":[],\"b\":2}\n{\"a\":10,\"e\":[1],\"b\":20}\n",
            ),
            (
                two,
                "del(.a, (.e[] | 1 + 1 | tostring))",
                "{\"a\":1,\"e\":[],\"b\":2}\n{\"a\":10,\"e\":[1],\"b\":20}\n",
            ),
            (
                two,
                r#"del(.a, (.e[] | ("x\(.)" // .b)))"#,
                "{\"a\":1,\"e\":[],\"b\":2}\n{\"a\":10,\"e\":[1],\"b\":20}\n",
            ),
            (
                two_top,
                r#"del(.top | (.a, (.e[] | "x\(.)")))"#,
                "{\"top\":{\"a\":1,\"e\":[]},\"b\":2}\n{\"top\":{\"a\":10,\"e\":[1]},\"b\":20}\n",
            ),
        ] {
            let mut args = vec!["yq"];
            args.extend_from_slice(mode);
            args.extend_from_slice(&["-o=json", "-I0", filter]);
            let (stdout, code) = run(&args, doc)?;
            assert_eq!((stdout.as_str(), code), (want, 0), "{mode:?} {filter}");
        }
    }
    Ok(())
}

/// `-i` keeps `.a` in the file, byte for byte as yq writes it.
#[test]
fn test_del_stop_in_place_keeps_the_file_8267() -> Result<()> {
    for filter in [
        "del(.a, (.e[] | 1 + 1), .b)",
        r#""q" as $v | del(.a, (.e[] | $v), .b)"#,
        "del(.a, (.e[] | 1 + 1 | tostring), .b)",
        r#"del(.a, (.e[] | ("x\(.)" // .b)), .b)"#,
    ] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{MAP}")?;
        let path = file.path().to_str().expect("utf-8 temp path");
        let (_, code) = run(&["yq", "-i", filter, path], "")?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(
            std::fs::read_to_string(file.path())?,
            "a: 1\ne: []\no: {}\nc: [1, 2]\n",
            "{filter}"
        );
    }
    Ok(())
}

/// `succinctly jq` is unchanged: jq's pipe yields nothing after an empty stage, so `.a`/`.top.a` go.
#[test]
fn test_jq_del_unchanged_8267() -> Result<()> {
    let json = r#"{"a":1,"e":[],"b":2,"top":{"a":1,"e":[]}}"#;
    for (filter, expected) in [
        (
            r#"del(.a, (.e[] | "x\(.)"))"#,
            r#"{"e":[],"b":2,"top":{"a":1,"e":[]}}"#,
        ),
        (
            r#""q" as $v | del(.a, (.e[] | $v))"#,
            r#"{"e":[],"b":2,"top":{"a":1,"e":[]}}"#,
        ),
        (
            "del(.top | (.a, (.e[] | 1)))",
            r#"{"a":1,"e":[],"b":2,"top":{"e":[]}}"#,
        ),
        (
            r#"del(.top | (.a, (.e[] | "x\(.)")))"#,
            r#"{"a":1,"e":[],"b":2,"top":{"e":[]}}"#,
        ),
        (
            "del(.a, (.e[] | 1 + 1 | tostring))",
            r#"{"e":[],"b":2,"top":{"a":1,"e":[]}}"#,
        ),
        (
            r#"del(.a, (.e[] | ("x\(.)" // .b)))"#,
            r#"{"e":[],"b":2,"top":{"a":1,"e":[]}}"#,
        ),
        (
            "del(.a, (.e[] | . as $x | $x))",
            r#"{"e":[],"b":2,"top":{"a":1,"e":[]}}"#,
        ),
    ] {
        let (stdout, code) = run(&["jq", "-c", filter], json)?;
        assert_eq!(
            (stdout.as_str(), code),
            (&*format!("{expected}\n"), 0),
            "{filter}"
        );
    }
    Ok(())
}

/// A list with a genuinely unadmitted mutating target (`flatten`) beside a once-answered stop, or
/// an operator over `key`, refuses loudly rather than silently mis-ordering or inserting a bogus
/// stop.
#[test]
fn test_del_keeps_the_refusal_beside_a_new_stop_8267() -> Result<()> {
    for filter in [
        r#"del(.a, (.e[] | "x\(.)"), (.c | flatten))"#,
        "del(line, .a, (.c[] | (key == 3)))",
        "del(line, .a, (.c[] | (1 + key)))",
    ] {
        let (stdout, code) = run(&["yq", "-o=json", "-I0", filter], MAP)?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}

/// A bare `line` beside these targets sent the whole list to a route that refused it. It reads the
/// document root, which the ordered walk answers since #9131, so the list gives yq's answer.
#[test]
fn test_del_of_the_input_s_line_beside_a_new_stop_8267() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("del(line, .a, (.e[] | [1] | .[0]))", r#"{"e":[],"o":{},"c":[1,2],"b":2}"#),
        (r#"del(line, .a, (.e[] | {"b": 1} | (.b + 1)))"#, r#"{"e":[],"o":{},"c":[1,2],"b":2}"#),
        (r#"{"k": 1} as $v | del(line, .a, (.e[] | (false // $v.k)))"#, r#"{"e":[],"o":{},"c":[1,2],"b":2}"#),
        (".b as $v | del(line, .a, (.e[] | 1 | (select(false) or $v)))", r#"{"e":[],"o":{},"c":[1,2]}"#),
        (".b as $v | del(line, .a, (.e[] | 1 | (select(false) == $v)))", r#"{"e":[],"o":{},"c":[1,2]}"#),
        (".b as $v | del(line, .a, (.e[] | 1 | (select(false) + $v)))", r#"{"e":[],"o":{},"c":[1,2]}"#),
        (".b as $v | del(line, .a, (.e[] | 1 | ((1 | select(false)) or $v)))", r#"{"e":[],"o":{},"c":[1,2]}"#),
        (r#"del(line, .a, (.e[] | {"b": 1} | (select(false) + .b)))"#, r#"{"e":[],"o":{},"c":[1,2],"b":2}"#),
        (r#"del(line, .a, (.e[] | {"b": 1} | ((. | select(false)) or .b)))"#, r#"{"e":[],"o":{},"c":[1,2],"b":2}"#),
        (r#"del(line, .a, (.e[] | {"b": 1} | ((. | select(false)) == .b)))"#, r#"{"e":[],"o":{},"c":[1,2],"b":2}"#),
        (r#"del(line, .a, (.e[] | {"b": 1} | ((. | select(false)) != .b)))"#, r#"{"e":[],"o":{},"c":[1,2],"b":2}"#),
        ("del(line, .a, (.c[] | [.]), (.e[] | 1 | tostring | select(false)))", r#"{"e":[],"o":{},"c":[],"b":2}"#),
        (r#"del(line, .a, (.e[] | "x\(.)"), (.c[] | [.]))"#, r#"{"a":1,"e":[],"o":{},"c":[],"b":2}"#),
        ("del(line, .a, (.c[] | [1]))", r#"{"e":[],"o":{},"c":[],"b":2}"#),
        ("del(line, .a, (.c[] | []))", r#"{"e":[],"o":{},"c":[],"b":2}"#),
        (".b as $v | del(line, .a, ($v | [.]))", r#"{"e":[],"o":{},"c":[1,2]}"#),
        ("([1, 2][0]) as $v | del(line, .a, ($v | [.]))", r#"{"e":[],"o":{},"c":[1,2],"b":2}"#),
        (".b as $v | del(line, .a, (.e[] | 1 | (false // ($v | [.]))))", r#"{"e":[],"o":{},"c":[1,2]}"#),
        (r#"del(line, .a, (.e[] | (false // ({"a": 1} + {"k": 2})["k" + ""])))"#, r#"{"e":[],"o":{},"c":[1,2],"b":2}"#),
        (r#"del(line, .a, (.e[] | (false // ({"a": 1} + {"k": 2})["k" + ""]?)))"#, r#"{"e":[],"o":{},"c":[1,2],"b":2}"#),
        (r#"del(line, .a, (.e[] | (false // ({"a": 1} + {"k": 2}).["k" + ""])))"#, r#"{"e":[],"o":{},"c":[1,2],"b":2}"#),
    ];
    for (filter, expected) in rows {
        let (stdout, code) = run(&["yq", "-o=json", "-I0", filter], MAP)?;
        assert_eq!((stdout.trim_end(), code), (*expected, 0), "{filter}");
    }
    Ok(())
}
