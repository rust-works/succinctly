//! #8233: two more shapes of #8209's rule, where yq runs the right side of an update at its targets
//! from the last to the first and raises the last failing target's error. yq's `map_values(f)` is
//! `.[] |= f`, so it raises at its last failing member, and an update whose left side counts from
//! the end of an array (`.c[-1]`) raises at its last failing target where the left side pads no
//! array it counts in. succinctly raised the first. Every row is captured from yq v4.53.3 unless
//! it says otherwise.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin_with_stderr};

const AB: &str = "a: 1\nb: 5\n";
const SEQ: &str = "- 1\n- 2\n- 3\n";
const TWO: &str = "a: 1\nb: 2\n---\na: 3\nb: 4\n";
const C3: &str = "c: [1, 2, 3]\n";

fn assert_raises(filter: &str, input: &str, args: &[&str], message: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", format!("Error: {message}").as_str(), 1),
        "{filter} {args:?} {input:?}"
    );
    Ok(())
}

/// `(input, filter, message)` for `map_values`, the same with and without `--eval-all` over one
/// document.
const MAP_VALUES: &[(&str, &str, &str)] = &[
    (AB, "map_values(error(.))", "5"),
    (AB, "map_values(select(. > 1) | error(.))", "5"),
    (AB, "map_values((1, error(.)))", "5"),
    (SEQ, "map_values(error(.))", "3"),
    // A body that reads its position.
    (AB, "map_values(error(key))", "b"),
    (AB, "map_values(error(path | join(\".\")))", "b"),
    (SEQ, "map_values(error(key))", "2"),
    // A later member that answers: the member that raised is still the last that does.
    (AB, "map_values((. == 5) // error(.))", "1"),
    (SEQ, "map_values((. > 1) // error(.))", "1"),
    (AB, "map_values((key == \"b\") // error(key))", "a"),
];

#[test]
fn map_values_raises_its_last_failing_member_8233() -> Result<()> {
    for (input, filter, message) in MAP_VALUES {
        assert_raises(filter, input, &[], message)?;
        assert_raises(filter, input, &["--eval-all"], message)?;
    }
    Ok(())
}

/// `(input, filter, message)` for an update with an index from the end, counted in an array the
/// left side does not pad, without `--eval-all`.
const FROM_THE_END: &[(&str, &str, &str)] = &[
    (C3, "(.c[0], .c[-1]) |= error(.)", "3"),
    (C3, "(.c[-1], .c[0]) |= error(.)", "1"),
    (C3, "(.c[0], .c[-2]) |= error(key)", "1"),
    (C3, "(.c[0], .c[(0 - 1)]) |= error(.)", "3"),
    ("c: [1, 2, 3]\na: 5\n", "(.a, .c[-1]) |= error(.)", "3"),
    (
        "c: [{x: 1}, {x: 2}]\n",
        "(.c[-1].x, .c[0].x) |= error(.)",
        "1",
    ),
    // An index from the end below another index, and a field below it that the left side creates
    // where the document holds `null`.
    (
        "c: [[1, 2], [3]]\n",
        "(.c[1][0], .c[0][-1]) |= error(.)",
        "2",
    ),
    (
        "c: [[1], [2, null]]\n",
        "(.c[0][0], .c[1][-1].x) |= error(path | join(\".\"))",
        "c.1.1.x",
    ),
    // Each document is its own run.
    (
        "c: [1, 2]\n---\nc: [3, 4]\n",
        "(.c[0], .c[-1]) |= error(.)",
        "2",
    ),
    // Two targets that are one node, the second written over the first's write.
    (
        "c: [1, 2]\n",
        "(.c[1], .c[-1], .c[0]) |= ((. > 1) // error(.))",
        "1",
    ),
];

#[test]
fn an_update_counting_from_the_end_raises_its_last_failing_target_8233() -> Result<()> {
    for (input, filter, message) in FROM_THE_END {
        assert_raises(filter, input, &[], message)?;
    }
    Ok(())
}

/// Over several documents `map_values` runs per document, so the first document raises at its last
/// failing member, with or without `--eval-all`.
#[test]
fn map_values_over_documents_8233() -> Result<()> {
    assert_raises("map_values(error(.))", TWO, &[], "2")?;
    assert_raises("map_values(error(.))", TWO, &["--eval-all"], "2")
}

