use super::*;
use crate::jq::parse;
use alloc::format;

/// Resolve a filter, returning the failing `name/arity` if any. Every
/// expectation in this module was captured from the pinned oracle
/// (`/usr/bin/jq`, jq-1.7.1), never from succinctly's own output.
fn resolve(filter: &str) -> Result<(), String> {
    let mut expr = parse(filter).expect("filter must parse");
    resolve_func_calls(&mut expr).map_err(|e| format!("{e}"))
}

/// #7474: a call the parser bound first is checked as written: `setpath(foo; bar)` is
/// parsed `bar as $a | foo as $b | setpath($b; $a)`, and jq 1.7.1 reports `foo` first
/// (its errors are checked in the builtin's own order), then the bound sources go back into
/// the bindings resolved. A binding of that name over anything but a call is checked as an
/// ordinary binding.
#[test]
fn a_bound_builtin_call_is_checked_as_written_7474() {
    let mut expr = parse("setpath(foo; bar)").expect("filter must parse");
    assert!(matches!(&expr, Expr::As { .. }), "{expr:?}");
    let names: Vec<String> = resolve_all_jq(&mut expr)
        .iter()
        .map(|e| format!("{e:?}"))
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(
        names[0].contains("foo") && names[1].contains("bar"),
        "{names:?}"
    );

    // The sources go back into the bindings, and the call is left holding its variables.
    let mut expr = parse("def p: [\"a\"]; {} | setpath(p, p; 1, 2)").expect("filter must parse");
    let before = expr.clone();
    assert_eq!(resolve_all_jq(&mut expr), Vec::new());
    assert_eq!(expr, before);

    let mut odd = Expr::As {
        expr: Box::new(parse("nosuch").expect("filter must parse")),
        var: "%arg".to_string(),
        body: Box::new(Expr::Identity),
    };
    let errors = resolve_all_jq(&mut odd);
    assert_eq!(errors.len(), 1, "{errors:?}");
}

/// The compiled-in roster must match what `./scripts/sync-jq-builtin-names.sh`
/// captured from the pinned jq (1.7.1), entry for entry and in order.
///
/// A stale table silently reintroduces the one false-positive class this
/// pass has: a jq builtin succinctly does not implement, mentioned
/// somewhere evaluation never reaches, would be rejected at compile time
/// where real jq compiles it. Compared against the checked-in capture
/// rather than a live `jq` -- CI runners have none, and the file *is* the
/// pin's output.
#[test]
fn jq_builtin_roster_matches_the_pinned_capture() {
    let captured: Vec<(&str, usize)> = include_str!("../../../tests/data/jq-builtin-names.txt")
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (name, arity) = l.rsplit_once('/').expect("malformed roster entry");
            (name, arity.parse().expect("malformed roster arity"))
        })
        .collect();

    assert_eq!(
        JQ_BUILTIN_ROSTER.len(),
        captured.len(),
        "roster size drifted from the capture -- rerun \
             ./scripts/sync-jq-builtin-names.sh and update JQ_BUILTIN_ROSTER"
    );
    for (compiled, captured) in JQ_BUILTIN_ROSTER.iter().zip(captured.iter()) {
        assert_eq!(compiled, captured, "roster entry drifted from the capture");
    }
}

#[test]
fn accepts_a_call_to_a_preceding_def() {
    assert_eq!(resolve("def f: 1; def g: f; g"), Ok(()));
}

#[test]
fn rejects_a_forward_reference_across_names() {
    // jq: `g/0 is not defined`. succinctly computed `42` before #1473.
    assert_eq!(
        resolve("def f: g; def g: 42; f"),
        Err("g/0 is not defined".into())
    );
}

#[test]
fn rejects_a_forward_reference_to_a_later_arity_of_itself() {
    // jq: `f/2 is not defined`. succinctly computed `100` before #1473 --
    // the silently-wrong case #1376's review found.
    assert_eq!(
        resolve("def f(x): f(x; 99); def f(x; y): x + y; f(1)"),
        Err("f/2 is not defined".into())
    );
}

#[test]
fn accepts_self_recursion() {
    assert_eq!(
        resolve("def f(n): if n == 0 then 0 else f(n-1) end; f(3)"),
        Ok(())
    );
}

#[test]
fn accepts_arity_overloading_in_both_directions() {
    // #1376's own repro, plus the earlier arity called from inside the
    // later one's body -- neither is a forward reference.
    assert_eq!(
        resolve("def f(x): x + 1; def f(x; y): x + y; [f(1), f(2;3)]"),
        Ok(())
    );
    assert_eq!(
        resolve("def f(x): x+1; def f(x;y): (f(x)) + y; f(2;3)"),
        Ok(())
    );
}

#[test]
fn rejects_an_arity_no_def_provides() {
    assert_eq!(
        resolve("def f(x): x+1; def f(x;y): x+y; f(1;2;3)"),
        Err("f/3 is not defined".into())
    );
}

#[test]
fn rejects_an_unreached_branch_and_a_caught_call() {
    // The two laziness symptoms: jq rejects both unconditionally.
    assert_eq!(
        resolve("def f(x): x; if false then f(1;2;3) else 1 end"),
        Err("f/3 is not defined".into())
    );
    assert_eq!(
        resolve("def f(x): x; try f(1;2) catch \"caught\""),
        Err("f/2 is not defined".into())
    );
}

/// #2740: a `def` whose call never appears anywhere in the program is
/// never checked -- jq's own substitution-based compiler never compiles
/// such a body either, since it only ever compiles a `def` at the call
/// site referencing it. Distinct from the *unreached-branch* case above:
/// `if false then f(1;2;3) ...` still contains a real, textual call to
/// `f` (jq rejects it regardless of which branch runs at evaluation
/// time) -- this test's `h` has no call to it anywhere at all.
#[test]
fn accepts_a_def_whose_body_is_never_referenced_anywhere() {
    assert_eq!(resolve("def h: nosuchfn; 1"), Ok(()));
    // A nested, locally-scoped def that is likewise never called.
    assert_eq!(resolve("def h: def g: nosuchfn; 1; 1"), Ok(()));
    // Two mutually unreferenced defs.
    assert_eq!(resolve("def a: nosuchfn; def b: nosuchfn2; 1"), Ok(()));
}

/// #2740: a call reached only through a genuine (non-shadowed)
/// `Expr::Range`'s own `to` bound still propagates reachability --
/// `range(1; b)` parses straight to `Expr::Range`, not a `FuncCall`,
/// since no `def range` exists anywhere in this program to trigger
/// #2036's shadowable-call wrapping.
#[test]
fn a_call_reached_through_a_range_bound_still_raises() {
    assert_eq!(
        resolve("def b: nosuchfn; def a: range(1; b); a"),
        Err("nosuchfn/0 is not defined".into())
    );
}

/// #2740: a def that IS referenced still gets its body checked, even
/// when the only reference is as a bare *argument* to another call
/// that never actually invokes its parameter -- confirmed live against
/// jq 1.7.1: the argument expression itself must still resolve/compile
/// at the call site, independent of whether the callee's body ever
/// uses the parameter it's bound to.
#[test]
fn rejects_a_def_referenced_only_as_an_unused_argument() {
    assert_eq!(
        resolve("def h: nosuchfn; def use(f): 1; use(h)"),
        Err("nosuchfn/0 is not defined".into())
    );
}

/// #7443: an unresolvable callee's arguments are never compiled (#2037),
/// but a call in one still references its def, so `h` is reachable and
/// its body is checked like any def's: this view, which keeps every
/// error in the tree, sees its `nosuchfn2` first. What jq reports is
/// `nosuchfn/1` alone (oracle-verified, jq 1.7.1), because `h` is a
/// closure of the main block, which has an error of its own (#3391):
/// `jq_reported::a_def_referenced_only_in_an_unresolved_calls_argument_*`.
#[test]
fn an_unresolvable_callees_arguments_still_reference_their_defs() {
    assert_eq!(
        resolve("def h: nosuchfn2; nosuchfn(h)"),
        Err("nosuchfn2/0 is not defined".into())
    );
}

/// #2740: mutual recursion between two otherwise-unreferenced defs stays
/// unreachable as a pair -- reachability is computed over the whole
/// call graph, not a single def in isolation, so a cycle with no
/// incoming edge from outside it is still dead.
#[test]
fn a_mutually_recursive_pair_stays_unreachable_together() {
    assert_eq!(resolve("def a: b; def b: nosuchfn; 1"), Ok(()));
}

/// #2740: reachability must not weaken the *existing* checks -- a call
/// that genuinely reaches an unresolvable name still raises, even when
/// discovered only via a chain of several defs.
#[test]
fn a_call_reached_through_several_defs_still_raises() {
    // Dependency order matters here for a reason unrelated to
    // reachability: `def a: b; ...` would be a forward reference (#1473
    // rejects it before this pass's own reachability question is even
    // reached), so each def below only calls one already defined.
    assert_eq!(
        resolve("def c: nosuchfn; def b: c; def a: b; a"),
        Err("nosuchfn/0 is not defined".into())
    );
}

/// #2971: a `def` inside a builtin's argument is compile-checked when it
/// is called. `check` clones each builtin operand before walking it,
/// which reallocated the def's body away from the address
/// `build_call_graph` recorded as reachable -- so the body was skipped
/// and the unresolved call surfaced at runtime instead. One row per
/// builtin family the issue confirmed, all oracle-verified against jq
/// 1.7.1 (`nosuchfn/0 is not defined`, exit 3).
#[test]
fn a_called_def_inside_a_builtin_argument_is_checked() {
    for filter in [
        "[1]|map(def g: nosuchfn; g)",
        "[1]|select(def g: nosuchfn; g)",
        "[1]|with_entries(def g: nosuchfn; g)",
        "[1]|any(def g: nosuchfn; g)",
        "[1]|all(def g: nosuchfn; g)",
    ] {
        assert_eq!(
            resolve(filter),
            Err("nosuchfn/0 is not defined".into()),
            "{filter}"
        );
    }
}

/// #2971's negative control, and the reason the fix re-keys the
/// reachability gate instead of dropping it: dropping it passes every
/// row above and fails every row here. An *uncalled* def is never
/// compiled by jq, wherever it sits (jq 1.7.1: exit 0 for each).
#[test]
fn an_uncalled_def_inside_a_builtin_argument_is_still_skipped() {
    for filter in [
        "[1]|map(def g: nosuchfn; 1)",
        "[1]|select(def g: nosuchfn; 1)",
        "[1]|with_entries(def g: nosuchfn; 1)",
        "[1]|any(def g: nosuchfn; 1)",
        "[1]|all(def g: nosuchfn; 1)",
    ] {
        assert_eq!(resolve(filter), Ok(()), "{filter}");
    }
}

