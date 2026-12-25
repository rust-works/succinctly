use super::*;
use crate::jq::parse;

// #4028: a shape that only forks or sequences register-neutral builtins is neutral when each
// part is, and anything else is `cannot_move_register`'s call alone.
#[test]
fn forks_and_sequences_of_neutral_builtins_are_neutral() {
    for src in [
        "now",
        "(now)",
        "now, floor",
        "((now, now), (now, now))",
        "now | floor",
        "now | tostring",
        "floor // 1",
        "now?",
        "try floor",
        "first(floor)",
        "limit(1; now, 1)",
        "(now, (floor | floor))",
        "1",
        // A body that always raises undoes what it navigated (#3965); only the whole node says
        // so, so a `try` is not peeled before it is asked.
        "try error(.a)",
        "(1, try error(.a))",
        "(1, (try error(.a))?)",
        // #4041: `abs` is `if . < 0 then - . else . end`, which navigates nothing.
        "abs",
        "now, abs",
        "(now | abs)",
        // #4041: only an `if`'s condition is a subexp, a collect backtracks, and a handler runs
        // after the fork restored the register; each is neutral when what runs is.
        "if . then now else floor end",
        "if .a then now else 1 end",
        "if . then now end",
        "[now]",
        "[now, floor]",
        "[]",
        "try now catch 0",
        "try error(.a) catch now",
        "(try now catch (floor | floor))",
    ] {
        let expr = parse(src).unwrap();
        assert!(neutral_leaves_register(&expr), "`{src}` is neutral");
    }
}

#[test]
fn a_navigation_or_an_unlisted_builtin_anywhere_is_not() {
    for src in [
        ".a",
        ".a | now",
        "now | .a",
        "now, .a",
        "now // .a",
        "pow(.; 2)",
        // A branch, an element or a handler that navigates is a navigation.
        "if . then .a else 1 end",
        "if . then 1 else .a end",
        "[.a]",
        "[now, .a]",
        "try now catch .a",
        "try .a catch now",
        "first(.a)",
        "ascii_downcase",
        // Not read: the other builtins that can hand their input back by pointer (a limit,
        // not a jq-verified refusal).
        "min",
        "ltrimstr(\"x\")",
    ] {
        let expr = parse(src).unwrap();
        assert!(!neutral_leaves_register(&expr), "`{src}` is not neutral");
    }
}

