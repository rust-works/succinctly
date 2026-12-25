use super::batch_stats_7267::Fold;
use super::*;
use crate::jq::parse;
use crate::json::light::{JsonIndex, StandardJson};

type Doc<'a> = StandardJson<'a, Vec<u64>>;
type Cursor<'a> = <Doc<'a> as DocumentValue>::Cursor;

/// The cursors of a test document's elements.
fn cursors(json: &[u8]) -> Vec<Cursor<'static>> {
    // The document and its index have to outlive the cursors, so both are leaked.
    let json: &'static [u8] = Box::leak(json.to_vec().into_boxed_slice());
    let index: &'static JsonIndex = Box::leak(Box::new(JsonIndex::build(json)));
    let root = index.root(json);
    let GenericResult::ManyCursor(cs) =
        eval_single::<JqSemantics, _>(&parse(".[]").unwrap(), root.value(), false, Some(root))
    else {
        panic!("expected the elements' cursors") // patchcov: coverage tolerate-line reason="the failure message of the pattern above, unreachable in a passing suite (#7267)"
    };
    cs
}

/// `fold_pipe_stages`' `ManyCursor` arm as it was before #7267, verbatim but for taking the
/// elements' results from `eval`: the reference every test below compares against.
fn main_fold<I: ExactSizeIterator>(
    elements: I,
    mut eval: impl FnMut(I::Item) -> GenericResult<Doc<'static>>,
) -> GenericResult<Doc<'static>> {
    type S = JqSemantics;
    let mut per_element = vec_with_capacity(elements.len());
    for element in elements {
        match eval(element) {
            GenericResult::Error(e) => {
                return match flatten_generic_results::<_, S>(per_element) {
                    Ok(prefix) => partial_generic(prefix, Control::Error(e)),
                    Err(Control::Error(earlier)) => GenericResult::Error(earlier),
                    Err(Control::Break(label)) => GenericResult::Break(label),
                    Err(Control::Halt(code)) => GenericResult::Halt(code),
                };
            }
            GenericResult::Break(label) => {
                return match flatten_generic_results::<_, S>(per_element) {
                    Ok(prefix) => partial_generic(prefix, Control::Break(label)),
                    Err(Control::Error(earlier)) => GenericResult::Error(earlier),
                    Err(Control::Break(earlier_label)) => GenericResult::Break(earlier_label),
                    Err(Control::Halt(code)) => GenericResult::Halt(code),
                };
            }
            GenericResult::Halt(code) => {
                return match flatten_generic_results::<_, S>(per_element) {
                    Ok(prefix) => partial_generic(prefix, Control::Halt(code)),
                    Err(Control::Error(earlier)) => GenericResult::Error(earlier),
                    Err(Control::Break(label)) => GenericResult::Break(label),
                    Err(Control::Halt(earlier_code)) => GenericResult::Halt(earlier_code),
                };
            }
            GenericResult::Partial(vs, control) => {
                return match flatten_generic_results::<_, S>(per_element) {
                    Ok(mut prefix) => {
                        prefix.extend(vs);
                        partial_generic(prefix, control)
                    }
                    Err(Control::Error(earlier)) => GenericResult::Error(earlier),
                    Err(Control::Break(label)) => GenericResult::Break(label),
                    Err(Control::Halt(code)) => GenericResult::Halt(code),
                };
            }
            obj @ GenericResult::LazyObject(_) => {
                per_element.push(obj.materialize_lazy::<S>());
            }
            other => per_element.push(other),
        }
    }
    let all_cursor_or_empty = per_element.iter().all(|r| {
        matches!(
            r,
            GenericResult::OneCursor(_) | GenericResult::ManyCursor(_) | GenericResult::None
        )
    });
    if all_cursor_or_empty {
        let mut cursors = vec_with_capacity(per_element.len());
        for r in per_element {
            match r {
                GenericResult::OneCursor(c) => cursors.push(c),
                GenericResult::ManyCursor(cs) => cursors.extend(cs),
                _ => {}
            }
        }
        if cursors.is_empty() {
            GenericResult::None
        } else {
            GenericResult::ManyCursor(cursors)
        }
    } else {
        match flatten_generic_results::<_, S>(per_element) {
            Ok(results) if results.is_empty() => GenericResult::None,
            Ok(results) => GenericResult::ManyOwned(results),
            Err(Control::Error(e)) => GenericResult::Error(e),
            Err(Control::Break(label)) => GenericResult::Break(label),
            Err(Control::Halt(code)) => GenericResult::Halt(code),
        }
    }
}