/// #2971: the rebase has to compose, and has to carry across only what
/// was reachable -- not every def it pairs. Each nested builtin clones
/// again, so a def two builtins deep is re-keyed twice; and a def whose
/// only caller is itself uncalled must stay skipped even though the
/// rebase walks straight past it. All oracle-verified against jq 1.7.1.
#[test]
fn a_def_inside_a_builtin_argument_keeps_whole_program_reachability() {
    // Two builtins deep: re-keyed at each level.
    assert_eq!(
        resolve("[[1]]|map(map(def g: nosuchfn; g))"),
        Err("nosuchfn/0 is not defined".into())
    );
    assert_eq!(resolve("[[1]]|map(map(def g: nosuchfn; 1))"), Ok(()));
    // Reached only transitively, through another def in the same operand.
    assert_eq!(
        resolve("[1]|map(def g: nosuchfn; def h: g; h)"),
        Err("nosuchfn/0 is not defined".into())
    );
    assert_eq!(resolve("[1]|map(def g: nosuchfn; def h: g; 1)"), Ok(()));
    // The operand sits inside a def: reachable only if that def is.
    assert_eq!(resolve("def h: map(def g: nosuchfn; g); 1"), Ok(()));
    assert_eq!(
        resolve("def h: map(def g: nosuchfn; g); [1]|h"),
        Err("nosuchfn/0 is not defined".into())
    );
}

/// #2971's second site. `check`'s `Expr::Shared` arm reaches its
/// subtree through `Rc::make_mut`, which clones when the `Rc` has another
/// owner -- the same reallocation the builtin arm's clone causes, so a
/// called def inside it was skipped the same way. This was the
/// "multi-owner `Expr::Shared`" caveat documented on
/// `resolve_func_calls`; it needs an external caller holding a second
/// handle, which is what `_keep` is. The uniquely-owned spelling is the
/// control: `make_mut` does not clone there, so it always worked.
#[test]
fn a_called_def_inside_a_multi_owner_shared_is_checked() {
    let program = || parse("def g: nosuchfn; g").expect("filter must parse");

    let mut unique = Expr::shared(program());
    assert_eq!(
        resolve_func_calls(&mut unique).map_err(|e| format!("{e}")),
        Err("nosuchfn/0 is not defined".into()),
        "uniquely owned: make_mut does not clone"
    );

    let inner = Rc::new(super::super::SharedArg::new(program()));
    let _keep = Rc::clone(&inner);
    let mut shared = Expr::Shared(inner);
    assert_eq!(
        resolve_func_calls(&mut shared).map_err(|e| format!("{e}")),
        Err("nosuchfn/0 is not defined".into()),
        "multi-owner: make_mut clones, which must not strand the def"
    );

    // And the gate still holds there: an uncalled def stays skipped.
    let inner = Rc::new(super::super::SharedArg::new(
        parse("def g: nosuchfn; 1").expect("filter must parse"),
    ));
    let _keep = Rc::clone(&inner);
    let mut shared = Expr::Shared(inner);
    assert_eq!(
        resolve_func_calls(&mut shared).map_err(|e| format!("{e}")),
        Ok(())
    );
}

/// #2971 review: the other two clone sites, reached only when a builtin's
/// name is also user-defined. `select(def g: ..; g)` then parses to a
/// call whose `builtin_fallback` holds the def -- a field the pairing
/// walk first missed -- and unpacking that fallback clones the def again.
/// All oracle-verified against jq 1.7.1.
#[test]
fn a_def_inside_a_shadowed_builtins_argument_is_checked() {
    for filter in [
        "def select: 1; [1]|map(select(def g: nosuchfn; g))",
        "def first: 1; [1]|map(first(def g: nosuchfn; g))",
        "def map(f): f; [1] | map(def g: nosuchfn; g)",
    ] {
        assert_eq!(
            resolve(filter),
            Err("nosuchfn/0 is not defined".into()),
            "{filter}"
        );
    }
    assert_eq!(
        resolve("def map(f): f; [1] | map(def g: nosuchfn; 1)"),
        Ok(())
    );
}

/// #2971 review: the regression the first version of this fix shipped.
/// Once the first `map` has been resolved and its operand freed, the
/// address of `g`'s body is free for reuse but still in the reachable
/// set -- and `k`'s copy can be allocated exactly there. Consulting the
/// enclosing set after a clone then called `k` reachable and rejected a
/// program jq runs (exit 0).
///
/// **This test does not catch that regression.** Whether `k`'s copy lands
/// on the freed address depends on heap state, and inside this harness it
/// does not: reintroducing the fallback leaves this test passing. It pins
/// the correct answer for the shape; the guard is
/// `test_uncalled_def_inside_builtin_argument_still_compiles_2971`
/// (`jq_cli_tests.rs`), whose CLI binary does reproduce the reuse and
/// fails under that mutation -- itself allocator-dependent, which is why
/// the invariant is also written down on `resolve_func_calls` and at
/// each clone site rather than left to a test to enforce.
#[test]
fn an_uncalled_def_is_not_mistaken_for_a_freed_called_one() {
    assert_eq!(
        resolve("def select: 1; [1]|map(def g: 1; g), [1]|map(select(def k: nosuchfn; 1))"),
        Ok(())
    );
}

/// #2971 review: a def written inside a destructuring pattern's computed
/// key. `check` compile-checks those keys (#2734), but `build_call_graph`
/// never walked them, so every such def was unreachable and skipped. Each
/// pattern-carrying form -- `as`, `reduce`, `foreach` -- and an object
/// pattern nested in an array one. All oracle-verified against jq 1.7.1;
/// the last row is the uncalled control.
#[test]
fn a_def_inside_a_pattern_computed_key_is_checked() {
    for filter in [
        ". as {(def g: nosuchfn; g): $x} | $x",
        "[1]|map(. as {(def g: nosuchfn; g): $x} | $x)",
        "reduce ([{}]|.[]) as {(def g: nosuchfn; g): $x} (0; .)",
        "foreach ([{}]|.[]) as {(def g: nosuchfn; g): $x} (0; .)",
        ". as [{(def g: nosuchfn; g): $x}] | $x",
    ] {
        assert_eq!(
            resolve(filter),
            Err("nosuchfn/0 is not defined".into()),
            "{filter}"
        );
    }
    assert_eq!(resolve(". as {(def g: nosuchfn; \"a\"): $x} | $x"), Ok(()));
}

/// #3017: `collect_def_body_addrs` used to carry its own local walk into
/// a pattern's computed keys (`collect_pattern_def_body_addrs`, added by
/// #3014 for #2971's rebase specifically because `any_subexpr` didn't
/// look there). Now that `any_subexpr` itself descends `patterns`
/// (#3017), that local walk is gone -- if it had been left in place, a
/// `def` inside a computed key would be pushed twice: once by
/// `any_subexpr`'s own new descent hitting the `Expr::FuncDef` node,
/// once by the (now-removed) explicit pattern walk.
#[test]
fn def_body_addrs_visits_a_pattern_key_def_exactly_once_3017() {
    for filter in [
        ". as {((def g: 1; g)): $x} | $x",
        "reduce .a as {((def g: 1; g)): $x} (.b; .c)",
        "foreach .a as {((def g: 1; g)): $x} (.b; .c; .d)",
    ] {
        let expr = parse(filter).expect("filter must parse");
        let addrs = def_body_addrs(&expr);
        assert_eq!(
            addrs.len(),
            1,
            "def body inside a computed key must be visited exactly once for {filter:?}: {addrs:?}"
        );
    }
}

/// The same double-push would also break [`rebase_reachable`]'s
/// positional zip against a cloned tree: `translate_reachable`'s
/// `debug_assert_eq!(from.len(), to.len())` requires `def_body_addrs`
/// to visit `original` and `copy` in exactly the same order and count.
#[test]
fn rebase_reachable_pairs_a_pattern_key_def_through_a_clone_3017() {
    let expr = parse(". as {((def g: 1; g)): $x} | $x").expect("filter must parse");
    let copy = expr.clone();
    let from = def_body_addrs(&expr);
    assert_eq!(from.len(), 1, "sanity: exactly one def body in the source");
    let reachable: BTreeSet<usize> = from.iter().copied().collect();
    let rebased = rebase_reachable(&expr, &copy, &reachable);
    assert_eq!(rebased.len(), 1);
}

#[test]
fn a_nested_def_does_not_leak_into_the_outer_scope() {
    assert_eq!(
        resolve("def f: def g: 1; g; g"),
        Err("g/0 is not defined".into())
    );
}

#[test]
fn a_parameter_binds_its_bare_name_at_arity_zero_only() {
    assert_eq!(resolve("def f(g): g; f(1)"), Ok(()));
    // jq: `def f($a): a; f(1)` is `1` -- the `$` form binds both.
    assert_eq!(resolve("def f($a): a; f(1)"), Ok(()));
    // ...but only at arity 0.
    assert_eq!(
        resolve("def f(g): g(1); f(.)"),
        Err("g/1 is not defined".into())
    );
}

#[test]
fn a_parameter_is_out_of_scope_outside_its_own_body() {
    assert_eq!(resolve("def f(g): g; g"), Err("g/0 is not defined".into()));
}

#[test]
fn accepts_every_pinned_jq_builtin_when_unreached() {
    // Every roster entry, at its captured arity, compiles when it is
    // never reached -- as it does in real jq. Before #3042/#3046 this
    // was the roster's whole reason to exist (`cbrt` and `JOIN` arrived
    // here as bare, unimplemented calls); now every name is lowered by
    // the parser and the roster backs the spellings the parser declines.
    for &(name, arity) in JQ_BUILTIN_ROSTER {
        let call = if arity == 0 {
            name.to_string()
        } else {
            format!("{name}({})", vec!["."; arity].join("; "))
        };
        assert_eq!(
            resolve(&format!("if false then {call} else 1 end")),
            Ok(()),
            "{call}"
        );
    }
}

#[test]
fn rejects_a_name_neither_defined_nor_a_builtin() {
    assert_eq!(resolve("nosuchfn"), Err("nosuchfn/0 is not defined".into()));
}

#[test]
fn a_call_argument_is_checked_in_the_callers_scope() {
    // The argument `h` is written at the call site, where only `f/1` and
    // nothing else is in scope -- not inside `f`'s body, where `x` is.
    assert_eq!(
        resolve("def f(x): x; f(h)"),
        Err("h/0 is not defined".into())
    );
}

