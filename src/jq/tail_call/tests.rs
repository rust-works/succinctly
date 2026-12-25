use super::*;
use crate::jq::eval::{bind_def_call_body, install_def_calls, MAX_LOOP_ROUNDS};
use crate::jq::parse;

/// The definition of `def f: <body>; f`, as the evaluators hold it.
fn definition(src: &str) -> Rc<FuncDefData> {
    let Expr::FuncDef {
        name, params, body, ..
    } = parse(src).expect("parses")
    else {
        panic!("`{src}` does not start with a def");
    };
    Rc::new(FuncDefData::new(name, params, *body))
}

/// The last definition of a program of defs, as the evaluators hold it: the calls in its
/// body to the defs before it are installed, and its own are still calls by name.
fn last_definition(src: &str) -> Rc<FuncDefData> {
    let mut earlier: Vec<Rc<FuncDefData>> = Vec::new();
    let mut rest = parse(src).expect("parses");
    while let Expr::FuncDef {
        name,
        params,
        body,
        then,
        ..
    } = rest
    {
        let body = earlier
            .iter()
            .fold(*body, |body, def| install_def_calls(&body, def, 0, false));
        earlier.push(Rc::new(FuncDefData::new(name, params, body)));
        rest = *then;
    }
    earlier.pop().expect("a def")
}

#[test]
fn the_spine_ends_in_a_call_that_can_bring_the_loop_round_5379() {
    // (program, reachable in jq mode, reachable in yq mode)
    for (src, jq, yq) in [
        ("def f: f; f", true, true),
        ("def f: if . < 3 then . + 1 | f else . end; f", true, true),
        ("def f: if . < 3 then . else . + 1 | f end; f", true, true),
        (
            "def f: if . < 3 then . + 1 | f elif . < 5 then . | f else . end; f",
            true,
            true,
        ),
        ("def f: (. + 1 | f); f", true, true),
        ("def f: ., (. + 1 | f); f", true, true),
        // A def declared in the body: the call to it, or to the def from inside it.
        ("def f: def g: f; . + 1 | g; f", true, true),
        // A local helper used as the condition or a stage settles for the walk's purposes.
        (
            "def f: def step: . + 1; if . < 3 then step | f else . end; f",
            true,
            true,
        ),
        // Passed through in jq mode only.
        ("def f: . as $x | f; f", true, false),
        (
            "def f: . as $x | if $x then . + 1 | f else . end; f",
            true,
            false,
        ),
        // The call is in the body of an `as` whose source is a generator.
        ("def f: .[] as $x | f; f", false, false),
        // A call that is not last, or not a call, or not a jump in jq.
        ("def f: f | . + 1; f", false, false),
        ("def f: [f]; f", false, false),
        ("def f: 1 + f; f", false, false),
        ("def f: f, 1; f", false, false),
        ("def f: try f catch .; f", false, false),
        ("def f: f?; f", false, false),
        ("def f: label $out | f; f", false, false),
        ("def f: if f then . else . end; f", false, false),
        ("def f: . + 1; f", false, false),
        ("def f: if . < 3 then 1 else 2 end; f", false, false),
        // The walk cannot pass a stage that may yield more than once.
        ("def f: .[]? | f; f", false, false),
        ("def f: ., (.[]? | f); f", false, false),
        (
            "def f: if (.[]? | . > 1) then f else . end; f",
            false,
            false,
        ),
    ] {
        let def = definition(src);
        assert_eq!(tail_reachable(&def, true), jq, "jq mode: `{src}`");
        assert_eq!(tail_reachable(&def, false), yq, "yq mode: `{src}`");
    }
}

/// A call to an earlier def is a helper, already resolved in the raw body: it runs its
/// own loop if it has one, and nothing it calls can come back, so a body that ends in
/// one is not the loop's to walk. Nor is a closure parameter, or a call to a def with a
/// parameter, or to another def's name.
#[test]
fn a_trailing_call_that_cannot_come_back_is_not_a_loop_5379() {
    for (src, why) in [
        ("def render: . + 1; def top: sort | render; top", "a helper"),
        ("def ap(g): g; ap(1)", "a closure parameter"),
        ("def f: other; f", "another def's name"),
        (
            "def f($n): if $n > 0 then f else . end; f(3)",
            "a zero-argument call is not a call to a def that takes a parameter",
        ),
    ] {
        assert!(
            !tail_reachable(&last_definition(src), true),
            "{why}: `{src}`"
        );
    }
}

