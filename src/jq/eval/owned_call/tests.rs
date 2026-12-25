use super::*;
use crate::jq::share_stats;
use core::cell::Cell;

thread_local! {
    static CLOSED: Cell<bool> = const { Cell::new(false) };
    static ENTERED: Cell<usize> = const { Cell::new(0) };
    static COMMAS: Cell<usize> = const { Cell::new(0) };
    static VALUE_PIPES: Cell<usize> = const { Cell::new(0) };
}

/// Whether a test closed the door, to compare its answers with the route it replaces.
pub(super) fn closed() -> bool {
    CLOSED.with(Cell::get)
}

/// Count an entry of the door.
pub(super) fn entered() {
    ENTERED.with(|n| n.set(n.get() + 1));
}

fn entries() -> usize {
    ENTERED.with(Cell::get)
}

/// Count a pipe [`value_pipe`] was asked to run (#7893).
pub(super) fn value_pipe_taken() {
    VALUE_PIPES.with(|n| n.set(n.get() + 1));
}

fn value_pipes() -> usize {
    VALUE_PIPES.with(Cell::get)
}

/// Count a `,` the door ran (#7893).
pub(super) fn comma_taken() {
    COMMAS.with(|n| n.set(n.get() + 1));
}

fn commas() -> usize {
    COMMAS.with(Cell::get)
}

/// Every output of `program` over `input` through the owned evaluator, then how it ended.
fn run(program: &str, input: &OwnedValue, door: bool) -> (Vec<String>, String) {
    let expr = crate::jq::parse(program).unwrap();
    CLOSED.with(|c| c.set(!door));
    let mut out = Vec::new();
    let flow = eval_each_owned::<JqSemantics>(&expr, input, false, Reentry::REBUILT, &mut |v| {
        out.push(v.to_json());
        Demand::Continue
    });
    CLOSED.with(|c| c.set(false));
    let end = match flow {
        Flow::Exhausted => "exhausted".to_string(),
        Flow::Stopped { pending } => format!("stopped, pending {pending:?}"),
        Flow::Escaped(Control::Error(error)) => format!("error: {error}"),
        Flow::Escaped(control) => format!("escaped: {control:?}"),
    };
    (out, end)
}

