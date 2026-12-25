use super::*;

#[test]
fn test_expr_constructors() {
    assert_eq!(Expr::identity(), Expr::Identity);
    assert_eq!(Expr::field("foo"), Expr::Field("foo".into()));
    assert_eq!(Expr::index(0), Expr::Index { idx: 0, key: None });
    assert_eq!(Expr::iterate(), Expr::Iterate);
    assert_eq!(
        Expr::slice(Some(1), Some(3)),
        Expr::Slice {
            start: Some(1),
            end: Some(3),
            start_key: None,
            end_key: None,
        }
    );
}

/// #1827/#1401: pins that a float-spelled component is classified
/// exactly as its plain counterpart by every shared predicate, and that
/// the preserved spelling is the *only* thing that differs.
///
/// Before #1401 this pinned two *pairs* of variants
/// (`Index`/`IndexNumber`, `Slice`/`SliceNumber`) against each other,
/// because a site could handle one member and forget the sibling — the
/// `delete_expr_array_paths` bug #1827 exists to catch. Folding the
/// keys onto the surviving variants made that unrepresentable, so what
/// is left to pin is the classification itself. The end-to-end
/// behavioural equivalence of the two spellings across the dispatch
/// sites lives in `tests/jq_index_number_invariant_tests.rs`.
#[test]
fn test_float_spelled_components_classify_as_plain_ones_1827() {
    let index = Expr::Index { idx: 1, key: None };
    let index_number = Expr::Index {
        idx: 1,
        key: Some(NumberKey::Literal(1.0, "1.0".into())),
    };
    assert!(!index.is_slice());
    assert!(!index_number.is_slice());
    assert!(matches!(index, Expr::Index { idx: 1, key: None }));
    assert!(matches!(
        &index_number,
        Expr::Index { idx: 1, key: Some(k) } if k.value() == 1.0
    ));

    let slice = Expr::Slice {
        start: Some(1),
        end: Some(3),
        start_key: None,
        end_key: None,
    };
    let slice_number = Expr::Slice {
        start: Some(1),
        end: Some(3),
        start_key: Some(SliceBoundKey::Number(NumberKey::Literal(1.0, "1.0".into()))),
        end_key: None,
    };
    assert!(slice.is_slice());
    assert!(slice_number.is_slice());
    // A bound only ever carries its *own* key: the plain `end` bound
    // stays `None` rather than getting a synthesized spelling.
    assert!(matches!(
        &slice_number,
        Expr::Slice { start_key: Some(SliceBoundKey::Number(k)), end_key: None, .. }
            if k.value() == 1.0
    ));
}

/// #1401: pins `Expr`'s footprint, so the next variant that grows it
/// has to say so in a diff rather than land unmeasured.
///
/// #1088 and #1326 each added a variant that widened this enum, and the
/// cost only surfaced when #1401 went looking for it afterwards.
/// `Expr` is stored by value throughout (`Vec<Self>` in `Pipe`/`Comma`/
/// `FuncCall` args) and deep-cloned per binding by `substitute_var`, so
/// the width is paid by programs that never use the widening variant.
///
/// 96 bytes is currently held jointly by `Slice` (16 + 16 + 32 + 32)
/// and `FuncDef` (24 + 24 + 8 + 8 + 24, since #2094's `bound` cache) —
/// so shrinking either one alone does not move this number. Re-measure
/// with `cargo +nightly rustc --features cli --lib -- -Zprint-type-sizes`
/// before changing it. Same 64-bit gate as `EvalError`'s own pin
/// (`src/jq/error.rs`), for the same reason.
/// #3287: a `SharedArg`'s remembered answers are derived state, like
/// `BoundBody`'s cache -- they take no part in equality or `Debug`, so a
/// node reads the same whether or not it has been evaluated.
#[test]
fn shared_arg_equality_and_debug_ignore_remembered_answers_3287() {
    let fresh = SharedArg::new(Expr::Identity);
    let classified = SharedArg::new(Expr::Identity);
    assert!(classified.eager_or_init(|_| true));
    assert!(!classified.needs_path_context_or_init(|_| false));
    assert!(classified.retrying_bind_or_init(|_| true));
    assert_eq!(fresh, classified);
    assert_eq!(format!("{fresh:?}"), format!("{classified:?}"));
    assert_eq!(format!("{fresh:?}"), format!("{:?}", Expr::Identity));
    assert_ne!(fresh, SharedArg::new(Expr::Literal(Literal::Null)));
}

/// #3410: the `?//` memo answers from its first classification until the
/// argument is rewritten, and a rewrite (`expr_mut`) forgets it -- a
/// stale `false` would send a body that now holds a `?//` down the eager,
/// non-retrying collector.
#[test]
fn shared_arg_retrying_bind_memo_is_reset_by_expr_mut_3410() {
    let mut arg = SharedArg::new(Expr::Identity);
    assert!(!arg.retrying_bind_or_init(|_| false));
    assert!(!arg.retrying_bind_or_init(|_| unreachable!("answered from the memo")));
    *arg.expr_mut() = Expr::Literal(Literal::Null);
    assert!(arg.retrying_bind_or_init(|_| true));
}

/// #3455: a `FuncDefData`'s remembered answer is derived state -- it
/// takes no part in equality or `Debug` (which marks it with a trailing
/// `..` instead of printing it), it answers from its first
/// classification, and a clone forgets it, so a body rewritten after the
/// copy is never read through the original's answer.
#[test]
fn func_def_data_memo_is_derived_state_3455() {
    let fresh = FuncDefData::new("f".into(), Vec::new(), Expr::Identity);
    let asked = FuncDefData::new("f".into(), Vec::new(), Expr::Identity);
    assert!(asked.needs_path_context_or_init(|_| true));
    assert!(asked.needs_path_context_or_init(|_| unreachable!("answered from the memo")));
    assert_eq!(fresh, asked);
    assert_eq!(format!("{fresh:?}"), format!("{asked:?}"));
    assert_eq!(
        format!("{asked:?}"),
        r#"FuncDefData { name: "f", params: [], body: Identity, .. }"#
    );

    let copy = asked.clone();
    assert!(!copy.needs_path_context_or_init(|_| false));
    assert!(asked.needs_path_context_or_init(|_| unreachable!("the original kept its own")));
}

