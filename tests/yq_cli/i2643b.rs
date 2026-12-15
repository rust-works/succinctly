//! #2643 steps 2 & 3: bare `del($y)` (live-slot deletion from the bound node's parent) and
//! variable-rooted paths in a write's left side (`(.a as $y | .c | $y.b) = 5`,
//! `(. as $y | $y.a) = 5`, `|=`, `+=`, `-=`, `*=`, `//=` under `--jq-extensions` (#6981), mixed
//! commas, and writes inside constructions) in yq mode, while keeping jq mode 100% untouched.
//!
//! Every expected output and exit status below was captured live from pinned yq v4.53.3
//! (`-o=json -I=0`, plus default YAML for anchor-soundness and comment-preservation checks) and
//! `/usr/bin/jq` 1.7.1 for jq mode (except documented differences and `--jq-extensions` rows
//! noted inline).

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const MAP: &str = "a: {b: 1}\nc: {b: 1}\n";
const MAP_JSON: &str = "{\"a\":{\"b\":1},\"c\":{\"b\":1}}\n";
const ARR: &str = "a: [1, 2, 3]\n";
const ARR2: &str = "a: [1, 2]\nc: [3, 4]\n";
const ARR2_JSON: &str = "{\"a\":[1,2],\"c\":[3,4]}\n";
const ARRK: &str = "a: [1, 2]\nc: [3, 4]\nk: 0\nneg: -5\n";
const ARRK_JSON: &str = "{\"a\":[1,2],\"c\":[3,4],\"k\":0,\"neg\":-5}\n";
const ANC: &str = "a: &anc {b: 1}\nd: *anc\nc: {b: 1}\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

fn run(filter: &str, doc: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, doc, JSON)
}

/// Step 2: bare `del($y)` and variable-bound `del(...)` targets over mappings, scalars, and arrays.
#[test]
fn bare_del_bound_variable_deletes_from_live_parent_2643() -> Result<()> {
    let map_cases: &[(&str, &str)] = &[
        (".a as $y | del($y)", "{\"c\":{\"b\":1}}\n"),
        (".a as $y | del($y) | $y", "{\"b\":1}\n"),
        (".a.b as $y | del($y)", "{\"a\":{},\"c\":{\"b\":1}}\n"),
        (".a.b as $y | .a | del($y)", "{}\n"),
        (".a as $y | .c | del($y)", "{\"b\":1}\n"),
        (
            ".a as $y | del($y) | .a = 3 | del($y)",
            "{\"c\":{\"b\":1}}\n",
        ),
        (". as $y | del($y)", MAP_JSON),
        ("del(. as $x | $x)", MAP_JSON),
        ("del(.a as $y | .c | $y)", "{\"c\":{\"b\":1}}\n"),
        ("del(.a as $y | $y)", "{\"c\":{\"b\":1}}\n"),
        ("{\"x\":1} as $y | del($y)", MAP_JSON),
        ("1 as $y | del($y)", MAP_JSON),
        ("del(.a, (.c as $y | $y))", "{}\n"),
        ("del((.a as $y | $y), .c)", "{}\n"),
        (".a as $y | del($y, .c)", "{}\n"),
        (".a as $y | del(.c, $y)", "{}\n"),
        ("del(.a as $y | .c | $y.b)", MAP_JSON),
        (".a as $y | del(.c | $y)", "{\"c\":{\"b\":1}}\n"),
        (".a as $y | del(.c | $y.b)", MAP_JSON),
        ("del(.a, (.c as $y | .a | $y.b))", "{\"c\":{\"b\":1}}\n"),
        (".a as $y | .a |= del($y)", "{\"c\":{\"b\":1}}\n"),
        (".a.b as $y | .a |= del($y)", "{\"a\":{},\"c\":{\"b\":1}}\n"),
    ];
    for (filter, expected) in map_cases {
        let (out, err, code) = run(filter, MAP)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }

    // Root-bound variable deletion keeps scalars, booleans, and null unchanged.
    for (doc, expected) in [
        ("null\n", "null\n"),
        ("true\n", "true\n"),
        ("42\n", "42\n"),
        ("\"hi\"\n", "\"hi\"\n"),
    ] {
        for filter in [". as $y | del($y)", "del(. as $x | $x)"] {
            let (out, err, code) = run(filter, doc)?;
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (0, expected, ""),
                "{filter} on {doc:?}"
            );
        }
    }

    // Array elements, including stale index after an earlier shift.
    for (filter, expected) in [
        (".a[1] as $y | del(.a[0]) | del($y)", "{\"a\":[2]}\n"),
        (".a[0] as $y | del($y)", "{\"a\":[2,3]}\n"),
        (".a[1] as $y | del($y) | $y", "2\n"),
    ] {
        let (out, err, code) = run(filter, ARR)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter}"
        );
    }
    Ok(())
}

