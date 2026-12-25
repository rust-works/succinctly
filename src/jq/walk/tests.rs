use super::*;
use crate::jq::{parse, parse_program};

fn uses_inputs(filter: &str) -> bool {
    uses_input_builtins(&parse(filter).expect("filter should parse"))
}

fn has_split_doc(filter: &str) -> bool {
    let expr = parse(filter).expect("filter should parse");
    contains_builtin(&expr, |b| matches!(b, Builtin::SplitDoc))
}

fn uses_cursor_meta(filter: &str) -> bool {
    uses_cursor_metadata_builtins(&parse(filter).expect("filter should parse"))
}

#[test]
fn detects_a_bare_input_builtin() {
    assert!(uses_inputs("input"));
    assert!(uses_inputs("inputs"));
    assert!(uses_inputs("input_line_number"));
}

#[test]
fn does_not_fire_on_a_field_or_string_that_merely_spells_input() {
    // The substring heuristic this replaced (#1309) said `true` to every
    // one of these, costing the fast path and forcing a real read
    // under `-n`.
    assert!(!uses_inputs(".input"));
    assert!(!uses_inputs(".inputs"));
    assert!(!uses_inputs(r#""input""#));
    assert!(!uses_inputs(r#".["input_line_number"]"#));
    assert!(!uses_inputs(".a.b.c"));
}

#[test]
fn descends_through_every_builtin_arity_class() {
    assert!(uses_inputs("map(input)")); // One
    assert!(uses_inputs("limit(1; inputs)")); // Two
    assert!(uses_inputs(r#"sub("a"; "b"; input)"#)); // Three
}

#[test]
fn descends_through_the_twelve_builtins_the_old_yq_walk_missed() {
    // `contains_split_doc`'s `_ => false` arm treated all of these as
    // leaves (#1309). Each spelling below constructs one of the twelve.
    for filter in [
        "any(inputs; . > 1)",        // AnyCond
        "all(inputs; . > 1)",        // AllCond
        "any(input)",                // AnyF
        "all(input)",                // AllF
        "IN(inputs)",                // UpperIn
        "IN(inputs; .)",             // UpperInSrc
        "INDEX(input)",              // UpperIndex
        "INDEX(inputs; .)",          // UpperIndexStream
        "fromstream(inputs)",        // FromStream
        "truncate_stream(inputs)",   // TruncateStream
        "at_offset(input)",          // AtOffset
        "at_position(input; input)", // AtPosition
    ] {
        assert!(uses_inputs(filter), "should detect input in {filter}");
    }
}

#[test]
fn descends_through_indirect_expr_carriers() {
    assert!(uses_inputs("{a: input}"));
    assert!(uses_inputs("{(input | tostring): 1}")); // ObjectKey::Expr
    assert!(uses_inputs(r#""x\(input)y""#)); // StringPart::Expr
    assert!(uses_inputs("def f: input; f")); // FuncDef body
    assert!(uses_inputs("def f: 1; input")); // FuncDef then
    assert!(uses_inputs("reduce inputs as $x (0; . + $x)"));
    assert!(uses_inputs("foreach inputs as $x (0; . + $x; .)"));
    assert!(uses_inputs("label $out | input"));
    assert!(uses_inputs("try input catch ."));
    assert!(uses_inputs("try . catch input"));
    assert!(uses_inputs("if . then input else . end"));
    assert!(uses_inputs(".[input:2]")); // SliceExpr bound
    assert!(uses_inputs(".[input]")); // IndexExpr key
    assert!(uses_inputs("range(0; input; 1)"));
    assert!(uses_inputs(".a = input"));
    assert!(uses_inputs(".a |= input"));
    assert!(uses_inputs("input as $x | $x"));
}

#[test]
fn sees_an_input_call_only_a_module_body_spells_out() {
    // The #1309 repro in AST form: `filter_str` itself never contains the
    // substring "input", so the check this replaced returned `false`.
    let program =
        parse_program(r#"import "mylib" as m; ., m::readNext"#).expect("program should parse");
    assert!(!uses_input_builtins(&program.expr));

    // What `ModuleLoader::process_program` builds once `mylib.jq`'s
    // `def readNext: input;` is inlined.
    let expanded = Expr::FuncDef {
        name: "m::readNext".to_string(),
        params: Vec::new(),
        body: Box::new(Expr::Builtin(Builtin::Input)),
        then: Box::new(program.expr),
        bound: FuncDefBound::default(),
    };
    assert!(uses_input_builtins(&expanded));
}

#[test]
fn detects_every_cursor_metadata_builtin() {
    // The six `eval.rs` answers from a fixed default...
    assert!(uses_cursor_meta("line"));
    assert!(uses_cursor_meta("column"));
    assert!(uses_cursor_meta("document_index"));
    assert!(uses_cursor_meta("anchor"));
    assert!(uses_cursor_meta("style"));
    assert!(uses_cursor_meta("line_comment"));
    // ...and the two it rejects outright.
    assert!(uses_cursor_meta("at_offset(0)"));
    assert!(uses_cursor_meta("at_position(1; 1)"));
}

#[test]
fn cursor_metadata_check_reaches_nested_and_argument_positions() {
    assert!(uses_cursor_meta("inputs | line"));
    assert!(uses_cursor_meta("(., at_offset(0))"));
    assert!(uses_cursor_meta("first(line)"));
    assert!(uses_cursor_meta("[at_position(1; 1)]"));
    assert!(uses_cursor_meta("def f: line; f"));
    assert!(uses_cursor_meta("at_offset(line)")); // nested in an argument
}

#[test]
fn cursor_metadata_check_does_not_fire_on_lookalikes() {
    assert!(!uses_cursor_meta("."));
    assert!(!uses_cursor_meta(".line"));
    assert!(!uses_cursor_meta(".column"));
    assert!(!uses_cursor_meta("\"line\""));
    assert!(!uses_cursor_meta("inputs | input_line_number"));
    assert!(!uses_cursor_meta("{line: 1}"));
}

/// The two predicates are independent: #1504's carve-out is the
/// *conjunction* of them, so neither may imply the other.
#[test]
fn input_and_cursor_metadata_checks_are_independent() {
    assert!(uses_inputs("inputs") && !uses_cursor_meta("inputs"));
    assert!(uses_cursor_meta("line") && !uses_inputs("line"));
    assert!(uses_inputs("inputs, line") && uses_cursor_meta("inputs, line"));
    assert!(!uses_inputs(".a") && !uses_cursor_meta(".a"));
}

#[test]
fn contains_builtin_answers_for_other_builtins_too() {
    assert!(has_split_doc("split_doc"));
    assert!(has_split_doc("any(split_doc; .)"));
    assert!(!has_split_doc("."));
    assert!(!has_split_doc(".split_doc"));
}

#[test]
fn any_subexpr_short_circuits_and_visits_the_root() {
    let expr = parse("1, 2, 3").expect("filter should parse");
    let mut seen = 0_usize;
    assert!(any_subexpr(&expr, &mut |_| {
        seen += 1;
        seen == 2
    }));
    // Root (`Comma`) then its first child, and no further.
    assert_eq!(seen, 2);
}

/// #1371: unlike `resolve::check` (which runs once on the freshly parsed
/// program and so can never actually see an `Expr::DefCall`),
/// `any_subexpr` answers callers -- `streams_unbounded`, `has_navigation`
/// and others -- that run *during* evaluation, after `def` calls have
/// been installed. Both halves of the arm's `||` need their own case: a
/// predicate matching only inside the resolved definition's body, and one
/// matching only inside the call's own (unsubstituted) arguments, so a
/// regression that dropped either operand would still fail here even
/// though the other made the whole expression true.
#[test]
fn any_subexpr_descends_into_defcall_body_and_args() {
    use alloc::rc::Rc;

    let marker = || Expr::Var("marker".into());
    let mut is_marker = |e: &Expr| matches!(e, Expr::Var(name) if name == "marker");

    let in_body = Expr::DefCall {
        def: Rc::new(crate::jq::FuncDefData::new(
            "f".into(),
            Vec::new(),
            marker(),
        )),
        args: vec![Expr::Identity],
        frames: 0,
        bound: crate::jq::BoundBody::default(),
    };
    assert!(any_subexpr(&in_body, &mut is_marker));

    let in_args = Expr::DefCall {
        def: Rc::new(crate::jq::FuncDefData::new(
            "f".into(),
            Vec::new(),
            Expr::Identity,
        )),
        args: vec![marker()],
        frames: 0,
        bound: crate::jq::BoundBody::default(),
    };
    assert!(any_subexpr(&in_args, &mut is_marker));

    let neither = Expr::DefCall {
        def: Rc::new(crate::jq::FuncDefData::new(
            "f".into(),
            Vec::new(),
            Expr::Identity,
        )),
        args: vec![Expr::Identity],
        frames: 0,
        bound: crate::jq::BoundBody::default(),
    };
    assert!(!any_subexpr(&neither, &mut is_marker));
}

fn find_builtin(filter: &str) -> Builtin {
    let expr = parse(filter).expect("filter should parse");
    let mut found = None;
    any_subexpr(&expr, &mut |e| {
        if let Expr::Builtin(b) = e {
            found = Some(b.clone());
            true
        } else {
            false
        }
    });
    found.unwrap_or_else(|| panic!("no Builtin found in {filter:?}"))
}

/// #1506 review: no test exercised `map_builtin_subexprs` directly, or
/// cross-checked it for field *order* rather than just field *count* --
/// a future two/three-field variant with its fields transcribed in the
/// wrong order here would still compile (exhaustiveness only checks
/// variant coverage, not per-arm argument order) and would misbehave
/// identically across every one of `map_builtin_subexprs`'s three
/// `eval.rs` callers at once, instead of being caught by one of three
/// previously-independent hand-written matches disagreeing.
///
/// Every case below is real filter syntax whose fields already hold
/// distinct values (`pow(2; 3)`, not `pow(2; 2)`) -- so round-tripping
/// through `map_builtin_subexprs` with an identity `f` (`|e| e.clone()`)
/// and asserting full equality against the original genuinely catches a
/// swap: a buggy `Pow(f(b), f(a))` on `pow(2; 3)` would reconstruct
/// `Pow(3, 2)`, which fails `assert_eq!` against the original `Pow(2,
/// 3)`. A marker that only encodes *call order* (tried first, reverted)
/// does not: placement tracks call order too, so `f(b)` called first
/// still lands wherever `f`'s first result is written, silently passing
/// even when the fields themselves are transposed.
#[test]
fn map_builtin_subexprs_preserves_field_order() {
    let two_field_cases = [
        r#"sub("a"; "b")"#,   // Sub(re, repl)
        "pow(2; 3)",          // Pow(a, b)
        "atan2(2; 3)",        // Atan2(a, b)
        "at_position(1; 2)",  // AtPosition(line, col)
        r#"test("a"; "g")"#,  // TestFlags(re, flags)
        "any(inputs; . > 1)", // AnyCond(source, cond)
        "INDEX(inputs; .)",   // UpperIndexStream(source, key)
        "IN(inputs; .)",      // UpperInSrc(source, target)
        "setpath([0]; 1)",    // SetPath(path, value)
        "ldexp(2; 3)",        // Libm2(Ldexp, a, b) (#3042)
    ];
    for filter in two_field_cases {
        let builtin = find_builtin(filter);
        let mut calls = 0usize;
        let result = map_builtin_subexprs(&builtin, &mut |e| {
            calls += 1;
            e.clone()
        });
        assert_eq!(calls, 2, "expected exactly 2 sub-expressions in {filter:?}");
        assert_eq!(
            result, builtin,
            "field order/identity not preserved for {filter:?}"
        );
    }

    let three_field_cases = [
        r#"sub("a"; "b"; "g")"#,  // SubFlags(re, repl, flags)
        r#"gsub("a"; "b"; "g")"#, // GsubFlags(re, repl, flags)
        "fma(2; 3; 4)",           // Libm3(Fma, a, b, c) (#3042)
    ];
    for filter in three_field_cases {
        let builtin = find_builtin(filter);
        let mut calls = 0usize;
        let result = map_builtin_subexprs(&builtin, &mut |e| {
            calls += 1;
            e.clone()
        });
        assert_eq!(calls, 3, "expected exactly 3 sub-expressions in {filter:?}");
        assert_eq!(
            result, builtin,
            "field order/identity not preserved for {filter:?}"
        );
    }
}

/// #2095: exercises [`map_subexprs`]'s two-child arms with the same
/// "identity closure, distinct field values, full equality against the
/// original" technique [`map_builtin_subexprs_preserves_field_order`]
/// uses -- a reconstruction that transposed two fields would still pass
/// a same-value or "count only" check, but fails `assert_eq!` here
/// because each case's two fields hold genuinely different values.
#[test]
fn map_subexprs_preserves_field_order_two_children() {
    let cases = [
        "1 + 2",       // Arithmetic(Add, 1, 2)
        "1 == 2",      // Compare(Eq, 1, 2)
        "1 and 2",     // And(1, 2)
        "1 or 2",      // Or(1, 2)
        "1 // 2",      // Alternative(1, 2)
        "limit(1; 2)", // Limit(n, expr)
        "nth(1; 2)",   // NthExpr(n, expr)
        "until(1; 2)", // Until(cond, update)
        "while(1; 2)", // While(cond, update)
        ".a[.b]",      // IndexExpr(target, key)
    ];
    for filter in cases {
        let expr = parse(filter).expect("filter should parse");
        let mut calls = 0usize;
        let result = map_subexprs(&expr, &mut |e| {
            calls += 1;
            e.clone()
        });
        assert_eq!(calls, 2, "expected exactly 2 sub-expressions in {filter:?}");
        assert_eq!(
            result, expr,
            "field order/identity not preserved for {filter:?}"
        );
    }
}

/// Three-and-more-child arms, plus the optional-sibling ones
/// (`SliceExpr`/`Range`/`Try`) in both their fully-populated and
/// partially-`None` shapes.
#[test]
fn map_subexprs_preserves_field_order_three_or_more_children() {
    let cases = [
        "if .a then .b else .c end", // If(cond, then, else)
        "range(.a; .b; .c)",         // Range(from, to, step) -- both present
        ".[.a:.b]",                  // SliceExpr(target, start, end) -- both present
    ];
    for filter in cases {
        let expr = parse(filter).expect("filter should parse");
        let mut calls = 0usize;
        let result = map_subexprs(&expr, &mut |e| {
            calls += 1;
            e.clone()
        });
        assert_eq!(calls, 3, "expected exactly 3 sub-expressions in {filter:?}");
        assert_eq!(
            result, expr,
            "field order/identity not preserved for {filter:?}"
        );
    }

    // `SliceExpr`/`Range` with only one optional sibling present -- the
    // `None` slot must round-trip as `None`, not be skipped or coerced.
    for (filter, expected_calls) in [
        (".[.a:]", 2),          // SliceExpr(target, Some(start), None)
        (".[:.a]", 2),          // SliceExpr(target, None, Some(end))
        ("range(.a)", 2), // Range(from=0 literal, Some(to), None) -- `range(n)` desugars to `range(0; n)`
        ("range(.a; .b)", 2), // Range(from, Some(to), None)
        ("try .a", 1),    // Try(expr, None)
        ("try .a catch .b", 2), // Try(expr, Some(catch))
    ] {
        let expr = parse(filter).expect("filter should parse");
        let mut calls = 0usize;
        let result = map_subexprs(&expr, &mut |e| {
            calls += 1;
            e.clone()
        });
        assert_eq!(calls, expected_calls, "call count mismatch for {filter:?}");
        assert_eq!(
            result, expr,
            "field order/identity not preserved for {filter:?}"
        );
    }
}

/// `Vec<Expr>` and structured-collection arms (`Pipe`/`Comma`/`Object`/
/// `StringInterpolation`/`FuncCall`/`NamespacedCall`), confirming every
/// element is visited (not just the first/last) and non-`Expr` payload
/// (literal object keys, string literal parts) is left alone.
#[test]
fn map_subexprs_visits_every_element_of_a_collection() {
    for (filter, expected_calls) in [
        ("1,2,3", 3),             // Comma
        ("1|2|3", 3),             // Pipe
        ("{a: .b, (.c): .d}", 3), // Object: literal key (0) + expr key (1) + value (1)
        (r#""x\(.a)y""#, 1),      // StringInterpolation: one Expr part
        ("module::f(.a; .b)", 2), // NamespacedCall args
    ] {
        let expr = parse(filter).expect("filter should parse");
        let mut calls = 0usize;
        let result = map_subexprs(&expr, &mut |e| {
            calls += 1;
            e.clone()
        });
        assert_eq!(calls, expected_calls, "call count mismatch for {filter:?}");
        assert_eq!(result, expr, "identity round-trip failed for {filter:?}");
    }
}

/// The generic (unconditional-recursion) binder arms -- `As`/`Reduce`/
/// `Foreach`/`AsPattern`/`Label` -- as reached directly through
/// `map_subexprs` itself (no shadow check, since that lives in the three
/// `eval.rs` callers, not here). `var.clone()`/`name.clone()` fields
/// must also survive the round trip untouched; `patterns` itself now
/// recurses too (#2677), tested separately below since none of these
/// filters' own patterns carry a computed key to descend into.
#[test]
fn map_subexprs_binders_recurse_unconditionally() {
    for (filter, expected_calls) in [
        (".a as $x | .b", 2),                 // As
        ("reduce .a as $x (.b; .c)", 3),      // Reduce
        ("foreach .a as $x (.b; .c; .d)", 4), // Foreach
        (". as [$a] ?// {b:$b} | .c", 2),     // AsPattern
        ("label $out | .a", 1),               // Label
    ] {
        let expr = parse(filter).expect("filter should parse");
        let mut calls = 0usize;
        let result = map_subexprs(&expr, &mut |e| {
            calls += 1;
            e.clone()
        });
        assert_eq!(calls, expected_calls, "call count mismatch for {filter:?}");
        assert_eq!(result, expr, "identity round-trip failed for {filter:?}");
    }
}

/// #2677 review: `Reduce`/`Foreach`/`AsPattern`'s own `patterns` field
/// now recurses into a computed key's `Expr` (`{(EXPR): P}`) too, not
/// just `expr`/`body`/`init`/`update`/`extract` -- confirmed via a
/// non-identity rewrite (uppercasing every `Expr::Field` name) so a
/// no-op `f` couldn't hide a missed visit, and via the call count
/// including the key expressions. Before this fix `patterns` was cloned
/// verbatim, so a `def`-bound call or an outer `$var` reference inside
/// a computed key was invisible to every caller built on `map_subexprs`
/// (`install_def_calls`/`bind_def`, `substitute_var_impl`) -- a `def`'d
/// function used as a pattern's own key wrongly reported "undefined
/// function" even though it *was* defined (`tests/jq_cli_tests.rs`'s
/// own CLI-level pin has the live-jq-confirmed accept case).
#[test]
fn map_subexprs_descends_into_pattern_computed_keys_2677() {
    for (filter, expected_calls) in [
        (". as {(.k):$q} | $q", 3),             // AsPattern: expr + key + body
        ("reduce .a as {(.k):$q} (.b; .c)", 4), // Reduce: input + key + init + update
        ("foreach .a as {(.k):$q} (.b; .c; .d)", 5), // Foreach: + extract
        (". as {a:{(.k):$q}} | $q", 3),         // expr + nested key + body
        (". as [{(.k):$q}] | $q", 3),           // expr + key-in-array-element + body
    ] {
        let expr = parse(filter).expect("filter should parse");
        let mut calls = 0usize;
        let uppercased = map_subexprs(&expr, &mut |e| {
            calls += 1;
            match e {
                Expr::Field(name) => Expr::Field(name.to_uppercase()),
                other => other.clone(),
            }
        });
        assert_eq!(calls, expected_calls, "call count mismatch for {filter:?}");
        // The rewrite actually reached inside the pattern: re-rendering
        // the rewritten tree's own Debug output names the uppercased
        // field, proving `f` was applied to the key expression itself
        // and the result was kept, not discarded.
        assert!(
            format!("{uppercased:?}").contains("\"K\""),
            "computed key's own .k field was not rewritten for {filter:?}: {uppercased:?}"
        );
    }
}

/// #3017: `AsPattern`/`Reduce`/`Foreach` used to skip `patterns` entirely
/// in `any_subexpr`, under a comment claiming a pattern "holds only
/// destructuring names, never an `Expr`" -- stale since #2734 gave
/// object-pattern keys `ObjectKey::Expr`. The marker sits *nested* inside
/// each key (`.k | tostring`, matched via `Builtin::ToString`), not at
/// the key's own root, to pin that the fix re-enters each key with
/// `any_subexpr` itself rather than calling the bare predicate once --
/// `any_pattern_key` alone would miss it, since it only tests a key's
/// root expression.
#[test]
fn any_subexpr_descends_into_pattern_computed_keys_3017() {
    let is_marker = |e: &Expr| matches!(e, Expr::Builtin(Builtin::ToString));
    for filter in [
        ". as {(.k|tostring):$q} | $q",                  // AsPattern
        "reduce .a as {(.k|tostring):$q} (.b; .c)",      // Reduce
        "foreach .a as {(.k|tostring):$q} (.b; .c; .d)", // Foreach
        ". as {a:{(.k|tostring):$q}} | $q",              // nested key in Object-in-Object
        ". as [{(.k|tostring):$q}] | $q",                // nested key in Object-in-Array
    ] {
        let expr = parse(filter).expect("filter should parse");
        let mut pred = is_marker;
        assert!(
            any_subexpr(&expr, &mut pred),
            "marker inside computed key not found for {filter:?}"
        );
    }

    // Negative control: no marker anywhere, so the descent must not
    // manufacture a false positive.
    let expr = parse(". as {(.k):$q} | $q").expect("filter should parse");
    let mut pred = is_marker;
    assert!(
        !any_subexpr(&expr, &mut pred),
        "false positive with no marker present"
    );
}

/// Assignment-family arms (`Assign`/`Update`/`CompoundAssign`/
/// `AlternativeAssign`), which all share the same "path + value/filter"
/// two-child shape.
#[test]
fn map_subexprs_assignment_family() {
    for filter in [".a = .b", ".a |= .b", ".a += .b", ".a //= .b"] {
        let expr = parse(filter).expect("filter should parse");
        let mut calls = 0usize;
        let result = map_subexprs(&expr, &mut |e| {
            calls += 1;
            e.clone()
        });
        assert_eq!(calls, 2, "expected exactly 2 sub-expressions in {filter:?}");
        assert_eq!(
            result, expr,
            "field order/identity not preserved for {filter:?}"
        );
    }
}

/// `Expr::Builtin` still delegates to [`map_builtin_subexprs`] when
/// reached through `map_subexprs` directly (dead code from the three
/// `eval.rs` callers today, which all special-case `Builtin` themselves
/// -- see `map_subexprs`'s own doc comment -- but this function must
/// still behave sensibly if something else ever does reach it here).
#[test]
fn map_subexprs_builtin_delegates_to_map_builtin_subexprs() {
    let expr = parse("map(.a)").expect("filter should parse");
    let mut calls = 0usize;
    let result = map_subexprs(&expr, &mut |e| {
        calls += 1;
        e.clone()
    });
    assert_eq!(calls, 1);
    assert_eq!(result, expr);
}

/// `Expr::Error`'s arm recurses into the message -- since #2727, all
/// three `eval.rs` callers now actually reach this one instead of
/// shadowing it with their own non-recursing copy (see this function's
/// own doc comment for the pre-#2727 history). Confirms both the `Some`
/// and `None` message shapes.
#[test]
fn map_subexprs_error_default_recurses_into_message() {
    let with_msg = parse("error(.a)").expect("filter should parse");
    let mut calls = 0usize;
    let result = map_subexprs(&with_msg, &mut |e| {
        calls += 1;
        e.clone()
    });
    assert_eq!(calls, 1);
    assert_eq!(result, with_msg);

    let bare = Expr::Error(None);
    let mut calls = 0usize;
    let result = map_subexprs(&bare, &mut |e| {
        calls += 1;
        e.clone()
    });
    assert_eq!(calls, 0);
    assert_eq!(result, bare);
}

/// `Expr::Shared`'s default arm recurses into the wrapped expression
/// (dead code from the three `eval.rs` callers today, which all keep
/// `Shared` opaque -- see this function's own doc comment).
#[test]
fn map_subexprs_shared_default_recurses() {
    let inner = Expr::Builtin(Builtin::Length);
    let shared = Expr::shared(inner.clone());
    let mut calls = 0usize;
    let result = map_subexprs(&shared, &mut |e| {
        calls += 1;
        e.clone()
    });
    assert_eq!(calls, 1);
    assert_eq!(result, shared);
}

/// `Expr::DefCall`'s default arm -- the shape shared by
/// `substitute_var_impl` and `substitute_func_param` (`def` opaque via
/// `Rc::clone`, `args` mapped through `f`, `frames` unchanged, `bound`
/// reset). `install_def_calls` never reaches this arm (it keeps its own
/// explicit one with a different `frames` policy), so this test
/// exercises the arm directly.
#[test]
fn map_subexprs_defcall_default_maps_args_and_resets_bound() {
    let def = Rc::new(FuncDefData::new(
        "f".into(),
        vec![Param::Bare("x".to_string())],
        Expr::Identity,
    ));
    let original = Expr::DefCall {
        def: Rc::clone(&def),
        args: vec![Expr::Field("a".into()), Expr::Field("b".into())],
        frames: 7,
        bound: BoundBody::default(),
    };
    let mut calls = 0usize;
    let result = map_subexprs(&original, &mut |e| {
        calls += 1;
        e.clone()
    });
    assert_eq!(calls, 2, "expected exactly one call per arg");
    match result {
        Expr::DefCall {
            def: result_def,
            args,
            frames,
            bound: _,
        } => {
            assert!(
                Rc::ptr_eq(&result_def, &def),
                "`def` must stay opaque (Rc::clone)"
            );
            assert_eq!(
                args,
                vec![Expr::Field("a".into()), Expr::Field("b".into())],
                "args must be mapped in order"
            );
            assert_eq!(
                frames, 7,
                "frames must be unchanged (install_def_calls-only policy)"
            );
        }
        other => panic!("expected DefCall, got {other:?}"),
    }
}

/// `Expr::FuncDef`'s default arm (unconditional recursion into both
/// `body` and `then`, bound reset) -- dead code from all three
/// `eval.rs` callers today, each of which keeps its own complete,
/// genuinely different arm (see this function's own doc comment).
#[test]
fn map_subexprs_funcdef_default_recurses_body_and_then() {
    let expr = parse("def f: .a; .b").expect("filter should parse");
    let mut calls = 0usize;
    let result = map_subexprs(&expr, &mut |e| {
        calls += 1;
        e.clone()
    });
    assert_eq!(calls, 2, "expected exactly one call each for body and then");
    assert_eq!(result, expr);
}

/// #2774: `stamp_loc_file` must reach every `Expr::Loc` no matter how
/// deeply nested, including through `map_subexprs`'s own `FuncDef`
/// clone arm -- the one arm the issue itself flagged as the likeliest
/// place to silently drop the new field, since it would still compile
/// fine (`{ .. }` covers a new field with no error) while quietly
/// losing it.
#[test]
fn stamp_loc_file_reaches_every_loc_including_through_a_nested_funcdef() {
    let expr = parse_program("def f: [$__loc__, (def g: $__loc__; g)]; f")
        .expect("filter should parse")
        .expr;
    let file: Rc<str> = Rc::from("/mod/path.jq");
    let stamped = stamp_loc_file(&expr, &file);

    let mut locs_seen = 0usize;
    any_subexpr(&stamped, &mut |e| {
        if let Expr::Loc { file: f, .. } = e {
            locs_seen += 1;
            assert_eq!(f.as_deref(), Some("/mod/path.jq"));
        }
        false
    });
    assert_eq!(locs_seen, 2, "expected both $__loc__ occurrences stamped");

    // The un-stamped original is untouched (stamp_loc_file takes &Expr).
    any_subexpr(&expr, &mut |e| {
        if let Expr::Loc { file: f, .. } = e {
            assert_eq!(f, &None);
        }
        false
    });
}

/// #3856: a deferred binding resolves its node against the ambient
/// *cursor*, so a bridge may neither replace the ambient with `null` for it
/// (`reads_ambient_value`) nor treat its stage as closed over its own input
/// (`stage_escapes_own_input`). Both are what keep `bridge_ambient_input`
/// from handing it a document it cannot resolve from.
#[test]
fn deferred_variable_reads_the_ambient_cursor_3856() {
    use crate::jq::expr::BindOrigin;
    let deferred = Expr::DeferredVar(Rc::new(BindOrigin::Node {
        node: 0,
        document: 0,
    }));
    assert!(reads_ambient_value(&deferred));
    // Wrapped in a construction that otherwise reads nothing.
    assert!(reads_ambient_value(&Expr::Array(Box::new(
        deferred.clone()
    ))));
    assert!(stage_escapes_own_input(&deferred));
    assert!(stage_escapes_own_input(&Expr::Pipe(
        vec![
            Expr::Literal(crate::jq::expr::Literal::Null),
            deferred.clone()
        ]
        .into()
    )));
    // The snapshot it replaces holds its value, so it is neither.
    let tracked = Expr::TrackedVar(crate::jq::expr::Tracked::snapshot(
        crate::jq::value::OwnedValue::Null,
    ));
    assert!(!reads_ambient_value(&tracked));
    assert!(!stage_escapes_own_input(&tracked));
    // And the traversals treat it as a leaf: nothing to descend into, and a
    // rebuild keeps the same shared node.
    assert!(!any_subexpr(&deferred, &mut |e| matches!(
        e,
        Expr::Var(_) | Expr::TrackedVar(_)
    )));
    assert_eq!(map_subexprs(&deferred, &mut |e| e.clone()), deferred);
}

/// A call to `def` with `args`.
fn call_7786(def: &Rc<FuncDefData>, args: Vec<Expr>) -> Expr {
    Expr::DefCall {
        def: Rc::clone(def),
        args,
        frames: 0,
        bound: crate::jq::BoundBody::default(),
    }
}

/// `def g0: 1; def g_k: g_{k-1} + g_{k-1};`, the top call.
fn doubling_chain_7786(levels: usize) -> Expr {
    let mut def = Rc::new(FuncDefData::new(
        "g0".into(),
        Vec::new(),
        Expr::Literal(crate::jq::Literal::Int(1)),
    ));
    for k in 1..=levels {
        let body = Expr::arithmetic(
            crate::jq::ArithOp::Add,
            call_7786(&def, Vec::new()),
            call_7786(&def, Vec::new()),
        );
        def = Rc::new(FuncDefData::new(format!("g{k}"), Vec::new(), body));
    }
    call_7786(&def, Vec::new())
}

/// The walk before #7786, for the cross-checks: every occurrence of a shared node walked again.
fn search_every_7786(expr: &Expr, pred: &mut dyn FnMut(&Expr) -> bool) -> bool {
    search_subexpr(expr, &mut |e| {
        if pred(e) {
            return Visit::Found;
        }
        let found = match e {
            Expr::DefCall { def, args, .. } => {
                search_every_7786(&def.body, pred)
                    || args.iter().any(|a| search_every_7786(a, pred))
            }
            Expr::Shared(inner) => search_every_7786(inner, pred),
            _ => return Visit::Descend,
        };
        if found {
            Visit::Found
        } else {
            Visit::Skip
        }
    })
}

/// [`search_every_7786`]'s count of the nodes `pred` holds for.
fn count_every_7786(expr: &Expr, pred: &mut dyn FnMut(&Expr) -> bool) -> usize {
    let mut n = 0;
    search_every_7786(expr, &mut |e| {
        n += usize::from(pred(e));
        false
    });
    n
}

#[test]
fn a_def_body_reached_by_many_calls_is_walked_once_7786() {
    // 60 levels: 2^60 visits if each call walked its def's body again.
    let top = doubling_chain_7786(60);
    let mut visits = 0usize;
    assert!(!any_subexpr(&top, &mut |_| {
        visits += 1;
        false
    }));
    // The top call, then per level one body (`+`) and its two calls; the bottom literal.
    assert_eq!(visits, 1 + 60 * 3 + 1);
    assert!(any_subexpr(&top, &mut |e| matches!(e, Expr::Literal(_))));
    // Counting still answers per occurrence, without the walk that took.
    assert_eq!(
        count_subexpr(&top, &mut |e| matches!(e, Expr::Literal(_)), usize::MAX),
        1 << 60
    );
    assert_eq!(count_subexpr(&top, &mut |_| true, 1000), 1000);
}

#[test]
fn a_call_argument_is_walked_at_every_call_7786() {
    // `def f(a): 1;` called as `f(1)` and `f($x)`: one body, two different arguments.
    let def = Rc::new(FuncDefData::new(
        "f".into(),
        vec![Param::Bare("a".into())],
        Expr::Literal(crate::jq::Literal::Int(1)),
    ));
    let expr = Expr::Comma(vec![
        call_7786(&def, vec![Expr::Literal(crate::jq::Literal::Int(1))]),
        call_7786(&def, vec![Expr::Var("x".into())]),
    ]);
    assert!(any_subexpr(&expr, &mut |e| matches!(e, Expr::Var(_))));
    assert_eq!(
        count_subexpr(&expr, &mut |e| matches!(e, Expr::Literal(_)), usize::MAX),
        3
    );
}

/// A small DAG of calls and shared arguments from `seed`: the cross-check's input.
fn random_dag_7786(seed: u64) -> Expr {
    let mut state = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    let mut next = |bound: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 33) as usize) % bound
    };
    let leaf = |n: usize| match n % 4 {
        0 => Expr::Literal(crate::jq::Literal::Int(n as i64)),
        1 => Expr::Var(format!("v{}", n % 3)),
        2 => Expr::Identity,
        _ => Expr::Builtin(Builtin::Empty),
    };
    let mut defs: Vec<Rc<FuncDefData>> = Vec::new();
    let mut shared: Vec<Expr> = Vec::new();
    for k in 0..(3 + next(8)) {
        let mut parts = Vec::new();
        for _ in 0..=next(4) {
            let part = match next(5) {
                0 | 1 if !defs.is_empty() => {
                    let def = &defs[defs.len() - 1 - next(defs.len().min(3))];
                    let args = (0..next(3)).map(|_| leaf(next(12))).collect();
                    call_7786(def, args)
                }
                2 if !shared.is_empty() => shared[next(shared.len())].clone(),
                _ => leaf(next(12)),
            };
            parts.push(part);
        }
        let body = if next(2) == 0 {
            Expr::Comma(parts)
        } else {
            Expr::Pipe(parts.into())
        };
        if next(3) == 0 {
            shared.push(Expr::shared(body.clone()));
        }
        defs.push(Rc::new(FuncDefData::new(format!("g{k}"), Vec::new(), body)));
    }
    let top = defs.last().expect("at least three defs");
    Expr::Comma(vec![
        call_7786(top, Vec::new()),
        call_7786(top, vec![leaf(next(12))]),
    ])
}

/// The cross-check the memo needs: on small DAGs the walk that visits each shared node once
/// answers what the walk that visits every occurrence answers, for searches and for counts.
#[test]
fn walking_shared_nodes_once_answers_as_walking_every_occurrence_7786() {
    let preds: [fn(&Expr) -> bool; 5] = [
        |e| matches!(e, Expr::Var(name) if name == "v2"),
        |e| matches!(e, Expr::Literal(_)),
        |e| matches!(e, Expr::Builtin(Builtin::Empty)),
        |e| matches!(e, Expr::Pipe(_)),
        |e| matches!(e, Expr::Shared(_)),
    ];
    for seed in 0..500 {
        let expr = random_dag_7786(seed);
        for pred in preds {
            assert_eq!(
                any_subexpr(&expr, &mut |e| pred(e)),
                search_every_7786(&expr, &mut |e| pred(e)),
                "seed {seed}"
            );
            let every = count_every_7786(&expr, &mut |e| pred(e));
            assert_eq!(
                count_subexpr(&expr, &mut |e| pred(e), usize::MAX),
                every,
                "seed {seed}"
            );
            assert_eq!(
                count_subexpr(&expr, &mut |e| pred(e), 3),
                every.min(3),
                "seed {seed}"
            );
        }
    }
}

/// #8514: `label $a | body` preserves `reads_ambient_value(body)`'s recursive refinement, and
/// `try body catch handler` treats `handler`'s `.` as rebound to the caught error payload.
#[test]
fn reads_ambient_value_refines_label_and_try_8514() {
    for closed in [
        "label $a | 1, break $a",
        "[label $a | reduce (1, break $a) as $x (0; . + $x)]",
        "[label $a | foreach (1, break $a) as $x (0; . + $x)]",
        "try error(\"a\") catch (if . == \"a\" then \"yes\" else \"no\" end)",
        "try (reduce (1, 2) as $x (0; error(\"r\"))) catch .",
    ] {
        let expr = parse(closed).unwrap();
        assert!(!reads_ambient_value(&expr), "{closed} should be closed");
    }
    for reading in [
        "label $a | ., break $a",
        "try .a catch .",
        "try error(\"a\") catch path(.)",
    ] {
        let expr = parse(reading).unwrap();
        assert!(reads_ambient_value(&expr), "{reading} should read ambient");
    }
}