/// `(input, filter, output)`: a run that raises nothing is unchanged.
const WRITES: &[(&str, &str, &str)] = &[
    (AB, "map_values(. + 1)", "a: 2\nb: 6\n"),
    (SEQ, "map_values(. * 2)", "- 2\n- 4\n- 6\n"),
    (C3, "(.c[0], .c[-1]) |= (. + 1)", "c: [2, 2, 4]\n"),
    (
        "p: {x: 1, y: 2}\nq: {x: 3, y: 4}\n",
        "(.[] | (.x, .y)) |= (. + 1)",
        "p: {x: 2, y: 3}\nq: {x: 4, y: 5}\n",
    ),
    (
        "a: [1, 2]\nb: [3, 4]\n",
        ".[] |= (.[] |= (. + 1))",
        "a: [2, 3]\nb: [4, 5]\n",
    ),
];

#[test]
fn a_run_that_answers_is_unchanged_8233() -> Result<()> {
    for (input, filter, output) in WRITES {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*output, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// In place, an error writes no file, as yq does.
#[test]
fn an_in_place_run_that_raises_writes_nothing_8233() -> Result<()> {
    for (filter, input, message) in [
        ("map_values(error(.))", AB, "5"),
        ("(.c[0], .c[-1]) |= error(.)", C3, "3"),
    ] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{input}")?;
        let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter}"
        );
        assert_eq!(std::fs::read_to_string(file.path())?, input);
    }
    Ok(())
}

/// Where succinctly still differs from yq v4.53.3, recorded in `docs/compliance/yq/limitations.md`:
/// these keep the first failing target's error.
#[test]
fn recorded_shapes_keep_the_first_target_8233() -> Result<()> {
    // The left side pads the array an index from the end counts in (yq `3`, counted before `c[3]`
    // padded `c`).
    assert_raises("(.c[-1], .c[3]) |= error(key)", C3, &[], "2")?;
    // A left side that creates the array (yq `0`, as here).
    assert_raises("(.c[0], .c[-1]) |= error(key)", "a: 1\n", &[], "0")?;
    // Under `--eval-all`, where yq's order of targets spans the documents, an index from the end
    // keeps the forward order (yq `3` over one document; the second row answers as yq does).
    assert_raises("(.c[0], .c[-1]) |= error(.)", C3, &["--eval-all"], "1")?;
    assert_raises(
        "(.c[1], .c[-1], .c[0]) |= ((. > 1) // error(.))",
        "c: [1, 2]\n---\nc: [3, 4]\n",
        &["--eval-all"],
        "!!bool not yet supported for comparison",
    )?;
    // A document with an alias keeps the first member (yq `x`, the alias's name).
    assert_raises("map_values(error(.))", "a: &x 1\nb: *x\n", &[], "1")?;
    Ok(())
}

/// Extensions yq does not have, which keep main's answer: a function of the program's own and an
/// effect keep the first member's error, and a `break` at a later member keeps the error that was
/// raised, for a mapping and a sequence, with and without a body that reads its position.
#[test]
fn extension_bodies_keep_the_first_member_8233() -> Result<()> {
    for (filter, input, message) in [
        ("def f: error(.); map_values(f)", AB, "1"),
        ("map_values(debug | error(.))", AB, "1"),
        (
            "label $out | map_values(if . == 1 then error(.) else break $out end)",
            AB,
            "1",
        ),
        (
            "label $out | map_values(if . == 1 then error(.) else break $out end)",
            SEQ,
            "1",
        ),
        (
            "label $out | map_values(if key == \"a\" then error(key) else break $out end)",
            AB,
            "a",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["--jq-extensions"])?;
        assert_eq!(
            (stdout.as_str(), stderr.lines().last(), code),
            ("", Some(format!("Error: {message}").as_str()), 1),
            "{filter} {input:?}"
        );
    }
    Ok(())
}

/// A document with a merge key keeps the first member, which answers as yq does here: yq reads a
/// mapping holding `<<` as written, so its `length` counts the `<<` (`2`), where the owned value has
/// the merged members (`3`). Likewise an inline merge source, and under `--eval-all`.
#[test]
fn a_document_with_a_merge_key_keeps_the_first_member_8233() -> Result<()> {
    for input in [
        "base: &b {p: 1, q: 2}\nd: {<<: *b, r: 3}\n",
        "base: {p: 1, q: 2}\nd: {<<: {p: 1, q: 2}, r: 3}\n",
    ] {
        assert_raises("map_values(error(length))", input, &[], "2")?;
        assert_raises("map_values(error(length))", input, &["--eval-all"], "2")?;
    }
    Ok(())
}

