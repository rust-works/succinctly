//! #8167: an object that holds a call streams the entry with the call.
//!
//! It used to evaluate every entry before it built one object, so a recursion that returns objects
//! doubled its time and memory per level under a `limit(1; ...)`.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

fn run(filter: &str) -> Result<(String, String, i32)> {
    run_yq_stdin_with_stderr(filter, "", &["--jq-extensions", "-n", "-o=json", "-I=0"])
}

/// The issue's two programs, and the recursion in the second entry, on an owned input, or below
/// another stage: 2^500 outputs each, of which one is asked for.
#[test]
fn a_recursion_of_objects_stops_at_the_first_8167() -> Result<()> {
    const FOLD: &str = "(foreach (1,2) as $x (0; . + $x))";
    for (step, base, call, kind) in [
        (
            r#"{a: f($n - 1)} | getpath(["a"]) + (1,3)"#,
            "(1,3)",
            "f(500)",
            "!!int",
        ),
        ("{k: f($n - 1), v: FOLD}", "FOLD", "f(500)", "!!map"),
        ("{v: (1,3), k: f($n - 1)}", "(1,3)", "f(500)", "!!map"),
        (
            "{k: f($n - 1), v: (1,3)}",
            "(1,3)",
            "[1] | .[0] + 1 | f(500)",
            "!!map",
        ),
    ] {
        let program =
            format!("def f($n): if $n <= 0 then {base} else {step} end; limit(1; {call}) | type")
                .replace("FOLD", FOLD);
        let answer = run(&program)?;
        assert_eq!(
            answer,
            (format!("\"{kind}\"\n"), String::new(), 0),
            "{program}"
        );
    }
    Ok(())
}

/// yq v4.53.3's answers for the same constructions with the calls written out: every combination,
/// the first entry outermost; an entry with no output drops those before it; the first entry to
/// raise names the error. The `limit` and `try` rows are not yq's: a consumer sees the objects made
/// before it stops or an error is raised, collected or not, as it does without a call.
#[test]
fn the_objects_and_errors_are_those_of_the_fold_8167() -> Result<()> {
    const DEFS: &str = r#"def e: select(false); def g: 1,2; def x: 1, error("x"); "#;
    const ROWS: &str = r#"
{"a": g, "b": (3,4)} => {"a":1,"b":3} {"a":1,"b":4} {"a":2,"b":3} {"a":2,"b":4}
{"b": (3,4), "a": g, "c": 5} => {"b":3,"a":1,"c":5} {"b":3,"a":2,"c":5} {"b":4,"a":1,"c":5} {"b":4,"a":2,"c":5}
{"a": g, "b": e, "c": (3,4)} => {"c":3} {"c":4}
{"a": 1, "b": e} =>
{"a": e, "b": (3,4)} => {"b":3} {"b":4}
{"z": select(false), "a": g, "b": 3} => {"a":1,"b":3} {"a":2,"b":3}
{"a": {"x": 1}, "a": {"y": g}} => {"a":{"x":1,"y":1}} {"a":{"x":1,"y":2}}
{"a": x, "b": error("y")} => Error: x
{"a": g, "b": error("y")} => Error: y
{"a": e, "b": error("y")} => Error: y
{"z": error("z"), "a": x} => Error: z
[limit(3; {"b": (3,4), "a": g})] => [{"b":3,"a":1},{"b":3,"a":2},{"b":4,"a":1}]
[limit(1; {"a": e, "b": (3,4)})] => [{"b":3}]
try {"a": x, "b": 2} catch . => {"a":1,"b":2} "x"
[try {"a": x, "b": 2} catch .] => [{"a":1,"b":2},"x"]
3 | [try {"a": x, "b": .} catch .] => [{"a":1,"b":3},"x"]"#;
    for row in ROWS.trim().lines() {
        let (object, expected) = row.split_once(" =>").unwrap();
        let (out, err, _) = run(&format!("{DEFS}{object}"))?;
        let answer = format!("{out}{err}").trim_end().replace('\n', " ");
        assert_eq!(answer, expected.trim_start(), "{object}");
    }
    Ok(())
}