/// `expr`'s debug text with every `Paren(..)` wrapper removed, so a rewrite is compared on
/// shape and not on the parentheses it happens to add.
fn without_parens(expr: &Expr) -> String {
    let text = format!("{expr:?}");
    let mut out = String::new();
    let mut closers: Vec<bool> = Vec::new();
    let mut rest = text.as_str();
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("Paren(") {
            closers.push(true);
            rest = after;
            continue;
        }
        if c == '(' {
            closers.push(false);
        } else if c == ')' && closers.pop() == Some(true) {
            rest = &rest[1..];
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

// #4041: `P | (A, B) | F` is `P | ((A | F), (B | F))` for a neutral `F` after a comma that is
// not neutral itself, and nothing else is rewritten. The rewrite is compared as the text the
// parser gives for the distributed program, so a change of shape shows up here.
#[test]
fn a_neutral_tail_is_pushed_into_the_siblings_of_the_comma_it_follows() {
    for (src, distributed) in [
        ("(.a, now) | floor", "((.a | floor), (now | floor))"),
        (
            "(.a, now) | floor | abs",
            "((.a | floor | abs), (now | floor | abs))",
        ),
        (
            "(.a, now) | (floor, ceil)",
            "((.a | (floor, ceil)), (now | (floor, ceil)))",
        ),
        ("1 | (.a, now) | floor", "1 | ((.a | floor), (now | floor))"),
        // The last comma with a neutral tail is the one distributed over.
        (
            "(.a, now) | (.b, now) | floor",
            "(.a, now) | ((.b | floor), (now | floor))",
        ),
        // A nested comma is distributed in turn.
        (
            "(.a, (.b, now)) | floor",
            "((.a | floor), ((.b | floor), (now | floor)))",
        ),
    ] {
        let expr = parse(src).unwrap();
        let want = parse(distributed).unwrap();
        let got = distribute_neutral_tail(&expr).unwrap_or_else(|| panic!("`{src}` rewrites"));
        assert_eq!(without_parens(&got), without_parens(&want), "`{src}`");
    }
}

/// [`entry_marker_shape`] of `src` by name, so a test tells `none` from `opaque`.
fn marker_shape(src: &str) -> &'static str {
    match entry_marker_shape(&parse(src).unwrap()) {
        EntryMarkers::None => "none",
        EntryMarkers::Forwarded => "forwarded",
        EntryMarkers::Opaque => "opaque",
    }
}

// #4059, #4063: a pipe reads its last stage's register statements when every stage ahead
// of it is neutral, after dropping the trailing `.` and `select(f)` stages that only forward the statement of
// the one before them; behind a head that may navigate it is classified as it always was.
#[test]
fn a_pipe_reads_its_last_stage_behind_neutral_heads() {
    for (src, shape) in [
        ("1 | (now, floor)", "forwarded"),
        ("now | (now, floor)", "forwarded"),
        ("1 | 2 | (now, floor)", "forwarded"),
        ("1 | ((now, floor) // 5)", "forwarded"),
        ("1 | if . then (now, floor) else 1 end", "forwarded"),
        (". | (now, .a)", "forwarded"),
        ("1 | .a", "none"),
        ("1 | (.a, .b)", "none"),
        (". | .b?", "none"),
        // A trailing `.` forwards the statement before it (`1` states none).
        ("1 | .", "none"),
        ("(1, 2) | .", "forwarded"),
        ("(now, .a) | .", "forwarded"),
        ("(now, .a) | . | .", "forwarded"),
        // A head that may navigate: only the last stage's own producers count, as before.
        (".a | (now, floor)", "none"),
        (".a | .", "none"),
        ("(.a, .b) | .", "none"),
        (". | .b? | tostring", "opaque"),
        // #4123: a trailing `.` or `select(f)` after a seed producer forwards its statement.
        (".. | .", "forwarded"),
        (".. | select(true)", "forwarded"),
        (". | select(.a?) | .", "forwarded"),
    ] {
        assert_eq!(marker_shape(src), shape, "entry_marker_shape({src})");
    }
}

// #4129: a destructuring bind is read from its body alone. Its source and the pattern's computed
// keys are subexps that state nothing into the sink, so a `.` there is not a producer; one in the
// body is, and reads a register the pattern's walk already moved, so it stays opaque.
#[test]
fn a_destructuring_bind_reads_by_its_body_4129() {
    for (src, shape) in [
        (". as [$a] | $a", "none"),
        (". as {a:$a} | $a", "none"),
        (". as [$a] ?// [$b] | 1", "none"),
        (". as {(.a):$a} | $a", "none"),
        // #4488: but the bare `$x` a `?//` chain falls back to runs no pattern step, so it
        // states the register at the bind's entry itself, when the body navigates nothing.
        (". as [$a] ?// $a | 1", "forwarded"),
        (". as $a ?// [$a] | $a", "forwarded"),
        (". as {a:$a} ?// [$a] ?// $a | 1", "forwarded"),
        (". as [$a] ?// $a | .a", "none"),
        // A producer in a computed key or in the source states nothing into the sink.
        (". as {(try .a catch 1):$a} | $a", "none"),
        ("(.. | .) as [$a] | $a", "none"),
        // #4490: a producer in the body states against the bind's own entry (a step hands the body
        // a seed carrying the register it moved), so the bind hosts nothing the stage must read.
        (". as [$a] | .", "none"),
        (". as [$a] ?// $a | ..", "none"),
        (". as [$a] | try 1 catch 2", "none"),
        (". as [$a] | (1, .)", "none"),
        // The handler's outputs state the register whatever the body is, so a `try` over a
        // bind is read for them, and for whatever the body honestly states.
        ("try (. as [$a] | $a) catch 7", "forwarded"),
        ("try (. as {a:$a} ?// $a | 1) catch 7", "forwarded"),
        ("try (. as [$a] | .) catch 7", "forwarded"),
        ("try (. as [$a] | (., 1)) catch 7", "forwarded"),
        // A bind behind a navigating stage: the pipe's outputs are placed by its stages, and a
        // bind's source is a subexp. A producer in the body after the navigation stays opaque.
        ("try (.a | . as [$a] | $a) catch 7", "forwarded"),
        (".a | . as [$a] | $a", "none"),
        (".a | . as [$a] | .", "opaque"),
        // A computed key forks the walk, and each branch states its own register (#4527).
        (". as {(.):$a} | .", "none"),
        (". as {(.):$a} | $a", "none"),
        ("try (. as {(.):$a} | .) catch 7", "forwarded"),
        ("try (. as {(.):$a} | $a) catch 7", "forwarded"),
        // A `try` with no handler has nothing to state.
        ("try (. as [$a] | $a)", "none"),
    ] {
        assert_eq!(marker_shape(src), shape, "entry_marker_shape({src})");
    }
}

// #4129: a fold that destructures states its register per result on an untracked entry, and does
// so under a `try` whose handler navigates nothing (the handler's outputs state the `try`'s
// entry). A handler that navigates, or yq mode, keeps the whole-stage answer.
#[test]
fn a_fold_under_a_handler_states_its_register_per_result_4129() {
    let stated = |filter: &str| {
        let expr = parse(filter).unwrap();
        (
            reduce_states_register_on_untracked_entry::<JqSemantics>(&expr),
            foreach_states_register_on_untracked_entry::<JqSemantics>(&expr),
        )
    };
    assert_eq!(stated("reduce . as [$a] (0; .)"), (true, false));
    assert_eq!(stated("foreach . as [$a] (0; .; .)"), (false, true));
    assert_eq!(
        stated("try (reduce . as [$a] (0; .)) catch 7"),
        (true, false)
    );
    assert_eq!(
        stated("(try (reduce . as [$a] (0; .)) catch 7)?"),
        (true, false)
    );
    assert_eq!(
        stated("try (foreach . as {a:$a} (0; .; .)) catch 7"),
        (false, true)
    );
    assert_eq!(
        stated("try (try (reduce . as [$a] (0; .)) catch 7) catch 8"),
        (true, false)
    );
    // A handler that navigates may have moved the register the output is read against.
    assert_eq!(
        stated("try (reduce . as [$a] (0; .)) catch .a"),
        (false, false)
    );
    assert_eq!(
        stated("try (foreach . as [$a] (0; .; .)) catch .a"),
        (false, false)
    );
    // Not a fold.
    assert_eq!(stated("try (. as [$a] | $a) catch 7"), (false, false));
    let yq = parse("try (reduce . as [$a] (0; .)) catch 7").unwrap();
    assert!(!reduce_states_register_on_untracked_entry::<YqSemantics>(
        &yq
    ));
}

// #4527: an array key on an array input is jq's subarray search in a pattern step too, and only
// in jq mode: yq has no such key, and an array key on anything else is `child`'s own error.
#[test]
fn a_pattern_array_key_is_a_subarray_search_in_jq_mode_only_4527() {
    let key = OwnedValue::Array(vec![OwnedValue::Bool(true)].into());
    let input = OwnedValue::Array(vec![OwnedValue::Bool(true)].into());
    let step = PatternKey::Computed(&key);
    assert!(matches!(
        step.component::<JqSemantics>(&input),
        Ok(Expr::ArrayKey(_))
    ));
    assert!(step.component::<YqSemantics>(&input).is_err());
    assert!(step.component::<JqSemantics>(&OwnedValue::Null).is_err());
    let object = OwnedValue::Object(IndexMap::new().into());
    assert!(step.component::<JqSemantics>(&object).is_err());
}

/// [`entry_marker_shape`] of a program once its leading `def` is bound, as the resolver sees
/// it (a call is an `Expr::DefCall`, not the `FuncCall` the parser writes).
fn bound_marker_shape(src: &str) -> &'static str {
    let parsed = parse(src).unwrap();
    let Expr::FuncDef {
        name,
        params,
        body,
        then,
        bound,
    } = &parsed
    else {
        panic!("`{src}` starts with a def");
    };
    let bound_then = bind_def(name, params, body, then, bound);
    match entry_marker_shape(&bound_then) {
        EntryMarkers::None => "none",
        EntryMarkers::Forwarded => "forwarded",
        EntryMarkers::Opaque => "opaque",
    }
}

