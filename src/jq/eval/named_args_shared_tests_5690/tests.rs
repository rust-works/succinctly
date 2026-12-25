use super::*;
use crate::jq::parse;

fn holds_marker(expr: &Expr) -> bool {
    any_subexpr(expr, &mut |e| matches!(e, Expr::TrackedVar(_)))
}

/// #5690: a container named argument is one shared marker in a program that only reads it, and
/// a literal tree in every other (a test that can fail if the sharing stops, or reaches a
/// program that writes). A path expression shares since #5692.
#[test]
fn test_a_container_named_argument_is_shared_only_into_a_reading_program_5690() {
    let d = OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]);
    let n = OwnedValue::Int(7);
    for (source, shared) in [
        ("$d | length", true),
        ("[$d, $d] | .[0] == .[1]", true),
        ("$d[0] + $n", true),
        ("[$d[] | select(. > 1)]", true),
        ("$d | (.[] | numbers) |= . + 1", false),
        ("$d | .[0] = 9", false),
        ("$d | .[0] += 9", false),
        ("$d | del(.[0])", true),
        ("path($d[0])", true),
        ("[$d | paths]", true),
        ("$d | getpath([0]) = 1", false),
        ("reduce range(2) as $i ($d; . + $d)", false),
        ("[foreach range(2) as $i (0; .+1; $d)]", false),
        ("def f: $d; f", false),
        ("$d | walk(.)", true),
        ("$d | pick(.[0])", true),
        ("$d | omit(.[0])", true),
        ("$d | leaf_paths", true),
        ("$d | [paths(type == \"number\")]", true),
        ("$d | setpath([0]; 1)", false),
        ("$d | delpaths([[0]])", true),
        ("$d | path(..)", true),
        ("label $out | $d | ., break $out", false),
        ("$d | .[0] | key", false),
        ("$d | .[0] | parent", false),
        ("$d | .[0] | parent(1)", false),
        ("$d | getpath([0])", true),
        ("$d | to_entries | length", true),
        ("$d | with_entries(.)", true),
        ("[limit(1; $d[])]", true),
        ("first($d[])", true),
        ("$d | tostream | length", true),
    ] {
        let substituted = substitute_named_args(&parse(source).unwrap(), [("d", &d), ("n", &n)]);
        assert_eq!(holds_marker(&substituted), shared, "{source}");
    }
}

/// #5774: in a program with a fold, a container is a marker only where it is read through
/// (`$d[0]`, `$d.a`, `$d[$i]`, `$d[1:]`, `$d[]`), and a bare `$d` (an operand of `+`, an
/// element of `[...]`, a fold's initial value) keeps the literal a fold that appends it needs.
#[test]
fn test_a_fold_body_shares_a_container_named_argument_only_where_it_is_read_through_5774() {
    let d = OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]);
    for (source, shared) in [
        ("reduce range(2) as $i (0; . + $d[$i])", true),
        ("reduce range(2) as $i (0; . + $d[0])", true),
        ("reduce range(2) as $i (0; . + ($d | length))", true),
        ("reduce range(2) as $i ([]; . + ($d | map(.)))", false),
        ("reduce range(2) as $i ([]; . + [$d[0]])", true),
        ("[foreach range(2) as $i (0; . + $d[$i])]", true),
        ("reduce range(2) as $i (0; . + $d[1:][0])", true),
        ("reduce $d[] as $x (0; . + $x)", true),
        ("reduce range(2) as $i ([]; . + $d)", false),
        ("reduce range(2) as $i ([]; . + [$d])", false),
        ("reduce range(2) as $i ($d; .)", false),
        // A store shares a read on its value side only (#5803): its target is a path, and
        // anything before it can be the source of one.
        ("reduce range(2) as $i (.; .[$i] = $d[0])", true),
        ("reduce range(2) as $i (.; .[$i] |= $d[0])", true),
        ("reduce range(2) as $i (0; . += $d[$i])", true),
        ("reduce range(2) as $i (.; .[$i] //= $d[0])", true),
        ("reduce range(2) as $i (.; .[$d[0]] = 1)", false),
        ("reduce range(2) as $i (.; .[$i] = $d)", false),
        // A read that is the input of a later store keeps the literal; one that is not, shares.
        ("reduce range(2) as $i (0; . + $d[$i]) | .x = 1", false),
        ("{} | .a = $d[0]", true),
        ("[$d[0] | .a = 1]", false),
        ("reduce range(2) as $i (0; . + $d[$i]) | .x = $d[0]", true),
        ("$d | .[0] = 9", false),
        ("$d[0] | .x = 1", false),
        ("reduce range(2) as $i ($d[0]; .x = $d[1])", true),
        // A write through a definition keeps the literal everywhere; a path expression shares (#5692).
        (
            "reduce range(2) as $i (0; . + (path($d[0]) | length))",
            true,
        ),
        ("reduce range(2) as $i (0; def f: $d[0]; . + f)", false),
        // A `$d` the program binds itself is not the argument.
        ("reduce range(2) as $i (0; . + ([5] as $d | $d[0]))", false),
        ("reduce ([5]) as $d (0; . + $d[0])", false),
    ] {
        let substituted = substitute_named_args(&parse(source).unwrap(), [("d", &d)]);
        assert_eq!(holds_marker(&substituted), shared, "{source}");
    }
}