#[test]
fn a_stage_settles_when_it_answers_at_most_once_5379() {
    for (src, want) in [
        // The recognitions `single_valued_pure` and `yields_at_most_one_value` give.
        (". + 1", true),
        (". < 3", true),
        (".a.b", true),
        (".[1:]", true),
        ("length", true),
        ("select(. > 1)", true),
        ("tostring | length", true),
        ("[.[] | . + 1]", true),
        ("{a: (. + 1), (. | type): 1}", true),
        ("{a: (1, 2)}", false),
        // Composed of parts that settle, across the two recognitions.
        ("(length * 0) + 1", true),
        ("if length > 1 then . + 1 else sort end", true),
        ("(.a // 1) + (. | length)", true),
        // Writes ahead of a call, and what collects.
        (".n += 1", true),
        (".a |= . + 1", true),
        (".a = 1", true),
        (".a //= 1", true),
        ("map(. + 1)", true),
        ("sort", true),
        ("del(.a)", true),
        ("unique | .[0] += 1", true),
        // A generator, however it is spelled.
        (".[]", false),
        ("(., .)", false),
        ("1, 2", false),
        ("range(3)", false),
        ("recurse", false),
        (".n += (1, 2)", false),
        ("first(.[])", false),
        ("limit(3; .[])", false),
        ("if (1, 2) then 1 else 2 end", false),
        ("empty", true),
    ] {
        let expr = parse(src).expect("parses");
        assert_eq!(stage_settles(&expr, true), want, "`{src}`");
    }
}

/// An index whose key yields nothing answers every child in yq, and nothing in jq, so a
/// computed key or bound does not settle in yq mode.
#[test]
fn a_computed_index_settles_in_jq_mode_only_5379() {
    for src in [
        ".a[select(false)]",
        ".[.n]",
        ".a[1:.n]",
        "(.a)[.n] + 1",
        "{k: .a[select(false)]}",
    ] {
        let expr = parse(src).expect("parses");
        assert!(stage_settles(&expr, true), "jq: `{src}`");
        assert!(!stage_settles(&expr, false), "yq: `{src}`");
    }
    // A bare entry (yq's `COLLECT_OBJECT`) can fan out and never settles.
    let bare = Expr::Object(vec![crate::jq::expr::ObjectEntry {
        key: ObjectKey::Bare,
        value: Expr::Identity,
    }]);
    assert!(!stage_settles(&bare, false));
    assert!(!stage_settles(&bare, true));
    // A literal key reads one child in both.
    let expr = parse(".a[1] + .a[0:1][0]").expect("parses");
    assert!(stage_settles(&expr, false));
}

/// A call to a def with no parameters settles when the def's body does, and the answer
/// is the definition's own: asked again, it is read back.
#[test]
fn a_call_to_a_settling_def_settles_5379() {
    for (def_src, want) in [
        ("def g: . + 1; g", true),
        ("def g: .n += 1; g", true),
        ("def g: .[]; g", false),
        ("def g: g | . + 1; g", false),
    ] {
        let Expr::FuncDef {
            name,
            params,
            body,
            then,
            ..
        } = parse(def_src).expect("parses")
        else {
            panic!("a def");
        };
        let def = Rc::new(FuncDefData::new(name, params, *body));
        let call = install_def_calls(&then, &def, 0, false);
        assert_eq!(stage_settles(&call, true), want, "`{def_src}`");
        assert_eq!(stage_settles(&call, true), want, "`{def_src}`, remembered");
    }
}