fn fold<I: ExactSizeIterator>(
    elements: I,
    eval: impl FnMut(I::Item) -> GenericResult<Doc<'static>>,
) -> GenericResult<Doc<'static>> {
    fold_cursor_elements::<JqSemantics, _, I::Item>(elements.collect(), eval)
}

// #7412: a JSON document's cursor has a value's layout, so a fold over its elements writes
// its values over the cursors already read instead of holding both. A cursor or value that
// grows past the other's size would lose that silently; this fails the test build instead.
const _: () = assert!(ElementRun::<Cursor<'static>, OwnedValue>::IN_PLACE);

/// #7412: the vector a moved fold over a document's elements hands on is the cursors' own.
#[test]
fn a_moved_fold_hands_on_the_cursors_buffer_7412() {
    // A power of two, so the cursors' vector has no slack for the fold to give back.
    let n = 4 * COMPUTED_RUN_MIN;
    let doc = format!("[{}]", vec!["1"; n].join(","));
    let cs = cursors(doc.as_bytes());
    assert_eq!(cs.capacity(), n);
    let at = cs.as_ptr() as usize;
    let GenericResult::ManyOwned(values) =
        fold_cursor_elements::<JqSemantics, Doc<'static>, _>(cs, |_| {
            GenericResult::Owned(OwnedValue::Int(2))
        })
    else {
        panic!("expected the computed values") // patchcov: coverage tolerate-line reason="the failure message of the pattern above, unreachable in a passing suite (#7412)"
    };
    assert_eq!(values.as_ptr() as usize, at);
    assert_eq!(values.len(), n);
    assert!(values.iter().all(|v| matches!(v, OwnedValue::Int(2))));
}

fn capacity(r: &GenericResult<Doc<'static>>) -> Option<usize> {
    match r {
        GenericResult::ManyOwned(v) => Some(v.capacity()),
        _ => None,
    }
}

/// One element's result, as a recipe: results are not `Clone`, and each test builds the same
/// sequence twice.
#[derive(Clone, Copy, Debug)]
enum Kind {
    Nothing,
    Value(i64),
    Cursor(usize),
    /// An inner generator's computed values.
    Values(usize),
    /// An inner generator's cursors.
    Cursors(usize),
    Fail,
}