#[test]
fn descends_into_builtin_sub_expressions() {
    // `map(f)` carries its argument inside a `Builtin`, not an
    // `Expr::FuncCall` -- the `builtin_kids` arm is what reaches it.
    assert_eq!(
        resolve("map(nosuchfn)"),
        Err("nosuchfn/0 is not defined".into())
    );
}

#[test]
fn a_later_same_arity_def_shadows_but_the_earlier_one_stays_resolvable() {
    assert_eq!(resolve("def f: 1; def g: f; def f: 2; g"), Ok(()));
}

/// #1371: `Shared`/`DefCall` can never actually reach `check` -- this pass
/// runs once, on the freshly parsed program, strictly before evaluation
/// ever builds either variant. Named rather than folded into the leaf
/// group regardless (see the arm's own comment), so exercised directly
/// here via `check` itself rather than through `resolve_func_calls`'s
/// parser-only entry point: each arm must actually recurse into its
/// payload, not just be present and silently report "no unresolved
/// calls" the way the leaf arms correctly do for real leaves.
#[test]
fn check_recurses_through_shared_and_defcall() {
    use alloc::rc::Rc;

    let unresolved = || Expr::FuncCall {
        name: "nosuchfn".into(),
        args: Vec::new(),
        builtin_fallback: None,
    };

    let mut cx = CheckCtx::default();
    check(&mut Expr::shared(unresolved()), &mut cx, &BTreeSet::new());
    assert_eq!(
        cx.errors,
        [ResolveError::Call(UnresolvedCall {
            name: "nosuchfn".into(),
            arity: 0,
            // Not inside any module run: these hand-built trees have no
            // markers, so the floor is 0 and there is nothing to
            // attribute the failure to (#2951).
            origin: None,
            occurrence_index: 0,
            module_def: None,
        })]
    );

    let mut cx = CheckCtx::default();
    check(
        &mut Expr::DefCall {
            def: Rc::new(crate::jq::FuncDefData::new(
                "f".into(),
                Vec::new(),
                Expr::Identity,
            )),
            args: alloc::vec![unresolved()],
            frames: 0,
            bound: crate::jq::BoundBody::default(),
        },
        &mut cx,
        &BTreeSet::new(),
    );
    assert_eq!(
        cx.errors,
        [ResolveError::Call(UnresolvedCall {
            name: "nosuchfn".into(),
            arity: 0,
            // Not inside any module run: these hand-built trees have no
            // markers, so the floor is 0 and there is nothing to
            // attribute the failure to (#2951).
            origin: None,
            occurrence_index: 0,
            module_def: None,
        })]
    );
}

/// #1371 (mirroring `check_recurses_through_shared_and_defcall` just
/// above, same reasoning): `build_call_graph` must also recurse into
/// `Shared`/`DefCall` payloads, even though neither variant survives to
/// reach it in practice -- this pass runs once, on the freshly parsed
/// program, strictly before evaluation ever builds either.
#[test]
fn build_call_graph_recurses_through_shared_and_defcall() {
    use alloc::rc::Rc;

    let call_to_f = || Expr::FuncCall {
        name: "f".into(),
        args: Vec::new(),
        builtin_fallback: None,
    };

    let mut scope = ReachScope::default();
    scope.push("f".to_string(), 0, ScopeHit::Def(42));
    let mut graph = BTreeMap::new();
    let mut roots = Vec::new();
    build_call_graph(
        &Expr::shared(call_to_f()),
        &mut scope,
        None,
        &mut graph,
        &mut roots,
    );
    assert_eq!(roots, alloc::vec![42]);

    let mut scope = ReachScope::default();
    scope.push("f".to_string(), 0, ScopeHit::Def(42));
    let mut graph = BTreeMap::new();
    let mut roots = Vec::new();
    build_call_graph(
        &Expr::DefCall {
            def: Rc::new(crate::jq::FuncDefData::new(
                "f".into(),
                Vec::new(),
                Expr::Identity,
            )),
            args: alloc::vec![call_to_f()],
            frames: 0,
            bound: crate::jq::BoundBody::default(),
        },
        &mut scope,
        None,
        &mut graph,
        &mut roots,
    );
    assert_eq!(roots, alloc::vec![42]);
}

/// #2687: `break $x` desugars to a resolvable `error/0` call -- a
/// same-name, same-arity `def error:` in scope at the break's own
/// position shadows it, same as any other call. Oracle: `jq-1.7.1`
/// answers `1`, `"S"`, `3` for
/// `def error: "S"; label $out | (1, break $out, 3)`.
#[test]
fn break_with_a_shadowing_arity_0_def_error_resolves_clean() {
    assert_eq!(
        resolve("def error: \"S\"; label $out | (1, break $out, 3)"),
        Ok(())
    );
}

/// #3997: a node whose operands the resolve pass rewrites in place does
/// not keep what a settle walk remembered about the old ones.
#[test]
fn resolving_an_arithmetic_node_forgets_its_settle_memo_3997() {
    let mut expr = parse("def f: 1; f + f").unwrap();
    #[rustfmt::skip]
    let Expr::FuncDef { then, .. } = &mut expr else { panic!("expected a def") };
    #[rustfmt::skip]
    let Expr::Arithmetic { settle, .. } = &**then else { panic!("expected arithmetic") };
    settle.set(Some(true), 5);
    assert!(settle.get().is_some());
    resolve_func_calls(&mut expr).unwrap();
    #[rustfmt::skip]
    let Expr::FuncDef { then, .. } = &expr else { unreachable!() };
    #[rustfmt::skip]
    let Expr::Arithmetic { settle, .. } = &**then else { unreachable!() };
    assert!(settle.get().is_none());
}

/// #2687: an arity-1 `def error(m):` does not shadow a bare `break $x`
/// (arity 0) -- real jq's own `is_jq_builtin`-style arity distinction
/// applies here exactly as it does to a plain `error` call. Confirmed
/// live: `def error(m): "S1"; label $out | 1, break $out` still answers
/// `1` in jq 1.7.1.
#[test]
fn break_is_not_shadowed_by_a_different_arity_def_error() {
    assert_eq!(
        resolve("def error(m): \"S1\"; label $out | 1, break $out"),
        Ok(())
    );
}

/// #2687: with no `def error` anywhere in the program, `break $x` must
/// parse to the exact same `Expr::Break` node it always has -- not a
/// `FuncCall` that then falls back at resolve time. This is what keeps
/// every existing break/label test byte-for-byte unaffected by this
/// fix's parser change (`Parser::shadowable_defs`'s fast-reject, the
/// same one every other shadowable special form already relies on).
#[test]
fn break_with_no_def_error_anywhere_stays_a_bare_break_node() {
    let mut expr = parse("label $out | break $out").expect("filter must parse");
    assert!(
        resolve_func_calls(&mut expr).is_ok(),
        "must resolve with no unresolved calls"
    );
    assert!(
        crate::jq::walk::any_subexpr(
            &expr,
            &mut |e| matches!(e, Expr::Break(name) if name == "out")
        ),
        "expected a bare Expr::Break(\"out\") node, found: {expr:?}"
    );
    assert!(
        !crate::jq::walk::any_subexpr(&expr, &mut |e| matches!(
            e,
            Expr::FuncCall { name, .. } if name == "error"
        )),
        "must not have been wrapped as a FuncCall when nothing shadows it: {expr:?}"
    );
}

/// #2687: the flip side of the above -- once a shadowing `def error:` is
/// genuinely in scope, the break site must resolve to a real call
/// (`DefCall`, after `eval::install_def_calls` runs) rather than staying
/// an `Expr::Break`. `resolve_func_calls` alone leaves a shadowed site as
/// an ordinary zero-arg `Expr::FuncCall { name: "error", .. }` -- the
/// `DefCall` rewrite is a separate, later eval-time pass -- so this
/// checks that intermediate shape directly.
#[test]
fn break_with_a_shadowing_def_error_becomes_an_error_call_node() {
    let mut expr = parse("def error: \"S\"; label $out | break $out").expect("filter must parse");
    assert!(resolve_func_calls(&mut expr).is_ok());
    assert!(
        crate::jq::walk::any_subexpr(&expr, &mut |e| matches!(
            e,
            Expr::FuncCall { name, args, .. } if name == "error" && args.is_empty()
        )),
        "expected a resolved zero-arg `error` FuncCall node, found: {expr:?}"
    );
    assert!(
        !crate::jq::walk::any_subexpr(&expr, &mut |e| matches!(e, Expr::Break(_))),
        "the original Expr::Break must not survive once shadowed: {expr:?}"
    );
}

/// #2734: unbound `$variable` resolution. Every expectation captured
/// live against the pinned oracle (`/usr/bin/jq`, jq-1.7.1), same
/// discipline as [`resolve`]'s own doc comment.
/// #2951's floor, exercised directly on hand-built scope stacks.
///
/// The CLI tests drive the same rule through real files, which is what
/// proves the loader and the resolver agree; these pin the rule itself,
/// where a failure says which half is wrong instead of just "the program
/// compiled when it should not have".
mod module_scope_floor {
    use super::*;

    /// Build a `Scope` from a compact spelling: `"begin:1"` / `"end:1"` /
    /// `"begin:1@a"` are markers, `"link:1"` opens module 1's link run
    /// (a begin marker carrying its link alias, #2955), `"1::g"` is the
    /// def `g` as emitted inside that run, and anything else is a def of
    /// that name at arity 0.
    fn scope_of(entries: &[&str]) -> Scope {
        let mut scope = Scope::default();
        for e in entries {
            let name = if let Some(rest) = e.strip_prefix("begin:") {
                match rest.split_once('@') {
                    Some((id, alias)) => {
                        ModuleRun::begin_marker(id.parse().expect("id"), Some(alias))
                    }
                    None => ModuleRun::begin_marker(rest.parse().expect("id"), None),
                }
            } else if let Some(id) = e.strip_prefix("end:") {
                ModuleRun::end_marker(id.parse().expect("id"))
            } else if let Some(id) = e.strip_prefix("link:") {
                let id = id.parse().expect("id");
                ModuleRun::begin_marker(id, Some(&ModuleRun::link_alias(id)))
            } else if let Some((id, name)) = e.split_once("::") {
                ModuleRun::link_name(id.parse().expect("id"), name)
            } else {
                (*e).to_string()
            };
            scope.push(name, 0, ());
        }
        scope
    }

    fn visible(entries: &[&str], name: &str) -> bool {
        in_scope(&scope_of(entries), name, 0).hit.is_some()
    }