/// After the first error the later members run from the last one back, as yq walks them, and only
/// up to the first that raises: a `break` at a member before that one is never reached. A body
/// that may run long (`range`, `until` and the other loops, `eval`) keeps the first
/// member's error, as on main: a later member it never reached could take as long as it likes.
#[test]
fn later_members_run_from_the_last_back_8233() -> Result<()> {
    for (filter, input, message) in [
        (
            "label $out | map_values(if . == 2 then break $out else error(.) end)",
            SEQ,
            "3",
        ),
        (
            "label $out | map_values(if . == 2 then break $out else error(.) end)",
            "a: 1\nb: 2\nc: 3\n",
            "3",
        ),
        (
            "label $out | map_values(if key == \"b\" then break $out else error(key) end)",
            "a: 1\nb: 2\nc: 3\n",
            "c",
        ),
        (
            "map_values(if . == 1 then error(.) else error([range(.)] | length) end)",
            SEQ,
            "1",
        ),
        (
            "map_values(if . == 1 then error(.) elif . == 2 then until(false; .) else error(.) end)",
            SEQ,
            "1",
        ),
        (
            "map_values(if . == 1 then error(.) else error(eval(\".\")) end)",
            SEQ,
            "1",
        ),
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, input, &["--jq-extensions"])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", format!("Error: {message}").as_str(), 1),
            "{filter} {input:?}"
        );
    }
    // `try` reads the error yq raises, the last failing member's.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "try map_values(error(.)) catch .",
        SEQ,
        &["--jq-extensions"],
    )?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("3\n", "", 0));
    Ok(())
}

/// A body that reads `parent` keeps the first member, which answers as yq does here.
#[test]
fn a_parent_reading_map_values_keeps_the_first_member_8233() -> Result<()> {
    assert_raises(
        "map_values(error(parent | keys | join(\",\")))",
        AB,
        &[],
        "a,b",
    )
}

/// Unions below multi-target stages, bracketed key unions, and `--eval-all` unions below the top
/// raise the last failing target in yq's list-wise order, captured live from yq v4.53.3.
#[test]
fn unions_below_stages_and_in_keys_raise_last_failing_target_8233() -> Result<()> {
    const PQ: &str = "p: {x: 1, y: 2}\nq: {x: 3, y: 4}\n";
    const A: &str = "- {x: 1, y: 2}\n- {x: 3, y: 4}\n";
    const E: &str = "p: [{x: 1}, {x: 2}]\nq: [{x: 3}, {x: 4}]\n";
    const Z: &str = "p: {z: {c: 1}}\nq: {}\n";
    const D: &str = "p: {x: [1, 2], y: [3, 4]}\nq: {x: [5, 6], y: [7, 8]}\n";
    const K: &str =
        "p: {x: {a: 1, b: 2}, y: {a: 3, b: 4}}\nq: {x: {a: 5, b: 6}, y: {a: 7, b: 8}}\n";
    const N: &str = "x: [1, 2, 3]\ny: {p: 7, q: 8}\n";
    const YT: &str = "y: {\"true\": 1, q: 2}\n";
    const T_A: &str = "a: {x: 1, y: 2}\n---\na: {x: 3, y: 4}\n";
    const T_P: &str = "p: {x: 1, y: 2}\nq: {x: 3, y: 4}\n---\np: {x: 5, y: 6}\nq: {x: 7, y: 8}\n";
    const T_M: &str = "a: 9\nb: {x: 1, y: 2}\n---\na: 8\nb: {x: 3, y: 4}\n";
    for (input, filter, msg) in [
        (PQ, "(.[] | (.x, .y)) |= ((. == 4) // error(.))", "2"),
        (PQ, "(.[] | (.x, .y)) |= ((. % 2 == 0) // error(.))", "3"),
        (A, "(.[] | (.x, .y)) |= ((. == 4) // error(.))", "2"),
        (
            E,
            "(.[] | (.[0], .[-1]) | .x) |= ((. == 4) // error(.))",
            "2",
        ),
        (
            Z,
            "(.[] | (.z | (.a, .b))) |= error(path | join(\".\"))",
            "q.z.b",
        ),
        (D, "(.[] | (.x, .y) | .[]) |= ((. == 8) // error(.))", "7"),
        (N, ".y[(\"p\", \"q\")] |= error(.)", "8"),
        ("x: [10, 20, 30]\n", ".x[(0, -1)] |= error(.)", "30"),
        ("m: {0: a, 1: b}\n", ".m[(0, 1)] |= error(.)", "b"),
        (PQ, ".[][(\"x\", \"y\")] |= ((. == 4) // error(.))", "3"),
        (
            K,
            "(.[] | (.x, .y))[(\"a\", \"b\")] |= ((. > 6) // error(.))",
            "4",
        ),
        (YT, ".y[(true, \"q\")] |= error(.)", "1"),
        ("x: [1, 2, 3]\n", ".x[(-1, 3)] |= error(key)", "2"),
    ] {
        assert_raises(filter, input, &[], msg)?;
    }
    for (input, filter, msg) in [
        (T_A, "(.a | (.x, .y)) |= ((. == 4) // error(.))", "2"),
        (T_A, "(.a | (.x, .y)) |= error(path | join(\".\"))", "a.y"),
        (T_P, "(.[] | (.x, .y)) |= ((. == 8) // error(.))", "6"),
        (T_M, "(.a, (.b | (.x, .y))) |= ((. == 4) // error(.))", "2"),
    ] {
        assert_raises(filter, input, &["--eval-all"], msg)?;
    }
    Ok(())
}