fn build(kind: Kind, cs: &[Cursor<'static>]) -> GenericResult<Doc<'static>> {
    match kind {
        Kind::Nothing => GenericResult::None,
        Kind::Value(i) => GenericResult::Owned(OwnedValue::Int(i)),
        Kind::Cursor(i) => GenericResult::OneCursor(cs[i % cs.len()]),
        Kind::Values(n) => GenericResult::ManyOwned((0..n as i64).map(OwnedValue::Int).collect()),
        Kind::Cursors(n) => GenericResult::ManyCursor(cs[..n % cs.len()].to_vec()),
        Kind::Fail => GenericResult::Error(EvalError::new("x")),
    }
}

/// Random sequences of every kind of result, short and long, some led by a long computed run:
/// the result is main's (`Debug`-equal, a stop included); a fold that never moved to
/// moving hands on exactly main's capacity, and one that did hands on no more
/// than `slack_allowed` over its values.
#[test]
fn folds_give_mains_results_and_capacity_7267() {
    use rand::{RngExt, SeedableRng};
    let cs = cursors(br#"["a",{"b":1},[2,3],4,"e"]"#);
    let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(7267);
    let (mut moved, mut stayed) = (0, 0);
    for case in 0..3000 {
        let lead = if rng.random_bool(0.4) {
            rng.random_range(0..300)
        } else {
            0
        };
        let tail = if rng.random_bool(0.2) { 200 } else { 12 };
        let len = lead + rng.random_range(0..tail);
        let kinds: Vec<Kind> = (0..len)
            .map(
                |i| match rng.random_range(0..if i < lead { 4 } else { 16 }) {
                    0 => Kind::Nothing,
                    1..=3 => Kind::Value(i as i64),
                    4..=6 => Kind::Nothing,
                    7..=8 => Kind::Value(-(i as i64)),
                    9 | 10 => Kind::Cursor(i),
                    11 => Kind::Values(i % 4),
                    12 => Kind::Cursors(i),
                    13 if rng.random_bool(0.3) => Kind::Fail,
                    _ => Kind::Value(i as i64),
                },
            )
            .collect();
        let want = main_fold(kinds.iter().copied(), |k| build(k, &cs));
        let _ = batch_stats_7267::take();
        let got = fold(kinds.iter().copied(), |k| build(k, &cs));
        let stats = batch_stats_7267::take();
        assert_eq!(
            format!("{got:?}"),
            format!("{want:?}"),
            "case {case}: {kinds:?}"
        );
        let bounded = matches!(stats.folds[..], [Fold::Values { .. }]) || !stats.leading.is_empty();
        if stats.folds.is_empty() {
            stayed += 1;
        } else {
            moved += 1;
        }
        if !bounded {
            assert_eq!(capacity(&got), capacity(&want), "case {case}: {kinds:?}");
        } else if let GenericResult::ManyOwned(v) = &got {
            assert!(
                v.capacity() <= v.len() + slack_allowed(v.len()),
                "case {case}: {} values in {}",
                v.len(),
                v.capacity()
            );
        }
    }
    assert!(
        moved > 400 && stayed > 1000,
        "{moved} moved, {stayed} stayed"
    );
}

/// `k` computed values and then a cursor, the shape whose short runs once handed on up to
/// twice main's capacity: for every `k` the fold hands on main's capacity when it stays main's
/// fold, and no more than main's, nor more than `slack_allowed` over its values, when it moves.
#[test]
fn k_values_then_a_cursor_hand_on_no_more_than_main_7267() {
    let expr = parse(r#"if type == "number" then . + 1 else . end"#).unwrap();
    for k in (1..=70).chain([100, 126, 127, 128, 129, 1000]) {
        let doc = format!(
            "[{}\"s\"]",
            (1..=k).map(|i| format!("{i},")).collect::<String>()
        );
        let cs = cursors(doc.as_bytes());
        let eval =
            |c: Cursor<'static>| eval_single::<JqSemantics, _>(&expr, c.value(), false, Some(c));
        let want = main_fold(cs.clone().into_iter(), eval);
        let _ = batch_stats_7267::take();
        let got = fold(cs.into_iter(), eval);
        let moved = !batch_stats_7267::take().folds.is_empty();
        assert_eq!(moved, k >= 2 * COMPUTED_RUN_MIN - 1, "k = {k}");
        assert_eq!(format!("{got:?}"), format!("{want:?}"), "k = {k}");
        let (Some(got_cap), Some(want_cap)) = (capacity(&got), capacity(&want)) else {
            panic!("expected values for k = {k}") // patchcov: coverage tolerate-line reason="the failure message of the pattern above, unreachable in a passing suite (#7267)"
        };
        let len = k + 1;
        // A fold too short to move is main's fold.
        if !moved {
            assert_eq!(got_cap, want_cap, "k = {k}");
        } else {
            assert!(
                got_cap <= want_cap && got_cap <= len + slack_allowed(len),
                "k = {k}: {got_cap} against main's {want_cap}"
            );
        }
    }
}

/// A fold that moves with few values (the rest of its first elements yield nothing) and meets
/// a cursor while its run is still no longer than `COMPUTED_RUN_MIN`: the run goes back as the
/// `Owned` entries main pushed, not as a prefix, so the fold hands on main's result and
/// capacity.
#[test]
fn a_short_moved_run_goes_back_as_mains_entries_7267() {
    let cs = cursors(br#"["a",{"b":1},[2,3],4,"e"]"#);
    for values in [0, 1, 5, 32, 63, 64] {
        let mut kinds: Vec<Kind> = (0..COMPUTED_RUN_MIN)
            .map(|i| {
                if i < values {
                    Kind::Value(i as i64)
                } else {
                    Kind::Nothing
                }
            })
            .collect();
        kinds.extend((0..COMPUTED_RUN_MIN).map(|_| Kind::Nothing));
        kinds.push(Kind::Cursor(0));
        kinds.extend((1..4).map(|i| Kind::Value(-i)));
        let want = main_fold(kinds.iter().copied(), |k| build(k, &cs));
        let _ = batch_stats_7267::take();
        let got = fold(kinds.iter().copied(), |k| build(k, &cs));
        let stats = batch_stats_7267::take();
        assert!(
            stats.leading.is_empty(),
            "{values} values went back as a prefix"
        );
        assert_eq!(format!("{got:?}"), format!("{want:?}"), "{values} values");
        assert_eq!(capacity(&got), capacity(&want), "{values} values");
    }
}

/// Real per-element results, lazy objects among them (built as they arrive, one that fails to
/// build kept as the entry it is), in folds short enough to stay main's and long enough to
/// move, before and after the move: every result is main's.
#[test]
fn real_results_and_lazy_objects_match_main_7267() {
    let lazy = core::cell::Cell::new(0);
    let arrays = |n: usize| (0..n).map(|i| format!("[{i}]")).collect::<Vec<_>>();
    let long = |at: usize, insert: &str| {
        let mut v = arrays(80);
        v.insert(at, insert.to_string());
        format!("[{}]", v.join(","))
    };
    let numbers = (0..80).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let cases: Vec<(String, &str)> = vec![
        ("[[1],[2],{}]".into(), "{a: .}"),
        (
            r#"["s",[1],[2]]"#.into(),
            r#"if type == "string" then . else {a: .} end"#,
        ),
        ("[[tru]]".into(), "{a: .}"),
        ("[[1],[2],[tru],[3]]".into(), "{a: .}"),
        (format!("[{}]", arrays(80).join(",")), "{a: .}"),
        (long(70, "[tru]"), "{a: .}"),
        (long(10, "[tru]"), "{a: .}"),
        (
            long(70, r#""s""#),
            r#"if type == "string" then . else {a: .} end"#,
        ),
        (
            format!("[{numbers}]"),
            r#"if . == 70 then error("e") else . end"#,
        ),
        (
            format!("[{numbers}]"),
            r#"if . == 30 then error("e") else . end"#,
        ),
        (
            format!("[{numbers}]"),
            "if . % 3 == 0 then empty else . + 1 end",
        ),
        (
            format!("[{numbers}]"),
            "if . == 75 then [., .] | .[] else . end",
        ),
    ];
    for (doc, rest) in &cases {
        let cs = cursors(doc.as_bytes());
        let expr = parse(rest).unwrap();
        let eval = |c: Cursor<'static>| {
            let r = eval_single::<JqSemantics, _>(&expr, c.value(), false, Some(c));
            lazy.set(lazy.get() + usize::from(matches!(r, GenericResult::LazyObject(_))));
            r
        };
        let want = main_fold(cs.clone().into_iter(), eval);
        let got = fold(cs.into_iter(), eval);
        assert_eq!(format!("{got:?}"), format!("{want:?}"), "{rest} over {doc}");
        if doc.contains("tru") {
            assert!(matches!(got, GenericResult::Error(_)), "{got:?}");
        }
    }
    assert!(lazy.get() > 200, "{} lazy objects", lazy.get());
}

/// A one-value-per-element map allocates its vector once, at its final size, and hands it on
/// without a copy.
#[test]
fn computed_values_fill_one_vector_of_the_final_size_7267() {
    let kinds: Vec<Kind> = (0..1000).map(Kind::Value).collect();
    let _ = batch_stats_7267::take();
    let GenericResult::ManyOwned(values) = fold(kinds.iter().copied(), |k| build(k, &[])) else {
        panic!("expected the values") // patchcov: coverage tolerate-line reason="the failure message of the pattern above, unreachable in a passing suite (#7267)"
    };
    assert_eq!((values.len(), values.capacity()), (1000, 1000));
    assert_eq!(values, (0..1000).map(OwnedValue::Int).collect::<Vec<_>>());
    assert_eq!(batch_stats_7267::take().copied, 0);
}

/// One element of a generated document, and what the leaf filter below makes of it.
#[derive(Clone)]
enum Gen {
    /// `null`: no value (`empty`).
    Nothing,
    /// A number: one computed value (`. + 1`) when the select keeps it (below 2).
    Num(i64),
    /// A string: the element's own cursor (`.`).
    Str(String),
    /// `{"m": [..]}`: one lazy result (`.m | map(. + 1)`).
    Lazy(Vec<i64>),
    /// An array one level up: an inner generator over its elements (`.[] | ...`).
    Arr(Vec<Self>),
}

fn gen_json(g: &Gen) -> String {
    match g {
        Gen::Nothing => "null".into(),
        Gen::Num(n) => n.to_string(),
        Gen::Str(s) => format!("\"{s}\""),
        Gen::Lazy(ns) => format!(
            r#"{{"m":[{}]}}"#,
            ns.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
        ),
        Gen::Arr(gs) => format!(
            "[{}]",
            gs.iter().map(gen_json).collect::<Vec<_>>().join(",")
        ),
    }
}

const LEAF: &str = r#"select(type != "number" or . < 2) | if type == "null" then empty elif type == "number" then . + 1 elif type == "string" then . else (.m | map(. + 1)) end"#;

/// The naive reference: the leaves in document order, through the select and the leaf.
fn reference(g: &Gen, out: &mut Vec<String>) {
    match g {
        Gen::Nothing => {}
        Gen::Num(n) if *n >= 2 => {}
        Gen::Num(n) => out.push((n + 1).to_string()),
        Gen::Str(s) => out.push(format!("\"{s}\"")),
        Gen::Lazy(ns) => out.push(format!(
            "[{}]",
            ns.iter()
                .map(|n| (n + 1).to_string())
                .collect::<Vec<_>>()
                .join(",")
        )),
        Gen::Arr(gs) => {
            for inner in gs {
                reference(inner, out);
            }
        }
    }
}

/// `n` elements `depth` levels up from the leaves: arrays of arrays down to a leaf level.
/// Some leaf arrays hold numbers only and so end in computed values; some lead with numbers
/// and then mix every result kind, so they move and then go back to the batch; the others
/// mix from the start. Half of them keep almost nothing (`k << n`), the shape that once
/// handed on a vector allocated for every element; the others keep most of their values.
fn gen(rng: &mut rand_chacha::ChaCha8Rng, depth: usize, n: usize) -> Vec<Gen> {
    use rand::RngExt;
    if depth > 1 {
        let inner = if depth == 2 { 300 } else { 30 };
        return (0..n)
            .map(|_| {
                let len = rng.random_range(0..inner);
                Gen::Arr(gen(rng, depth - 1, len))
            })
            .collect();
    }
    let sparse = rng.random_bool(0.5);
    let numbers_until = match rng.random_range(0..3) {
        0 => n,
        1 => rng.random_range(0..=n),
        _ => 0,
    };
    (0..n)
        .map(|i| match rng.random_range(0..12) {
            0 => Gen::Nothing,
            1 if i >= numbers_until => Gen::Str(format!("s{i}")),
            2 if i >= numbers_until => Gen::Lazy((0..rng.random_range(0..4)).collect()),
            _ if sparse && i % 50 > 1 => Gen::Num(5 + i as i64),
            _ => Gen::Num(rng.random_range(0..2)),
        })
        .collect()
}

/// The invariant, over random mixes of every result kind at nesting depths 1-3: the real
/// fold yields the reference's values in its order. A fold that moved and ended in computed
/// values reserved at most one slot per element and hands on at most `slack_allowed` over its
/// values (fails without that release, the `1cbb5dcde` shape); one that went back to the
/// batch keeps main's batch, a leading vector exactly its size (fails without the shrink),
/// no other vector of values sized ahead of its values (fails on the first version's policy,
/// `ae55f31b6`, which sized a run for every element left at each computed stretch), and
/// hands on at most `slack_allowed` over its values (fails without the release after the
/// flatten); and the folds' own shrinks copy each value at most once.
#[test]
fn folds_hand_on_tight_vectors_and_copy_linearly_7267() {
    use rand::{RngExt, SeedableRng};
    let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(7267);
    let (mut released, mut went_back, mut inner_folds, mut in_place_folds) = (0, 0, 0, 0);
    for case in 0..40 {
        let depth = 1 + case % 3;
        let n = rng.random_range(1..if depth == 1 { 600 } else { 40 });
        let elements = gen(&mut rng, depth, n);
        let doc = format!(
            "[{}]",
            elements.iter().map(gen_json).collect::<Vec<_>>().join(",")
        );
        let mut want = Vec::new();
        for g in &elements {
            reference(g, &mut want);
        }
        let program = format!("[{} | {LEAF}]", vec![".[]"; depth].join(" | "));
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _ = batch_stats_7267::take();
        let got = eval_single::<JqSemantics, _>(
            &parse(&program).unwrap(),
            root.value(),
            false,
            Some(root),
        )
        .collect_owned::<JqSemantics>()
        .unwrap();
        let stats = batch_stats_7267::take();
        assert_eq!(got.len(), 1, "{program}");
        assert_eq!(
            got[0].to_json(),
            format!("[{}]", want.join(",")),
            "case {case}: {program}"
        );
        let mut produced = 0;
        for fold in &stats.folds {
            match *fold {
                Fold::Values {
                    elements,
                    reserved,
                    in_place,
                    len,
                    capacity,
                } => {
                    produced += len;
                    // #7412: in place the vector is the elements' own buffer, which the fold
                    // did not reserve; it holds every element, so it is at least that long.
                    if in_place {
                        in_place_folds += 1;
                        assert!(reserved >= elements, "case {case}: {fold:?}");
                    } else {
                        assert!(reserved <= elements, "case {case}: {fold:?}");
                    }
                    assert!(
                        capacity <= len + slack_allowed(len),
                        "case {case}: {fold:?}"
                    );
                    released += usize::from(reserved > len + slack_allowed(len));
                }
                Fold::Entries {
                    elements,
                    batch,
                    ref runs,
                } => {
                    went_back += 1;
                    assert!(batch <= elements, "case {case}: {fold:?}");
                    for &(len, capacity) in runs {
                        assert!(
                            capacity <= len + len.max(slack_allowed(len)),
                            "case {case}: {fold:?}"
                        );
                    }
                }
            }
        }
        for &(len, capacity, elements) in &stats.leading {
            assert!(
                len <= capacity && capacity <= elements,
                "case {case}: kept run {len} in {capacity} for {elements} elements"
            );
        }
        for &(len, capacity) in &stats.released {
            produced += len;
            assert!(
                capacity <= len + slack_allowed(len),
                "case {case}: handed on {len} in {capacity}"
            );
        }
        assert!(stats.copied <= produced, "case {case}: {stats:?}");
        if depth > 1 {
            inner_folds += stats.folds.len().saturating_sub(1);
        }
    }
    // The generated documents really reached the nested folds, the release, and the way back.
    assert!(inner_folds > 30, "{inner_folds} inner folds moved");
    assert!(released > 10, "{released} folds gave slack back");
    assert!(went_back > 10, "{went_back} folds went back to the batch");
    // A JSON cursor is a value's size, so the folds over the elements wrote in place (#7412).
    assert!(in_place_folds > 10, "{in_place_folds} folds wrote in place");
}