/// #7460: a call answers once when its arguments do and its definition's body does, the
/// definition's own calls and bare parameters taken to settle; asked again, the body's answer
/// is read back.
#[test]
fn a_call_answers_once_when_its_body_does_7460() {
    for (def_src, want) in [
        (
            "def f($n): if $n == 0 then . + 1 else f($n - 1) | f($n - 1) end; f(3)",
            true,
        ),
        (
            "def f(n): if n == 0 then . + 1 else f(n - 1) | f(n - 1) end; f(3)",
            true,
        ),
        (
            "def f($m; $i): (if $i <= $m then .c += 1 else . end) \
                 | if $i > $m then . else f($m; $i * 2) | f($m; $i * 2 + 1) end; f(9; 1)",
            true,
        ),
        // What a level computes, bound with `as`.
        (
            "def f($n): if $n == 0 then . else ($n - 1) as $m | f($m) | f($m) end; f(3)",
            true,
        ),
        // A memoised answer stored with `setpath`.
        (
            "def f($n): if $n == 0 then . else f($n - 1) as $q | $q | setpath([$n]; 1) end; f(3)",
            true,
        ),
        ("def f($n): setpath([$n]; (1, 2)) | f($n - 1); f(3)", false),
        // A generator in the body, or in an argument, or a call with another arity.
        ("def f($n): .[] | f($n - 1); f(3)", false),
        (
            "def f($n): if $n == 0 then . else f($n - 1) end; f(1, 2)",
            false,
        ),
        ("def f($n): f($n; 1); f(3)", false),
        ("def f($n): ($n, 1) | f(0); f(3)", false),
    ] {
        let Expr::FuncDef {
            name,
            params,
            body,
            then,
            ..
        } = parse(def_src).expect("parses")
        else {
            panic!("a def");
        };
        let def = Rc::new(FuncDefData::new(name, params, *body));
        let call = install_def_calls(&then, &def, 0, false);
        assert_eq!(answers_once(&call), want, "`{def_src}`");
        assert_eq!(answers_once(&call), want, "`{def_src}`, remembered");
    }
}

/// #8332: the one jq-mode settle the shipped evaluators keep, at an `as` source: a call (in
/// parentheses or not) to a def that may recurse, which answers once. A call to a def that
/// cannot recurse, one that yields more than once, and anything that is not a call answer no.
#[test]
fn an_as_source_settles_only_a_recursive_call_that_answers_once_8332() {
    for (def_src, want) in [
        (
            "def f($n): if $n == 0 then 1 else f($n - 1) end; f(3)",
            true,
        ),
        (
            "def f($n): if $n == 0 then 1 else f($n - 1) end; (f(3))",
            true,
        ),
        (
            "def f($n): if $n == 0 then 1 else f($n - 1) end; f(3) + 1",
            false,
        ),
        (
            "def f($n): if $n == 0 then (1, 2) else f($n - 1) end; f(3)",
            false,
        ),
        ("def f($n): $n + 1; f(3)", false),
    ] {
        let Expr::FuncDef {
            name,
            params,
            body,
            then,
            ..
        } = parse(def_src).expect("parses")
        else {
            panic!("a def");
        };
        let def = Rc::new(FuncDefData::new(name, params, *body));
        let call = install_def_calls(&then, &def, 0, false);
        assert_eq!(recursive_call_answers_once(&call), want, "`{def_src}`");
    }
    assert!(!recursive_call_answers_once(
        &parse("1 + 2").expect("parses")
    ));
}

/// #7795: `first(f)` settles unless `f` holds a `?//`, which a failure after the call retries.
#[test]
fn a_first_around_a_retrying_bind_does_not_settle_7795() {
    for (def_src, want) in [
        ("def f: first([1] as [$a] ?// $a | $a); f", false),
        ("def f: first([1] as [$a] | $a); f", true),
        // #7787: a `?//` anywhere keeps the expression streaming (the question's entry),
        // conservatively, though jq does not retry through `last`.
        ("def f: last([1] as [$a] ?// $a | $a); f", false),
    ] {
        let Expr::FuncDef {
            name,
            params,
            body,
            then,
            ..
        } = parse(def_src).expect("parses")
        else {
            panic!("a def");
        };
        let def = Rc::new(FuncDefData::new(name, params, *body));
        let call = install_def_calls(&then, &def, 0, false);
        assert_eq!(answers_once(&call), want, "`{def_src}`");
    }
}

