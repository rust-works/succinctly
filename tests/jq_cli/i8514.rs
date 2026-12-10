//! #8514: more shapes around a shared value (after #8468/#8508) that still went through the
//! re-index bridge and timed out or OOMed at N = 30 while jq 1.7.1 answers immediately:
//!
//! 1. `limit` count that is a builtin (`nan`, `-nan`, `infinite`, `-infinite`, `length`);
//! 2. `Element::Comma` early-decline when an earlier operand raises, breaks, or stops before a
//!    later operand that declines at once;
//! 3. computed `error` messages and self-contained `try ... catch` handlers (`"h:" + .`,
//!    `"outer:" + .`, `if`, `as $x | ...`, `reduce`/`foreach`);
//! 4. `any(gen; cond)` / `all(gen; cond)` and `//` over a path generator;
//! 5. `label`/`break` around `select`, `if`, `as`, `{x: (1, break $a)}`, `reduce`/`foreach`, and
//!    `(1, break $x)?`;
//! 6. non-recursive `def` around shapes the door reads;
//! 7. `del` of a raising `?` path or `.[]?`, non-static `|=`/`=`, and `with_entries(.)`.
//!
//! Every expected answer below was captured live from `/usr/bin/jq` (1.7.1, macOS arm64).

use anyhow::Result;

use super::i8310::Row;
use super::i8448::check_all_within;

/// The two states every row at depth reads: folds whose steps share their subtrees, so their text
/// doubles every step while their trees grow by a node or two.
const FOLDS: [&str; 2] = [
    "reduce range(30) as $i (0; [., 1] | [.[0:2], .[0:1]])",
    "reduce range(30) as $_ (0; [., .])",
];