/// Step 2: `del($y)` over anchored/aliased nodes matches yq's JSON and upholds ADR-0018 rule 4(a)
/// in YAML (never emitting a dangling `*anc` that cannot be read back).
#[test]
fn bare_del_bound_variable_with_anchors_and_rule_4a_2643() -> Result<()> {
    for (filter, expected_json) in [
        (".a as $y | del($y)", "{\"d\":{\"b\":1},\"c\":{\"b\":1}}\n"),
        (
            ".a.b as $y | del($y)",
            "{\"a\":{},\"d\":{},\"c\":{\"b\":1}}\n",
        ),
        (".d as $y | del($y)", "{\"a\":{\"b\":1},\"c\":{\"b\":1}}\n"),
        (
            ".d.b as $y | del($y)",
            "{\"a\":{},\"d\":{},\"c\":{\"b\":1}}\n",
        ),
    ] {
        let (out, err, code) = run(filter, ANC)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected_json, ""),
            "JSON {filter}"
        );

        let (yaml_out, yaml_err, yaml_code) = run_yq_stdin_with_stderr(filter, ANC, &[])?;
        assert_eq!((yaml_code, yaml_err.as_str()), (0, ""), "YAML {filter}");
        if filter == ".a as $y | del($y)" {
            assert!(
                !yaml_out.contains("*anc"),
                "ADR-0018 rule 4(a): dangling *anc in {yaml_out:?}"
            );
        }
        // Every emitted YAML document must round-trip cleanly back to the same JSON value.
        let (roundtrip, rt_err, rt_code) = run(".", &yaml_out)?;
        assert_eq!(
            (rt_code, roundtrip.as_str(), rt_err.as_str()),
            (0, expected_json, ""),
            "YAML round-trip {filter}: {yaml_out:?}"
        );
    }
    Ok(())
}