/// #7787: the wide question over every form, each by what it yields: answers at most once
/// and leaves nothing observable to run after the output; a generator, an effect or a second
/// output after it, a value-dependent count and a `?//` do not.
#[test]
fn the_wide_question_reads_every_form_by_what_it_yields_7787() {
    for (def_src, want) in [
        // Leaves the hunt found refused.
        ("def f: [1] | first; f", true),
        ("def f: [1] | last; f", true),
        ("def f: limit(1; 1, 2); f", true),
        ("def f: limit(0; 1, 2); f", true),
        ("def f: limit(2; 1, 2); f", false),
        ("def f: limit(2; 1); f", true),
        ("def f: foreach (1) as $x (0; $x); f", true),
        ("def f: foreach (1, 2) as $x (0; $x); f", false),
        ("def f: 0 | until(. >= 1; . + 1); f", true),
        ("def f: until(true; 1, 2); f", false),
        ("def f: (label $f | 1, break $f); f", true),
        ("def f: def k($a): $a; k(1); f", true),
        ("def f: def k(f): f; k(1); f", true),
        ("def f: def k(f): f; k(1, 2); f", false),
        ("def f: env | 1; f", true),
        ("def f: input_line_number + 1; f", true),
        ("def f: tojson | fromjson | 1; f", true),
        ("def f: [1] | IN(.[]; 1); f", true),
        ("def f: nth(0; 1, 2); f", true),
        ("def f: isempty(1, 2); f", true),
        ("def f: {a: 1, (\"b\"): 2} | .a; f", true),
        ("def f: \"\\(1)-\\(2)\"; f", true),
        ("def f: \"\\(1, 2)\"; f", false),
        ("def f: .[1:2] | .[0]; f", true),
        // A sequence: nothing before the output but what yields nothing, nothing after it but
        // an end.
        ("def f: 1, empty; f", true),
        ("def f: empty, 1; f", true),
        ("def f: error(\"x\"), 1; f", true),
        ("def f: 1, error(\"x\"); f", true),
        ("def f: 1, error(debug); f", false),
        ("def f: 1, 2; f", false),
        ("def f: 1, (2 | debug | empty); f", false),
        ("def f: 1, halt; f", false),
        // Effects before the output are where they would be anyway.
        ("def f: debug | input | . + 1; f", true),
        // Generators, and counts that depend on the value read.
        ("def f: .[]; f", false),
        ("def f: .. | 1; f", false),
        ("def f: range(1); f", false),
        ("def f: (1, 2) | select(. == 1); f", false),
        ("def f: [1] | .[] as $v | $v; f", false),
        ("def f: tostream; f", false),
        ("def f: splits(\"a\"); f", false),
        ("def f: repeat(1); f", false),
        // A destructuring bind: one pattern binds once; alternatives are retried by a later
        // failure, so they stream.
        ("def f: [1] as [$x] | $x; f", true),
        ("def f: [1] as [$x] ?// $x | $x; f", false),
        // A def declared in the body that recurses into the one asked about, and one that
        // hides it.
        (
            "def f($n): def g: f($n - 1); if $n == 0 then 1 else g + g end; f(3)",
            true,
        ),
        (
            "def f($n): def f($m): (1, 2); if $n == 0 then 1 else f($n - 1) end; f(3)",
            false,
        ),
    ] {
        let Expr::FuncDef {
            name,
            params,
            body,
            then,
            ..
        } = parse(def_src).expect("parses")
        else {
            panic!("a def");
        };
        let def = Rc::new(FuncDefData::new(name, params, *body));
        let call = install_def_calls(&then, &def, 0, false);
        assert_eq!(answers_once(&call), want, "`{def_src}`");
    }
    // `first` around a `?//`: a failure after the call retries it, so it is not run first.
    let Expr::FuncDef {
        name,
        params,
        body,
        then,
        ..
    } = parse("def f: first([1] as [$a] ?// $a | $a); f").expect("parses")
    else {
        panic!("a def");
    };
    let def = Rc::new(FuncDefData::new(name, params, *body));
    crate::jq::eval::note_alternative_bind_parsed();
    assert!(!answers_once(&install_def_calls(&then, &def, 0, false)));
    // An expression that calls nothing is asked the same question.
    assert!(answers_once(&parse("1 + 2").expect("parses")));
    assert!(!answers_once(&parse(".[] + 2").expect("parses")));
}