/// Every issue #8514 shape (plus comment 1) at N = 30, after both [`FOLDS`] (except
/// `del(.[0][1][0].q?)`, which raises on fold 0 and returns the whole tree on fold 1, where
/// `| length` checks it). Each run is held to [`super::i8448`]'s deadline across plain, `def`,
/// and path-mode routes.
#[test]
fn shared_value_shapes_answer_at_depth_8514() -> Result<()> {
    const BOTH_FOLDS: &[(&str, &str, &str, i32)] = &[
        // 1. `limit` count that is a builtin, not a literal.
        ("[limit(nan; 1,2)]", "[1,2]\n", "", 0),
        ("[limit(-nan; 1,2)]", "[1,2]\n", "", 0),
        ("[limit(infinite; 1,2)]", "[1,2]\n", "", 0),
        ("[limit(-infinite; 1,2)]", "[1,2]\n", "", 0),
        ("[limit(length; path(..))]", "[[],[0]]\n", "", 0),
        // 2. `Element::Comma` early-decline (comment 1).
        (
            "try (path(.[0].a), length) catch .",
            "\"Cannot index array with string \\\"a\\\"\"\n",
            "",
            0,
        ),
        ("[(path(.[0].a), length)?]", "[]\n", "", 0),
        (
            "[label $a | path(.[0]), break $a, length]",
            "[[0]]\n",
            "",
            0,
        ),
        (
            "try ([path(.[0].a)], length) catch .",
            "\"Cannot index array with string \\\"a\\\"\"\n",
            "",
            0,
        ),
        ("[label $a | 1, break $a, (.[0] + 1)]", "[1]\n", "", 0),
        // 3. Computed `error` message and `try`/`catch` handlers.
        (
            "try [try path(.[0].a) catch error(\"h:\" + .)] catch .",
            "\"h:Cannot index array with string \\\"a\\\"\"\n",
            "",
            0,
        ),
        (
            "try ((try path(..) catch \"c\") | error(\"x\")) catch (\"outer:\"+.)",
            "\"outer:x\"\n",
            "",
            0,
        ),
        (
            "try error(\"a\") catch (if . == \"a\" then \"yes\" else \"no\" end)",
            "\"yes\"\n",
            "",
            0,
        ),
        (
            "try error(\"a\") catch (. as $x | \"got:\" + $x)",
            "\"got:a\"\n",
            "",
            0,
        ),
        (
            "try path(.[0].a) catch (if type == \"string\" then \"str\" else \"other\" end)",
            "\"str\"\n",
            "",
            0,
        ),
        (
            "try path(.[0].a) catch (. as $x | error(\"e:\" + $x))",
            "",
            "jq: error (at <unknown>): e:Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "try (reduce (1,2) as $x (0; error(\"r\"))) catch .",
            "\"r\"\n",
            "",
            0,
        ),
        (
            "try (foreach (1,2) as $x (0; .+$x; if . > 1 then error(\"f\") else . end)) catch .",
            "1\n\"f\"\n",
            "",
            0,
        ),
        // 4. `any`/`all` with a condition, and `//` over a path generator.
        ("any(path(..); length > 2)", "true\n", "", 0),
        ("all(path(..); length < 9)", "false\n", "", 0),
        (
            "any(path(..); error(\"c\"))",
            "",
            "jq: error (at <unknown>): c\n",
            5,
        ),
        ("first(path(..)) // 1", "[]\n", "", 0),
        // 5. `label` whose body holds a stage the door could not read.
        (
            "[label $a | path(..) | select(length > 0) | ., break $a]",
            "[[0]]\n",
            "",
            0,
        ),
        (
            "[label $a | path(..) | if length > 0 then break $a else . end]",
            "[[]]\n",
            "",
            0,
        ),
        (
            "[label $a | path(..) as $p | $p, break $a]",
            "[[]]\n",
            "",
            0,
        ),
        ("[label $a | {x: (1, break $a)}]", "[{\"x\":1}]\n", "", 0),
        (
            "[label $a | reduce (1, break $a) as $x (0; .+$x)]",
            "[]\n",
            "",
            0,
        ),
        (
            "[label $a | foreach (1, break $a) as $x (0; .+$x)]",
            "[1]\n",
            "",
            0,
        ),
        ("[label $x | (1, break $x)?]", "[1]\n", "", 0),
        // 6. `def` around a shape the door reads.
        ("def f: error(\"x\"); try f catch .", "\"x\"\n", "", 0),
        ("[label $a | def f: break $a; 1, f, 2]", "[1]\n", "", 0),
        ("def f: label $a | 1, break $a; [f, f]", "[1,1]\n", "", 0),
        ("[limit(1; def f: path(..); f)]", "[[]]\n", "", 0),
        ("def lim($n): limit($n; 1,2,3); [lim(2)]", "[1,2]\n", "", 0),
        (
            "def lim($n): limit($n; path(..)); [lim(length)]",
            "[[],[0]]\n",
            "",
            0,
        ),
        ("def g: first(path(..)); [g]", "[[]]\n", "", 0),
        // 7. `del` and assignment of a `?` path, and `with_entries`.
        (
            "del(.a.b?)",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (
            "del(.c.x?)",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"c\"\n",
            5,
        ),
        (
            "del(.d.x?)",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"d\"\n",
            5,
        ),
        ("del(.[]?)", "[]\n", "", 0),
        (
            "(first(.a, .b)) |= 5",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        ("try ((.[]?, .a?) = 9) catch .", "[9,9]\n", "", 0),
        (
            "with_entries(.)",
            "",
            "jq: error (at <unknown>): Cannot use number (0) as object key\n",
            5,
        ),
    ];
    let mut programs: Vec<(String, &str, &str, i32)> = FOLDS
        .iter()
        .flat_map(|fold| {
            BOTH_FOLDS
                .iter()
                .map(move |&(tail, out, err, code)| (format!("{fold} | {tail}"), out, err, code))
        })
        .collect();
    // Fold 0 has a scalar at `.[0][1]` so `del(.[0][1][0].q?)` raises; fold 1 has an array there
    // so `.q?` resolves to no path and hands back the 2-element root.
    programs.push((
        format!("{} | del(.[0][1][0].q?)", FOLDS[0]),
        "",
        "jq: error (at <unknown>): Cannot index number with number\n",
        5,
    ));
    programs.push((
        format!("{} | del(.[0][1][0].q?) | length", FOLDS[1]),
        "2\n",
        "",
        0,
    ));
    let rows: Vec<Row<'_>> = programs
        .iter()
        .map(|(program, out, err, code)| (program.as_str(), "", *out, *err, *code))
        .collect();
    check_all_within(&rows)
}

/// Fidelity guard over small values (arrays, objects, strings) exercising every new door arm and
/// decline boundary against live `/usr/bin/jq` 1.7.1 outputs.
#[test]
fn shared_value_shapes_read_as_jq_8514() -> Result<()> {
    const ARR: &str = "reduce range(1) as $_ ([1,[2,3],{\"a\":[4]}]; .)";
    const OBJ: &str = "reduce range(1) as $_ ({\"a\":1,\"b\":2}; .)";
    const STR: &str = "reduce range(1) as $_ (\"abc\"; .)";
    const CASES: &[(&str, &str, &str, &str, i32)] = &[
        // Family 1
        (ARR, "[limit(nan; 1,2)]", "[1,2]\n", "", 0),
        (ARR, "[limit(-nan; 1,2)]", "[1,2]\n", "", 0),
        (ARR, "[limit(infinite; 1,2)]", "[1,2]\n", "", 0),
        (ARR, "[limit(-infinite; 1,2)]", "[1,2]\n", "", 0),
        (ARR, "[limit(length; path(..))]", "[[],[0],[1]]\n", "", 0),
        (
            ARR,
            "[limit(-\"a\"; 1,2)]",
            "",
            "jq: error (at <unknown>): string (\"a\") cannot be negated\n",
            5,
        ),
        (OBJ, "[limit(length; path(..))]", "[[],[\"a\"]]\n", "", 0),
        (STR, "[limit(length; 1,2,3,4)]", "[1,2,3]\n", "", 0),
        // Family 2
        (
            ARR,
            "try (path(.[1].a), length) catch .",
            "\"Cannot index array with string \\\"a\\\"\"\n",
            "",
            0,
        ),
        (
            ARR,
            "try (path(.[1].a), (.[0] + 1)) catch .",
            "\"Cannot index array with string \\\"a\\\"\"\n",
            "",
            0,
        ),
        (ARR, "[(path(.[1].a), (.[0] + 1))?]", "[]\n", "", 0),
        (
            ARR,
            "[label $a | path(.[0]), break $a, (.[0] + 1)]",
            "[[0]]\n",
            "",
            0,
        ),
        (
            ARR,
            "[label $a | (1, break $a), (.[0] + 1)]",
            "[1]\n",
            "",
            0,
        ),
        (ARR, "first(path(..), (.[0] + 1))", "[]\n", "", 0),
        (ARR, "[limit(1; path(..), (.[0] + 1))]", "[[]]\n", "", 0),
        (ARR, "[(path(.[0]), (.[0] + 1)) | .]", "[[0],2]\n", "", 0),
        (
            ARR,
            "try (error(\"x\"), (.[0] + 1)) catch .",
            "\"x\"\n",
            "",
            0,
        ),
        // Family 3
        (
            ARR,
            "try [try path(.[1].a) catch error(\"h:\" + .)] catch .",
            "\"h:Cannot index array with string \\\"a\\\"\"\n",
            "",
            0,
        ),
        (
            ARR,
            "try ((try path(..) catch \"c\") | error(\"x\")) catch (\"outer:\" + .)",
            "\"outer:x\"\n",
            "",
            0,
        ),
        (
            ARR,
            "try path(.[1].a) catch (if type == \"string\" then \"str\" else \"other\" end)",
            "\"str\"\n",
            "",
            0,
        ),
        (
            ARR,
            "try path(.[1].a) catch (. as $x | error(\"e:\" + $x))",
            "",
            "jq: error (at <unknown>): e:Cannot index array with string \"a\"\n",
            5,
        ),
        (
            ARR,
            "[try [path(.[1].a)] catch (., \"more\")]",
            "[\"Cannot index array with string \\\"a\\\"\",\"more\"]\n",
            "",
            0,
        ),
        (
            ARR,
            "try (reduce (1,2) as $x (0; error(\"r\"))) catch .",
            "\"r\"\n",
            "",
            0,
        ),
        (
            ARR,
            "try (foreach (1,2) as $x (0; .+$x; if . > 1 then error(\"f\") else . end)) catch .",
            "1\n\"f\"\n",
            "",
            0,
        ),
        (
            ARR,
            "try (path(.[0]), error(\"a\" + \"b\")) catch .",
            "[0]\n\"ab\"\n",
            "",
            0,
        ),
        (
            ARR,
            "try (path(..) | error(\"e:\" + (length | tostring))) catch .",
            "\"e:0\"\n",
            "",
            0,
        ),
        (STR, "try [error(\"e:\" + .)] catch .", "\"e:abc\"\n", "", 0),
        (
            ARR,
            "[label $a | try path(.[1].a) catch break $a]",
            "[]\n",
            "",
            0,
        ),
        // Family 4
        (ARR, "any(path(..); length > 2)", "true\n", "", 0),
        (ARR, "any(path(..); length > 99)", "false\n", "", 0),
        (ARR, "all(path(..); length < 9)", "true\n", "", 0),
        (ARR, "all(path(..); length < 2)", "false\n", "", 0),
        (
            ARR,
            "any(path(..); error(\"c\"))",
            "",
            "jq: error (at <unknown>): c\n",
            5,
        ),
        (
            ARR,
            "all(path(..); error(\"c\"))",
            "",
            "jq: error (at <unknown>): c\n",
            5,
        ),
        (ARR, "[label $a | any(path(..); break $a)]", "[]\n", "", 0),
        (ARR, "first(path(..)) // 1", "[]\n", "", 0),
        (ARR, "(false, null) // 1", "1\n", "", 0),
        (ARR, "empty // path(.[0])", "[0]\n", "", 0),
        (ARR, "[(false, null, 1, false, 2) // 99]", "[1,2]\n", "", 0),
        (ARR, "first((1, 2) // 99)", "1\n", "", 0),
        // Family 5
        (
            ARR,
            "[label $a | path(..) | select(length > 0) | ., break $a]",
            "[[0]]\n",
            "",
            0,
        ),
        (
            ARR,
            "[label $a | path(..) | select(length > 0) | map(. + 1) | ., break $a]",
            "[[1]]\n",
            "",
            0,
        ),
        (
            ARR,
            "[label $a | path(..) | if length > 0 then break $a else . end]",
            "[[]]\n",
            "",
            0,
        ),
        (
            ARR,
            "[label $a | path(..) | if (false, true) then break $a else . end]",
            "[[]]\n",
            "",
            0,
        ),
        (
            ARR,
            "[label $a | path(..) as $p | $p, break $a]",
            "[[]]\n",
            "",
            0,
        ),
        (
            ARR,
            "[label $a | {x: (1, break $a)}]",
            "[{\"x\":1}]\n",
            "",
            0,
        ),
        (
            ARR,
            "[label $a | reduce (1, break $a) as $x (0; .+$x)]",
            "[]\n",
            "",
            0,
        ),
        (
            ARR,
            "[label $a | foreach (1, break $a) as $x (0; .+$x)]",
            "[1]\n",
            "",
            0,
        ),
        (ARR, "[label $x | (1, break $x)?]", "[1]\n", "", 0),
        (
            ARR,
            "[label $x | (path(.[0]), break $x)?]",
            "[[0]]\n",
            "",
            0,
        ),
        (
            ARR,
            "[label $x | try (1, break $x) catch \"c\", 2]",
            "[1,\"c\",2]\n",
            "",
            0,
        ),
        // Family 6
        (ARR, "def f: error(\"x\"); try f catch .", "\"x\"\n", "", 0),
        (ARR, "[label $a | def f: break $a; 1, f, 2]", "[1]\n", "", 0),
        (
            ARR,
            "def f: label $a | 1, break $a; [f, f]",
            "[1,1]\n",
            "",
            0,
        ),
        (ARR, "[limit(1; def f: path(..); f)]", "[[]]\n", "", 0),
        (
            ARR,
            "def lim($n): limit($n; 1,2,3); [lim(2)]",
            "[1,2]\n",
            "",
            0,
        ),
        (
            ARR,
            "def lim($n): limit($n; path(..)); [lim(2)]",
            "[[],[0]]\n",
            "",
            0,
        ),
        (
            ARR,
            "def lim($n): limit($n; path(..)); [lim(length)]",
            "[[],[0],[1]]\n",
            "",
            0,
        ),
        (ARR, "def g: first(path(..)); [g]", "[[]]\n", "", 0),
        // Family 7
        (
            ARR,
            "del(.a.b?)",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (ARR, "del(.[1].a?) | length", "3\n", "", 0),
        (ARR, "del(.[2].a?)", "[1,[2,3],{}]\n", "", 0),
        (ARR, "[del(.[2].a?)]", "[[1,[2,3],{}]]\n", "", 0),
        (OBJ, "del(.a?)", "{\"b\":2}\n", "", 0),
        (ARR, "del(.[]?)", "[]\n", "", 0),
        (ARR, "del(.[])", "[]\n", "", 0),
        (ARR, "[del(.[]?)]", "[[]]\n", "", 0),
        (ARR, "del(.[]?) | length", "0\n", "", 0),
        (OBJ, "del(.[]?)", "{}\n", "", 0),
        (OBJ, "del(.[])", "{}\n", "", 0),
        (
            ARR,
            "(first(.a, .b)) |= 5",
            "",
            "jq: error (at <unknown>): Cannot index array with string \"a\"\n",
            5,
        ),
        (ARR, "(.a?) |= 5", "[1,[2,3],{\"a\":[4]}]\n", "", 0),
        (ARR, "try ((.[]?, .a?) = 9) catch .", "[9,9,9]\n", "", 0),
        (
            ARR,
            "[((.[]?, .a?) = (1, 2))]",
            "[[1,1,1],[2,2,2]]\n",
            "",
            0,
        ),
        (ARR, "((.[0:1]) = [9])", "[9,[2,3],{\"a\":[4]}]\n", "", 0),
        (
            ARR,
            "try ((.[-9]) = 9) catch .",
            "\"Out of bounds negative array index\"\n",
            "",
            0,
        ),
        (
            ARR,
            "with_entries(.)",
            "",
            "jq: error (at <unknown>): Cannot use number (0) as object key\n",
            5,
        ),
        (
            ARR,
            "with_entries(.key |= tostring)",
            "{\"0\":1,\"1\":[2,3],\"2\":{\"a\":[4]}}\n",
            "",
            0,
        ),
        (
            OBJ,
            "with_entries(.value += 10)",
            "{\"a\":11,\"b\":12}\n",
            "",
            0,
        ),
        (
            OBJ,
            "with_entries(error(\"we\"))",
            "",
            "jq: error (at <unknown>): we\n",
            5,
        ),
    ];
    let programs: Vec<String> = CASES
        .iter()
        .map(|&(head, tail, ..)| format!("{head} | {tail}"))
        .collect();
    let rows: Vec<Row<'_>> = CASES
        .iter()
        .zip(&programs)
        .map(|(&(_, _, out, err, code), program)| (program.as_str(), "", out, err, code))
        .collect();
    check_all_within(&rows)
}