/// #3886: `PipeStages`' remembered answer is derived state -- equality and
/// `Debug` ignore it, a clone starts empty, and a mutable borrow of the
/// stages forgets it, since a rewrite may change the answer.
#[test]
fn pipe_stages_memo_is_derived_state_3886() {
    let stages = || vec![Expr::field("a"), Expr::Identity];
    let fresh = Expr::Pipe(stages().into());
    let asked = Expr::Pipe(stages().into());
    let Expr::Pipe(asked_stages) = &asked else {
        unreachable!(); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: reports a failed test invariant (#3673)"
    };
    assert!(asked_stages.needs_path_context_or_init(|_| true));
    assert!(asked_stages.needs_path_context_or_init(|_| unreachable!("answered from the memo")));
    assert_eq!(fresh, asked);
    assert_eq!(format!("{fresh:?}"), format!("{asked:?}"));
    assert_eq!(format!("{asked:?}"), r#"Pipe([Field("a"), Identity])"#);

    let copy = asked_stages.clone();
    assert!(!copy.needs_path_context_or_init(|_| false));
    assert!(asked_stages.needs_path_context_or_init(|_| unreachable!("the original kept its own")));

    let mut rewritten = asked.clone();
    let Expr::Pipe(rewritten_stages) = &mut rewritten else {
        unreachable!(); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: reports a failed test invariant (#3673)"
    };
    assert!(rewritten_stages.needs_path_context_or_init(|_| true));
    assert!(rewritten_stages.effect_before_last_or_init(|_| true));
    rewritten_stages.make_mut().push(Expr::Identity);
    assert!(
        !rewritten_stages.needs_path_context_or_init(|_| false),
        "a rewrite forgets"
    );
    assert!(
        !rewritten_stages.effect_before_last_or_init(|_| false),
        "a rewrite forgets the effect answer too (#4293)"
    );
    assert_eq!(rewritten_stages.clone().into_vec().len(), 3);
    let mut iterated = asked_stages.clone();
    assert!(iterated.needs_path_context_or_init(|_| true));
    for stage in &mut iterated {
        *stage = Expr::Identity;
    }
    assert!(
        !iterated.needs_path_context_or_init(|_| false),
        "a rewrite by iteration forgets"
    );
}

/// #5488: a copy of some of a pipe's stages inherits every `false` the pipe has settled, so the
/// tails of one pipe do not each re-walk their stages for each question (quadratic in its
/// length, as the copies are). A `true` is not inherited: the stage that holds it may not be
/// among the copy's.
#[test]
fn a_tail_copy_inherits_the_negative_memos_5488() {
    let stages = || PipeStages::from(vec![Expr::Identity; 6]);
    let settle = |pipe: &PipeStages, answer: bool| {
        assert_eq!(pipe.needs_path_context_or_init(|_| answer), answer);
        assert_eq!(pipe.effect_before_last_or_init(|_| answer), answer);
        assert_eq!(pipe.holds_tracked_var_or_init(|_| answer), answer);
        assert_eq!(pipe.holds_resolver_node_or_init(|_| answer), answer);
        assert_eq!(pipe.holds_bind_or_init(|_| answer), answer);
        assert_eq!(pipe.holds_var_or_init(|_| answer), answer);
    };
    let owner = stages();
    settle(&owner, false);
    let copy = owner.tail_copy(2, <[Expr]>::len, |_| 0);
    assert_eq!(copy.len(), 4);
    // Every question is answered from the owner's `false`: a walk here would panic.
    assert!(!copy.needs_path_context_or_init(|_| unreachable!("inherited")));
    assert!(!copy.effect_before_last_or_init(|_| unreachable!("inherited")));
    assert!(!copy.holds_tracked_var_or_init(|_| unreachable!("inherited")));
    assert!(!copy.holds_resolver_node_or_init(|_| unreachable!("inherited")));
    assert!(!copy.holds_bind_or_init(|_| unreachable!("inherited")));
    assert!(!copy.holds_var_or_init(|_| unreachable!("inherited")));

    // A `true` is the owner's alone, and an unanswered question is not guessed.
    let owner = stages();
    settle(&owner, true);
    let copy = owner.tail_copy(2, <[Expr]>::len, |_| 0);
    assert!(
        !copy.needs_path_context_or_init(|_| false),
        "the copy asks for itself"
    );
    assert!(
        !copy.holds_var_or_init(|_| false),
        "the copy asks for itself"
    );
    let unanswered = stages().tail_copy(1, <[Expr]>::len, |_| 0);
    assert!(
        unanswered.holds_bind_or_init(|_| true),
        "nothing to inherit"
    );

    // A kept copy (the second ask for a tail) inherits them too.
    let owner = stages();
    settle(&owner, false);
    assert!(
        owner.kept_tail(1, |_| true).is_none(),
        "the first ask keeps nothing"
    );
    let kept = owner
        .kept_tail(1, |_| true)
        .expect("kept on the second ask");
    let Expr::Pipe(kept_stages) = kept.expr() else {
        unreachable!(); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: a kept tail is a pipe (#5404)"
    };
    assert!(!kept_stages.holds_bind_or_init(|_| unreachable!("inherited")));
    assert!(!kept_stages.needs_path_context_or_init(|_| unreachable!("inherited")));

    // Mutating a copy forgets what it inherited, as it does for any pipe.
    let owner = stages();
    settle(&owner, false);
    let mut mutated = owner.tail_copy(2, <[Expr]>::len, |_| 0);
    assert!(!mutated.holds_bind_or_init(|_| unreachable!("inherited")));
    mutated.make_mut().push(Expr::Identity);
    assert!(mutated.holds_bind_or_init(|_| true), "a rewrite forgets");
}

/// An integer literal stage, for the #5488 view tests.
fn lit_5488(n: i64) -> Expr {
    Expr::Literal(Literal::Int(n))
}

/// #5488: a tail of a pipe that owns its `Vec` (a pipe of the program, one
/// a substitution rebuilt) is a copy, made shareable, without asking
/// whether a stage holds evaluation state; a tail of that copy, when no
/// stage holds state, is a view of its storage, and a view of a view shares
/// it too. One of a pipe that holds state is a copy (#3148). The state
/// question is asked of a shareable pipe once, and a view inherits its
/// `false`, as it does every other.
#[test]
fn a_tail_of_a_stateless_copy_is_a_view_of_its_stages_5488() {
    let numbered = |n: i64| PipeStages::from((0..n).map(lit_5488).collect::<Vec<_>>());
    let program = numbered(7);
    let not_asked = |_: &[Expr]| -> usize {
        unreachable!("an owned `Vec` is copied without asking") // patchcov: coverage tolerate-line reason="unreachable in a passing suite: the closure fails the test if it is asked"
    };
    let owner = program.tail_copy(1, not_asked, |_| 0);
    assert!(
        !core::ptr::eq(&raw const owner[0], &raw const program[1]),
        "a copy of its own"
    );
    assert_eq!(owner.as_slice(), &program[1..]);
    assert!(!owner.holds_bind_or_init(|_| false));

    let view = owner.tail_copy(2, |_| 0, |_| 0);
    assert!(view.shares_storage_with(&owner), "a view, not a copy");
    assert_eq!(view.as_slice(), &owner[2..]);
    assert!(
        core::ptr::eq(&raw const view[0], &raw const owner[2]),
        "the owner's own stages"
    );
    assert_eq!(view.state_end_or_init(|_| unreachable!("inherited")), 0);
    assert!(!view.holds_bind_or_init(|_| unreachable!("inherited")));
    assert!(
        owner.state_end_or_init(|_| unreachable!("asked once")) == 0,
        "the owner remembers its answer"
    );

    // A view of a view starts where the outer one does, in the same storage.
    let inner = view.tail_copy(3, |_| unreachable!("inherited"), |_| 0);
    assert!(inner.shares_storage_with(&owner));
    assert_eq!(inner.as_slice(), &owner[5..]);
    assert_eq!(format!("{inner:?}"), format!("{:?}", &owner[5..]));
    assert_eq!(inner, PipeStages::from(owner[5..].to_vec()));

    // A pipe that holds state is copied, and copied again on every ask.
    let stateful = numbered(7).tail_copy(1, |_| unreachable!("not asked"), |_| 0);
    let copy = stateful.tail_copy(2, <[Expr]>::len, |_| 0);
    assert!(!copy.shares_storage_with(&stateful), "a copy of its own");
    assert_eq!(copy.as_slice(), &stateful[2..]);
    let again = stateful.tail_copy(1, |_| unreachable!("asked once"), |_| 0);
    assert!(!again.shares_storage_with(&stateful));

    // A tail starting past the last stateful stage is a view. One starting
    // before it is a copy that knows its own answer, and whose tails past
    // that stage are views in turn.
    let early = numbered(8).tail_copy(1, |_| unreachable!("not asked"), |_| 0);
    let past = early.tail_copy(2, |_| 2, |_| 0);
    assert!(past.shares_storage_with(&early), "past the state: a view");
    assert_eq!(past.state_end_or_init(|_| unreachable!("inherited")), 0);
    let before = early.tail_copy(1, |_| unreachable!("asked once"), |_| 0);
    assert!(!before.shares_storage_with(&early), "before it: a copy");
    assert_eq!(before.state_end_or_init(|_| unreachable!("inherited")), 1);
    let after = before.tail_copy(1, |_| unreachable!("inherited"), |_| 0);
    assert!(after.shares_storage_with(&before), "and past it: a view");

    // A copy whose state ends too late for any view stays a `Vec`, and a
    // tail of it is copied knowing its answer: no stage is walked again.
    let late = numbered(8).tail_copy(1, |_| unreachable!("not asked"), |_| 0);
    let copy = late.tail_copy(1, <[Expr]>::len, |_| 0);
    assert_eq!(copy.state_end_or_init(|_| unreachable!("inherited")), 6);
    let again = copy.tail_copy(1, |_| unreachable!("inherited"), |_| 0);
    assert!(!again.shares_storage_with(&copy));
    assert_eq!(again.state_end_or_init(|_| unreachable!("inherited")), 5);
    let not_shared = again.tail_copy(4, |_| unreachable!("a `Vec`, not asked"), |_| 0);
    assert_eq!(not_shared.as_slice(), &again[4..]);

    // So does a copy of fewer than three stages: its one tail is a lone stage.
    let short = numbered(3).tail_copy(1, not_asked, |_| 0);
    let lone = short.tail_copy(1, |_| unreachable!("a `Vec`, not asked"), |_| 0);
    assert_eq!(lone.as_slice(), &short[1..]);

    // A clone of a view is a deep copy, never another view (#3148).
    let cloned = view.clone();
    assert!(!cloned.shares_storage_with(&owner));
    assert_eq!(cloned, view);
}

/// #5488: editing a view gives it a `Vec` of its own and leaves the pipe it
/// views alone, and so does editing a view that holds its storage alone,
/// which drops the stages before its start. `into_vec` returns the view's
/// stages only.
#[test]
fn editing_a_view_leaves_its_owner_alone_5488() {
    let numbered = |n: i64| PipeStages::from((0..n).map(lit_5488).collect::<Vec<_>>());
    let shareable = |n: i64| numbered(n + 1).tail_copy(1, |_| unreachable!("not asked"), |_| 0);
    let owner = shareable(5);
    let mut view = owner.tail_copy(2, |_| 0, |_| 0);
    view.make_mut().push(Expr::Identity);
    assert!(!view.shares_storage_with(&owner));
    assert_eq!(view.len(), 4);
    assert_eq!(owner.len(), 5, "the owner is untouched");
    assert_eq!(owner.as_slice(), shareable(5).as_slice());

    // The owner outlived by its view: the view holds the storage alone.
    let mut alone = shareable(5).tail_copy(3, |_| 0, |_| 0);
    assert_eq!(alone.make_mut().as_slice(), &shareable(5)[3..]);

    // `DerefMut` goes through the same edit.
    let owner = shareable(4);
    let mut written = owner.tail_copy(1, |_| 0, |_| 0);
    written[0] = Expr::Identity;
    assert_eq!(owner[1], lit_5488(2), "the owner is untouched");
    assert_eq!(
        written.as_slice(),
        &[Expr::Identity, lit_5488(3), lit_5488(4)]
    );

    // `into_vec` and by-value iteration yield the view's stages, shared or not.
    let owner = shareable(4);
    assert_eq!(
        owner.tail_copy(2, |_| 0, |_| 0).into_vec(),
        owner[2..].to_vec()
    );
    let last: Vec<Expr> = shareable(4)
        .tail_copy(3, |_| 0, |_| 0)
        .into_iter()
        .collect();
    assert_eq!(last, vec![lit_5488(4)]);
    assert_eq!(shareable(2).into_vec(), vec![lit_5488(1), lit_5488(2)]);
}

/// #5404: a pipe keeps the owned copy of a tail from its second ask on,
/// builds it once, and forgets it when its stages change or when it is
/// cloned.
#[test]
fn test_pipe_stages_keep_a_tail_copy_from_the_second_ask_5404() {
    let stages = |n: usize| PipeStages::from(vec![Expr::Identity; n]);
    let mut pipe = stages(5);
    assert!(
        pipe.kept_tail(1, |_| unreachable!("not asked on the first ask"))
            .is_none(),
        "a pipe that goes down once keeps nothing"
    );
    let first = pipe.kept_tail(1, |_| true).expect("a tail of four stages");
    assert!(matches!(first.expr(), Expr::Pipe(tail) if tail.len() == 4));
    let again = pipe.kept_tail(1, |_| unreachable!("kept"));
    assert!(again.is_some_and(|again| Rc::ptr_eq(&again, &first)));
    assert!(
        pipe.kept_tail(2, |_| true)
            .is_some_and(|tail| matches!(tail.expr(), Expr::Pipe(t) if t.len() == 3)),
        "each offset has its own"
    );
    assert!(
        pipe.kept_tail(3, |_| true).is_some(),
        "a tail of two stages"
    );
    assert_eq!(pipe.kept_tail_count(), 3);
    assert!(pipe
        .kept_tail(4, |_| unreachable!("a lone stage is not kept"))
        .is_none());
    assert!(pipe
        .kept_tail(0, |_| unreachable!("the pipe itself is not a tail"))
        .is_none());
    let clone = pipe.clone();
    assert!(
        clone.kept_tail(1, |_| true).is_none(),
        "a clone starts without the copies, and its first ask keeps nothing"
    );
    pipe.make_mut().push(Expr::Identity);
    assert_eq!(pipe.kept_tail_count(), 0, "a rewrite drops the copies");
    assert!(pipe.kept_tail(1, |_| true).is_none(), "and asks afresh");
    assert!(pipe
        .kept_tail(1, |_| true)
        .is_some_and(|tail| matches!(tail.expr(), Expr::Pipe(t) if t.len() == 5)));
}

/// #5404: a kept copy has no copies of its own. Asked for a tail, it
/// answers with the very copy its pipe keeps for that tail, so the copies
/// of one pipe are one table however the evaluation reaches them.
#[test]
fn test_kept_tail_copies_share_the_table_of_their_pipe_5404() {
    let pipe = PipeStages::from(vec![Expr::Identity; 6]);
    assert!(pipe.kept_tail(1, |_| true).is_none());
    let first = pipe.kept_tail(1, |_| true).unwrap();
    let Expr::Pipe(copy) = first.expr() else {
        panic!("a pipe");
    };
    let through_copy = copy.kept_tail(1, |_| true).unwrap();
    let through_root = pipe
        .kept_tail(2, |_| unreachable!("kept by the copy"))
        .unwrap();
    assert!(Rc::ptr_eq(&through_copy, &through_root));
    let Expr::Pipe(second) = through_copy.expr() else {
        panic!("a pipe");
    };
    let deeper = second.kept_tail(2, |_| true).unwrap();
    assert!(Rc::ptr_eq(
        &deeper,
        &pipe
            .kept_tail(4, |_| unreachable!("kept by the copy"))
            .unwrap()
    ));
    assert_eq!(pipe.kept_tail_count(), 3, "the tails at offsets 1, 2 and 4");
    assert_eq!(
        copy.kept_tail_count(),
        0,
        "a copy holds no table of its own"
    );
    drop(pipe);
    assert!(
        copy.kept_tail(2, |_| true).is_none(),
        "a copy whose pipe is gone keeps nothing, and does not dangle"
    );
}

/// #5404: a tail `may_keep` declines is asked once and stays declined, and
/// a pipe past the limit keeps nothing.
#[test]
fn test_pipe_stages_remember_a_declined_tail_and_keep_none_past_the_limit_5404() {
    let pipe = PipeStages::from(vec![Expr::Identity; 4]);
    assert!(pipe.kept_tail(1, |_| unreachable!("first ask")).is_none());
    let mut asks = 0;
    for _ in 0..3 {
        assert!(pipe
            .kept_tail(1, |_| {
                asks += 1;
                false
            })
            .is_none());
    }
    assert_eq!(asks, 1);
    let long = PipeStages::from(vec![Expr::Identity; MAX_KEPT_TAIL_STAGES + 1]);
    for _ in 0..2 {
        assert!(long
            .kept_tail(1, |_| unreachable!("too long to keep copies"))
            .is_none());
    }
    let longest = PipeStages::from(vec![Expr::Identity; MAX_KEPT_TAIL_STAGES]);
    assert!(longest.kept_tail(1, |_| true).is_none());
    assert!(longest.kept_tail(1, |_| true).is_some());
}

/// #5424: a pipe rebuilt stage for stage from another reads the tails that
/// pipe keeps, from its first ask, so the tails are made once however many
/// pipes are rebuilt from it. The first rebuild is not linked (a
/// substitution that happens once pays nothing); a rebuilt pipe keeps none
/// of its own, a rewrite of it forgets the link, and a pipe too short or
/// too long to keep tails is not linked.
#[test]
fn test_pipe_stages_rebuilt_from_a_pipe_read_its_kept_tails_5424() {
    let source = PipeStages::from(vec![Expr::Field("a".into()); 6]);
    let rebuild = |from: &PipeStages| {
        let mut copy = PipeStages::from(from.to_vec());
        copy.share_tails_of(from, |_| StageClass::Run, None);
        copy
    };
    let first = rebuild(&source);
    assert!(first.tails.origin.is_none(), "the first rebuild is alone");
    assert!(first.kept_tail(2, |_| unreachable!("first ask")).is_none());
    let mut made = 0;
    let second = rebuild(&source);
    let kept = second
        .kept_tail(2, |_| {
            made += 1;
            true
        })
        .expect("kept from its first ask: the source's table exists");
    let third = rebuild(&source);
    let again = third
        .kept_tail(2, |_| unreachable!("made for the second"))
        .unwrap();
    assert!(Rc::ptr_eq(&kept, &again));
    assert_eq!(made, 1);
    assert_eq!(
        source.kept_tail_count(),
        1,
        "the tail is kept in the source's table, not the rebuilt pipe's"
    );
    assert_eq!(second.kept_tail_count(), 0);
    // A pipe rebuilt from a rebuilt one reads the same table.
    let fourth = rebuild(&second);
    assert!(fourth
        .kept_tail(2, |_| unreachable!("made for the second"))
        .is_some_and(|tail| Rc::ptr_eq(&tail, &kept)));
    // A rewrite makes it a different pipe.
    let mut rewritten = rebuild(&source);
    rewritten.make_mut().push(Expr::Identity);
    assert!(rewritten.kept_tail(2, |_| true).is_none(), "asks afresh");
    // Too short to keep a tail, too long to keep any.
    for len in [2, MAX_KEPT_TAIL_STAGES + 1] {
        let source = PipeStages::from(vec![Expr::Identity; len]);
        for _ in 0..2 {
            assert!(rebuild(&source).tails.origin.is_none(), "{len} stages");
        }
    }
}

/// #5436: a pipe that reads a variable is linked to a table that keeps the
/// tails after its last reading stage. A tail that starts at or before that
/// stage holds a stage a rebuilt pipe has a copy of its own of, so it is
/// not kept; the stages after it are the same in every rebuild, and are
/// kept once. A reading stage in the last two places leaves no tail to keep,
/// and the pipe is not linked.
#[test]
fn test_pipe_stages_rebuilt_from_a_pipe_that_reads_a_variable_keep_the_tails_after_it_5436() {
    let reads = |e: &Expr| matches!(e, Expr::Var(_));
    let source_with = |at: usize| {
        let mut stages = vec![Expr::Field("a".into()); 8];
        stages[at] = Expr::Var("x".into());
        PipeStages::from(stages)
    };
    let rebuild = |from: &PipeStages| {
        let mut copy = PipeStages::from(from.to_vec());
        copy.share_tails_of(from, |_| StageClass::Run, Some(&reads));
        copy
    };
    let source = source_with(2);
    assert!(
        rebuild(&source).tails.origin.is_none(),
        "the first is alone"
    );
    let (second, third) = (rebuild(&source), rebuild(&source));
    // Starting at or before the reading stage: copied.
    for from in 1..=2 {
        assert!(second.kept_tail(from, |_| true).is_none(), "from {from}");
    }
    // Starting after it: kept once, however many pipes are rebuilt.
    let mut made = 0;
    let kept = second
        .kept_tail(3, |_| {
            made += 1;
            true
        })
        .expect("kept from its first ask");
    let again = third.kept_tail(3, |_| unreachable!("made for the second"));
    assert!(again.is_some_and(|tail| Rc::ptr_eq(&tail, &kept)));
    assert_eq!(made, 1);
    assert_eq!(second.kept_tail_count(), 0, "kept in the source's table");
    assert_eq!(source.kept_tail_count(), 0, "not in the source's own table");
    // The reading stage in the last two places: nothing after it to keep.
    for at in [6, 7] {
        let source = source_with(at);
        for _ in 0..2 {
            assert!(rebuild(&source).tails.origin.is_none(), "stage {at}");
        }
    }
    // A pipe rebuilt from a rebuilt one reads the same table.
    let fourth = rebuild(&second);
    assert!(fourth
        .kept_tail(3, |_| unreachable!("made for the second"))
        .is_some_and(|tail| Rc::ptr_eq(&tail, &kept)));
    assert!(fourth.kept_tail(2, |_| true).is_none());
}

/// #5436: a copy of a tail of a linked pipe reaches the same table, at the
/// offset where it starts, so a tail copied because it holds a stage that
/// reads a variable keeps the tails after it; a copy of a tail of a pipe that
/// is not linked is a plain pipe.
#[test]
fn test_tail_copy_of_a_linked_pipe_keeps_the_link_5436() {
    let reads = |e: &Expr| matches!(e, Expr::Var(_));
    let mut stages = vec![Expr::Field("a".into()); 10];
    stages[2] = Expr::Var("x".into());
    let source = PipeStages::from(stages);
    let rebuild = || {
        let mut copy = PipeStages::from(source.to_vec());
        copy.share_tails_of(&source, |_| StageClass::Run, Some(&reads));
        copy
    };
    let _first = rebuild();
    let (second, third) = (rebuild(), rebuild());
    let kept = second
        .kept_tail(5, |_| true)
        .expect("after the reading stage");
    // The tail from 1 is copied, and the copy is linked.
    assert!(second.kept_tail(1, |_| true).is_none());
    let copy = second.tail_copy(1, <[Expr]>::len, |_| 0);
    assert_eq!(copy.len(), 9);
    assert!(
        copy.kept_tail(1, |_| true).is_none(),
        "the reading stage is in it"
    );
    let again = copy
        .kept_tail(4, |_| unreachable!("made for the second"))
        .expect("offset 5 of the pipe");
    assert!(Rc::ptr_eq(&again, &kept));
    // A tail of the copy keeps it too: a view of the copy's stages
    // (#5488), whose origin is the copy's, at the offset it starts from.
    let inner = copy.tail_copy(2, |_| 0, |_| 0);
    assert!(inner.shares_storage_with(&copy), "a view of the copy");
    assert!(inner
        .kept_tail(2, |_| unreachable!("made for the second"))
        .is_some_and(|tail| Rc::ptr_eq(&tail, &kept)));
    // Not linked: a plain copy, which keeps nothing on its first ask.
    let alone = third.tail_copy(0, <[Expr]>::len, |_| 0);
    assert_eq!(alone.len(), 10);
    let unlinked = PipeStages::from(vec![Expr::Field("a".into()); 6]);
    let plain = unlinked.tail_copy(2, <[Expr]>::len, |_| 0);
    assert_eq!(plain.len(), 4);
    assert!(plain.tails.origin.is_none());
}

/// #5871: a tail of a linked pipe that holds state is split into a link and the stages from
/// the first stateful one, and the stages after the link keep the table: the split's stage `j`
/// is the pipe's stage `from + first + j - 1`, so a tail of the split reaches the tail of the
/// pipe it is made of. A pipe that is not linked splits into a pipe that is not either, and a
/// prefix shorter than [`MIN_STATELESS_PREFIX`] stays a copy.
#[test]
fn test_split_state_tail_keeps_the_table_at_the_offset_of_its_first_stage_5871() {
    let reads = |e: &Expr| matches!(e, Expr::Var(_));
    let mut stages = vec![Expr::Field("a".into()); 10];
    stages[2] = Expr::Var("x".into());
    let source = PipeStages::from(stages);
    let rebuild = || {
        let mut copy = PipeStages::from(source.to_vec());
        copy.share_tails_of(&source, |_| StageClass::Run, Some(&reads));
        copy
    };
    let _first = rebuild();
    let second = rebuild();
    let kept = second
        .kept_tail(5, |_| true)
        .expect("after the reading stage");
    // The last stateful stage is the 10th; the first of the tail from 1 is its 4th.
    second.state_end.set(Some(10));
    let split = second.tail_copy(1, |_| unreachable!("settled"), |_| 3);
    assert_eq!(
        split.len(),
        1 + 6,
        "one link, then the pipe's stages 4 to 9"
    );
    assert!(matches!(&split[0], Expr::Shared(arg) if arg.run_stages().is_some()));
    assert_eq!(split[1], second[4]);
    assert_eq!(split.state_end.get(), Some(7));
    // Stage 3 of the split is the pipe's stage 6; its tail from 2 is the pipe's from 5.
    assert!(split
        .kept_tail(2, |_| unreachable!("made for the second"))
        .is_some_and(|tail| Rc::ptr_eq(&tail, &kept)));
    // Not linked: split, and linked to nothing.
    let unlinked = PipeStages::from(vec![Expr::Field("a".into()); 10]);
    unlinked.state_end.set(Some(10));
    let plain = unlinked.tail_copy(1, |_| unreachable!("settled"), |_| 3);
    assert_eq!(plain.len(), 7);
    assert!(plain.tails.origin.is_none());
    // A prefix of one stage stays a copy.
    let short = second.tail_copy(1, |_| unreachable!("settled"), |_| 1);
    assert_eq!(short.len(), 9);
    assert!(matches!(&short[0], Expr::Field(_)));
}

/// #5441: a pipe rebuilt from one that reads a variable splits a tail that
/// holds a reading stage around it, wherever it is, once the tail is long
/// enough: the runs between the reading stages are the ones the source
/// keeps, one copy for every rebuilt pipe, and each reading stage is cloned
/// from the rebuilt pipe. Only when asked to split (jq mode); a tail too
/// short to split is copied, and a pipe with no run to share, or too short
/// to split and with nothing after its last reader to keep, is not linked.
#[test]
fn test_pipe_stages_rebuilt_from_a_pipe_that_reads_a_variable_split_around_it_5441() {
    let reads = |e: &Expr| matches!(e, Expr::Var(_));
    let source_with = |len: usize, at: &[usize]| stages_5421(len, at, Expr::Var("x".into()));
    let rebuild = |from: &PipeStages| {
        let mut copy = PipeStages::from(from.to_vec());
        copy.share_tails_of(from, |_| StageClass::Run, Some(&reads));
        copy
    };
    let plan = |pipe: &PipeStages, from: usize, splittable: bool| {
        pipe.tail_plan(from, |_| StageClass::Run, splittable, |_| true)
    };
    let is_run = |stage: &Expr, len: usize| run_len_5421(stage) == Some(len);
    let same_run = |a: &Expr, b: &Expr| match (a, b) {
        (Expr::Shared(a), Expr::Shared(b)) => Rc::ptr_eq(a, b),
        _ => false,
    };

    // The reader in the last stage: linked from the second rebuild.
    let source = source_with(12, &[11]);
    assert!(
        rebuild(&source).tails.origin.is_none(),
        "the first is alone"
    );
    let (second, third) = (rebuild(&source), rebuild(&source));
    assert!(matches!(plan(&second, 1, true), TailPlan::Split));
    assert!(
        matches!(plan(&second, 1, false), TailPlan::Copy),
        "not split where the caller does not split (yq mode)"
    );
    assert!(
        matches!(plan(&second, 5, true), TailPlan::Copy),
        "a tail shorter than {MIN_SPLIT_TAIL_STAGES} stages is copied"
    );
    let split = second.split_tail(1, |_| true);
    assert_eq!(split.len(), 2);
    assert!(is_run(&split[0], 10), "the ten stages before the reader");
    assert!(matches!(split[1], Expr::Var(_)), "the reader, cloned");
    let again = third.split_tail(1, |_| unreachable!("kept for the second"));
    assert!(same_run(&split[0], &again[0]));
    assert!(
        matches!(&split[0], Expr::Shared(run) if run.run_stages().is_some()),
        "marked as a run"
    );
    // From a later offset the run is shorter, and a run of its own.
    let later = second.split_tail(3, |_| true);
    assert!(later.len() == 2 && is_run(&later[0], 8));

    // The reader in the middle: a run on each side of it, the one after it
    // as kept for the tail that starts there.
    let source = source_with(21, &[10]);
    let _first = rebuild(&source);
    let middle = rebuild(&source);
    let split = middle.split_tail(1, |_| true);
    assert_eq!(split.len(), 3);
    assert!(is_run(&split[0], 9) && is_run(&split[2], 10));
    assert!(matches!(split[1], Expr::Var(_)));
    assert!(matches!(plan(&middle, 11, true), TailPlan::Whole(_)));

    // Two readers: the run between them.
    let source = source_with(12, &[0, 11]);
    let _first = rebuild(&source);
    let split = rebuild(&source).split_tail(1, |_| true);
    assert!(split.len() == 2 && is_run(&split[0], 10));
    // A reader in every stage, or every other: no run to share.
    for at in [
        (0..12).collect::<Vec<_>>(),
        (0..12).step_by(2).collect::<Vec<_>>(),
    ] {
        let source = source_with(12, &at);
        for _ in 0..2 {
            assert!(rebuild(&source).tails.origin.is_none(), "{at:?}");
        }
    }
    // Too short to split, with nothing kept after the reader either.
    let source = source_with(MIN_SPLIT_TAIL_STAGES, &[MIN_SPLIT_TAIL_STAGES - 1]);
    for _ in 0..2 {
        assert!(rebuild(&source).tails.origin.is_none(), "eight stages");
    }
}

/// #5424: a pipe rebuilt from another that holds a stage with evaluation
/// state splits its tail as that pipe does, from its first ask, through the
/// source's table: the runs are the ones the source keeps and the stateful
/// stage is the rebuilt pipe's own clone.
#[test]
fn test_pipe_stages_rebuilt_from_a_pipe_split_around_their_stateful_stages_5424() {
    let source = stages_5421(12, &[5], Expr::Identity);
    let rebuild = || {
        let mut copy = PipeStages::from(source.to_vec());
        copy.share_tails_of(&source, class_5421, None);
        copy
    };
    assert!(rebuild().tails.origin.is_none(), "the first is alone");
    let (second, third) = (rebuild(), rebuild());
    assert!(matches!(
        second.tail_plan(1, class_5421, true, |_| true),
        TailPlan::Split
    ));
    let split = second.split_tail(1, |_| true);
    // Run 1..5, the stage at 5, run 6..12.
    assert_eq!(split.len(), 3);
    assert!(matches!(&split[1], Expr::Identity));
    let other = third.split_tail(1, |_| unreachable!("kept for the second"));
    let same_run = |a: &Expr, b: &Expr| match (a, b) {
        (Expr::Shared(a), Expr::Shared(b)) => Rc::ptr_eq(a, b),
        _ => false,
    };
    assert!(same_run(&split[0], &other[0]) && same_run(&split[2], &other[2]));
    // A tail after the stateful stage is kept whole.
    assert!(matches!(
        third.tail_plan(6, class_5421, true, |_| true),
        TailPlan::Whole(_)
    ));
}

/// The stages a tail stands for with its chain links followed (#5679): what a chained tail
/// hands on, as the one flat pipe it is to evaluate.
fn flatten_chained_5679(stages: &[Expr]) -> Vec<Expr> {
    let mut flat = Vec::new();
    for stage in stages {
        match stage {
            Expr::Shared(link) if link.run_stages().is_some() => {
                flat.extend(flatten_chained_5679(link.run_stages().unwrap()));
            }
            other => flat.push(other.clone()),
        }
    }
    flat
}

/// #5722: a long pipe with a stage holding evaluation state links the runs of blocks around it
/// and clones only the block that holds it, so a tail is the stateful blocks' stages plus a link
/// per run, not the whole rest; a pipe whose every block holds one is copied whole.
#[test]
fn test_a_long_pipe_links_around_a_stateful_block_5722() {
    let total = 1000;
    let stateful_at = [5 * CHAIN_BLOCK_STAGES + 3, 20 * CHAIN_BLOCK_STAGES];
    let stages = PipeStages::from(
        (0..total)
            .map(|i| Expr::Field(format!("s{i}")))
            .collect::<Vec<_>>(),
    );
    let class = |stage: &Expr| match stage {
        Expr::Field(name) if stateful_at.iter().any(|at| *name == format!("s{at}")) => {
            StageClass::Stateful
        }
        _ => StageClass::Run,
    };
    let plan = |from: usize| stages.tail_plan(from, class, true, |_| true);
    for from in [1, 15, 16, 40, 79, 80, 95, 96, 200, 319, 320, 500] {
        assert!(matches!(plan(from), TailPlan::Split), "from {from}");
        let tail = stages.split_tail(from, |_| unreachable!("a chained tail keeps no run"));
        assert_eq!(
            flatten_chained_5679(&tail),
            stages[from..].to_vec(),
            "from {from}"
        );
        // The rest of the block, a cloned block per stateful block and a link per run.
        assert!(
            tail.len() <= 3 * CHAIN_BLOCK_STAGES + 3,
            "from {from}: {} stages",
            tail.len()
        );
    }
    // The stateful stage itself is a stage of the tail, not inside a kept link.
    let tail = stages.split_tail(1, |_| true);
    assert!(tail
        .iter()
        .any(|stage| matches!(stage, Expr::Field(name) if *name == "s83")));
    for stage in &tail {
        if let Expr::Shared(link) = stage {
            for inner in flatten_chained_5679(link.run_stages().unwrap()) {
                assert!(
                    !matches!(&inner, Expr::Field(name) if *name == "s83" || *name == "s320"),
                    "a kept link holds a stateful stage"
                );
            }
        }
    }
    // Links past the last stateful block are shared between tails.
    let (one, two) = (
        stages.split_tail(500, |_| true),
        stages.split_tail(501, |_| true),
    );
    assert!(matches!((one.last(), two.last()),
        (Some(Expr::Shared(left)), Some(Expr::Shared(right))) if Rc::ptr_eq(left, right)));
    // Every block stateful: nothing to share, so the tail is copied whole.
    let all = |_: &Expr| StageClass::Stateful;
    let fresh = PipeStages::from(stages.to_vec());
    assert!(matches!(
        fresh.tail_plan(1, all, true, |_| true),
        TailPlan::Copy
    ));
}

/// #5679: a pipe longer than [`MAX_KEPT_TAIL_STAGES`] hands on, for the tail of any stage, at
/// most two blocks and a link to the rest, however long it is. Copied whole the tails were
/// `n - 1`, `n - 2`, ... stages for the `n` calls nested at the deepest.
#[test]
fn test_a_long_pipe_hands_on_a_bounded_tail_5679() {
    let total = 1000;
    let stages = |count: usize| {
        PipeStages::from(
            (0..count)
                .map(|i| Expr::Field(format!("s{i}")))
                .collect::<Vec<_>>(),
        )
    };
    let plan = |pipe: &PipeStages, from: usize, splittable: bool| {
        pipe.tail_plan(from, |_| StageClass::Run, splittable, |_| true)
    };
    let pipe = stages(total);
    let last_block_starts = (chain_blocks(total) - 1) * CHAIN_BLOCK_STAGES;
    for from in [1, 2, 15, 16, 17, 100, 500, last_block_starts - 1] {
        assert!(
            matches!(plan(&pipe, from, true), TailPlan::Split),
            "from {from}"
        );
        let tail = pipe.split_tail(from, |_| unreachable!("a chained tail keeps no run"));
        assert!(
            tail.len() <= CHAIN_BLOCK_STAGES + 1,
            "from {from}: {} stages",
            tail.len()
        );
        assert_eq!(
            flatten_chained_5679(&tail),
            pipe[from..].to_vec(),
            "from {from}"
        );
    }
    // A tail inside the last block is a copy of at most two blocks, and the first ask of
    // a short pipe is still a copy.
    for from in [last_block_starts, last_block_starts + 5, total - 2] {
        assert!(matches!(plan(&pipe, from, true), TailPlan::Copy), "{from}");
    }
    assert!(matches!(plan(&pipe, 0, true), TailPlan::Copy));
    assert!(
        matches!(plan(&pipe, 1, false), TailPlan::Copy),
        "yq splits nothing"
    );
    assert!(matches!(
        plan(&stages(MAX_KEPT_TAIL_STAGES), 1, true),
        TailPlan::Copy
    ));
    // The links are built once, so two tails of one block share the one after it.
    let (one, two) = (pipe.split_tail(1, |_| true), pipe.split_tail(2, |_| true));
    assert!(matches!((one.last(), two.last()),
        (Some(Expr::Shared(left)), Some(Expr::Shared(right))) if Rc::ptr_eq(left, right)));
    // Exactly the pipe's stages, whatever its length leaves in the last block.
    for len in [129, 130, 143, 144, 145, 159, 160, 161, 333] {
        let pipe = stages(len);
        let last = (chain_blocks(len) - 1) * CHAIN_BLOCK_STAGES;
        assert!(
            len - last >= CHAIN_BLOCK_STAGES,
            "the last block of {len} is a block"
        );
        assert!(matches!(plan(&pipe, 1, true), TailPlan::Split), "{len}");
        for from in 1..last {
            let tail = pipe.split_tail(from, |_| true);
            assert_eq!(
                flatten_chained_5679(&tail),
                pipe[from..].to_vec(),
                "{len}/{from}"
            );
        }
    }
}

/// #5679, #5722: a stage that holds evaluation state is never kept in the chain, which is
/// shared by every call: its block is cloned for each call, and the blocks without one are
/// linked. A pipe whose every block holds one copies its tails whole.
#[test]
fn test_a_long_pipe_with_a_stateful_stage_is_not_chained_5679() {
    let mut pipe = vec![Expr::Field("a".into()); 400];
    pipe[390] = Expr::Identity;
    let pipe = PipeStages::from(pipe);
    assert!(matches!(
        pipe.tail_plan(1, class_5421, true, |_| true),
        TailPlan::Split
    ));
    let tail = pipe.split_tail(1, |_| true);
    assert!(!tail.iter().any(|stage| matches!(stage, Expr::Shared(link)
        if flatten_chained_5679(link.run_stages().unwrap()).contains(&Expr::Identity))));
    let mut every = vec![Expr::Field("a".into()); 400];
    for block in 0..chain_blocks(400) {
        every[block * CHAIN_BLOCK_STAGES] = Expr::Identity;
    }
    assert!(matches!(
        PipeStages::from(every).tail_plan(1, class_5421, true, |_| true),
        TailPlan::Copy
    ));
}

/// The classes the #5421 tests give: `.a` is a run, `.` holds state, `.b`
/// is a barrier that holds none.
fn class_5421(stage: &Expr) -> StageClass {
    match stage {
        Expr::Identity => StageClass::Stateful,
        Expr::Field(name) if name == "b" => StageClass::Barrier,
        _ => StageClass::Run,
    }
}

/// `n` stages of `.a` with the stages at `at` replaced by `with`.
fn stages_5421(n: usize, at: &[usize], with: Expr) -> PipeStages {
    let mut stages = vec![Expr::Field("a".into()); n];
    for &i in at {
        stages[i] = with.clone();
    }
    PipeStages::from(stages)
}

/// The length of the kept run a split stage stands for, if it is one.
fn run_len_5421(stage: &Expr) -> Option<usize> {
    match stage {
        Expr::Shared(run) => match run.expr() {
            Expr::Pipe(stages) => Some(stages.len()),
            _ => None,
        },
        _ => None,
    }
}

/// #5421: a tail holding a stage with evaluation state is split. Its runs
/// are kept, one copy for all calls, and each other stage is cloned afresh
/// for the call; a tail after the last stateful stage is kept whole, and a
/// short one is copied.
#[test]
fn test_pipe_stages_split_a_tail_holding_state_into_kept_runs_5421() {
    let pipe = stages_5421(12, &[5, 9], Expr::Identity);
    let plan = |from: usize| pipe.tail_plan(from, class_5421, true, |_| true);
    assert!(
        matches!(plan(1), TailPlan::Copy),
        "the first ask keeps nothing"
    );
    assert!(matches!(plan(1), TailPlan::Split), "stages 1.. hold state");
    let first = pipe.split_tail(1, |_| true);
    // Run 1..5, the stage at 5, run 6..9, the stage at 9, run 10..12.
    assert_eq!(first.len(), 5);
    assert_eq!(
        [&first[0], &first[2], &first[4]].map(run_len_5421),
        [Some(4), Some(3), Some(2)],
        "the runs between the stateful stages"
    );
    assert!(matches!(first[1], Expr::Identity) && matches!(first[3], Expr::Identity));
    let again = pipe.split_tail(1, |_| unreachable!("kept"));
    for at in [0, 2, 4] {
        assert!(
            matches!((&first[at], &again[at]), (Expr::Shared(a), Expr::Shared(b)) if Rc::ptr_eq(a, b)),
            "a run is kept once for every call"
        );
    }
    // A run is a pipe of its own, which keeps tails of its own from its
    // second ask.
    let keeps_its_own_tails = |run: &PipeStages| {
        let first = matches!(run.tail_plan(1, class_5421, true, |_| true), TailPlan::Copy);
        let second = run.tail_plan(1, class_5421, true, |_| true);
        first
            && matches!(second, TailPlan::Whole(inner)
                if matches!(inner.expr(), Expr::Pipe(t) if t.len() == 3))
    };
    assert!(matches!(
        &first[0],
        Expr::Shared(run) if matches!(run.expr(), Expr::Pipe(run) if keeps_its_own_tails(run))
    ));
    // A tail after the last stateful stage is a whole kept tail, a short
    // tail holding state is copied.
    assert!(
        matches!(plan(10), TailPlan::Whole(tail) if matches!(tail.expr(), Expr::Pipe(t) if t.len() == 2)),
        "the two stages after the last stateful one"
    );
    assert!(matches!(plan(11), TailPlan::Copy), "a lone stage");
    assert!(matches!(plan(6), TailPlan::Copy), "six stages are copied");
    let state_first = stages_5421(12, &[0], Expr::Identity);
    for _ in 0..2 {
        let _ = state_first.tail_plan(1, class_5421, true, |_| true);
    }
    assert!(matches!(
        state_first.tail_plan(1, class_5421, true, |_| true),
        TailPlan::Whole(_)
    ));
}

/// #5421: a barrier that holds no state is a stage of the split, never in
/// a run, and does not stop a tail without state being kept whole. A split
/// is chosen only when asked for and when a run of two stages is there to
/// share.
#[test]
fn test_split_tail_cuts_runs_at_a_barrier_and_needs_a_run_to_share_5421() {
    let barrier = Expr::Field("b".into());
    let pipe = stages_5421(12, &[4], barrier.clone());
    assert!(matches!(
        pipe.tail_plan(1, class_5421, true, |_| true),
        TailPlan::Copy
    ));
    assert!(
        matches!(
            pipe.tail_plan(1, class_5421, true, |_| true),
            TailPlan::Whole(tail) if matches!(tail.expr(), Expr::Pipe(t) if t.len() == 11)
        ),
        "no stateful stage: kept whole, barrier or not"
    );
    let with_state = stages_5421(12, &[4], barrier);
    let mut stages: Vec<Expr> = with_state.into_vec();
    stages[8] = Expr::Identity;
    let pipe = PipeStages::from(stages);
    let _ = pipe.tail_plan(1, class_5421, true, |_| true);
    assert!(matches!(
        pipe.tail_plan(1, class_5421, false, |_| true),
        TailPlan::Copy
    ));
    assert!(matches!(
        pipe.tail_plan(1, class_5421, true, |_| true),
        TailPlan::Split
    ));
    let split = pipe.split_tail(1, |_| true);
    // Run 1..4, the barrier at 4, run 5..8, the stateful stage at 8, run 9..12.
    assert_eq!(
        split.iter().map(run_len_5421).collect::<Vec<_>>(),
        [Some(3), None, Some(3), None, Some(3)]
    );
    // Nothing to share: runs of a single stage.
    let alternating: Vec<Expr> = (0..12)
        .map(|i| {
            if i % 2 == 0 {
                Expr::Identity
            } else {
                Expr::Field("a".into())
            }
        })
        .collect();
    let pipe = PipeStages::from(alternating);
    for _ in 0..3 {
        assert!(matches!(
            pipe.tail_plan(1, class_5421, true, |_| true),
            TailPlan::Copy
        ));
    }
}

/// #5421: a run `may_keep` declines is cloned stage by stage into the split
/// and asked once; a run of one stage is the stage.
#[test]
fn test_split_tail_clones_a_declined_run_and_a_lone_stage_5421() {
    let mut stages = vec![Expr::Field("a".into()); 12];
    stages[3] = Expr::Identity;
    stages[5] = Expr::Identity;
    let pipe = PipeStages::from(stages);
    assert!(matches!(
        pipe.tail_plan(1, class_5421, true, |_| unreachable!("first")),
        TailPlan::Copy
    ));
    assert!(matches!(
        pipe.tail_plan(1, class_5421, true, |_| true),
        TailPlan::Split
    ));
    let mut asked = 0;
    for _ in 0..2 {
        let split = pipe.split_tail(1, |run| {
            asked += 1;
            run.len() != 2
        });
        // Run 1..3 (declined: two stages), stage 3, the lone stage 4, stage 5,
        // run 6..12 (six stages).
        assert_eq!(split.len(), 2 + 1 + 1 + 1 + 1);
        assert!(matches!(split[0], Expr::Field(_)) && matches!(split[1], Expr::Field(_)));
        assert!(matches!(split[2], Expr::Identity));
        assert!(matches!(split[3], Expr::Field(_)) && matches!(split[4], Expr::Identity));
        assert_eq!(run_len_5421(&split[5]), Some(6));
    }
    assert_eq!(asked, 2, "the declined run and the long one, once each");
}

/// #5404: the three facts a pipe remembers are asked once, and forgotten
/// when its stages change or when it is cloned.
#[test]
fn test_pipe_stages_remember_what_they_hold_5404() {
    let mut pipe = PipeStages::from(vec![Expr::Identity; 2]);
    assert!(pipe.holds_bind_or_init(|_| true));
    assert!(pipe.holds_bind_or_init(|_| unreachable!("answered from the memo")));
    assert!(pipe.holds_tracked_var_or_init(|_| true));
    assert!(pipe.holds_resolver_node_or_init(|_| true));
    assert!(
        !pipe.clone().holds_bind_or_init(|_| false),
        "a clone starts without them"
    );
    pipe.make_mut().push(Expr::Identity);
    assert!(
        !pipe.holds_bind_or_init(|stages| {
            assert_eq!(stages.len(), 3, "asked of the stages as they now are");
            false
        }),
        "a rewrite of the stages forgets the facts"
    );
    assert!(
        !pipe.holds_tracked_var_or_init(|_| false),
        "and so do the others"
    );
    assert!(!pipe.holds_resolver_node_or_init(|_| false));
}

#[test]
#[cfg(target_pointer_width = "64")]
fn test_expr_size_is_pinned_1401() {
    assert_eq!(
        core::mem::size_of::<Expr>(),
        96,
        "size_of::<Expr>() moved -- every parsed program pays this, whether or not it \
             uses the variant that grew. See #1401 before re-pinning."
    );
}

/// #3997: every outcome and cost the settle analysis can leave on a node
/// reads back as written, and one too big to pack is left unremembered.
#[test]
fn arith_settle_memo_round_trips_3997() {
    let memo = ArithSettleMemo::default();
    assert_eq!(memo.get(), None);
    for result in [Some(false), Some(true), None] {
        for cost in [1, 2, 1024, ArithSettleMemo::MAX_COST] {
            memo.set(result, cost);
            assert_eq!(memo.get(), Some((result, cost)));
        }
    }
    memo.set(Some(true), 5);
    memo.set(Some(false), ArithSettleMemo::MAX_COST + 1);
    assert_eq!(memo.get(), Some((Some(true), 5)), "too big: kept the last");
}

#[test]
fn test_pipe_simplification() {
    // Single element pipe simplifies to the element itself
    let single = Expr::pipe(vec![Expr::field("foo")]);
    assert_eq!(single, Expr::Field("foo".into()));

    // Multiple elements remain as pipe
    let multi = Expr::pipe(vec![Expr::field("foo"), Expr::field("bar")]);
    assert!(matches!(multi, Expr::Pipe(_)));
}

#[test]
fn test_comma_simplification() {
    // Single element comma simplifies to the element itself
    let single = Expr::comma(vec![Expr::field("foo")]);
    assert_eq!(single, Expr::Field("foo".into()));

    // Multiple elements remain as comma
    let multi = Expr::comma(vec![Expr::field("foo"), Expr::field("bar")]);
    assert!(matches!(multi, Expr::Comma(_)));
}

#[test]
fn test_array_construction() {
    let arr = Expr::array(Expr::iterate());
    assert!(matches!(arr, Expr::Array(_)));
}

#[test]
fn test_object_construction() {
    let obj = Expr::object(vec![
        ObjectEntry::new("name", Expr::field("name")),
        ObjectEntry::dynamic(Expr::field("key"), Expr::field("value")),
    ]);
    assert!(matches!(obj, Expr::Object(_)));
}

#[test]
fn test_literals() {
    assert_eq!(Expr::literal(Literal::null()), Expr::Literal(Literal::Null));
    assert_eq!(
        Expr::literal(Literal::bool(true)),
        Expr::Literal(Literal::Bool(true))
    );
    assert_eq!(
        Expr::literal(Literal::int(42)),
        Expr::Literal(Literal::Int(42))
    );
    assert_eq!(
        Expr::literal(Literal::string("hello")),
        Expr::Literal(Literal::String("hello".into()))
    );
}

#[test]
fn test_literal_float() {
    assert_eq!(Literal::float(2.5), Literal::Float(2.5));
}

#[test]
fn test_number_literal_carries_parsed_repr_1062() {
    assert_eq!(
        Literal::number_literal("1.500"),
        Literal::NumberLiteral(NumberRepr::Float(1.5), "1.500".to_string())
    );
    assert_eq!(
        Literal::number_literal("42"),
        Literal::NumberLiteral(NumberRepr::Int(42), "42".to_string())
    );
    assert_eq!(
        Literal::number_literal("1e2"),
        Literal::NumberLiteral(NumberRepr::Float(100.0), "1e2".to_string())
    );
}

#[test]
#[should_panic(expected = "is not a valid number")]
fn test_number_literal_panics_on_invalid_text_1062() {
    Literal::number_literal("not a number");
}

/// Rust's own `f64::from_str` accepts `"nan"`/`"inf"`/`"infinity"`, but
/// none of those are valid JSON/jq number syntax -- `number_literal`
/// must reject them too, not just gate on `parse_i64_or_f64` succeeding.
#[test]
#[should_panic(expected = "is not a valid number spelling")]
fn test_number_literal_rejects_rust_only_float_spellings_1062() {
    Literal::number_literal("nan");
}

#[test]
#[should_panic(expected = "is not a valid number spelling")]
fn test_number_literal_rejects_infinity_spelling_1062() {
    Literal::number_literal("infinity");
}

#[test]
fn test_optional_and_paren() {
    assert_eq!(
        Expr::field("x").optional(),
        Expr::Optional(Box::new(Expr::Field("x".into())))
    );
    assert_eq!(
        Expr::paren(Expr::identity()),
        Expr::Paren(Box::new(Expr::Identity))
    );
}

#[test]
fn test_recursive_descent_and_not() {
    assert_eq!(Expr::recursive_descent(), Expr::RecursiveDescent);
    assert_eq!(Expr::not(), Expr::Not);
}

#[test]
fn test_arithmetic_and_compare() {
    let one = || Expr::literal(Literal::int(1));
    let two = || Expr::literal(Literal::int(2));
    assert_eq!(
        Expr::arithmetic(ArithOp::Add, one(), two()),
        Expr::Arithmetic {
            op: ArithOp::Add,
            left: Box::new(Expr::Literal(Literal::Int(1))),
            right: Box::new(Expr::Literal(Literal::Int(2))),
            settle: ArithSettleMemo::default(),
        }
    );
    assert!(matches!(
        Expr::compare(CompareOp::Lt, one(), two()),
        Expr::Compare {
            op: CompareOp::Lt,
            ..
        }
    ));
}

#[test]
fn test_boolean_and_alternative() {
    assert!(matches!(
        Expr::and(Expr::identity(), Expr::identity()),
        Expr::And(_, _)
    ));
    assert!(matches!(
        Expr::or(Expr::identity(), Expr::identity()),
        Expr::Or(_, _)
    ));
    assert!(matches!(
        Expr::alternative(Expr::identity(), Expr::literal(Literal::int(0))),
        Expr::Alternative(_, _)
    ));
}

#[test]
fn test_if_try_error_builtin() {
    assert!(matches!(
        Expr::if_then_else(Expr::identity(), Expr::identity(), Expr::identity()),
        Expr::If { .. }
    ));
    assert!(matches!(
        Expr::try_expr(Expr::identity(), Some(Expr::identity())),
        Expr::Try { .. }
    ));
    assert!(matches!(Expr::error(None), Expr::Error(None)));
    assert_eq!(Expr::builtin(Builtin::Type), Expr::Builtin(Builtin::Type));
}

#[test]
fn test_is_identity() {
    assert!(Expr::identity().is_identity());
    assert!(!Expr::field("x").is_identity());
}

#[test]
fn test_program_from_expr() {
    let prog = Program::from_expr(Expr::identity());
    assert_eq!(prog.expr, Expr::Identity);
    assert!(prog.module.is_none());
    assert!(prog.imports.is_empty(), "{:?}", prog.imports);
    assert!(prog.includes.is_empty(), "{:?}", prog.includes);
}

/// #1371: `BoundBody` is derived state, so it must not participate in
/// either of the two things `Expr` derives around it.
///
/// **Equality** — two calls with the same definition, arguments and frame
/// count are the same call, whether or not one of them has been evaluated
/// yet. If the cache took part, a node would stop comparing equal to
/// itself the moment it ran, which would silently change what every
/// `assert_eq!` over an `Expr` in this crate means.
///
/// **`Debug`** — the rendering must not change once the body is cached
/// either. A cache that prints is the exact shape that made `assert_eq!`
/// on `{:?}` unreliable for YAML's own sequential-cursor cache, where a
/// shared index leaked its `Cell` into the formatted output.
#[test]
fn test_bound_body_is_invisible_to_eq_and_debug_1371() {
    let call = |bound| Expr::DefCall {
        def: Rc::new(FuncDefData::new(
            "f".into(),
            vec![Param::Bare("n".to_string())],
            Expr::Identity,
        )),
        args: vec![Expr::Literal(Literal::Int(1))],
        frames: 3,
        bound,
    };
    let cold = call(BoundBody::default());

    // Populate the warm side's cache before it's ever wrapped in an
    // `Expr::DefCall`, so the two stay indistinguishable without needing
    // to destructure `bound` back out of `warm` afterwards.
    let warm_bound = BoundBody::default();
    let _ = warm_bound.get_or_try_init(|| Ok::<_, ()>(Rc::new(Expr::Identity)));
    let warm = call(warm_bound);

    assert_eq!(cold, warm, "the cache must not affect equality");
    assert_eq!(
        format!("{cold:?}"),
        format!("{warm:?}"),
        "the cache must not affect Debug output"
    );
}

/// #2092 (finding #6): a second `get_or_try_init` call on an
/// already-populated `BoundBody` must return the cached value without
/// re-invoking `bind` -- confirms the early `self.0.get()` return still
/// holds after switching the populate path from `get_or_init` to `set`.
#[cfg(feature = "std")]
#[test]
fn test_bound_body_second_call_returns_cached_without_rebinding_2092() {
    let bound = BoundBody::default();
    let mut bind_calls = 0usize;
    let first = bound
        .get_or_try_init(|| {
            bind_calls += 1;
            Ok::<_, ()>(Rc::new(Expr::Identity))
        })
        .expect("first bind succeeds");
    assert_eq!(*first, Expr::Identity);
    assert_eq!(bind_calls, 1);

    let second = bound
        .get_or_try_init(|| {
            bind_calls += 1;
            Ok::<_, ()>(Rc::new(Expr::RecursiveDescent))
        })
        .expect("cached read succeeds");
    assert_eq!(
        *second,
        Expr::Identity,
        "must return the first bind's cached value, not re-bind"
    );
    assert_eq!(bind_calls, 1, "bind must not run a second time");
}

/// #3148: with no retention scope open -- a top-level call site -- the
/// first bind keeps the body for the node's lifetime (cold), as before
/// #3148, and a second use makes it hot without binding again. `std`
/// only: a `no_std` build never has a scope open and holds nothing at all
/// (see the test below).
#[cfg(feature = "std")]
#[test]
fn test_bound_body_without_scope_keeps_cold_then_hot_3148() {
    let bound = BoundBody::default();
    let mut binds = 0usize;
    let mut bind = || {
        binds += 1;
        Ok::<_, ()>(Rc::new(Expr::Identity))
    };
    let first = bound.get_or_try_init(&mut bind).unwrap();
    assert!(bound.available().is_some(), "kept with no scope open");
    assert!(!bound.is_hot(), "a first use is cold");
    let second = bound.get_or_try_init(&mut bind).unwrap();
    assert!(Rc::ptr_eq(&first, &second), "reused, not re-bound");
    assert!(bound.is_hot(), "a second use is hot");
    assert_eq!(binds, 1);
}

/// #5422: a `no_std` build has no scope stack, so the first bind frees
/// the body with the caller's last reference -- the `fib` shape, where a
/// node is reached once -- rather than keeping it for the node's
/// lifetime; the second reach binds once more and keeps the result, hot,
/// and the third reuses it.
#[cfg(not(feature = "std"))]
#[test]
fn test_bound_body_without_scope_frees_cold_then_keeps_hot_5422() {
    let bound = BoundBody::default();
    let mut binds = 0usize;
    let mut bind = || {
        binds += 1;
        Ok::<_, ()>(Rc::new(Expr::Identity))
    };
    let first = bound.get_or_try_init(&mut bind).unwrap();
    assert!(bound.available().is_none(), "a first use is not kept");
    assert!(!bound.is_hot(), "a first use is cold");
    let weak = Rc::downgrade(&first);
    drop(first);
    assert!(weak.upgrade().is_none(), "the body died with its caller");
    let second = bound.get_or_try_init(&mut bind).unwrap();
    assert!(bound.is_hot(), "a second use is hot");
    assert!(bound.available().is_some(), "a hot node keeps its body");
    let third = bound.get_or_try_init(&mut bind).unwrap();
    assert!(Rc::ptr_eq(&second, &third), "reused, not re-bound");
    assert_eq!(binds, 2);
}

/// #3148: a first bind inside a cold scope is held only until that scope
/// closes -- the `fib` shape, where a node is reached once and its body
/// must not outlive its caller -- and a later use binds once more and
/// keeps the result, hot.
#[cfg(feature = "std")]
#[test]
fn test_bound_body_held_until_cold_scope_closes_3148() {
    let bound = BoundBody::default();
    let mut binds = 0usize;
    let mut bind = || {
        binds += 1;
        Ok::<_, ()>(Rc::new(Expr::Identity))
    };
    let released = {
        let _scope = retention_scope::enter(retention_scope::Scope::Cold);
        let body = bound.get_or_try_init(&mut bind).unwrap();
        assert!(bound.available().is_some(), "held while the scope is open");
        assert!(!bound.is_hot());
        Rc::downgrade(&body)
    };
    assert!(
        bound.available().is_none(),
        "released when the scope closes"
    );
    assert_eq!(released.strong_count(), 0, "and the body is freed");
    bound.get_or_try_init(&mut bind).unwrap();
    assert_eq!(binds, 2, "a use after the scope closed binds again");
    assert!(bound.is_hot(), "and keeps the body, hot");
}

/// #3148: a node reached twice while its scope is still open (siblings
/// under `map(f)`) reuses the held body and keeps it, with no second
/// bind -- the case a keep-only-during-the-call cache would re-bind.
#[cfg(feature = "std")]
#[test]
fn test_bound_body_reused_in_open_scope_is_kept_without_rebinding_3148() {
    let bound = BoundBody::default();
    let mut binds = 0usize;
    let mut bind = || {
        binds += 1;
        Ok::<_, ()>(Rc::new(Expr::Identity))
    };
    {
        let _scope = retention_scope::enter(retention_scope::Scope::Cold);
        let first = bound.get_or_try_init(&mut bind).unwrap();
        let second = bound.get_or_try_init(&mut bind).unwrap();
        assert!(Rc::ptr_eq(&first, &second));
        assert!(bound.is_hot());
    }
    assert!(bound.available().is_some(), "kept past the scope's close");
    assert_eq!(binds, 1);
}

/// #3148: under a hot scope (the evaluation of a call reached twice) a
/// first bind is kept, hot, so a subtree evaluated repeatedly is bound
/// once rather than once per round.
#[cfg(feature = "std")]
#[test]
fn test_bound_body_first_use_under_hot_scope_is_kept_3148() {
    let bound = BoundBody::default();
    {
        let _scope = retention_scope::enter(retention_scope::Scope::Hot);
        bound
            .get_or_try_init(|| Ok::<_, ()>(Rc::new(Expr::Identity)))
            .unwrap();
    }
    assert!(bound.available().is_some());
    assert!(bound.is_hot());
}

/// #3148: a static probe shares the cache but is not a reach. Counting
/// it made the evaluation after every probe a second reach, so the whole
/// tree the probe's route evaluated once was kept (hot).
#[test]
fn test_bound_body_probe_is_not_a_reach_3148() {
    let bound = BoundBody::default();
    let mut binds = 0usize;
    let mut bind = || {
        binds += 1;
        Ok::<_, ()>(Rc::new(Expr::Identity))
    };
    let probed = bound.probe(&mut bind).unwrap();
    let _ = bound.probe(&mut bind).unwrap();
    assert!(!bound.is_hot(), "probes alone never make a node hot");
    let first = bound.get_or_try_init(&mut bind).unwrap();
    // A `no_std` build holds nothing (#5422), so a probed body is gone
    // once its caller lets go and every evaluation binds again.
    #[cfg(feature = "std")]
    assert!(
        Rc::ptr_eq(&probed, &first),
        "evaluation reuses the probed body"
    );
    assert!(
        !bound.is_hot(),
        "the evaluation after a probe is the first reach"
    );
    bound.get_or_try_init(&mut bind).unwrap();
    assert!(bound.is_hot(), "the second evaluation is");
    #[cfg(feature = "std")]
    assert_eq!(binds, 1);
    #[cfg(not(feature = "std"))]
    {
        // Two probes and two evaluations, each binding afresh.
        assert_eq!(binds, 4);
        drop(probed);
    }
}

/// #3148 review: pruning is amortised. A scope whose own entries are
/// mostly live, running a loop whose fresh nodes each die at once, used
/// to free exactly one dead entry per prune and rescan the whole list on
/// every push -- quadratic in the loop count.
#[cfg(feature = "std")]
#[test]
fn test_retention_scope_prune_is_amortised_3148() {
    let _scope = retention_scope::enter(retention_scope::Scope::Cold);
    let bind = || Ok::<_, ()>(Rc::new(Expr::Identity));
    let live: Vec<BoundBody> = (0..1_000)
        .map(|_| {
            let bound = BoundBody::default();
            bound.get_or_try_init(bind).unwrap();
            bound
        })
        .collect();
    let before = retention_scope::SCANNED.with(core::cell::Cell::get);
    for _ in 0..20_000 {
        BoundBody::default().get_or_try_init(bind).unwrap();
    }
    let scanned = retention_scope::SCANNED.with(core::cell::Cell::get) - before;
    assert!(
        scanned < 10 * 21_000,
        "prune examined {scanned} entries for 20,000 pushes"
    );
    assert!(live.iter().all(|bound| bound.available().is_some()));
}

/// #3148: a scope never keeps a body alive past its node. A node rebuilt
/// per iteration inside one long call (an `as` body's substituted copy)
/// frees its body when it drops, and the scope's list of dead entries is
/// pruned instead of growing with the iteration count.
#[cfg(feature = "std")]
#[test]
fn test_retention_scope_frees_dropped_nodes_and_prunes_3148() {
    let _scope = retention_scope::enter(retention_scope::Scope::Cold);
    let before = retention_scope::registered();
    let mut last = None;
    for _ in 0..10_000 {
        let bound = BoundBody::default();
        let body = bound
            .get_or_try_init(|| Ok::<_, ()>(Rc::new(Expr::Identity)))
            .unwrap();
        last = Some(Rc::downgrade(&body));
    }
    assert_eq!(
        last.unwrap().strong_count(),
        0,
        "a dropped node's body is freed with the scope still open"
    );
    let growth = retention_scope::registered() - before;
    assert!(
        growth <= 64,
        "dead entries must be pruned, not accumulate: {growth} registered"
    );
}

/// Same invariant as [`test_bound_body_is_invisible_to_eq_and_debug_1371`],
/// for [`FuncDefBound`] (#2094) -- and additionally covers that a
/// *depth-mismatched* cache entry is just as invisible as an empty one,
/// since `FuncDefBound` (unlike `BoundBody`) can hold a populated-but-
/// stale entry rather than only empty-or-fresh.
#[test]
fn test_func_def_bound_is_invisible_to_eq_and_debug_2094() {
    let def = |bound| Expr::FuncDef {
        name: "f".into(),
        params: Vec::new(),
        body: Box::new(Expr::Identity),
        then: Box::new(Expr::Identity),
        bound,
    };
    let cold = def(FuncDefBound::default());

    let warm_bound = FuncDefBound::default();
    let _ = warm_bound.get_or_init_at(0, || Rc::new(Expr::Identity));
    let warm = def(warm_bound);

    let stale_bound = FuncDefBound::default();
    let _ = stale_bound.get_or_init_at(99, || Rc::new(Expr::Identity));
    let stale = def(stale_bound);

    for (label, other) in [("warm", &warm), ("stale", &stale)] {
        assert_eq!(cold, *other, "the cache must not affect equality ({label})");
        assert_eq!(
            format!("{cold:?}"),
            format!("{other:?}"),
            "the cache must not affect Debug output ({label})"
        );
    }
}

/// #8394: bit-packed `PipeFlags` keeps every flag independent, inherits settled `false`s
/// (and never `true`s) onto tail copies/views, and resets on clone or `make_mut`.
#[test]
fn pipe_flags_packed_memos_stay_independent_and_inherit_false_8394() {
    let mut pipe = PipeStages::from(vec![Expr::Identity; 4]);
    // Settling each new flag to `true` must not leak into any other slot.
    assert!(pipe.holds_retrying_pattern_bind_or_init(|_| true));
    assert!(pipe.holds_retrying_pattern_bind_or_init(|_| unreachable!("memoized")));
    assert!(!pipe.holds_var_or_init(|_| false));
    assert!(!pipe.rest_streams_before_last_or_init(|_| false));
    assert!(pipe.rest_streams_or_init(|_| true));
    assert!(pipe.rest_streams_or_init(|_| unreachable!("memoized")));
    // Independent from the earlier slots.
    assert!(!pipe.needs_path_context_or_init(|_| false));
    assert!(pipe.holds_bind_or_init(|_| true));
    // A tail copy inherits settled `false`s and leaves `true`s unset.
    let copy = pipe.tail_copy(1, |_| 0, |_| 0);
    assert!(!copy.holds_var_or_init(|_| unreachable!("inherited false")));
    assert!(!copy.rest_streams_before_last_or_init(|_| unreachable!("inherited false")));
    assert!(!copy.needs_path_context_or_init(|_| unreachable!("inherited false")));
    assert!(
        !copy.holds_retrying_pattern_bind_or_init(|_| false),
        "true is not inherited"
    );
    assert!(
        !copy.rest_streams_or_init(|_| false),
        "true is not inherited"
    );
    // Clone and `make_mut` start fresh.
    let cloned = pipe.clone();
    assert!(!cloned.holds_retrying_pattern_bind_or_init(|_| false));
    assert!(cloned.holds_var_or_init(|_| true));
    pipe.make_mut().push(Expr::Identity);
    assert!(!pipe.holds_retrying_pattern_bind_or_init(|_| false));
    assert!(pipe.rest_streams_before_last_or_init(|_| true));
}