/// Nested updates, write-body updates, and nested `map_values` raise the last failing target at
/// each `|=` / `map_values` level while `with(...)` keeps first-to-last, captured from yq v4.53.3.
#[test]
fn nested_and_write_body_updates_raise_last_failing_target_8233() -> Result<()> {
    const N: &str = "x: [1, 2, 3]\ny: {p: 7, q: 8}\n";
    const M: &str = "x: [1, 2]\ny: [3, 4]\n";
    const AX: &str = "a: {x: [1, 2]}\nb: {x: [3, 4]}\n";
    const SK: &str = "a: {x: 1, y: 2}\nb: {x: 3, y: 4}\n";
    const TN: &str = "x: [1, 2]\n---\ny: {p: 7, q: 8}\n";
    const D5: &str = "[[[[[1]]]], [[[[2]]]]]\n";
    for (input, filter, msg) in [
        (AB, ".[] |= (. |= error(.))", "5"),
        (N, ".[] |= (.[]? |= error(.))", "8"),
        (AX, ".[] |= (.x | (.[] |= error(.)))", "4"),
        (M, ".[] |= map_values(error(.))", "4"),
        (M, "map_values(map_values(error(.)))", "4"),
        (M, "map_values(.[] |= error(.))", "4"),
        (AB, "map_values(. = error(.))", "5"),
        (SK, ".[] |= sort_keys(error(.x))", "3"),
        (N, "with(.[]; .[] |= error(.))", "3"),
        (M, "with(.[]; map_values(error(.)))", "2"),
        (SK, "with(.[]; sort_keys(error(.x)))", "1"),
        (M, ".[] |= with(.[]; error(.))", "3"),
        (
            D5,
            ".[] |= (.[] |= (.[] |= (.[] |= (.[] |= error(.)))))",
            "1",
        ),
    ] {
        assert_raises(filter, input, &[], msg)?;
    }
    for (input, filter, msg) in [
        (TWO, "(.a, .b) |= (. = error(.))", "4"),
        (TWO, "(.a, .b) |= ((. == 4) // (. = error(.)))", "2"),
        (TN, ".[] |= (.[]? |= error(.))", "8"),
    ] {
        assert_raises(filter, input, &["--eval-all"], msg)?;
    }
    Ok(())
}

/// `succinctly jq` keeps jq's order: jq 1.7.1 raises at the first member.
#[test]
fn jq_mode_is_unchanged_8233() -> Result<()> {
    for input in ["{\"a\":1,\"b\":5}", "[1,5]"] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr("map_values(error(.))", input, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 5), "{input}");
        assert!(stderr.trim_end().ends_with(": 1"), "{input}: {stderr}");
    }
    Ok(())
}