// #3914: a zero-argument `def` call reads as its body, because the resolver's `DefCall` arm
// resolves the bound body against the same input, frame and sink.
#[test]
fn a_def_call_reads_as_its_body_3914() {
    for (src, shape) in [
        ("def f: ..; f", "forwarded"),
        ("def f: try ..; f", "forwarded"),
        ("def f: if false then .. else 1 end; f", "forwarded"),
        ("def f: 1; f", "none"),
        ("def f: .a; f", "none"),
        // A pipe in the body reads as it would written in place (#4123).
        ("def f: .. | .; f", "forwarded"),
        ("def f: .. | .a; f", "opaque"),
        ("def f: [..]; f", "opaque"),
        // A call with an argument binds code the shape cannot see.
        ("def f(a): ..; f(1)", "opaque"),
        // The call forwards like the body it names, under the wrappers that forward.
        ("def f: ..; first(f)", "forwarded"),
        ("def f: ..; (f, 1)", "forwarded"),
        ("def f: ..; (f | .)", "forwarded"),
        // A call within a call.
        ("def f: ..; def g: f; g", "forwarded"),
    ] {
        assert_eq!(bound_marker_shape(src), shape, "entry_marker_shape({src})");
    }
}

// #3914: the walk looks through a bounded number of `def` bodies, then reads a call as opaque.
// The budget is a count shared by the whole walk, so the chain's cut-off is exact.
#[test]
fn a_def_call_walk_is_bounded_by_a_body_budget_3914() {
    let chain = |links: u32| {
        let mut src = String::from("def f0: ..; ");
        for i in 1..=links {
            src.push_str(&format!("def f{i}: f{}; ", i - 1));
        }
        src.push_str(&format!("f{links}"));
        bound_marker_shape(&src)
    };
    // `links + 1` calls are charged: the last link's, and each body's call to the one before.
    assert_eq!(chain(DEF_CALL_SHAPE_BUDGET - 1), "forwarded");
    assert_eq!(chain(DEF_CALL_SHAPE_BUDGET), "opaque");
    assert_eq!(chain(DEF_CALL_SHAPE_BUDGET + 8), "opaque");
}