/// #7483: a recursion that threads a state through its calls writes into the state where it
/// lies. The state carries a 100 kB string the program never touches: its allocation is the one
/// the answer holds, no copy-on-write copied anything, and nothing was written out and indexed
/// again. Before the door every call bridged the state (the first row bridged it at each of its
/// 127 calls), and the tail loop's `cur` held a second reference to the state each stage
/// wrote (the second row copied the growing `p` at every round).
#[test]
#[allow(clippy::literal_string_with_formatting_args)] // STYLE-0004: jq object literals, not format strings
fn def_call_recursion_writes_the_state_in_place_7483() {
    let big = "x".repeat(100_000);
    let state = || {
        OwnedValue::object_from([
            ("x".to_string(), OwnedValue::string(big.as_str())),
            ("a".to_string(), OwnedValue::Int(0)),
            ("i".to_string(), OwnedValue::Int(0)),
            ("p".to_string(), OwnedValue::object_from([])),
            ("v".to_string(), OwnedValue::array_from(Vec::new())),
        ])
    };
    let text = |value: &OwnedValue| match value {
        OwnedValue::Object(map) => match map.get("x") {
            Some(OwnedValue::String(text)) => text.as_ptr(),
            other => panic!("missing sibling: {other:?}"), // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- no row writes `x` (#7483)"
        },
        other => panic!("expected an object: {other:?}"), // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- every row answers the state (#7483)"
    };
    for (program, read, want) in [
        (
            "def f($n): if $n == 0 then .a = 1 else f($n - 1) | f($n - 1) | .a += 1 end; f(6)",
            "a",
            "7",
        ),
        (
            r#"def f: if .i >= 50 then . else (.p["k\(.i)"] = 1 | .i += 1 | f) end; f"#,
            "p",
            &format!(
                "{{{}}}",
                (0..50)
                    .map(|i| format!("\"k{i}\":1"))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        ),
        ("def f: .a += 1; f | f | f", "a", "3"),
        (
            "def f($n): if $n == 0 then . else f($n - 1) | .v += [$n] end; f(5)",
            "v",
            "[1,2,3,4,5]",
        ),
        (
            "def f($n): if $n == 0 then . else (.a += $n | f($n - 1)) end; f(4)",
            "a",
            "10",
        ),
    ] {
        let input = state();
        let before = text(&input);
        let expr = crate::jq::parse(program).unwrap();
        let reindexed = crate::jq::value::reindex_count::get();
        let mut out = Vec::new();
        let (flow, copies) = share_stats::measure(|| {
            eval_moved::<JqSemantics>(&expr, input, false, &mut |v| {
                out.push(v);
                Demand::Continue
            })
        });
        assert!(
            matches!(flow, Flow::Exhausted),
            "{program}: did not run to its end"
        );
        assert_eq!(out.len(), 1, "{program}");
        let OwnedValue::Object(map) = &out[0] else {
            panic!("{program}: {:?}", out[0]); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- every row answers the state (#7483)"
        };
        assert_eq!(
            map.get(read).map(OwnedValue::to_json).as_deref(),
            Some(want),
            "{program}"
        );
        assert_eq!(
            text(&out[0]),
            before,
            "{program}: the untouched sibling was copied"
        );
        assert!(copies.is_empty(), "{program}: forced copies {copies:?}");
        assert_eq!(
            crate::jq::value::reindex_count::get(),
            reindexed,
            "{program}: a call re-indexed the state"
        );
        // The discriminator: with the door closed the call bridges the state, as before. On
        // a thread with a stack of its own, registered as the CLI registers its evaluation
        // stack (`with_stack_budget`): the document route no longer settles a call at a pipe's
        // head (#8332), so `f($n - 1) | f($n - 1)` nests every call there, which overflowed
        // the test runner's default thread at depth 6 instead of reaching its floor.
        const STACK: usize = 64 * 1024 * 1024;
        let (bridged, exhausted, answers) = std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(STACK)
                .spawn_scoped(scope, || {
                    crate::jq::eval::with_stack_budget(STACK, || {
                        let expr = crate::jq::parse(program).unwrap();
                        CLOSED.with(|c| c.set(true));
                        let reindexed = crate::jq::value::reindex_count::get();
                        let mut answers = Vec::new();
                        let flow = eval_moved::<JqSemantics>(&expr, state(), false, &mut |v| {
                            answers.push(match &v {
                                OwnedValue::Object(map) => map.get(read).map(OwnedValue::to_json),
                                _ => None,
                            });
                            Demand::Continue
                        });
                        CLOSED.with(|c| c.set(false));
                        (
                            crate::jq::value::reindex_count::get() > reindexed,
                            matches!(flow, Flow::Exhausted),
                            answers,
                        )
                    })
                })
                .expect("spawns")
                .join()
                .expect("the closed door's run does not panic")
        });
        assert!(bridged, "{program}: the closed door did not bridge");
        // And it ran to its end with the door's answer: the bridge at every call, as deep.
        assert!(
            exhausted,
            "{program}: the closed door's run did not run to its end"
        );
        assert_eq!(
            answers,
            [Some(want.to_string())],
            "{program}: the closed door's answer"
        );
    }
}