/// Step 3: variable-rooted path in a write's left side (`=`, `|=`, `+=`, `-=`, `*=`, `//=`)
/// leaves the document unchanged in yq mode, while live siblings and non-var-rooted `as` paths
/// still write.
#[test]
fn var_rooted_write_lhs_is_noop_in_yq_mode_2643() -> Result<()> {
    let noops: &[&str] = &[
        "(.a as $y | .c | $y.b) = 5",
        "(.a as $y | .a | $y.b) = 5",
        "(. as $y | $y.a) = 5",
        "(. as $y | $y.a.b) = 5",
        "(.a as $y | $y) = 5",
        "(. as $y | $y) = 5",
        "(.a as $y | $y.b) = 5",
        "(.a as $y | .c | $y) = 5",
        "(.a as $y | .c | $y | .b) = 5",
        "(. as $y | $y | .a) = 5",
        "(.a as $y | select(false) | $y.b) = 5",
        "(.a as $y | .a[] | $y.b) = 5",
        "(.a as $y | .c | $y | key) = 5",
        "(.a as $y | .c | $y.b) |= 5",
        "(.a as $y | .c | $y.b) |= . + 10",
        "(.a as $y | .a | $y.b) |= 5",
        "(. as $y | $y.a) |= 5",
        "(. as $y | $y.a.b) |= . + 10",
        "(.a as $y | $y) |= 5",
        "(. as $y | $y) |= 5",
        "(.a as $y | $y.b) |= 5",
        "(.a as $y | .c | $y | .b) |= 5",
        "(. as $y | $y | .a) |= 5",
        "(.a as $y | .c | $y.b) += 5",
        "(. as $y | $y.a.b) += 5",
        "(.a as $y | .c | $y.b) -= 1",
        "(. as $y | $y.a.b) -= 1",
        "(.a as $y | .c | $y.b) *= 2",
        "(.a as $y | .c | $y.b) = (1, 2)",
        "(.a as $y | .c | $y.b) = select(false)",
        "(.a as $y | .c | $y | select(false) | .b) |= error(\"boom\")",
    ];
    for filter in noops {
        let (out, err, code) = run(filter, MAP)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, MAP_JSON, ""),
            "{filter}"
        );
    }

    // `//=` requires `--jq-extensions` in yq mode (#6981) and matches `|=` as a no-op.
    let jq_ext = &["-o=json", "-I=0", "--jq-extensions"];
    for filter in ["(.a as $y | .c | $y.b) //= 5", "(. as $y | $y.a) //= 5"] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, MAP, jq_ext)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, MAP_JSON, ""),
            "{filter}"
        );
    }

    // Outer binding written inside a construction leaves the document unchanged.
    for (filter, expected) in [
        (
            ".a as $y | [$y.b = 5]",
            "[{\"a\":{\"b\":1},\"c\":{\"b\":1}}]\n",
        ),
        (
            ".a as $y | {\"k\": ($y.b = 5)}",
            "{\"k\":{\"a\":{\"b\":1},\"c\":{\"b\":1}}}\n",
        ),
        (
            ". as $y | [$y.a = 5]",
            "[{\"a\":{\"b\":1},\"c\":{\"b\":1}}]\n",
        ),
    ] {
        let (out, err, code) = run(filter, MAP)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter}"
        );
    }

    // Array variable-rooted LHS writes leave the document unchanged, including dynamic slices over
    // comma / `//` containing `$y`.
    for filter in [
        "(.a as $y | .c | $y[0]) = 5",
        "(.a as $y | .c | $y[1:]) = 5",
        "(.a as $y | .c | $y[]) = 5",
        "(.a as $y | .c | $y[] | select(. == 99)) |= error(\"boom\")",
        "1 as $i | (.a as $y | ($y, .c)[$i:]) = [9]",
        "1 as $i | (.a as $y | ($y // .c)[$i:]) = [9]",
    ] {
        let (out, err, code) = run(filter, ARR2)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, ARR2_JSON, ""),
            "{filter}"
        );
    }

    // Dynamic index over a comma or `//` containing `$y` (#2643).
    let (out, err, code) = run("(.a as $y | ($y, .c)[.c[0]]) = 5", ARR2)?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "{\"a\":[1,2],\"c\":[3,4,null,5]}\n", ""),
        "(.a as $y | ($y, .c)[.c[0]]) = 5"
    );
    for (filter, expected) in [
        (
            "(.a as $y | ($y, .c)[.k]) = 5",
            "{\"a\":[1,2],\"c\":[5,4],\"k\":0,\"neg\":-5}\n",
        ),
        (
            "(.a as $y | ($y, .c)[.k]) |= . + 10",
            "{\"a\":[1,2],\"c\":[13,4],\"k\":0,\"neg\":-5}\n",
        ),
        ("(.a as $y | ($y // .c)[.k]) = 5", ARRK_JSON),
        (
            "(.a as $y | (($y, .c)[.k] // .c[1])) = 5",
            "{\"a\":[1,2],\"c\":[5,4],\"k\":0,\"neg\":-5}\n",
        ),
        ("(.a as $y | (($y // .c)[.k] // .c[1])) = 5", ARRK_JSON),
    ] {
        let (out, err, code) = run(filter, ARRK)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter}"
        );
    }

    // Live sibling targets in commas and non-var-rooted `as` LHSs still write.
    for (filter, expected) in [
        ("(. as $y | .a) = 5", "{\"a\":5,\"c\":{\"b\":1}}\n"),
        (
            "(.a as $y | .c.b) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "((.a as $y | .c | $y.b), .c.b) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.c.b, (.a as $y | .c | $y.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "((. as $y | $y.a), .c.b) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.c.b, (. as $y | $y.a)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "((.a as $y | .c | $y.b), .c.b) |= 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | .c | ($y.b, .b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | .c | (($y | .b), .b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | .c | ($y.b, .b)) |= . + 10",
            "{\"a\":{\"b\":1},\"c\":{\"b\":11}}\n",
        ),
        (
            "(. as $y | ($y.a, .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(. as $y | (.c.b, $y.a)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(. as $y | ($y, .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        // Bare `$y` inside a comma before a trailing stage steps `$y`'s copy as a no-op while
        // the live sibling still writes through the trailing stage (#2643).
        (
            "(.a as $y | ($y, .c) | .b) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (.c, $y) | .b) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | ($y, .c) | .b) |= . + 10",
            "{\"a\":{\"b\":1},\"c\":{\"b\":11}}\n",
        ),
        (
            "(.a as $y | ($y, .c) | .b) += 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":6}}\n",
        ),
        (
            "(.a as $y | ($y, .c) | .[-5]) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1,\"-5\":5}}\n",
        ),
    ] {
        let (out, err, code) = run(filter, MAP)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter}"
        );
    }

    // `//` sees the variable-rooted operand's actual truthiness and presence rather than dropping
    // it to zero branches (#2643): a truthy var operand suppresses fallback to a live sibling,
    // while a falsy/empty var operand falls through to the live sibling.
    let alt_cases: &[(&str, &str)] = &[
        ("(.a as $y | ($y.b // .c.b)) = 5", MAP_JSON),
        ("(.a as $y | (select(false) | $y.b) // .c.b) = 5", MAP_JSON),
        ("(.a as $y | ($y.b // .c.b)) |= 5", MAP_JSON),
        ("(.a as $y | ($y.b // .c.b)) += 5", MAP_JSON),
        ("(.a as $y | ($y.b // .c[error(\"rhs\")])) = 5", MAP_JSON),
        ("(. as $y | ($y.a // .c.b)) = 5", MAP_JSON),
        ("(.a as $y | ($y // .c.b)) = 5", MAP_JSON),
        ("(.a as $y | ($y.missing // $y.b // .c.b)) = 5", MAP_JSON),
        // Absent left replaced by a var-rooted right does not write `missing: 5` (yq vivifies
        // `missing: null`, while succinctly leaves the document unchanged, matching
        // `(.missing // 1) = 5`).
        ("(.a as $y | (.missing // $y.b)) = 5", MAP_JSON),
        (
            "(.a as $y | ($y.missing // .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | ($y.missing // .c.b)) |= . + 10",
            "{\"a\":{\"b\":1},\"c\":{\"b\":11}}\n",
        ),
        (
            "(.a as $y | ($y.missing // .c.b)) += 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":6}}\n",
        ),
        (
            "(.a as $y | (($y | select(false)) // .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (.missing // ($y | select(false)))) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"missing\":5}\n",
        ),
        (
            "(.a as $y | ($y.missing // $y.other // .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (.a.b // $y.b)) = 5",
            "{\"a\":{\"b\":5},\"c\":{\"b\":1}}\n",
        ),
        // Plain `=` Pass 2 (`DontAutoCreate: true`) re-binds variables bound *inside* the LHS
        // fresh from the document, so missing mapping keys on `$y` yield 0 results instead of
        // `null` (#2643): paired with a truthy sibling in `,`, `//` never falls back to `.c.b`;
        // when all left branches miss (or under `|=` / `+=` / outer-bound `$y`), `//` does fall
        // back to `.c.b`.
        ("(.a as $y | (($y.missing, $y.b) // .c.b)) = 5", MAP_JSON),
        ("(.a as $y | (($y.b, $y.missing) // .c.b)) = 5", MAP_JSON),
        (
            "(.a as $y | (($y.missing, .a.b) // .c.b)) = 5",
            "{\"a\":{\"b\":5},\"c\":{\"b\":1}}\n",
        ),
        (
            "(((.a as $y | $y.missing), (.a as $y | $y.b)) // .c.b) = 5",
            MAP_JSON,
        ),
        (
            "(.a as $y | (($y.missing.deep, $y.b) // .c.b)) = 5",
            MAP_JSON,
        ),
        (
            "(.a as $y | (($y[\"missing\"], $y.b) // .c.b)) = 5",
            MAP_JSON,
        ),
        (
            "(.a as $y | (($y.missing | .x), $y.b) // .c.b) = 5",
            MAP_JSON,
        ),
        ("(.a as $y | (($y.missing, 0) // .c.b)) = 5", MAP_JSON),
        ("(null as $y | (($y.missing, 1) // .c.b)) = 5", MAP_JSON),
        (
            "(null as $y | (($y[\"missing\"], 1) // .c.b)) = 5",
            MAP_JSON,
        ),
        (
            "(null as $y | (($y, 1) // .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(null as $y | (($y[0], 1) // .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        ("(.a as $y | (($y[0], $y.b) // .c.b)) = 5", MAP_JSON),
        (
            "(.a as $y | (($y.missing, $y.other) // .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (($y.missing, $y.b) // .c.b)) |= 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (($y.missing, $y.b) // .c.b)) += 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":6}}\n",
        ),
        (
            ".a as $y | ((($y.missing, $y.b) // .c.b) = 5)",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            ".a as $x | (.a as $y | (($y.missing, $y.b) // .c.b)) = 5",
            MAP_JSON,
        ),
        (
            ".a as $x | (.a as $y | (($x.missing, $y.b) // .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        // Live absent `.a.missing` falls back to `.c.b = 5` (yq also vivifies `a.missing: null`,
        // while succinctly leaves `.a` without vivifying absent `//` left keys).
        (
            "(.a as $y | ((.a.missing, $y.b) // .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        // `#6821`: inside plain `=` Pass 2, a later `$y` stage still re-seeds once even after an
        // earlier `$y.missing` stage yielded 0 outputs.
        ("(.a as $y | (($y.missing | $y.b) // .c.b)) = 5", MAP_JSON),
        (
            "(.a as $y | (($y.missing | $y | .b) // .c.b)) = 5",
            MAP_JSON,
        ),
        (
            "(.a as $y | (($y.missing | .x | $y.b) // .c.b)) = 5",
            MAP_JSON,
        ),
        (
            "(.a as $y | (($y.missing | $y.missing) // .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (($y.missing | $y | .missing) // .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (($y.missing | ($y.b, .x)) // .c.b)) = 5",
            MAP_JSON,
        ),
        (
            "(.a as $y | (($y.missing | ($y.missing, $y.b)) // .c.b)) = 5",
            MAP_JSON,
        ),
        (
            "(.a as $y | ((($y.missing | $y.b), $y.missing) // .c.b)) = 5",
            MAP_JSON,
        ),
        (
            "(.a as $y | (($y.missing | ($y.missing // $y.b)) // .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (($y.missing | ($y.b // .x)) // .c.b)) = 5",
            MAP_JSON,
        ),
        (
            "(.a as $y | (($y.missing | ($y.missing, ($y.b, .x))) // .c.b)) = 5",
            MAP_JSON,
        ),
        (
            "(.a as $y | (($y.missing | (select(false) | $y.b)) // .c.b)) = 5",
            MAP_JSON,
        ),
        (
            "(.a as $y | (($y.missing | (.x // $y.b)) // .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (($y.missing | (.a as $z | $z.b)) // .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (($y.missing | ($y.missing // .x)) // .c.b)) = 5",
            "{\"a\":{\"b\":1},\"c\":{\"b\":5}}\n",
        ),
    ];
    for (filter, expected) in alt_cases {
        let (out, err, code) = run(filter, MAP)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, *expected, ""),
            "{filter}"
        );
    }

    // Present falsy key on the left of `//` with a truthy variable-rooted right stays unchanged.
    let map_with_null = "a: {b: 1}\nc: {b: 1}\nf: null\n";
    let map_with_null_json = "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"f\":null}\n";
    for filter in [
        "(.a as $y | (.f // $y.b)) = 5",
        "(.a as $y | (.f // $y.b)) |= 5",
    ] {
        let (out, err, code) = run(filter, map_with_null)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, map_with_null_json, ""),
            "{filter}"
        );
    }

    // Present falsy keys on `$y` (`f: null`, `f: false`) still emit under Pass 2 and trigger `//`
    // fallback, whereas stepping further into `f: null` (`.f.sub`) misses; out-of-bounds positive
    // array indices (`$y[5]`) still yield `null` and trigger `//` fallback; dynamic string key
    // lookup `$y[.k]` with missing key omits under Pass 2 (#2643).
    for (filter, doc, expected) in [
        (
            "(.a as $y | (($y.f, $y.b) // .c.b)) = 5",
            "a: {b: 1, f: null}\nc: {b: 1}\n",
            "{\"a\":{\"b\":1,\"f\":null},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (($y.f, $y.b) // .c.b)) = 5",
            "a: {b: 1, f: false}\nc: {b: 1}\n",
            "{\"a\":{\"b\":1,\"f\":false},\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (($y.f.sub, $y.b) // .c.b)) = 5",
            "a: {b: 1, f: null}\nc: {b: 1}\n",
            "{\"a\":{\"b\":1,\"f\":null},\"c\":{\"b\":1}}\n",
        ),
        (
            "(.a as $y | (($y.missing | ($y.f // $y.b)) // .c.b)) = 5",
            "a: {b: 1, f: null}\nc: {b: 1}\n",
            "{\"a\":{\"b\":1,\"f\":null},\"c\":{\"b\":1}}\n",
        ),
        (
            "(.a as $y | (($y[5], $y[0]) // .c.b)) = 5",
            "a: [1, 2]\nc: {b: 1}\n",
            "{\"a\":[1,2],\"c\":{\"b\":5}}\n",
        ),
        (
            "(.a as $y | (($y[] | $y[0]) // .c.b)) = 5",
            "a: [1, 2]\nc: {b: 1}\n",
            "{\"a\":[1,2],\"c\":{\"b\":1}}\n",
        ),
        (
            "(.a as $y | (($y[.k], $y.b) // .c.b)) = 5",
            "a: {b: 1}\nc: {b: 1}\nk: missing\n",
            "{\"a\":{\"b\":1},\"c\":{\"b\":1},\"k\":\"missing\"}\n",
        ),
    ] {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter}"
        );
    }

    // `parent` in an unrelated sibling does not disable var-noop across the whole LHS (#2643).
    // `(.c.b | parent) = 5` itself still leaves the document unchanged per yq limitations
    // (`docs/compliance/yq/limitations.md`), so these exit 0 without `Invalid path expression`
    // while a disjoint live sibling (`.a.b`) still writes.
    for (filter, expected) in [
        ("((.a as $y | .c | $y.b), (.c.b | parent)) = 5", MAP_JSON),
        ("((.a as $y | .c | $y.b), (.c.b | parent)) |= 5", MAP_JSON),
        ("(.a as $y | ($y.b, (.c.b | parent))) = 5", MAP_JSON),
        (
            "((.a as $y | .c | $y.b), (.c.b | parent), .a.b) = 5",
            "{\"a\":{\"b\":5},\"c\":{\"b\":1}}\n",
        ),
    ] {
        let (out, err, code) = run(filter, MAP)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, expected, ""),
            "{filter}"
        );
    }
    Ok(())
}

