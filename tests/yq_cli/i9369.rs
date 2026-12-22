//! #9369: writes to a computed target in yq — when the right side runs, dot vs bracket missing
//! keys on merged mappings, `.[]` / `.[]?` after a computed value, and `not` / `and` / `or` /
//! bare `flatten` targets.
//!
//! Every expected output and exit code was captured live from pinned yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC1: &str = "m: {x: 1}\nl: [3, 4]\ns: ab\n";
const DOC1_JSON: &str = r#"{"m":{"x":1},"l":[3,4],"s":"ab"}"#;

const DOC2: &str = "m: &m {x: 1}\na: *m\nl: [3, 4]\nb: true\nf: 1.5\n";
const DOC2_JSON: &str = r#"{"m":{"x":1},"a":{"x":1},"l":[3,4],"b":true,"f":1.5}"#;

const DOC_INT_KEY: &str = "m: {0: 1, x: 2}\n";
const DOC_INT_KEY_JSON: &str = r#"{"m":{"0":1,"x":2}}"#;
const MIX_MAP: &str = "l: [{x: 1}, 2]\n";
const MIX_SEQ: &str = "l: [3, [1, 2]]\n";
const NESTED: &str = "l: [[1, 2, 3, 4, 5], [1]]\n";

#[test]
fn computed_target_writes_skip_rhs_or_noop_when_target_is_empty_9369() -> Result<()> {
    let cases: &[(&str, &str, &str)] = &[
        // Row 1: plain `=` and compound assignments skip RHS when computed target yields no node.
        (DOC1, r#"(.m.x + 1).a = error("r")"#, DOC1_JSON),
        (DOC1, r#"(.m.x + 1).a |= error("r")"#, DOC1_JSON),
        (DOC1, r#"(.m.x + 1).a += error("r")"#, DOC1_JSON),
        (
            DOC1,
            r#"((.m.x + 1).a, (.m.x + 1).b) = error("r")"#,
            DOC1_JSON,
        ),
        (DOC1, r#"(.m + {"a": 5}).zz = error("r")"#, DOC1_JSON),
        (DOC1, r#"(.m + {"a": 5}).zz.b = error("r")"#, DOC1_JSON),
        (DOC1, r#"(.m + {"a": 5})["zz"] = error("r")"#, DOC1_JSON),
        (DOC1, r#"(.m + {"a": 5})["zz"] |= error("r")"#, DOC1_JSON),
        (DOC1, r#"(.m + {"a": 5})["zz"] += error("r")"#, DOC1_JSON),
        (DOC1, r#"(.m + {"a": 5})["zz"].b |= error("r")"#, DOC1_JSON),
        (DOC1, r#"(.m + {"a": null}).a.b = error("r")"#, DOC1_JSON),
        (
            DOC1,
            r#"with((.m + {"a": 5})["zz"]; error("r"))"#,
            DOC1_JSON,
        ),
        (
            DOC_INT_KEY,
            r#"(.m + {"a": 5})[1] |= error("r")"#,
            DOC_INT_KEY_JSON,
        ),
        // Row 2: iterating a computed sequence leaves the document unchanged.
        (DOC1, "(.l + [9])[] = 9", DOC1_JSON),
        (DOC1, "(.l + [9])[] |= . + 1", DOC1_JSON),
        (DOC1, r#"(.l - [3, 4])[] = error("r")"#, DOC1_JSON),
        (DOC1, r#"(.l - [3, 4])[] |= error("r")"#, DOC1_JSON),
        (DOC1, r#"(.l - [3, 4])[] += error("r")"#, DOC1_JSON),
        (
            DOC1,
            "((.l + [9])[], .s) = 9",
            r#"{"m":{"x":1},"l":[3,4],"s":9}"#,
        ),
        (
            DOC1,
            "((.l + [9])[], .s) |= 9",
            r#"{"m":{"x":1},"l":[3,4],"s":9}"#,
        ),
        (DOC1, "del((.l + [9])[])", DOC1_JSON),
        // Row 9: iterating a computed scalar with `.[]?` or `.[]` yields no target.
        (DOC2, "(.f + 1)[]? |= (reverse)", DOC2_JSON),
        (DOC2, r#"(.f + 1)[]? |= error("r")"#, DOC2_JSON),
        (DOC2, r#"(.f + 1)[] = error("r")"#, DOC2_JSON),
        (DOC2, r#"(.f + 1)[]? = error("r")"#, DOC2_JSON),
        (DOC2, "del((.f + 1)[]?)", DOC2_JSON),
        // Row 10: stepping into `(.b | not)` yields no target.
        (DOC2, "(.b | not).a[0] |= (trim)", DOC2_JSON),
        (DOC2, r#"(.b | not).a[0] |= error("r")"#, DOC2_JSON),
        (DOC2, r#"(.b | not).a[0] = error("r")"#, DOC2_JSON),
        (DOC2, "del((.b | not).a[0])", DOC2_JSON),
        // Array literal holding a non-computed construct (`select`) stays outside computed recovery.
        (DOC1, "(.l + [select(false)]) |= 1", DOC1_JSON),
    ];
    for &(doc, filter, expected) in cases {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (code, stdout.trim_end(), stderr.as_str()),
            (0, expected, ""),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn computed_target_writes_run_rhs_and_propagate_errors_9369() -> Result<()> {
    let cases: &[(&str, &str, &str)] = &[
        // Row 1 neighbors: computed targets that produce a node still run RHS.
        (DOC1, r#"(.m.x + 1) = error("r")"#, "r"),
        (DOC1, r#"((.m.x + 1).a, (.m.x + 1)) = error("r")"#, "r"),
        (DOC1, r#"(.m + {"a": 5}).a = error("r")"#, "r"),
        (DOC1, r#"(.m + {"a": 5})["a"] = error("r")"#, "r"),
        (DOC1, r#"(.m + {"a": null}).a = error("r")"#, "r"),
        (DOC1, r#"(.m + {"a": null}).a[0] = error("r")"#, "r"),
        // Row 3: iterating a computed array runs the update filter and assignment RHS.
        (DOC1, r#"(.l + [9])[] |= error("r")"#, "r"),
        (DOC1, r#"(.l + [9])[] = error("r")"#, "r"),
        (DOC1, "(.l + [9])[] += {}", "cannot be added"),
        // Row 4: dot missing key on a merged mapping reads `null` and runs update/compound RHS.
        (DOC1, r#"(.m + {"a": 5}).zz |= error("r")"#, "r"),
        (DOC1, r#"(.m + {"a": 5}).zz += error("r")"#, "r"),
        (DOC1, r#"(.m + {"a": 5}).zz *= 2"#, "cannot multiply"),
        (DOC1, r#"(.m + {"a": 5}).zz.b |= error("r")"#, "r"),
        (DOC1, r#"with((.m + {"a": 5}).zz; error("r"))"#, "r"),
        (DOC_INT_KEY, r#"(.m + {"a": 5})[0] |= error("r")"#, "r"),
        // Row 5: `not` target runs update filter and assignment RHS.
        (
            DOC2,
            "(.b | not) |= (. / 2)",
            "!!bool cannot be divided by !!int",
        ),
        (DOC2, r#"(.b | not) = error("r")"#, "r"),
        // Row 6: bare `flatten` / `flatten(n)` target runs update filter.
        (
            DOC2,
            r#"(.l | flatten) |= (test("a"))"#,
            "cannot be matched",
        ),
        (
            DOC2,
            r#"(.l | flatten(1)) |= (test("a"))"#,
            "cannot be matched",
        ),
        // Row 7: `and` / `or` target runs compound assignment arithmetic.
        (DOC2, "(.b and true) -= .l", "cannot be subtracted"),
        (DOC2, "(.b or false) -= .l", "cannot be subtracted"),
        // Additional pure computing builtins.
        (DOC2, r#"(.l | reverse) |= error("r")"#, "r"),
        (DOC2, r#"(.l | unique) |= error("r")"#, "r"),
        (DOC1, r#"(.s | downcase) |= error("r")"#, "r"),
        (DOC1, r#"(.s | trim) |= error("r")"#, "r"),
        // Fan-out target errors in merged-mapping bracket keys must not be swallowed.
        (
            MIX_MAP,
            r#"(.l[] + {"a": 5})["zz"] |= 1"#,
            "cannot be added",
        ),
        (
            MIX_MAP,
            r#"(.l[] + {"a": 5})["zz"] = error("r")"#,
            "cannot be added",
        ),
        (
            MIX_MAP,
            r#"(.l[] + {"a": 5})["zz"] += 1"#,
            "cannot be added",
        ),
        (
            MIX_MAP,
            r#"(.l[] + {"a": 5})["zz"] += error("r")"#,
            "Error:",
        ),
        // Fan-out target errors after the first element on `=` and `del()` must propagate.
        (MIX_SEQ, "(.l + [[1, 2]])[].x = 9", "Cannot index array"),
        (MIX_SEQ, "(.l + [[1, 2]])[][-5] = 9", "out of range"),
        (MIX_SEQ, "del((.l + [[1, 2]])[].x)", "Cannot index array"),
        (MIX_SEQ, "del((.l + [[1, 2]])[][-5])", "out of range"),
        (NESTED, "(.l[] + [1])[-5] = 9", "out of range"),
        (NESTED, "del((.l[] + [1])[-5])", "out of range"),
        ("l: [[1], 3]\n", "(.l[] + [9])[] = 9", "cannot be added"),
        ("l: [[1], 3]\n", "del((.l[] + [9])[])", "cannot be added"),
    ];
    for &(doc, filter, expected_err) in cases {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((code, stdout.as_str()), (1, ""), "{filter}: {stderr}");
        assert!(
            stderr.contains(expected_err),
            "{filter}: expected {expected_err:?} in {stderr:?}"
        );
    }
    Ok(())
}