/// #7483: the door answers what the route it replaces answers -- outputs, their order and how
/// the run ends -- over programs that backtrack into a value a call, a pipe or an `if` was
/// handed, which is where a value consumed too early would show: several outputs of a call, a
/// branch or a closure argument, a state bound to a variable and read after a write, `label`,
/// `limit`, `first`, `try`, `reduce`/`foreach` and `path` inside a definition. Every row must
/// enter the door at least once; the CLI rows in `tests/jq_cli/i7483.rs` pin jq 1.7.1's
/// answers.
#[test]
#[allow(clippy::literal_string_with_formatting_args)] // STYLE-0004: jq object literals, not format strings
fn door_answers_as_the_route_it_replaces_7483() {
    let input = OwnedValue::object_from([
        ("a".to_string(), OwnedValue::Int(0)),
        (
            "x".to_string(),
            OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]),
        ),
    ]);
    for program in [
        "def f($n): if $n == 0 then .a = 1 else f($n - 1) | f($n - 1) | .a += 1 end; f(3)",
        "def f($n): if $n == 0 then (.a = 1), (.a = 2) else f($n - 1) | f($n - 1) | .c += 1 end; [f(2) | [.a, .c]]",
        "def f($n): if $n == 0 then . else (f($n - 1) | .c += 1), (f($n - 1) | .d += 1) end; [f(2)]",
        "def f: .a = 1, .a = 2; [f]",
        "def f: (.a = 1), .; [f, .]",
        "def f: if .a then .b = 1 else .c = 2 end; f, (.a = 1 | f)",
        "def f(g): g | .z = 1; [f(.a = 2, .a = 3)]",
        "def f: . as $s | .a = 1 | [$s, .]; f",
        "def f($v): .a = $v; . as $o | f(1) | [$o, .]",
        "def f: .x[0] = 9; . as $o | f | [., $o]",
        "def f: if .a < 3 then .a += 1 | f else . end; f, .",
        "def f: if .a < 3 then .a += 1 | f else . end; . as $o | f | [., $o]",
        "def f: if .a < 3 then (.a += 1 | f), . else . end; [f | .a]",
        "def f: label $out | (.a = 1 | ., break $out), .a = 2; [f]",
        "def f: first((.a = 1), (.a = 2)); f",
        "def f: limit(2; .a = (1, 2, 3)); [f]",
        "def f: try ((.a = 1), error(\"e\")) catch \"c\"; [f]",
        "def f: (.a = 1), error(\"e\"); [try f catch .]",
        "def f: .a.b = 1; try f catch .",
        "def f: reduce range(3) as $i (.; .a += $i); f, f",
        "def f: [foreach range(3) as $i (.; .a += $i)]; f",
        "def f: path(.a, .x[0]); [f]",
        "def f: getpath([\"a\"]), setpath([\"a\"]; 9), del(.a); [f]",
        "def f($n): if $n == 0 then . else f($n - 1) as $r | $r | .x += [$n] end; f(3)",
        "def f($n): if $n == 0 then . else f($n - 1) | .x += [$n] end; f(3), .",
        "def f(n): if n == 0 then . else f(n - 1) | .a += 1 end; f(4)",
        "def f: if .a > 0 then .a -= 1 | f | .r += 1 else .r = 0 end; .a = 3 | [f, .]",
        "def f: if . then .a = 1 elif .b then .c = 1 else empty end; f",
        "def f: if .a then error(\"x\") else .b = 1 end; .a = 1 | try f catch \"caught\"",
        "def f: if (.a, .b) then .c = 1 else .d = 1 end; [f]",
        "def f: def g: .a += 1; g | g; f",
        "def f($x; $y): .a = $x + $y; [f(1, 2; 3, 4)]",
        "def f($x): .b = $x; f(.x)",
        "def f: walk(if type == \"number\" then . + 1 else . end); f",
        "def f: recurse(if .a < 3 then .a += 1 else empty end); [f | .a]",
    ] {
        let before = entries();
        let (bridged, bridged_end) = run(program, &input, false);
        assert_eq!(entries(), before, "{program}: the closed door was entered");
        let (answered, answered_end) = run(program, &input, true);
        assert!(entries() > before, "{program}: the door was not entered");
        assert_eq!(
            (answered, answered_end),
            (bridged, bridged_end),
            "{program}"
        );
    }
    // yq mode keeps its route.
    let expr = crate::jq::parse("def f: .a = 1; f | f").unwrap();
    let before = entries();
    let _ = eval_each_owned::<YqSemantics>(&expr, &input, false, Reentry::REBUILT, &mut |_| {
        Demand::Continue
    });
    assert_eq!(entries(), before, "yq mode entered the door");
}
/// #7893: a `,` one of whose branches ends in a call to a def that may recurse answers through
/// the door as it did through the bridge: its outputs and their order, a consumer that stops
/// it, an error or a `break` in a branch, a write in a branch that must not show in the next,
/// `?`, and a `,` under another. The marked rows must run their `,` through the door; a `,`
/// with no such call never does.
#[test]
#[allow(clippy::literal_string_with_formatting_args)] // STYLE-0004: jq object literals, not format strings
fn a_comma_that_hands_on_a_recursion_answers_as_the_bridge_7893() {
    let number = OwnedValue::Int(4);
    let object = OwnedValue::object_from([
        ("a".to_string(), OwnedValue::Int(3)),
        (
            "x".to_string(),
            OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]),
        ),
    ]);
    for (program, input, taken) in [
        // The issue's, the call first and last, and three branches.
        ("def f: if . > 0 then (. - 1 | f), . else . end; [f]", &number, true),
        ("def f: if . > 0 then ., (. - 1 | f), -. else . end; [f]", &number, true),
        ("def f: if . > 0 then (. - 1 | f), (. - 2 | f), . else . end; [f]", &number, true),
        ("def f: (if . > 0 then . - 1 | f else empty end), .; [f]", &number, true),
        ("def f: if . > 0 then (. - 1 | f), . else . end; first(f)", &number, false),
        ("def f: if . > 0 then (. - 1 | f), . else . end; [limit(3; f)]", &number, false),
        ("def f: if . > 0 then (. - 1 | f), . else . end; [f | select(. != 2)]", &number, false),
        ("def f: if . > 0 then (. - 1 | f), . else . end; reduce f as $x (0; . + $x)", &number, false),
        ("def f: if . > 0 then (. - 1 | f), . else . end; [foreach f as $x (0; . + $x)]", &number, false),
        ("def f: if . > 0 then (. - 1 | f), . else . end; last(f)", &number, false),
        ("def f: if . > 0 then (. - 1 | f), . else . end; [f, f]", &number, false),
        ("def f: if . > 0 then (. - 1 | f), . else . end; [.[]? , f]", &number, false),
        // A closure parameter, a second def, a `$`-parameter.
        ("def f(g): if . > 0 then (. - 1 | f(g)), g else g end; [f(. * 2)]", &number, false),
        ("def f: def g: if . > 0 then (. - 1 | f), . else . end; g; [f]", &number, false),
        ("def f($n): if $n > 0 then f($n - 1), $n, . else $n end; [f(3)]", &number, false),
        ("def f($n): if $n > 0 then (. + 1 | f($n - 1)), . else . end; [f(3)]", &number, false),
        // Errors, `try`, `?`, `label` and `break`.
        ("def f: if . > 0 then (. - 1 | f), error(\"e\\(.)\") else . end; [try f catch .]", &number, false),
        ("def f: if . > 0 then (. - 1 | f), error(\"e\\(.)\") else . end; [f]", &number, false),
        ("def f: if . > 0 then (. - 1 | f), (.a)? else . end; [f]", &number, false),
        ("def f: if . > 0 then ((. - 1 | f), .a)? else . end; [f]", &number, false),
        ("def f: if . > 0 then (. - 1 | f), .a else . end; [.[]?, (f)?]", &number, false),
        ("def f: if . > 0 then (. - 1 | f), .a else . end; try [f] catch .", &number, false),
        ("def f: label $out | if . > 0 then (. - 1 | f), break $out, . else . end; [f]", &number, false),
        ("def f: if . > 0 then (. - 1 | f), ., empty, (1, 2) else . end; [f]", &number, false),
        ("def f: if . > 2 then (. - 1 | f), (label $l | ., break $l, 9) else . end; [f]", &number, false),
        // A write in one branch is not seen by the next, nor by the caller's value.
        ("def f: if .a > 0 then (.a -= 1 | f), . else . end; [f | .a]", &object, true),
        ("def f: if .a > 0 then (.a -= 1 | .x += [0] | f), (.x[0] = 9), . else . end; [f]", &object, false),
        ("def f: if .a > 0 then (.a -= 1 | f), .x else .x[1] = 7 end; . as $o | [f, $o]", &object, false),
        ("def f: if .a > 0 then (.b = 1), (.a -= 1 | f) else . end; [f | [.a, .b]]", &object, false),
        ("def f: if .a > 0 then (.a -= 1 | f | .c += 1), (.a -= 1 | f) else .c = 0 end; [f | .c]", &object, false),
        ("def f: if .a > 0 then (.a -= 1 | f), path(.a), getpath([\"x\", 0]) else . end; [f]", &object, false),
        ("def f: if .a > 0 then (.a -= 1 | f), (.x | length), keys else .a end; [f]", &object, false),
        ("def f: if .a > 0 then (.a -= 1 | f), del(.x), to_entries else . end; [f]", &object, false),
        ("def f: if .a > 0 then (.a -= 1 | f), $__loc__, (.x | add) else empty end; [f]", &object, false),
    ] {
        let before = commas();
        let (bridged, bridged_end) = run(program, input, false);
        assert_eq!(commas(), before, "{program}: the closed door ran a `,`");
        let (answered, answered_end) = run(program, input, true);
        // Asserted where the recursion is known to cross the owned route; a row not marked may
        // or may not (a body under `label` or `?`, a program that binds a variable).
        assert!(!taken || commas() > before, "{program}: the door ran no `,`");
        assert_eq!(
            (answered, answered_end),
            (bridged, bridged_end),
            "{program}"
        );
    }
    // The issue's pipe hands the step's value down, and the call under it is given the sink of
    // the `,`.
    let before = value_pipes();
    run(
        "def f: if . > 0 then (. - 1 | f), . else . end; [f]",
        &number,
        true,
    );
    assert!(value_pipes() > before, "`. - 1 | f` was not handed down");
    // No branch ends in a call that may recurse: the bridge's, which indexes the value once.
    for program in [
        "(.a, .x[0]), (.x | length)",
        "def k: .a; [(k, .x[1]), k]",
        "def k: .a; [(.x[1] | k), k, (.x | length)]",
        "def f: if .a > 0 then .a -= 1 | f else . end; [(f | .a), .a]",
    ] {
        let before = commas();
        let (bridged, bridged_end) = run(program, &object, false);
        let (answered, answered_end) = run(program, &object, true);
        assert_eq!(commas(), before, "{program}: the door ran its `,`");
        assert_eq!(
            (answered, answered_end),
            (bridged, bridged_end),
            "{program}"
        );
    }
}