// #3914 review: nested calls multiply -- every level a comma of `k` calls to the level
// below -- so a depth cap alone left the walk `k^depth` long (5 levels of 60 took 28 s). One
// budget per walk answers it at once.
#[test]
fn a_fan_of_def_calls_is_not_walked_exponentially_3914() {
    let levels = 5;
    let fan = 60;
    let mut src = String::from("def f0: ..; ");
    for i in 1..=levels {
        let calls = vec![format!("f{}", i - 1); fan].join(", ");
        src.push_str(&format!("def f{i}: ({calls}); "));
    }
    src.push_str(&format!("f{levels}"));
    let started = std::time::Instant::now();
    let shape = bound_marker_shape(&src);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "the walk took {:?}",
        started.elapsed()
    );
    // Past the budget a call is opaque, and one opaque sibling spoils the comma.
    assert_eq!(shape, "opaque");
}

#[test]
fn nothing_else_is_pushed_anywhere() {
    for src in [
        // No comma, or the comma is the last stage.
        ".a | floor",
        "(.a, now)",
        "floor | (.a, now)",
        // The comma is neutral on its own: nothing to gain.
        "(now, floor) | abs",
        // A tail that navigates, or holds an unlisted builtin.
        "(.a, now) | .b",
        "(.a, now) | floor | .b",
        "(.a, now) | min",
        // Not a pipe.
        "(.a, now)",
        "now",
    ] {
        let expr = parse(src).unwrap();
        assert!(
            distribute_neutral_tail(&expr).is_none(),
            "`{src}` is left alone"
        );
    }
}