/// Step 3: LHS navigation errors, RHS errors, update-filter errors, and compound arithmetic errors
/// still propagate on variable-rooted write targets, and YAML comments/flow style are preserved.
#[test]
fn var_rooted_write_lhs_errors_and_yaml_comments_2643() -> Result<()> {
    let exact_errors: &[(&str, &str, &str)] = &[
        (
            "(.a as $y | .c | $y.b) = error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | .c | $y.b) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        ("(. as $y | $y.a) = error(\"boom\")", MAP, "Error: boom\n"),
        ("(. as $y | $y.a) |= error(\"boom\")", MAP, "Error: boom\n"),
        ("(. as $y | $y) = error(\"boom\")", MAP, "Error: boom\n"),
        ("(. as $y | $y) |= error(\"boom\")", MAP, "Error: boom\n"),
        (
            "(.a as $y | .c | $y | .b) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | .c | $y[error(\"boom\")]) = 5",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | .c | $y.missing) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | .c | $y[\"z\"][-5]) = 5",
            MAP,
            "Error: index [-5] out of range, array size is 0\n",
        ),
        (
            "(.a as $y | .c | $y[-5]) = 5",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "(.a as $y | .c | $y | .[-5]) = 5",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        // Note: yq v4.53.3 prints `cannot index array with 'x'`; succinctly uses its standard
        // wording (`Cannot index array with string "x"`, matching `tests/yq_cli/i8454.rs`), both
        // exiting 1.
        (
            "(.a as $y | .c | $y[\"x\"]) = 5",
            ARR2,
            "Error: Cannot index array with string \"x\"\n",
        ),
        // `#6821`: yq's `GET_VARIABLE` emits `$y` once even after an empty or multi-output prefix.
        (
            "(.a as $y | select(false) | $y.b) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | .a[] | $y.b) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | select(false) | $y | .[-5]) = 5",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "(.a as $y | select(false) | $y | .[-5]) |= error(\"boom\")",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        // Note: in yq v4.53.3 `select(false) | $y[-5]` evaluates the bracket index against the
        // empty context and splats `$y[]` so `|=` reaches `Error: boom`; succinctly lowers
        // `$y[-5]` to `$y | .[-5]` and raises out-of-range first (both exit 1; documented in
        // `docs/compliance/yq/limitations.md`).
        (
            "(.a as $y | select(false) | $y[-5]) |= error(\"boom\")",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "(.a as $y | .a[] | $y[-5]) = 5",
            ARR2,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "(.a as $y | ($y, .c)[.c[0]]) |= error(\"boom\")",
            ARR2,
            "Error: boom\n",
        ),
        (
            "1 as $i | (.a as $y | ($y, .c)[$i:]) |= error(\"boom\")",
            ARR2,
            "Error: boom\n",
        ),
        (
            "1 as $i | (.a as $y | ($y // .c)[$i:]) |= error(\"boom\")",
            ARR2,
            "Error: boom\n",
        ),
        (
            "(.a as $y | ($y, .c)[.k]) |= error(\"boom\")",
            ARRK,
            "Error: boom\n",
        ),
        (
            "(.a as $y | ($y // .c)[.k]) |= error(\"boom\")",
            ARRK,
            "Error: boom\n",
        ),
        (
            "(.a as $y | ($y, .c)[.neg]) = 5",
            ARRK,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "(.a as $y | ($y // .c)[.neg]) = 5",
            ARRK,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "(.a as $y | ($y, .c)[.neg]?) = 5",
            ARRK,
            "Error: index [-5] out of range, array size is 2\n",
        ),
        (
            "(.a as $y | ($y.b // .c.b)) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | ($y.b // .c.b)) = error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | ($y.missing | error(\"boom\"))) = 5",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | (($y.missing, $y.b) // .c.b)) = error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | ($y // .c.b)) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | (.f // $y.b)) |= error(\"boom\")",
            "a: {b: 1}\nc: {b: 1}\nf: null\n",
            "Error: boom\n",
        ),
        (
            "(.a as $y | ($y, .c) | .b) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | ($y, (.c | select(false))) | .b) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "((.a as $y | .c | $y.b), (.c.b | parent)) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
        (
            "(.a as $y | .c | $y[] | select(. == 2)) |= error(\"boom\")",
            ARR2,
            "Error: boom\n",
        ),
        (
            "(.a as $y | ($y.b, (.c | select(false)))) |= error(\"boom\")",
            MAP,
            "Error: boom\n",
        ),
    ];
    for (filter, doc, expected_err) in exact_errors {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (1, "", *expected_err),
            "{filter}"
        );
    }

    // Compound assignment type errors propagate, including inside nested mixed commas.
    for (filter, doc) in [
        ("(. as $y | $y.a.b) -= \"bad\"", MAP),
        ("(.a as $y | .c | $y.b) -= \"bad\"", MAP),
        (
            "(.a as $y | ($y.b, .c.b)) -= [1]",
            "a: {b: 1}\nc: {b: [1]}\n",
        ),
        ("(.a as $y | .c | ($y, .b)) += 1", MAP),
        ("(.a as $y | ($y.b // .c.b)) -= \"bad\"", MAP),
        ("(.a as $y | ($y, .c) | .b) -= \"bad\"", MAP),
        ("(.a as $y | select(false) | $y.b) -= \"bad\"", MAP),
    ] {
        let (out, err, code) = run(filter, doc)?;
        assert_eq!(code, 1, "{filter}");
        assert_eq!(out, "", "{filter}");
        assert_ne!(err, "", "{filter}");
    }

    // YAML comments and flow style are preserved untouched.
    let comment_doc = "# top\na: {b: 1} # a\nc: {b: 1} # c\n";
    for filter in [
        "(.a as $y | .c | $y.b) = 5",
        "(. as $y | $y.a) = 5",
        "(.a as $y | .c | $y.b) |= 5",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, comment_doc, &[])?;
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (0, comment_doc, ""),
            "{filter}"
        );
    }
    Ok(())
}

/// jq mode is strictly unaffected: every shape keeps jq 1.7.1's exact behavior.
#[test]
fn jq_mode_unchanged_2643() -> Result<()> {
    for filter in [
        ".a as $y | $y.b = 5",
        ".a as $y | del($y)",
        "(.a as $y | .c | $y.b) = 5",
        "del(.a as $y | .c | $y)",
        "(.a as $y | $y) = 5",
        ".a as $y | path($y)",
    ] {
        let (out, err, code) = run_jq_stdin_with_stderr(filter, MAP_JSON, &["-c"])?;
        assert_eq!(code, 5, "{filter}: {err}");
        assert_eq!(out, "", "{filter}");
        assert!(err.contains("Invalid path expression"), "{filter}: {err}");
    }

    // jq 1.7.1's own identity-bound variable rules stay intact.
    let (out, err, code) = run_jq_stdin_with_stderr("(. as $y | $y.a) = 5", MAP_JSON, &["-c"])?;
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "{\"a\":5,\"c\":{\"b\":1}}\n", "")
    );
    let (out, err, code) = run_jq_stdin_with_stderr(". as $y | path($y)", MAP_JSON, &["-c"])?;
    assert_eq!((code, out.as_str(), err.as_str()), (0, "[]\n", ""));
    Ok(())
}