/// #7702: a fold or loop step whose UPDATE is a call to a `def` runs through the door with the
/// state handed down, so the run re-indexes the state a fixed number of times however many steps
/// it takes; with the door closed it re-indexes the state at every step, as before. Every row
/// answers as the route it replaces: `reduce`, `foreach` with and without an EXTRACT (a call
/// too), `until`, `while`, `recurse` and `limit`, and a pipe of a call and a write.
#[test]
#[allow(clippy::literal_string_with_formatting_args)] // STYLE-0004: jq object literals, not format strings
fn fold_and_loop_steps_that_call_a_def_take_the_door_7702() {
    let defs = "def f($v): .a = $v; def g: .a; ";
    for (program, steps) in [
        ("{x:[range(200)]} | reduce range(60) as $i (.; f($i)) | .a", 60),
        ("{x:[range(200)]} | [foreach range(60) as $i (.; f($i); .a)] | length", 60),
        ("{x:[range(200)]} | [foreach range(60) as $i (.; f($i); g)] | add", 60),
        ("{x:[range(200)], a:0} | until(.a >= 60; f(.a + 1)) | .a", 60),
        ("{x:[range(200)], a:0} | [while(.a < 60; f(.a + 1)) | .a] | length", 60),
        ("{x:[range(200)], a:0} | [recurse(if .a < 60 then f(.a + 1) else empty end) | .a] | length", 60),
        ("{x:[range(200)], a:0} | last(limit(60; recurse(f(.a + 1)))) | .a", 60),
        ("{x:[range(200)], n:0} | reduce range(60) as $i (.; f($i) | .n += 1) | .n", 60),
    ] {
        let program = format!("{defs}{program}");
        let count = |door: bool| {
            let before = crate::jq::value::reindex_count::get();
            let answer = run(&program, &OwnedValue::Null, door);
            (answer, crate::jq::value::reindex_count::get() - before)
        };
        let (bridged, bridged_reindexes) = count(false);
        let (answered, reindexes) = count(true);
        assert_eq!(answered, bridged, "{program}");
        assert!(
            bridged_reindexes >= steps,
            "{program}: the closed door re-indexed {bridged_reindexes} times"
        );
        assert!(reindexes <= 4, "{program}: {reindexes} re-indexes over {steps} steps");
    }
}