    /// #3455: [`FnScope::lookup`] answers what the [`scan_scope`] it
    /// replaced answers -- the same entry, and the same open run on a miss
    /// -- over random histories of pushes (defs at three arities, begin and
    /// end markers, link names) and truncations, for every name and arity,
    /// with and without crossing floors. Unbalanced markers are included:
    /// the stack a lookup sees is not always well bracketed. Three seeds,
    /// over a deliberately small alphabet so shadowing, floors and
    /// truncation meet constantly.
    #[test]
    fn fn_scope_matches_scan_scope_3455() {
        for seed in [
            0x9E37_79B9_7F4A_7C15_u64,
            0xD1B5_4A32_D192_ED03,
            0x2545_F491_4F6C_DD1D,
        ] {
            fn_scope_matches_scan_scope_over(seed);
        }
    }

    fn fn_scope_matches_scan_scope_over(seed: u64) {
        let mut state = seed;
        let mut roll = |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % n
        };
        let names: Vec<String> = ["a", "b", "c", "d"]
            .iter()
            .map(|n| (*n).to_string())
            .chain((0..3).map(|id| ModuleRun::link_name(id, "a")))
            .collect();
        for history in 0..300 {
            let mut scope = FnScope::<usize>::default();
            let mut mirror: Vec<(String, usize, usize)> = Vec::new();
            for step in 0..60 {
                if roll(8) == 0 {
                    let keep = roll(mirror.len() as u64 + 1) as usize;
                    scope.truncate(keep);
                    mirror.truncate(keep);
                } else {
                    let id = roll(3) as u32;
                    let name = match roll(8) {
                        0 => ModuleRun::begin_marker(id, None),
                        1 => ModuleRun::begin_marker(id, Some("alias")),
                        2 => ModuleRun::end_marker(id),
                        3 => ModuleRun::link_name(id, "a"),
                        _ => names[roll(4) as usize].clone(),
                    };
                    let arity = roll(3) as usize;
                    scope.push(name.clone(), arity, step);
                    mirror.push((name, arity, step));
                }
                assert_eq!(scope.len(), mirror.len());
                for name in &names {
                    for arity in 0..3 {
                        for crosses in [false, true] {
                            let want = scan_scope(
                                &mirror,
                                |(n, _, _)| n.as_str(),
                                |(n, a, at)| (*a == arity && n == name).then_some(*at),
                                crosses,
                            );
                            let got = scope.lookup(name, arity, crosses);
                            assert_eq!(
                                (got.hit, got.run),
                                (want.hit, want.run),
                                "history {history} step {step}: {name:?}/{arity} \
                                     (crosses floors: {crosses}) over {mirror:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// #3455: resolving costs scope work linear in the number of defs,
    /// counted in entries examined rather than timed. The filter calls the
    /// *outermost* of `M` defs `M` times, the shape a stack scan pays `M`
    /// entries for each time; doubling `M` must roughly double the
    /// entries examined, where the scan it replaced quadrupled them. Both
    /// passes over the tree (`build_call_graph` and `check`) are counted.
    ///
    /// The spine is built def by def, as the runner builds one, and
    /// resolved on a big stack: `check` recurses once per nested def, and
    /// the thread this runs on gets only 2 MiB.
    #[test]
    fn resolving_many_defs_examines_scope_entries_linearly_3455() {
        let (p500, p1000, p2000) = std::thread::Builder::new()
            .stack_size(1 << 30)
            .spawn(|| {
                let probes = |m: usize| {
                    let calls = alloc::vec!["g0"; m].join(", ");
                    let mut expr = parse(&format!("[{calls}] | length")).expect("parses");
                    for i in (0..m).rev() {
                        expr = Expr::FuncDef {
                            name: format!("g{i}"),
                            params: Vec::new(),
                            body: Box::new(parse(&i.to_string()).expect("parses")),
                            then: Box::new(expr),
                            bound: crate::jq::FuncDefBound::default(),
                        };
                    }
                    let before = SCOPE_PROBES.with(core::cell::Cell::get);
                    let errors = resolve_all(&mut expr);
                    assert!(errors.is_empty(), "{m} defs resolve cleanly: {errors:?}");
                    SCOPE_PROBES.with(core::cell::Cell::get) - before
                };
                (probes(500), probes(1000), probes(2000))
            })
            .expect("spawns")
            .join()
            .expect("resolves");
        assert!(
            p1000 < 3 * p500 && p2000 < 3 * p1000,
            "probes must grow linearly in the number of defs: {p500} / {p1000} / {p2000}"
        );
    }

    /// #3455: truncating restores what the dropped entries changed -- the
    /// floor a begin marker raised or an end marker lifted, and the def a
    /// redefinition had shadowed -- and truncating past the end is a no-op.
    #[test]
    fn fn_scope_truncate_restores_floor_and_shadowed_defs_3455() {
        let mut scope = scope_of(&["outer", "begin:1", "own"]);
        assert!(in_scope(&scope, "outer", 0).hit.is_none());
        scope.truncate(1);
        assert!(in_scope(&scope, "outer", 0).hit.is_some());
        assert!(in_scope(&scope, "own", 0).hit.is_none());

        let mut scope = scope_of(&["outer", "begin:1", "own", "end:1"]);
        assert!(in_scope(&scope, "outer", 0).hit.is_some());
        scope.truncate(3);
        let scan = in_scope(&scope, "outer", 0);
        assert!(scan.hit.is_none());
        assert_eq!(scan.run, Some((1, None)));

        let mut scope = FnScope::<usize>::default();
        scope.push("f".to_string(), 0, 1);
        scope.push("f".to_string(), 0, 2);
        scope.push("f".to_string(), 1, 3);
        assert_eq!(scope.lookup("f", 0, false).hit, Some(2));
        assert_eq!(scope.lookup("f", 1, false).hit, Some(3));
        scope.truncate(2);
        assert_eq!(scope.lookup("f", 0, false).hit, Some(2));
        assert_eq!(scope.lookup("f", 1, false).hit, None);
        scope.truncate(1);
        assert_eq!(scope.lookup("f", 0, false).hit, Some(1));
        scope.truncate(9);
        assert_eq!(scope.len(), 1);
        scope.truncate(0);
        assert_eq!(scope.lookup("f", 0, false).hit, None);
    }

    /// A name below an *open* run's begin marker is invisible -- the
    /// whole point. `outer` is what `~/.jq` or a sibling `include`
    /// contributes; `own` is a def of the module we are inside.
    #[test]
    fn floor_hides_a_def_below_an_open_run() {
        assert!(!visible(&["outer", "begin:1", "own"], "outer"));
        assert!(visible(&["outer", "begin:1", "own"], "own"));
    }

    /// ...but an *earlier sibling in the same run* stays visible, which
    /// is how `def f: 1; def g: f;` inside one module keeps working.
    #[test]
    fn floor_keeps_an_earlier_sibling_of_the_same_run() {
        assert!(visible(&["outer", "begin:1", "f", "g"], "f"));
    }

    /// A *closed* run -- one whose end marker we have already passed
    /// scanning inward -- is wrapped around this point, so its defs are
    /// visible and its begin is not a floor. This is the main filter's
    /// case, and getting it wrong would hide every module from the
    /// program that included it.
    #[test]
    fn a_closed_run_is_visible_and_is_not_a_floor() {
        let chain = ["outer", "begin:1", "own", "end:1"];
        assert!(visible(&chain, "own"), "the run's own defs");
        assert!(visible(&chain, "outer"), "and everything below it");
    }

    /// Nested runs close in order: an inner closed run inside an outer
    /// open one must not cancel the outer one's floor. Counting end
    /// markers rather than matching ids is what makes this work, and it
    /// is the case that would break if the count were a boolean.
    #[test]
    fn a_closed_inner_run_does_not_cancel_an_outer_open_floor() {
        let chain = ["outer", "begin:1", "own", "begin:2", "dep", "end:2"];
        assert!(visible(&chain, "dep"), "the closed inner run");
        assert!(visible(&chain, "own"), "the open outer run's own defs");
        assert!(!visible(&chain, "outer"), "still floored by run 1");
    }

    /// The innermost open run is reported, so the caller can retry a
    /// bare miss under its alias (#2989) and attribute the error to the
    /// right module.
    #[test]
    fn reports_the_innermost_open_run_and_its_alias() {
        let run = in_scope(&scope_of(&["begin:7@ns", "own"]), "nope", 0).run;
        assert_eq!(run, Some((7, Some("ns".to_string()))));

        // Below every end marker there is no open run at all: the main
        // filter sees everything and carries no alias to retry under.
        let run = in_scope(&scope_of(&["begin:7@ns", "own", "end:7"]), "nope", 0).run;
        assert_eq!(run, None);
    }

    /// `run` is only meaningful when the lookup missed: the scan stops at
    /// the match rather than walking the rest of the stack, which is what
    /// keeps a long def chain from going quadratic.
    #[test]
    fn a_hit_short_circuits_and_reports_no_run() {
        let scan = in_scope(&scope_of(&["begin:1@ns", "own"]), "own", 0);
        assert!(scan.hit.is_some());
        assert_eq!(scan.run, None);
    }

    /// Marker names round-trip, and an ordinary def is never mistaken
    /// for one. The NUL prefix is the whole safety argument -- a name a
    /// user could write would let a filter reach across the boundary.
    #[test]
    fn marker_names_round_trip_and_ordinary_names_do_not_parse() {
        assert_eq!(
            ModuleRun::parse(&ModuleRun::begin_marker(3, None)),
            Some(RunMarker::Begin { id: 3, alias: None })
        );
        assert_eq!(
            ModuleRun::parse(&ModuleRun::begin_marker(3, Some("a"))),
            Some(RunMarker::Begin {
                id: 3,
                alias: Some("a")
            })
        );
        assert_eq!(
            ModuleRun::parse(&ModuleRun::end_marker(3)),
            Some(RunMarker::End { id: 3 })
        );
        for ordinary in ["run:begin:3", "f", "ns::f", "", "beginning"] {
            assert_eq!(ModuleRun::parse(ordinary), None, "{ordinary:?}");
        }
    }

    /// #2955: a link name is an ordinary def to the scan, its display
    /// name is the one the user wrote -- including a name that itself
    /// contains `::` -- and a begin marker carrying a link alias parses
    /// back to that alias (the `import` retry reads it from there).
    #[test]
    fn link_names_are_ordinary_defs_and_display_as_written() {
        let linked = ModuleRun::link_name(4, "c");
        assert_eq!(ModuleRun::parse(&linked), None);
        assert!(ModuleRun::is_link_name(&linked));
        assert_eq!(ModuleRun::display_name(&linked), "c");
        assert_eq!(
            ModuleRun::display_name(&ModuleRun::link_name(4, "ns::c")),
            "ns::c"
        );
        for ordinary in ["c", "ns::c", ""] {
            assert!(!ModuleRun::is_link_name(ordinary));
            assert_eq!(ModuleRun::display_name(ordinary), ordinary);
        }
        assert_eq!(
            format!("{}::c", ModuleRun::link_alias(4)),
            linked,
            "the retry spells `alias::name`, so the two must compose"
        );
        let alias = ModuleRun::link_alias(4);
        assert_eq!(
            ModuleRun::parse(&ModuleRun::begin_marker(4, Some(&alias))),
            Some(RunMarker::Begin {
                id: 4,
                alias: Some(alias.as_str())
            })
        );
    }

    /// #2955: a consumer's forwarding stub sits inside its own module's
    /// run and calls a def in a link run wrapped outside it. That one
    /// lookup crosses the floor; a bare lookup from the same point still
    /// does not, and the link run's defs are unreachable by their bare
    /// names from anywhere.
    #[test]
    fn a_link_name_lookup_crosses_the_floor_and_nothing_else_does() {
        // `link:2 { 2::g } end:2 { begin:1 { h, <stub body here> } }`
        let chain = ["link:2", "2::g", "end:2", "begin:1", "h"];
        let target = ModuleRun::link_name(2, "g");
        assert!(
            visible(&chain, &target),
            "the stub's target, across run 1's floor"
        );
        assert!(!visible(&chain, "g"), "never by its bare name");
        assert!(visible(&chain, "h"));

        // From the main filter, below every end marker: still not `g`.
        let chain = ["link:2", "2::g", "end:2", "begin:1", "h", "end:1"];
        assert!(!visible(&chain, "g"), "a link run re-exports nothing");
        assert!(visible(&chain, "h"));

        // Inside the link run itself, a bare sibling call misses and
        // reports the link alias, which is what the retry needs.
        let scan = in_scope(&scope_of(&["link:2", "2::g", "2::k"]), "g", 0);
        assert!(scan.hit.is_none());
        assert_eq!(scan.run, Some((2, Some(ModuleRun::link_alias(2)))));
        assert!(
            visible(&["link:2", "2::g", "2::k"], &target),
            "...and the retry hits"
        );

        // A dependency of a dependency: the inner link run's stub crosses
        // its own run's floor into the closed outer link run.
        let chain = ["link:3", "3::z", "end:3", "link:2", "2::g"];
        assert!(visible(&chain, &ModuleRun::link_name(3, "z")));
        assert!(!visible(&chain, "z"));
    }
}

mod unbound_vars {
    use super::*;

    /// Resolve a filter for *every* diagnostic ([`resolve_all`]), as
    /// `Kind(message)` -- unlike [`resolve`] above, which only ever needs
    /// the first.
    ///
    /// Renders each diagnostic's own `Display` (the text the runners
    /// actually print) behind its kind, rather than `{:?}` of the whole
    /// struct. The `Debug` form names every field, so it turned any
    /// addition to a diagnostic's payload into a failure of a test that
    /// is about *ordering and kind* and nothing else -- #2951's `origin`
    /// did exactly that. What this test pins is that calls and variables
    /// interleave by source position; the payload's shape is not part of
    /// the claim.
    fn resolve_all_strs(filter: &str) -> Vec<String> {
        let mut expr = parse(filter).expect("filter must parse");
        resolve_all(&mut expr)
            .into_iter()
            .map(|e| match e {
                ResolveError::Call(c) => format!("Call({c})"),
                ResolveError::Var(v) => format!("Var({v})"),
                ResolveError::Break(b) => format!("Break({b})"),
            })
            .collect()
    }

    fn resolve_var(filter: &str) -> Result<(), String> {
        let mut expr = parse(filter).expect("filter must parse");
        match resolve_all(&mut expr).into_iter().next() {
            Some(ResolveError::Var(v)) => Err(format!("{v}")),
            Some(ResolveError::Call(c)) => {
                panic!("expected a variable error, got a call error: {c}")
            }
            Some(ResolveError::Break(b)) => {
                panic!("expected a variable error, got a break error: {b}")
            }
            None => Ok(()),
        }
    }

    #[test]
    fn rejects_a_bare_unbound_variable() {
        // jq: `$nope is not defined`, exit 3.
        assert_eq!(resolve_var("$nope"), Err("$nope is not defined".into()));
    }

    /// `resolve_var` is a *variable*-shaped helper: its `Break` arm
    /// exists only to fail loudly if a filter under test raises a
    /// break error instead, so a test writer immediately sees which
    /// kind of diagnostic actually fired rather than a confusing
    /// `Ok(())`/`Err` mismatch against the wrong string.
    #[test]
    #[should_panic(expected = "expected a variable error, got a break error")]
    fn resolve_var_panics_on_an_unexpected_break_error() {
        let _ = resolve_var("break $x");
    }

    #[test]
    fn accepts_a_variable_bound_by_as() {
        assert_eq!(resolve_var(".foo as $x | $x"), Ok(()));
    }

    #[test]
    fn as_does_not_bind_its_own_source_expression() {
        // `.foo as $x` evaluates `.foo` before `$x` exists -- a `$x`
        // reference in the source expression itself must stay unbound.
        assert_eq!(
            resolve_var("$x as $y | $x"),
            Err("$x is not defined".into())
        );
    }

    #[test]
    fn rejects_a_variable_only_bound_in_a_sibling_branch() {
        assert_eq!(
            resolve_var(".foo as $x | $x, $nope"),
            Err("$nope is not defined".into())
        );
    }

    #[test]
    fn accepts_object_and_array_destructuring_patterns() {
        assert_eq!(resolve_var(". as {a: $a, b: $b} | $a + $b"), Ok(()));
        assert_eq!(resolve_var(". as [$a, $b] | $a + $b"), Ok(()));
    }

    #[test]
    fn accepts_the_shorthand_bind_in_an_object_pattern() {
        // `{$a}` desugars to `{a: $a}` -- both spellings must bind.
        assert_eq!(resolve_var(". as {$a} | $a"), Ok(()));
    }

    #[test]
    fn accepts_qq_slash_slash_alternatives_binding_the_same_name() {
        assert_eq!(resolve_var(". as $a ?// $b | $a"), Ok(()));
    }

    #[test]
    fn a_computed_pattern_key_is_checked_in_the_outer_scope() {
        // jq: `$nope is not defined` -- the computed key `($nope)` is
        // evaluated before the pattern binds anything, so it never sees
        // its own pattern's `$a`, only whatever was already in scope.
        assert_eq!(
            resolve_var(". as {($nope): $a} | $a"),
            Err("$nope is not defined".into())
        );
    }

    #[test]
    fn accepts_a_pattern_var_referenced_from_a_computed_key() {
        // The outer scope, not the pattern's own bindings, is what a
        // computed key sees -- an *outer* `$x` is fine.
        assert_eq!(
            resolve_var("1 as $x | . as {($x|tostring): $a} | $a"),
            Ok(())
        );
    }

    #[test]
    fn reduce_binds_the_pattern_in_update_only() {
        assert_eq!(resolve_var("reduce .[] as $x (0; . + $x)"), Ok(()));
        // jq: `init` is evaluated before the pattern binds -- `$x` in
        // `init` refers to nothing.
        assert_eq!(
            resolve_var("reduce .[] as $x ($x; . + 1)"),
            Err("$x is not defined".into())
        );
    }

    #[test]
    fn foreach_binds_the_pattern_in_update_and_extract_but_not_init() {
        assert_eq!(resolve_var("foreach .[] as $x (0; . + $x; . + $x)"), Ok(()));
        assert_eq!(
            resolve_var("foreach .[] as $x ($x; . + 1)"),
            Err("$x is not defined".into())
        );
    }

    #[test]
    fn a_dollar_style_def_param_binds_the_variable_in_body_only() {
        assert_eq!(resolve_var("def f($a): $a; f(1)"), Ok(()));
        // A *bare* param binds only the call-site name, never the `$`
        // namespace -- `def f(a): $a; ...` is `$a is not defined` in jq.
        assert_eq!(
            resolve_var("def f(a): $a; f(1)"),
            Err("$a is not defined".into())
        );
    }

    #[test]
    fn a_dollar_style_param_does_not_leak_into_then() {
        assert_eq!(
            resolve_var("def f($a): $a; $a"),
            Err("$a is not defined".into())
        );
    }

    #[test]
    fn a_def_closes_over_an_outer_variable_it_is_lexically_nested_inside() {
        // Confirmed live against jq 1.7.1: unlike function scope
        // (`def`s never see a later sibling), variable scope through a
        // `def` is ordinary lexical capture -- a def *nested inside* a
        // binding sees it, including transitively through a further
        // nested def, and this pass's own `var_scope` needs no special
        // isolation at `FuncDef` boundaries to get this right: it
        // already inherits whatever the ambient stack holds at that
        // position, the same as any other nested expression.
        assert_eq!(resolve_var("1 as $x | def f: $x; f"), Ok(()));
        assert_eq!(resolve_var("1 as $x | def f: def g: $x; g; f"), Ok(()));
        // But a def positioned *before* the binding still doesn't see
        // it -- capture is purely lexical position, not "anywhere in
        // the program".
        assert_eq!(
            resolve_var("def f: $x; 1 as $x | f"),
            Err("$x is not defined".into())
        );
    }

    #[test]
    fn label_and_variable_are_separate_namespaces() {
        // jq: `label $out | ...` never binds a `$out` *variable* -- only
        // `break $out` resolves against the label namespace. Confirmed
        // live: `label $out | $out` is `$out is not defined` in real jq.
        assert_eq!(
            resolve_var("label $out | $out"),
            Err("$out is not defined".into())
        );
    }

    #[test]
    fn loc_and_env_never_reach_this_pass_as_a_var() {
        // `$__loc__`/`$ENV` lower straight to `Expr::Loc`/`Expr::Env` at
        // parse time (`parser.rs`'s `dollar_var_expr`) -- neither should
        // ever be reported as unbound.
        assert_eq!(resolve_var("$__loc__"), Ok(()));
        assert_eq!(resolve_var("$ENV"), Ok(()));
    }

    #[test]
    fn descends_into_builtin_arguments_for_both_as_and_bare_vars() {
        assert_eq!(resolve_var("map(. as $x | $x)"), Ok(()));
        assert_eq!(
            resolve_var("map($nope)"),
            Err("$nope is not defined".into())
        );
        assert_eq!(
            resolve_var("select($nope)"),
            Err("$nope is not defined".into())
        );
    }

    /// `Expr::NamespacedCall` (a bare `ns::name` the parser produces
    /// directly, before `jq_runner/module_loader.rs`'s own `rewrite_namespaced_calls`
    /// ever sees it -- these tests call [`resolve_all`] straight off
    /// [`parse`], with no rewrite pass in between) still has its own
    /// arguments checked even though the call itself is left to
    /// evaluation's "module not loaded" error, not claimed undefined
    /// here.
    #[test]
    fn descends_into_a_namespaced_calls_arguments() {
        assert_eq!(resolve_var("ns::foo(1)"), Ok(()));
        assert_eq!(
            resolve_var("ns::foo($nope)"),
            Err("$nope is not defined".into())
        );
    }

    #[test]
    fn descends_into_array_and_object_constructors() {
        assert_eq!(resolve_var("[$nope]"), Err("$nope is not defined".into()));
        assert_eq!(
            resolve_var("{a: $nope}"),
            Err("$nope is not defined".into())
        );
        assert_eq!(
            resolve_var("{($nope): 1}"),
            Err("$nope is not defined".into())
        );
    }

    /// #2734: real jq interleaves undefined calls and undefined
    /// variables by source position, not grouped by kind. Confirmed
    /// live: `$bar, foo, $baz` reports all three left to right.
    #[test]
    fn calls_and_variables_interleave_in_source_order() {
        assert_eq!(
            resolve_all_strs("$bar, foo, $baz"),
            [
                "Var($bar is not defined)",
                "Call(foo/0 is not defined)",
                "Var($baz is not defined)",
            ]
        );
    }

    /// #2964: a `break` error interleaves with call/variable errors the
    /// same way -- and exercises `UnresolvedLabel`'s own `Display` (the
    /// `$*label-NAME is not defined` text real runners print), which
    /// `resolve_all_strs`'s `Break` arm is the only caller of.
    #[test]
    fn breaks_interleave_with_calls_and_variables_too() {
        assert_eq!(
            resolve_all_strs("break $x, foo, $bar"),
            [
                "Break($*label-x is not defined)",
                "Call(foo/0 is not defined)",
                "Var($bar is not defined)",
            ]
        );
    }

    /// A program can fail on both fronts at once and jq's compile-error
    /// gate (unconditional, before any input) applies uniformly --
    /// [`resolve_func_calls_all`] (the yq-facing, function-only view)
    /// must still see its own errors when a variable error is also
    /// present in the same program.
    #[test]
    fn resolve_func_calls_all_still_sees_call_errors_alongside_var_errors() {
        let mut expr = parse("$bar, foo").expect("filter must parse");
        assert_eq!(
            resolve_func_calls_all(&mut expr),
            [UnresolvedCall {
                name: "foo".into(),
                arity: 0,
                origin: None,
                occurrence_index: 0,
                module_def: None,
            }]
        );
    }

    /// #2635: `occurrence_index` counts *every* earlier visit to
    /// `(name, arity)` -- resolved included -- so the failing `f/0`
    /// (after the pipe) reports index 1, not 0, even though it is the
    /// *first and only* one that ends up in `errors`. Confirmed live
    /// against jq 1.7.1: `f/0 is not defined at <top-level>, line 3:`,
    /// citing the second `f`, not the first (which resolves).
    #[test]
    fn occurrence_index_counts_resolved_calls_too_2635() {
        let mut expr = parse("(def f: 1;\nf)\n| f").expect("filter must parse");
        assert_eq!(
            resolve_func_calls_all(&mut expr),
            [UnresolvedCall {
                name: "f".into(),
                arity: 0,
                origin: None,
                occurrence_index: 1,
                module_def: None,
            }]
        );
    }

    /// #3085: a call inside an unreferenced def body is counted but not
    /// reported, so the failing call after it is occurrence 1 -- the
    /// index of its own entry in the source's call-site table.
    #[test]
    fn occurrence_index_counts_calls_in_unreferenced_def_bodies_3085() {
        let mut expr = parse("def u: f; f").expect("filter must parse");
        assert_eq!(
            resolve_func_calls_all(&mut expr),
            [UnresolvedCall {
                name: "f".into(),
                arity: 0,
                origin: None,
                occurrence_index: 1,
                module_def: None,
            }]
        );
    }

    /// #7609: a call in the arguments of an unresolved call is counted too,
    /// in an unreferenced body and in the main program alike, and is still
    /// not reported (#2037).
    #[test]
    fn occurrence_index_counts_calls_in_an_unresolved_calls_arguments_7609() {
        let call = |name: &str, occurrence_index| UnresolvedCall {
            name: name.into(),
            arity: 1,
            origin: None,
            occurrence_index,
            module_def: None,
        };
        let mut expr = parse("def d0: ua(ub(1)); ub(2)").expect("filter must parse");
        assert_eq!(resolve_func_calls_all(&mut expr), [call("ub", 1)]);
        let mut expr = parse("ua(ub(1); ub(3)), ub(2)").expect("filter must parse");
        assert_eq!(
            resolve_func_calls_all(&mut expr)
                .iter()
                .map(|c| (c.name.as_str(), c.occurrence_index))
                .collect::<Vec<_>>(),
            [("ua", 0), ("ub", 2)]
        );
    }
}

/// #2964: the compile-time `break $name` label-scope check.
///
/// Every expectation here was captured from the pinned oracle
/// (`/usr/bin/jq`, jq-1.7.1), never from succinctly's own output, and
/// each pair of accept/reject cases is oracle-verified on both sides.
mod breaks {
    use super::*;

    fn break_errs(filter: &str) -> Vec<(String, usize)> {
        let mut expr = parse(filter).expect("filter must parse");
        resolve_all(&mut expr)
            .into_iter()
            .filter_map(|e| match e {
                ResolveError::Break(b) => Some((b.name, b.occurrence)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn bare_break_outside_any_label_is_rejected() {
        assert_eq!(break_errs("break $x"), alloc::vec![("x".into(), 0)]);
        assert_eq!(break_errs("1, break $x, 2"), alloc::vec![("x".into(), 0)]);
    }

    /// `break_errs`'s `filter_map` discards every non-`Break` diagnostic
    /// -- a program that raises a call or variable error *alongside* an
    /// unresolved break exercises that discard arm, not just the `Break`
    /// one every other case here hits.
    #[test]
    fn a_var_error_alongside_a_break_error_is_filtered_out() {
        assert_eq!(break_errs("break $x, $nope"), alloc::vec![("x".into(), 0)]);
    }

    #[test]
    fn break_inside_an_enclosing_label_is_accepted() {
        assert_eq!(break_errs("label $x | break $x"), Vec::new());
        assert_eq!(break_errs("label $x | 1, (break $x)"), Vec::new());
    }

    #[test]
    fn label_name_is_a_separate_namespace_and_an_unbound_one_fails() {
        // `label $y | break $x` -- `$x` is not scoped.
        assert_eq!(
            break_errs("label $y | break $x"),
            alloc::vec![("x".into(), 0)]
        );
    }

    #[test]
    fn two_same_named_breaks_differ_only_by_scope_carry_distinct_occurrences() {
        // `(label $x | break $x), (label $y | break $x)`: the second is
        // the failing one, and its occurrence (1) is what `collect_break_sites`
        // indexes on to cite the right source position.
        assert_eq!(
            break_errs("(label $x | break $x), (label $y | break $x)"),
            alloc::vec![("x".into(), 1)]
        );
    }

    #[test]
    fn a_break_in_an_unreferenced_def_body_is_still_checked() {
        // `def f: break $x; label $x | f` -- jq compiles `f`'s body at
        // its own position, where no `label $x` is in scope, even though
        // `f` is only ever called in scope of one.
        assert_eq!(
            break_errs("def f: break $x; label $x | f"),
            alloc::vec![("x".into(), 0)]
        );
    }

    #[test]
    fn a_break_in_a_referenced_def_body_call_site_resolves() {
        // `label $x | (def f: break $x; f)` -- `f`'s body is lexically
        // inside the label at its definition, and the call at the label
        // site resolves. Oracle: rc=0.
        assert_eq!(break_errs("label $x | (def f: break $x; f)"), Vec::new());
    }

    #[test]
    fn def_error_shadowing_does_not_suppress_the_label_check() {
        // `def error: "S"; break $x` -- jq's label check fires regardless
        // of a shadowing `def error:`, because the `break`'s own scope is
        // established before the `error/0` substitution model sees it.
        assert_eq!(
            break_errs("def error: \"S\"; break $x"),
            alloc::vec![("x".into(), 0)]
        );
    }

    #[test]
    fn def_error_shadowing_with_an_in_scope_label_accepts() {
        assert_eq!(
            break_errs("def error: \"S\"; label $x | break $x"),
            Vec::new()
        );
    }

    #[test]
    fn break_is_filtered_from_the_function_only_view() {
        // yq-facing view: `break $x` is not a function-call error.
        let mut expr = parse("break $x").expect("filter must parse");
        assert_eq!(resolve_func_calls_all(&mut expr), Vec::new());
    }
}

/// #3391: which diagnostics real jq reports -- an error in a compile unit
/// hides every error in the units beneath it ([`Blocks`]). Every
/// expectation below was captured from the pinned oracle (`/usr/bin/jq`,
/// jq-1.7.1), program by program, never from succinctly's own output.
mod jq_reported {
    use super::*;

    /// The names `resolve_all_jq` reports, in order, as `name/arity`,
    /// `$name` or `$*label-name` -- the same spelling jq prints.
    fn reported(filter: &str) -> Vec<String> {
        let mut expr = parse(filter).expect("filter must parse");
        names(resolve_all_jq(&mut expr))
    }

    /// The same, for `resolve_all`, which keeps every error in the tree.
    fn all(filter: &str) -> Vec<String> {
        let mut expr = parse(filter).expect("filter must parse");
        names(resolve_all(&mut expr))
    }

    fn names(errors: Vec<ResolveError>) -> Vec<String> {
        errors
            .into_iter()
            .map(|e| match e {
                ResolveError::Call(c) => format!("{}/{}", c.name, c.arity),
                ResolveError::Var(v) => format!("${}", v.name),
                ResolveError::Break(b) => format!("$*label-{}", b.name),
            })
            .collect()
    }

    #[test]
    fn an_error_in_the_main_body_hides_a_def_bodys() {
        // The issue's own row: jq prints `bodymissing` and `1 compile
        // error`, where `resolve_all` still sees both.
        let filter = "def t: topmissing; t, bodymissing";
        assert_eq!(reported(filter), ["bodymissing/0"]);
        assert_eq!(all(filter), ["topmissing/0", "bodymissing/0"]);
    }

    #[test]
    fn a_def_referenced_only_in_an_unresolved_calls_argument_is_its_blocks_closure() {
        // #7443: `rs` is reached only through `count`'s argument, which
        // jq never compiles, but the reference keeps `rs`, a closure of
        // the main block -- which has no error, so `rs` is compiled.
        assert_eq!(
            reported("def rs: foo; def run: count(rs); run"),
            ["foo/0", "count/1"]
        );
        assert_eq!(
            reported("def a: x; def b: count(a); def c: bar(b); c"),
            ["x/0", "count/1", "bar/1"]
        );
    }

    #[test]
    fn a_def_referenced_only_in_an_unresolved_calls_argument_hides_under_its_block() {
        // #7443: the same reference from the main block, whose own error
        // hides every closure it owns, `h` included (#3391).
        assert_eq!(reported("def h: nosuchfn2; nosuchfn(h)"), ["nosuchfn/1"]);
        assert_eq!(reported("def rs: foo; count(rs)"), ["count/1"]);
        // Nothing references `run`, so nothing references `rs`.
        assert_eq!(
            reported("def rs: foo; def run: count(rs); 1"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_variable_or_break_in_the_main_body_hides_a_def_bodys_too() {
        // Every kind of error is an error of the unit it sits in.
        assert_eq!(reported("def t: topmissing; t | $nov"), ["$nov"]);
        assert_eq!(
            reported("def t: topmissing; t | break $nol"),
            ["$*label-nol"]
        );
        assert_eq!(reported("def t: $v1; t, bodymissing"), ["bodymissing/0"]);
        assert_eq!(
            reported("def t: break $l1; t, bodymissing"),
            ["bodymissing/0"]
        );
    }

    #[test]
    fn a_main_body_error_after_an_inline_construct_still_hides_a_def() {
        // `if`, `as`, `reduce`, `try` and the like are not compile units:
        // an error inside one is an error of the block around it.
        for filter in [
            "def t: tm; if t then bodymissing else 1 end",
            "def t: tm; t as $x | bodymissing",
            "def t: tm; reduce bodymissing as $x (0; 1), t",
            "def t: tm; try 1 catch bodymissing, t",
            "def t: tm; \"\\(bodymissing)\", t",
            "def t: tm; label $l | bodymissing, t",
        ] {
            assert_eq!(reported(filter), ["bodymissing/0"], "{filter}");
        }
    }

    #[test]
    fn sibling_defs_are_each_reported_in_declaration_order() {
        // No error of the main body itself, so each def is compiled.
        assert_eq!(
            reported("def a: undef_a; def b: undef_b; a, b"),
            ["undef_a/0", "undef_b/0"]
        );
        assert_eq!(
            reported("def b: ub; def a: ua; a, b"),
            ["ub/0", "ua/0"],
            "declaration order, not call order"
        );
        // ... but one error in the body hides both.
        assert_eq!(
            reported("def a: undef_a; def b: undef_b; a, b, undef_main"),
            ["undef_main/0"]
        );
    }

    #[test]
    fn a_def_nested_in_a_def_is_hidden_by_the_enclosing_defs_own_error() {
        assert_eq!(
            reported("def f: def g: undef_g; g, undef_f; f"),
            ["undef_f/0"]
        );
        assert_eq!(reported("def f: def g: gg; g; f"), ["gg/0"]);
        assert_eq!(
            reported("def f: def g: gg; g; def h: hh; f, h"),
            ["gg/0", "hh/0"]
        );
        // A def nested in the *body* is still a unit beneath it.
        assert_eq!(reported("1 | def f: undef1; f, undef2"), ["undef2/0"]);
    }

    #[test]
    fn the_whole_chain_below_a_blocked_unit_is_hidden() {
        // `w` calls `u`; both defs are children of the main block.
        assert_eq!(
            reported("def t: 1; def u: topmissing; def w: u; w, bodymissing"),
            ["bodymissing/0"]
        );
    }

    #[test]
    fn an_argument_of_a_def_call_is_a_unit_of_its_own() {
        // Hidden by an error in the calling block ...
        assert_eq!(
            reported("def f(x): x; f(undef_a), undef_main"),
            ["undef_main/0"]
        );
        assert_eq!(
            reported("def f(x): x; f(undef_a) | undef_main"),
            ["undef_main/0"]
        );
        // ... reported on its own, alongside a def's ...
        assert_eq!(
            reported("def f(x): undef_in_f, x; f(undef_a)"),
            ["undef_in_f/0", "undef_a/0"]
        );
        // ... and defs come before the arguments of calls after them.
        assert_eq!(
            reported("def f(x): x; def g: undef_g; f(undef_a), g"),
            ["undef_g/0", "undef_a/0"]
        );
        // `$param` is the same closure.
        assert_eq!(reported("def f($p): $p; f(ua), uz"), ["uz/0"]);
        assert_eq!(reported("def f($p; q): $p, q; f(ua; ub)"), ["ua/0", "ub/0"]);
    }

    #[test]
    fn an_argument_nested_in_an_argument_is_hidden_by_the_outer_ones_error() {
        assert_eq!(reported("def f(x): x; f(ua | map(ub))"), ["ua/0"]);
        assert_eq!(reported("def f(x): x; f(map(ub) | ua)"), ["ua/0"]);
        assert_eq!(reported("def f(x): x; f(def g: gg; g), uz"), ["uz/0"]);
        assert_eq!(reported("def f(x): x; f(def g: gg; g)"), ["gg/0"]);
    }

    #[test]
    fn a_def_in_a_later_pipe_stage_is_a_sibling_of_an_earlier_argument() {
        assert_eq!(reported("[1] | map(ua) | def g: ug; g"), ["ua/0", "ug/0"]);
        assert_eq!(reported("def g: ug; [1] | map(ua) | g"), ["ug/0", "ua/0"]);
        assert_eq!(
            reported("def t: topmissing; t | def g: inner; g"),
            ["topmissing/0", "inner/0"]
        );
    }

    #[test]
    fn a_jq_defined_builtins_argument_is_a_unit_of_its_own() {
        // `map` is a jq `def`: its argument does not hide the def's error,
        // and is itself hidden by one in the calling block.
        assert_eq!(
            reported("def t: topmissing; [t] | map(bodymissing)"),
            ["topmissing/0", "bodymissing/0"]
        );
        assert_eq!(
            reported("[undef_a] | map(undef_b), undef_c"),
            ["undef_a/0", "undef_c/0"]
        );
        assert_eq!(
            reported("def t: tm; (.a |= ua) | (.b |= ub), t"),
            ["tm/0", "ua/0", "ub/0"]
        );
    }

    #[test]
    fn a_c_implemented_builtins_argument_belongs_to_the_calling_block() {
        // `ltrimstr` is a cfunction: the argument is inline, so its error
        // hides the def's like any other error of the block.
        assert_eq!(reported("def t: tm; ltrimstr(ua), t"), ["ua/0"]);
        assert_eq!(
            reported("def t: tm; ltrimstr(ua), rtrimstr(ub), t"),
            ["ua/0", "ub/0"]
        );
        assert_eq!(reported("def t: tm; setpath(ua; ub), t"), ["ua/0", "ub/0"]);
        assert_eq!(reported("def t: tm; ltrimstr(ua | map(ub)), t"), ["ua/0"]);
    }

    #[test]
    fn assignment_operands_are_closures_except_a_compound_right_side() {
        // `=` and `|=` are `_assign`/`_modify` calls: both sides closures.
        assert_eq!(reported("def t: tm; .a |= ua, t"), ["tm/0", "ua/0"]);
        assert_eq!(reported("def t: tm; .a = ua, t"), ["tm/0", "ua/0"]);
        assert_eq!(reported("def t: tm; (ua |= 1), t"), ["tm/0", "ua/0"]);
        // `a op= b` evaluates `b` inline, and hands only the path `a` to
        // `_modify`.
        assert_eq!(reported("def t: tm; .a += ua, t"), ["ua/0"]);
        assert_eq!(reported("def t: tm; .a //= ua, t"), ["ua/0"]);
        assert_eq!(reported("def t: tm; (ua += 1), t"), ["tm/0", "ua/0"]);
        assert_eq!(reported("def t: tm; (ua //= 1), t"), ["tm/0", "ua/0"]);
        assert_eq!(reported("def t: tm; (.a += ua), ub"), ["ua/0", "ub/0"]);
        assert_eq!(reported("def t: tm; (ua += 1), ub"), ["ub/0"]);
    }

    #[test]
    fn the_forms_jq_defines_take_closures() {
        for filter in [
            "def t: tm; limit(1; ua), t",
            "def t: tm; first(ua), t",
            "def t: tm; last(ua), t",
            "def t: tm; repeat(ua), t",
            "def t: tm; error(ua), t",
            "def t: tm; range(ua), t",
            "def t: tm; path(ua), t",
            "def t: tm; del(ua), t",
            "def t: tm; .a[ua] = 1, t",
        ] {
            assert_eq!(reported(filter), ["tm/0", "ua/0"], "{filter}");
        }
        assert_eq!(
            reported("def t: tm; until(ua; ub), uc"),
            ["uc/0"],
            "the call's own error hides both closures"
        );
        assert_eq!(
            reported("def t: tm; while(ua; ub), t"),
            ["tm/0", "ua/0", "ub/0"]
        );
        assert_eq!(
            reported("def t: tm; range(1; ua; ub), t"),
            ["tm/0", "ua/0", "ub/0"]
        );
    }

    #[test]
    fn a_user_def_shadowing_a_builtin_takes_closures_whatever_the_builtin_does() {
        // `ltrimstr` is inline in jq, but a user `def ltrimstr(x)` is a
        // def like any other.
        assert_eq!(
            reported("def t: tm; def ltrimstr(x): x; ltrimstr(ua), t"),
            ["tm/0", "ua/0"]
        );
    }

    #[test]
    fn the_errors_of_every_ancestor_less_unit_are_kept_in_source_order() {
        // Two main-body errors and a def's: only the body's, in order.
        assert_eq!(reported("def t: tm; (ua | t), ub"), ["ua/0", "ub/0"]);
    }

    #[test]
    fn a_program_without_a_body_error_is_unchanged() {
        for filter in [
            "def t: topmissing; t",
            "def t: topmissing; def u: bodymissing; u",
            "def a: undef_a; def b: undef_b; a, b",
            "def f(x): x | ux; f(ua)",
        ] {
            assert_eq!(reported(filter), all(filter), "{filter}");
        }
    }

    /// Asserts each `(filter, expected)` row of `reported`.
    fn assert_reported(rows: &[(&str, &[&str])]) {
        for &(filter, expected) in rows {
            assert_eq!(reported(filter), expected, "{filter}");
        }
    }

    /// #3583: jq compiles the closure units of a block in the order of its
    /// instructions, which is the reverse of source order for the operands
    /// of an operator, of a C-implemented builtin and of an interpolation.
    /// Every row was captured from the pinned jq (1.7.1).
    #[test]
    fn closure_units_under_an_operator_come_out_right_to_left_3583() {
        assert_reported(&[
            ("map(ua) + map(ub)", &["ub/0", "ua/0"]),
            ("map(ua) == map(ub)", &["ub/0", "ua/0"]),
            ("map(ua) + map(ub) + map(uc)", &["uc/0", "ub/0", "ua/0"]),
            ("(1, map(ua)) + (2, map(ub))", &["ub/0", "ua/0"]),
            // Each operator reverses its own operands only; the comma
            // between the two stays in source order.
            (
                "[map(ua) + map(ub), map(uc) + map(ud)]",
                &["ub/0", "ua/0", "ud/0", "uc/0"],
            ),
            ("def f(x): x; f(map(ua)) + f(map(ub))", &["ub/0", "ua/0"]),
            // `and`, `or` and `//` are not such calls.
            ("map(ua) and map(ub)", &["ua/0", "ub/0"]),
            ("map(ua) // map(ub)", &["ua/0", "ub/0"]),
            // Nor is a call to a jq-defined function.
            ("def f(x; y): x + y; f(map(ua); map(ub))", &["ua/0", "ub/0"]),
            ("sub(map(ua); map(ub))", &["ua/0", "ub/0"]),
        ]);
    }

    /// #3583: only the units are reversed. A block's own errors are in
    /// source order under the same constructs.
    #[test]
    fn a_blocks_own_errors_under_an_operator_stay_in_source_order_3583() {
        assert_reported(&[
            ("ua + ub", &["ua/0", "ub/0"]),
            ("pow(ua; ub)", &["ua/0", "ub/0"]),
            ("\"\\(ua)\\(ub)\\(uc)\"", &["ua/0", "ub/0", "uc/0"]),
        ]);
    }

    #[test]
    fn c_implemented_builtin_operands_come_out_right_to_left_3583() {
        assert_reported(&[
            ("pow(map(ua); map(ub))", &["ub/0", "ua/0"]),
            ("setpath(map(ua); map(ub))", &["ub/0", "ua/0"]),
            ("fma(map(ua); map(ub); map(uc))", &["uc/0", "ub/0", "ua/0"]),
        ]);
    }

    #[test]
    fn string_interpolation_parts_come_out_right_to_left_3583() {
        assert_reported(&[
            (
                "\"\\(map(ua))\\(map(ub))\\(map(uc))\"",
                &["uc/0", "ub/0", "ua/0"],
            ),
            ("@base64 \"\\(map(ua)) \\(map(ub))\"", &["ub/0", "ua/0"]),
        ]);
    }

    /// #3583: `a op= b` compiles `b` before `a`; `=` and `|=` do not.
    #[test]
    fn a_compound_assignments_right_side_is_compiled_first_3583() {
        assert_reported(&[
            ("(map(ua)) += (map(ub))", &["ub/0", "ua/0"]),
            ("(map(ua)) //= (map(ub))", &["ub/0", "ua/0"]),
            ("(map(ua)) |= (map(ub))", &["ua/0", "ub/0"]),
            ("(map(ua)) = (map(ub))", &["ua/0", "ub/0"]),
        ]);
    }

    /// #3583: `reduce` and `foreach` compile `init`, then the source, then
    /// the pattern's computed keys, then the body -- for the block's own
    /// errors as much as for its units.
    #[test]
    fn reduce_and_foreach_compile_init_before_the_source_3583() {
        assert_reported(&[
            ("reduce ua as $x (ub; uc)", &["ub/0", "ua/0", "uc/0"]),
            (
                "reduce ua as [$a, {(ub): $b}] (uc; .)",
                &["uc/0", "ua/0", "ub/0"],
            ),
            (
                "reduce map(ua) as $x (map(ub); map(uc))",
                &["ub/0", "ua/0", "uc/0"],
            ),
            (
                "foreach (ua) as $x (ub; uc; ud)",
                &["ub/0", "ua/0", "uc/0", "ud/0"],
            ),
            (
                "foreach map(ua) as $x (map(ub); map(uc); map(ud))",
                &["ub/0", "ua/0", "uc/0", "ud/0"],
            ),
            // A reduce nested in a pipe keeps its place in the pipe.
            (
                "ua as $x | reduce ub as $y (uc; ud)",
                &["ua/0", "uc/0", "ub/0", "ud/0"],
            ),
        ]);
    }

    /// #3583: `(target)[key]` and `(target)[from:to]` compile the target
    /// last, whether the errors are the block's own or its units'.
    #[test]
    fn an_index_or_slice_target_is_compiled_last_3583() {
        assert_reported(&[
            ("(ua)[ub]", &["ub/0", "ua/0"]),
            ("(map(ua))[map(ub)]", &["ub/0", "ua/0"]),
            ("(ua)[ub:uc]", &["ub/0", "uc/0", "ua/0"]),
            ("(map(ua))[map(ub):map(uc)]", &["ub/0", "uc/0", "ua/0"]),
            ("(ua)[ub:]", &["ub/0", "ua/0"]),
            ("(ua)[:ub]", &["ub/0", "ua/0"]),
            // `.[from:to]` has no target to move.
            (".[ua:ub]", &["ua/0", "ub/0"]),
        ]);
    }

    /// #3583: the reordering reaches units nested under a `def`, and an
    /// unreferenced `def`'s discarded errors do not disturb it.
    #[test]
    fn the_order_holds_under_a_def_3583() {
        assert_reported(&[
            (
                "def f: map(ua) + map(ub); f, map(uc) + map(ud)",
                &["ub/0", "ua/0", "ud/0", "uc/0"],
            ),
            ("def t: tm; map(ua) + map(ub)", &["ub/0", "ua/0"]),
            ("def t: tm; map(ua) + map(ub), t", &["tm/0", "ub/0", "ua/0"]),
        ]);
    }

    /// #3583: the unfiltered view -- the one `succinctly yq` reads -- keeps
    /// the walk's source order.
    #[test]
    fn resolve_all_keeps_source_order_3583() {
        assert_eq!(all("map(ua) + map(ub)"), ["ua/0", "ub/0"]);
        assert_eq!(all("reduce ua as $x (ub; uc)"), ["ua/0", "ub/0", "uc/0"]);
        assert_eq!(all("(ua)[ub]"), ["ua/0", "ub/0"]);
        // `reduce`'s pieces are visited as written -- source, the
        // pattern's computed key, `init`, update -- not in jq's order.
        assert_eq!(
            all("reduce ua as {(ub): $v} (uc; ud)"),
            ["ua/0", "ub/0", "uc/0", "ud/0"]
        );
        assert_eq!(
            reported("reduce ua as {(ub): $v} (uc; ud)"),
            ["uc/0", "ua/0", "ub/0", "ud/0"]
        );
    }

    #[test]
    fn an_unreferenced_def_stays_silent_either_way() {
        // jq never compiles it; the walk already skips it, and its
        // discarded errors must not count as a unit's own.
        assert_eq!(
            reported("def t: topmissing; bodymissing"),
            ["bodymissing/0"]
        );
        assert_eq!(reported("def t: topmissing; 1"), Vec::<String>::new());
    }

    /// The yq-facing views keep every error: the rule is jq's, and yq
    /// has no compile-time diagnostic of this kind to match.
    #[test]
    fn resolve_func_calls_all_still_sees_every_call_error() {
        let mut expr = parse("def t: topmissing; t, bodymissing").expect("filter must parse");
        let names: Vec<String> = resolve_func_calls_all(&mut expr)
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["topmissing", "bodymissing"]);
    }

    /// The inline builtins, as `name/arity`, captured argument by argument
    /// from the pinned jq: `def t: tm; t, NAME(ua; ...)` prints only the
    /// `ua`s for these and `tm` as well for every other entry (no builtin
    /// mixes the two). Everything else in [`JQ_BUILTIN_ROSTER`] with
    /// arguments is a jq-defined function.
    const INLINE: &[&str] = &[
        "atan2/2",
        "contains/1",
        "copysign/2",
        "delpaths/1",
        "drem/2",
        "endswith/1",
        "fdim/2",
        "fma/3",
        "fmax/2",
        "fmin/2",
        "fmod/2",
        "format/1",
        "getpath/1",
        "halt_error/1",
        "has/1",
        "hypot/2",
        "jn/2",
        "ldexp/2",
        "ltrimstr/1",
        "nextafter/2",
        "nexttoward/2",
        "pow/2",
        "remainder/2",
        "rtrimstr/1",
        "scalb/2",
        "scalbln/2",
        "setpath/2",
        "split/1",
        "startswith/1",
        "strflocaltime/1",
        "strftime/1",
        "strptime/1",
        "yn/2",
    ];

    /// #3583: the order the closure units of a multi-argument builtin come
    /// out in follows its operand kind -- last to first for a
    /// C-implemented one, as written for a `def` -- for every roster entry
    /// of arity 2 or more. `NAME(map(ua1); map(ua2); ...)` was captured
    /// from the pinned jq for all of them (43 entries, no exception).
    #[test]
    fn closure_order_follows_the_operand_kind_across_the_roster() {
        let mut checked = 0;
        for &(name, arity) in JQ_BUILTIN_ROSTER.iter().filter(|&&(_, a)| a >= 2) {
            let args: Vec<String> = (1..=arity).map(|i| format!("ua{i}")).collect();
            let filter = format!(
                "{name}({})",
                args.iter()
                    .map(|a| format!("map({a})"))
                    .collect::<Vec<_>>()
                    .join("; ")
            );
            let mut expected: Vec<String> = args.iter().map(|a| format!("{a}/0")).collect();
            if INLINE.contains(&format!("{name}/{arity}").as_str()) {
                expected.reverse();
            }
            assert_eq!(reported(&filter), expected, "{filter}");
            checked += 1;
        }
        assert_eq!(checked, 43, "the roster's entries of arity 2 or more");
    }

    #[test]
    fn builtin_operand_kinds_match_the_pinned_capture() {
        let mut checked = 0;
        for &(name, arity) in JQ_BUILTIN_ROSTER.iter().filter(|&&(_, a)| a >= 1) {
            let args: Vec<String> = (1..=arity).map(|i| format!("ua{i}")).collect();
            let filter = format!("def t: tm; t, {name}({})", args.join("; "));
            let mut expected: Vec<String> = args.iter().map(|a| format!("{a}/0")).collect();
            if !INLINE.contains(&format!("{name}/{arity}").as_str()) {
                expected.insert(0, "tm/0".into());
            }
            assert_eq!(reported(&filter), expected, "{filter}");
            checked += 1;
        }
        assert_eq!(checked, 100, "the roster's entries of arity 1 or more");
    }
}