/// #7713: the shapes a body answers at most once with beyond the tail loop's -- `try`, `?`,
/// `label`, `reduce`, an object, `first`/`last`, a def declared in the body, a call with
/// arguments -- and a pipe that ends in such a call; each with a generator in it does not.
#[test]
fn a_call_whose_body_uses_try_label_reduce_or_a_local_def_settles_7713() {
    for (def_src, want) in [
        ("def f: try 1; f", true),
        ("def f: try 1 catch 2; f", true),
        ("def f: try (1, 2); f", false),
        ("def f: try 1 catch (2, 3); f", false),
        ("def f: 1?; f", true),
        ("def f: label $l | 1; f", true),
        ("def f: label $l | (1, 2); f", false),
        ("def f: reduce .[] as $x (0; . + $x); f", true),
        ("def f: reduce .[] as $x (0, 1; . + $x); f", false),
        ("def f: {a: 1, (\"b\"): .c}; f", true),
        ("def f: {a: (1, 2)}; f", false),
        ("def f: first(.[]); f", true),
        ("def f: last(.[]); f", true),
        ("def f: def h: 1; h + h; f", true),
        ("def f: def h: .[]; h; f", false),
        ("def f: def h: 1; def h: .[]; h; f", false),
        // #7787: a local def with parameters settles when its body does.
        ("def f: def h($x): $x; h(1); f", true),
        ("def f: .[0] | f; .[1] | f", true),
        ("def f: .[0] | f; .[] | f", false),
        // #7787: any expression that calls a def and answers once, not only a pipe ending in
        // the call.
        ("def f: .[0] | f; f | .a", true),
    ] {
        let Expr::FuncDef {
            name,
            params,
            body,
            then,
            ..
        } = parse(def_src).expect("parses")
        else {
            panic!("a def");
        };
        let def = Rc::new(FuncDefData::new(name, params, *body));
        let call = install_def_calls(&then, &def, 0, false);
        assert_eq!(answers_once(&call), want, "`{def_src}`");
    }
    // A call with arguments to another def is asked the same question.
    let Expr::FuncDef {
        name,
        params,
        body,
        then,
        ..
    } = parse("def g($x): try $x; def f: g(1) + g(2); f").expect("parses")
    else {
        panic!("a def");
    };
    let g = Rc::new(FuncDefData::new(name, params, *body));
    let Expr::FuncDef {
        name,
        params,
        body,
        then,
        ..
    } = install_def_calls(&then, &g, 0, false)
    else {
        panic!("an inner def");
    };
    let f = Rc::new(FuncDefData::new(name, params, *body));
    assert!(answers_once(&install_def_calls(&then, &f, 0, false)));
    // The tail loop's own question reads a def declared in the body too (a module's
    // forwarding stub), and none of the rest.
    assert!(stage_settles(
        &parse("def h: . + 1; h").expect("parses"),
        true
    ));
    assert!(!stage_settles(&parse("try 1").expect("parses"), true));
}

/// A body is run again as it is only when its calls are all jumps and it declares nothing
/// that a round could reach twice.
#[test]
fn a_body_with_only_jumps_is_reused_5379() {
    for (src, want) in [
        ("def f: if . < 3 then . + 1 | f else . end; f", true),
        ("def f: ., (. + 1 | f); f", true),
        ("def f: . as $x | if $x < 3 then f else . end; f", true),
        // Another call, in a stage or the condition: its node would turn hot.
        (
            "def g: . + 1; def f: if . < 3 then g | f else . end; f",
            false,
        ),
        (
            "def g: . < 3; def f: if g then . + 1 | f else . end; f",
            false,
        ),
        // A def declared in the body is bound once and kept.
        (
            "def f: def g: f; if . < 3 then . + 1 | g else . end; f",
            false,
        ),
    ] {
        let def = last_definition(src);
        let body = bind_def_call_body(&def, &[], 0).expect("binds");
        assert_eq!(body_is_reusable(&body), want, "`{src}`");
    }
}

#[test]
fn the_budgets_run_out_5379() {
    let def = definition("def f: f; f");
    let mut rounds = TailRounds::new(&def);
    rounds.rounds = 2;
    assert!(rounds.charge_round(false).is_ok());
    assert!(rounds.charge_round(false).is_ok());
    let refused = rounds
        .charge_round(false)
        .expect_err("the third round is over budget");
    assert_eq!(refused.to_string(), "f/0 exceeded maximum recursion depth");

    // Outputs are charged once the loop has run a few rounds: a def that is not
    // recursive, whose one round emits a long range, is not.
    let mut rounds = TailRounds::new(&def);
    assert_eq!(rounds.rounds, MAX_LOOP_ROUNDS);
    assert!(rounds.charge_outputs(MAX_LOOP_OUTPUTS + 1).is_ok());
    for _ in 0..OUTPUT_BUDGET_AFTER_ROUNDS {
        rounds.charge_round(false).expect("within the round budget");
    }
    let refused = rounds
        .charge_outputs(1)
        .expect_err("one output past the budget");
    assert_eq!(refused.to_string(), "f/0: maximum outputs exceeded");

    // A round that bound a body of its own is charged more.
    let mut rounds = TailRounds::new(&def);
    rounds.rounds = BOUND_ROUND_WEIGHT;
    assert!(rounds.charge_round(true).is_ok());
    assert!(rounds.charge_round(false).is_err());
}