/// #8569: `moved_past_front_doors` consumes a uniquely owned call result directly into
/// `transpose_into_owned` (bare, followed by more stages, `transpose?`, and error) instead of
/// borrowing and re-indexing it.
#[test]
fn owned_call_pipe_moves_into_transpose_8569() {
    // `f` builds a fresh (uniquely owned) array so `call_pipe` hands it by move to
    // `RestPipe::run_moved` -> `moved_past_front_doors` -> `step_owned_transpose_pipe`.
    for (program, want_moves) in [
        ("def f: [[1,2],[3,4]]; f | transpose", 1),
        ("def f: [[1,2],[3,4]]; f | (transpose | length)", 1),
        ("def f: [1]; f | transpose?", 0),
        ("def f: [1]; f | transpose", 0),
    ] {
        let bridged = run(program, &OwnedValue::Null, false);
        let moves_before = transpose_move_count::get();
        let reindexes_before = crate::jq::value::reindex_count::get();
        let answered = run(program, &OwnedValue::Null, true);
        let moves = transpose_move_count::get() - moves_before;
        let reindexes = crate::jq::value::reindex_count::get() - reindexes_before;
        assert_eq!(answered, bridged, "{program}");
        assert_eq!(moves, want_moves, "{program}: moves={moves}");
        assert_eq!(reindexes, 0, "{program}: reindexes={reindexes}");
    }
}
