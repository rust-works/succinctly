//! #8943: `fold_env` (`as` and `foreach` TLS lexical bindings from #8868/#8891) must suspend its
//! active frame while invoking a caller-owned continuation sink so downstream pipe stages,
//! binary-operator operands, sibling object fields, and enclosing `as` bodies observe the caller's
//! outer lexical scope instead of the inner shadowed binding. Expected rows are captured from
//! `/usr/bin/jq` 1.7.1 (`-c`).

use anyhow::Result;

use crate::run_jq_full;

/// Covers `eval_as_body_in_env` (owned/standard evaluator) across pipe, binary-op RHS, object
/// construction, nested binds, multi-output generators, sequential shadows, and `as`-in-source.
#[test]
fn fold_env_as_suspends_across_continuation_sink_8943() -> Result<()> {
    let rows = [
        ("99 | . as $x | ((1) as $x | $x) | $x", "99\n"),
        (
            "99 | . as $x | ((1) as $x | $x) as $y | [$x, $y]",
            "[99,1]\n",
        ),
        ("99 | . as $x | [($x + ((1) as $x | $x))]", "[100]\n"),
        (
            "99 | . as $x | {a: ((1) as $x | $x), b: $x}",
            "{\"a\":1,\"b\":99}\n",
        ),
        (
            "99 | . as $x | ((1) as $x | (2) as $y | $x + $y) | $x",
            "99\n",
        ),
        (
            "99 | . as $x | ((1) as $x | ($x, $x + 10)) | [., $x]",
            "[1,99]\n[11,99]\n",
        ),
        (
            "99 | . as $x | ((1) as $x | $x) | ((2) as $x | $x) | $x",
            "99\n",
        ),
    ];
    for (program, expected) in rows {
        let (out, err, code) = run_jq_full(&["-nc", program], None)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "`{program}`"
        );
    }
    Ok(())
}

/// Covers `eval_as_body_in_env_generic` over an indexed JSON document, including the minimal
/// proptest reproducer from `reading_a_document_through_its_index_changes_no_answer_7977`
/// (seed `cc d2eeaa5dec1bd84aef58737dc98ff059c1aaca396e66bfea7fa7a4e6574cc9db`).
#[test]
fn fold_env_as_generic_suspends_across_continuation_sink_8943() -> Result<()> {
    let proptest_doc = r#"{"a":[1,{"b":2,"c":[3,"x"]},"y",null],"b":{"c":null,"d":[true,false],"e":{"f":1.0}},"n":1e2,"s":"str","a":[4,{"b":5}]}"#;
    let rows = [
        (
            proptest_doc,
            "def r: if false then r else . end; . as $x | [(($x) + (((1) as $x | $x)))?]",
            "[]\n",
        ),
        (r#"{"a":99}"#, ". as $x | ((1) as $x | $x) | $x.a", "99\n"),
        (
            r#"{"a":99}"#,
            ". as $x | [(($x.a) + ((1) as $x | $x))]",
            "[100]\n",
        ),
        (
            "[[1,2,3],[4,5,6]]",
            "0 as $i | map(.[$i:][0]) | 2 as $i | [., $i]",
            "[[1,4],2]\n",
        ),
        (
            "[[1,2,3],[4,5,6]]",
            "0 as $i | (1 as $i | map(.[$i:][0])) | [., $i]",
            "[[2,5],0]\n",
        ),
    ];
    for (input, program, expected) in rows {
        let (out, err, code) = run_jq_full(&["-c", program], Some(input))?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "`{program}`"
        );
    }
    Ok(())
}

/// Covers `try_foreach_step_alternatives` across all three sink paths: `eval_each_owned` extract,
/// implicit-identity `None` extract, and the `owned_constructor_step` (`by_value`) fast path.
#[test]
fn fold_env_foreach_suspends_across_continuation_sink_8943() -> Result<()> {
    let rows = [
        (
            "reduce (99) as $x (0; (foreach (1) as $x (0; . + $x; $x)) | $x)",
            "99\n",
        ),
        (
            "reduce (99) as $x (0; (foreach (1) as $x (0; . + $x)) | $x)",
            "99\n",
        ),
        (
            "reduce (99) as $x (0; [foreach (1, 2) as $x (0; . + $x; [$x, .]) | [., $x]])",
            "[[[1,1],99],[[2,3],99]]\n",
        ),
        (
            "reduce (99) as $x (0; [($x + (foreach (1, 2) as $x (0; . + $x; $x)))])",
            "[100,101]\n",
        ),
    ];
    for (program, expected) in rows {
        let (out, err, code) = run_jq_full(&["-nc", program], None)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "`{program}`"
        );
    }
    Ok(())
}

/// Covers `fold_env::materialize` preserving jq container identity (#3069/#3943) when snapshotting
/// bound arrays/objects into `LazySeq` `map(f)` stages (observable via `nan` pointer identity).
#[test]
fn fold_env_lazy_seq_snapshot_preserves_container_identity_8943() -> Result<()> {
    let rows = [
        ("[1]", "[nan] as $a | (map($a) | .[0] == $a)", "true\n"),
        ("[1]", "[nan] as $a | (map([$a]) | .[0][[$a]])", "[0]\n"),
        ("[1]", "{x: nan} as $a | (map($a) | .[0] == $a)", "true\n"),
        ("[1,2]", "[nan] as $a | (map($a) | .[0] == .[1])", "true\n"),
        (
            "[1,2]",
            "{x: nan} as $a | (map($a) | .[0] == .[1])",
            "true\n",
        ),
    ];
    for (input, program, expected) in rows {
        let (out, err, code) = run_jq_full(&["-c", program], Some(input))?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (expected, "", 0),
            "`{program}`"
        );
    }
    Ok(())
}