/// #5690: a scalar named argument stays a literal in a program that only reads it.
#[test]
fn test_a_scalar_named_argument_stays_a_literal_5690() {
    let n = OwnedValue::Int(7);
    let substituted = substitute_named_args(&parse("$n + 1").unwrap(), [("n", &n)]);
    assert!(!holds_marker(&substituted));
}

/// #5875: `[.]`, `[., <closed>…]` and `{<key>: .}` as a fold's UPDATE are built on the moved
/// state, not on a re-indexed copy of it, so a fold of `N` steps is `O(N)`. The new container
/// holds the very storage the step was handed. Anything else -- a second read of `.`, a member
/// that is not closed or yields other than one value, a yq program, a live embed table --
/// hands the state back untouched for the evaluator.
#[test]
#[cfg(feature = "std")]
fn owned_update_step_builds_a_constructor_around_the_state_5875() {
    use crate::jq::eval_generic::embed_table_push;

    let state = || {
        OwnedValue::object_from([(
            "q".to_string(),
            OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]),
        )])
    };
    let arr = OwnedValue::array_from;
    let obj = |rows: Vec<(&str, OwnedValue)>| {
        OwnedValue::object_from(rows.into_iter().map(|(k, v)| (k.to_string(), v)))
    };
    let step = |src: &str| owned_update_step::<JqSemantics>(&parse(src).unwrap(), state());
    for (src, want) in [
        ("[.]", arr(vec![state()])),
        ("([.])", arr(vec![state()])),
        (
            "[., 5, \"x\"]",
            arr(vec![state(), OwnedValue::Int(5), OwnedValue::string("x")]),
        ),
        ("[7, .]", arr(vec![OwnedValue::Int(7), state()])),
        (
            "[1, ., null, [2]]",
            arr(vec![
                OwnedValue::Int(1),
                state(),
                OwnedValue::Null,
                arr(vec![OwnedValue::Int(2)]),
            ]),
        ),
        ("{a: .}", obj(vec![("a", state())])),
        (
            "{a: 1, b: .}",
            obj(vec![("a", OwnedValue::Int(1)), ("b", state())]),
        ),
        ("{(\"k\" + \"2\"): .}", obj(vec![("k2", state())])),
        // A repeated key keeps its first position and takes the last value, as jq does.
        ("{a: 1, a: .}", obj(vec![("a", state())])),
        ("{a: ., a: 2}", obj(vec![("a", OwnedValue::Int(2))])),
        (
            "{b: 1, a: ., b: 3}",
            obj(vec![("b", OwnedValue::Int(3)), ("a", state())]),
        ),
        // A member that reads a scalar off the state is settled before the state moves (#5893).
        ("[., length]", arr(vec![state(), OwnedValue::Int(1)])),
        ("[length, .]", arr(vec![OwnedValue::Int(1), state()])),
        (
            "[., (.|type), 7]",
            arr(vec![
                state(),
                OwnedValue::string("object"),
                OwnedValue::Int(7),
            ]),
        ),
        (
            "{a: ., n: length}",
            obj(vec![("a", state()), ("n", OwnedValue::Int(1))]),
        ),
        ("{(.q|type): .}", obj(vec![("array", state())])),
        // A container read off the state comes from a rebuilt copy of it: correct, and not
        // linear, since the rebuild is `O(state)`.
        (
            "[., .q]",
            arr(vec![
                state(),
                arr(vec![OwnedValue::Int(1), OwnedValue::Int(2)]),
            ]),
        ),
    ] {
        let OwnedStep::Handled(Ok(got)) = step(src) else {
            panic!("not handled: {src}"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this panic only fires if owned_update_step declined a constructor UPDATE the test lists as handled (#5875)"
        };
        assert_eq!(got, want, "{src}");
    }

    // The element is the state's own storage, not a copy of it.
    let held = state();
    let OwnedStep::Handled(Ok(OwnedValue::Array(items))) =
        owned_update_step::<JqSemantics>(&parse("[.]").unwrap(), held.clone())
    else {
        panic!("`[.]` was not handled"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this panic only fires if owned_update_step declined `[.]`, which the loop above also asserts (#5875)"
    };
    assert!(items[0].shares_storage_with(&held), "the state was copied");

    for src in [
        "[., .]",
        "[., empty]",
        "[., (1, 2)]",
        "[., error(\"x\")]",
        "[.[]]",
        "{a: (., .)}",
        "{a: ., b: (1, 2)}",
        "{a: ., b: error(\"x\")}",
        "{(.): 1}",
    ] {
        let OwnedStep::Declined(back) = step(src) else {
            panic!("handled: {src}"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this panic only fires if owned_update_step answered a constructor UPDATE the test lists as declined (#5875)"
        };
        assert_eq!(back, state(), "{src}: the declined state is untouched");
    }
    // A constructor as one stage of a pipe is #6575's: the pipe is applied stage by stage.
    for (src, want) in [
        (
            "{a: 1} | .",
            OwnedValue::object_from([("a".to_string(), OwnedValue::Int(1))]),
        ),
        ("[.] | length", OwnedValue::Int(1)),
    ] {
        let OwnedStep::Handled(Ok(got)) = step(src) else {
            panic!("not handled: {src}"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this panic only fires if owned_update_step declined a pipe the test lists as handled (#6575)"
        };
        assert_eq!(got, want, "{src}");
    }

    // yq builds its constructors with presentation, which this step does not carry.
    assert!(matches!(
        owned_update_step::<YqSemantics>(&parse("[.]").unwrap(), state()),
        OwnedStep::Declined(_)
    ));

    // A registered container is the table's to witness; a container built around it would
    // hide it.
    let mut bound = state();
    let origin = BindOrigin::Node {
        node: 7,
        document: 42,
    };
    let _guard = embed_table_push::<JqSemantics>(Some(&origin), &mut bound);
    assert!(matches!(step("[.]"), OwnedStep::Declined(_)));
}

/// #6538: a constructor with no `.` member may also read a container slot of the state, as
/// `.k` or `.k + R` with `R` read off the tree: the slot is moved out of the state once every
/// member is settled, so it is extended where it is. What it builds is what the evaluator
/// builds on the rebuilt state, and a shape it cannot take hands the state back untouched.
#[test]
#[cfg(feature = "std")]
fn owned_update_step_moves_a_container_slot_out_of_the_state_6538() {
    let state = || {
        let json =
            br#"{"a":[1,2],"b":[3],"o":{"x":1},"s":"st","n":2,"z":null,"arr":[[1],{"y":2}]}"#;
        let index = crate::json::JsonIndex::build(json);
        crate::jq::eval_generic::to_owned_cursor::<JqSemantics, _>(&index.root(json))
            .expect("decodes")
    };
    let step = |src: &str| owned_update_step::<JqSemantics>(&parse(src).unwrap(), state());
    for src in [
        "{a: (.a + [9]), n: (.n + 1)}",
        "{a: (.a + [9]), b: (.b + [.n])}",
        "{b: .a, a: .b}",
        "{a: .a, o: .o, n: .n}",
        "{s: (.s + \"x\")}",
        // `length` of the slot is read before the slot moves (#6549).
        "{n: (.a | length), a: (.a + [0])}",
        "{a: (.a + [0]), n: (.a | length)}",
        "{o: (.o + {y: 2})}",
        "{z: (.z + [1])}",
        "{m: (.missing + [1])}",
        "{a: 1, a: (.a + [5])}",
        "{a: (.a + [5]), a: 1}",
        "{(.s): (.a + [1])}",
        // A slot further down (#6549), a `+` chain, and a nested constructor.
        "[.arr[0] + [2], .arr[1]]",
        "{x: .o, y: (.arr[0] + [5])}",
        "{a: (.a + [1] + [2]), b: (.b + [] + [3] + null)}",
        "{o: (.o + {y: 2} + {x: 3})}",
        "{s: (.s + \"x\" + \"y\")}",
        "{z: (.z + [1] + [2])}",
        "{n: {a: (.a + [1]), c: .n}, b: [.b, (.b | length)]}",
        "{wrap: {arr: [(.arr[0] + [9]), .arr[1]]}}",
        "[[.a], {b: .b}]",
        "{n: [empty], a: (.a + [1])}",
        // A repeated key in a nested constructor drops the overwritten member's move.
        "{x: {k: .a, k: (.a + [1])}}",
        "{x: {k: (.a + [1]), k: .b, j: .a}}",
        // A computed key in a nested constructor, read off the tree.
        "{x: {(.s): (.a + [1])}}",
        "{a: ((.a // []) + [9])}",
        "{z: ((.z // []) + [9])}",
        "{m: ((.missing // {}) + {k: 1})}",
        "{s: ((.s // \"d\") + \"x\")}",
        "{a: (.a + [1]), b: 2, a: .b}",
        "{a: .b, a: (.a + [1])}",
    ] {
        let OwnedStep::Handled(Ok(got)) = step(src) else {
            panic!("not handled: {src}"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this panic only fires if owned_update_step declined a constructor UPDATE the test lists as handled (#6538)"
        };
        let want =
            eval_owned_multi_first::<JqSemantics>(&parse(src).unwrap(), &state(), Reentry::REBUILT)
                .expect("evaluates")
                .expect("one output");
        assert_eq!(got.to_json(), want.to_json(), "{src}");
        assert_eq!(got, want, "{src}");
    }
    for src in [
        "{a: .a, b: .a}",
        // Overlapping slots: a slot and one inside it.
        "{x: .arr, y: (.arr[0] + [1])}",
        "{x: (.arr[1] + {}), y: .arr}",
        "{n: {a: .a}, a: (.a + [1])}",
        // A chain link that `+` could fail on, and a nested `.`.
        "{a: (.a + [1] + \"x\")}",
        "{a: (.a + [1] + .n)}",
        "{n: {s: .}}",
        "{n: [.a[]], a: (.a + [1])}",
        // A nested key that is not a string, or that needs the rebuilt state.
        "{x: {(.n): (.a + [1])}}",
        "{x: {(.o | tojson): (.a + [1])}}",
        "{a: ((.a // [1]) + [9]), b: .a}",
        "{z: ((.z // .a) + [9])}",
        "{n: ((.n // []) + [9])}",
        // `length` of a number is the evaluator's, so the member needs the rebuilt state.
        "{c: (.n | length), a: (.a + [0])}",
        "{a: (.a + .b)}",
        "{a: (.a + null)}",
        "{n: (.n + [1])}",
        "{s: (.s + [1])}",
        "{a: (.a + {})}",
        "[.arr[-1] + [1]]",
        "[.a.x + [1]]",
        "[.a[0:1] + [1]]",
        "[.n | . + [1]]",
        "{a: (.a + [1]), e: error(\"x\")}",
        "{(.n): (.a + [1])}",
    ] {
        let OwnedStep::Declined(back) = step(src) else {
            panic!("handled: {src}"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this panic only fires if owned_update_step answered a constructor UPDATE the test lists as declined (#6538)"
        };
        assert_eq!(back, state(), "{src}: the declined state is untouched");
    }

    // An index slot: in range, or one past the end, which reads `null`; a negative index or
    // one further out is the bridge's.
    let list = || {
        OwnedValue::array_from(vec![
            OwnedValue::array_from(vec![OwnedValue::Int(1)]),
            OwnedValue::Int(2),
        ])
    };
    for (src, handled) in [
        ("[.[0] + [3], .[1] + 1]", true),
        ("[.[1] + 1, .[0]]", true),
        ("[.[2] + [1]]", true),
        ("[.[-1] + [1]]", false),
        ("[.[3] + [1]]", false),
    ] {
        let expr = parse(src).unwrap();
        match owned_update_step::<JqSemantics>(&expr, list()) {
            OwnedStep::Handled(Ok(got)) => {
                assert!(handled, "handled: {src}");
                let want = eval_owned_multi_first::<JqSemantics>(&expr, &list(), Reentry::REBUILT)
                    .expect("evaluates")
                    .expect("one output");
                assert_eq!(got, want, "{src}");
            }
            OwnedStep::Declined(back) => {
                assert!(!handled, "declined: {src}");
                assert_eq!(back, list(), "{src}");
            }
            OwnedStep::Handled(Err(error)) => panic!("{src}: {error:?}"), // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- none of these rows raises (#6538)"
        }
    }
}

/// #6528: a constructor with no `.` member -- the running total `[.[0] + $x, .[1] + 1]`,
/// `{s: (.s + $x), n: (.n + 1)}` -- is built from members settled against the state, floats
/// included, where it used to take the evaluator's route and re-index the state for each read.
/// What it builds is what that route builds; a member it cannot settle declines the whole
/// constructor with the state untouched.
#[test]
#[cfg(feature = "std")]
fn owned_update_step_builds_a_constructor_without_the_state_6528() {
    use crate::jq::eval_generic::embed_table_push;

    let state = || {
        let json = br#"{"s":1.5,"n":2,"q":[1,2],"t":"x","lit":1.50}"#;
        let index = crate::json::JsonIndex::build(json);
        crate::jq::eval_generic::to_owned_cursor::<JqSemantics, _>(&index.root(json))
            .expect("decodes")
    };
    let step = |src: &str| owned_update_step::<JqSemantics>(&parse(src).unwrap(), state());
    for src in [
        "[1]",
        "[.s + 0.25, .n + 1]",
        "[(.s + 0.25), (.n + 1)]",
        "([.s * 2, .n])",
        "[.n, .s]",
        "[.s / 3]",
        "[.lit]",
        "[.lit + 1]",
        "[.s > 1, .t]",
        "[(.s, .n)]",
        "{a: 1}",
        "{s: (.s + 0.25), n: (.n + 1)}",
        "{s: .n, n: .s}",
        "{s: 1, s: (.s - 1)}",
        "{(.t): .s}",
        "{(.t | type): (.s * .n)}",
    ] {
        let rebuilt_before = OPERAND_REBUILT.with(core::cell::Cell::get);
        let OwnedStep::Handled(Ok(got)) = step(src) else {
            panic!("not handled: {src}"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this panic only fires if owned_update_step declined a constructor UPDATE the test lists as handled (#6528)"
        };
        // Read off the tree: no member was evaluated on a rebuilt copy of the state.
        assert_eq!(
            OPERAND_REBUILT.with(core::cell::Cell::get),
            rebuilt_before,
            "{src}"
        );
        let want =
            eval_owned_multi_first::<JqSemantics>(&parse(src).unwrap(), &state(), Reentry::REBUILT)
                .expect("evaluates")
                .expect("one output");
        assert_eq!(got.to_json(), want.to_json(), "{src}");
        assert_eq!(got, want, "{src}");
    }

    // A member that reads a container any other way than `.k` or `.k + R` (#6538) needs the
    // rebuilt state, so the whole constructor goes back to the bridge, which re-indexes the
    // state once a step rather than once a member; so does a slot two members would move out,
    // and a member outside the shapes is seen before any member is evaluated.
    for src in [
        "{a: (.q + [1]), b: (.q + [2])}",
        "[.q, .q]",
        "[.q + .q]",
        "[.q | length + 1, .q[0]]",
        "{(.t + \"y\"): .s}",
        "[.s + 1, (.n | input_line_number)]",
        "[.s % 2]",
        "[.s + 1, empty]",
        "[.s, (1, 2)]",
        "[.n, error(\"x\")]",
        "[.s / 0]",
        "[.t - 1]",
        "[.q[]]",
        "{a: (.s, .n)}",
        "{(.n): 1}",
        "{(.s): 1}",
    ] {
        let OwnedStep::Declined(back) = step(src) else {
            panic!("handled: {src}"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this panic only fires if owned_update_step answered a constructor UPDATE the test lists as declined (#6528)"
        };
        assert_eq!(back, state(), "{src}: the declined state is untouched");
    }

    // yq mode and a live embed table decline as they do for a constructor around the state.
    assert!(matches!(
        owned_update_step::<YqSemantics>(&parse("[.n + 1]").unwrap(), state()),
        OwnedStep::Declined(_)
    ));
    // A bare entry (`{.n}`) is yq's alone, whose parser is the only one to write it; the shape
    // check refuses it before any member is evaluated, whatever the mode.
    let bare = Expr::Object(vec![
        ObjectEntry {
            key: ObjectKey::Literal("a".to_string()),
            value: parse(".n + 1").unwrap(),
        },
        ObjectEntry {
            key: ObjectKey::Bare,
            value: parse(".n").unwrap(),
        },
    ]);
    let OwnedStep::Declined(back) = owned_update_step::<JqSemantics>(&bare, state()) else {
        panic!("a bare entry was handled"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this panic only fires if owned_update_step answered a constructor holding a bare entry (#6528)"
    };
    assert_eq!(back, state());
    let mut bound = state();
    let origin = BindOrigin::Node {
        node: 7,
        document: 42,
    };
    let _guard = embed_table_push::<JqSemantics>(Some(&origin), &mut bound);
    assert!(matches!(step("[.n + 1]"), OwnedStep::Declined(_)));
    assert!(matches!(step("{a: 1}"), OwnedStep::Declined(_)));
}
