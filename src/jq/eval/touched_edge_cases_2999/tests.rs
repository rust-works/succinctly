use super::*;
use crate::jq::{parse, parse_with_mode_and_extensions, ParserMode};
use crate::json::JsonIndex;

fn one_json<S: EvalSemantics>(json: &[u8], expr: &Expr) -> String {
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    match eval_full::<Vec<u64>, S>(expr, cursor) {
        QueryResult::Owned(v) => v.to_json(),
        QueryResult::One(v) => to_owned::<S, _>(&v).unwrap().to_json(), // patchcov: coverage tolerate-line reason="every pinned filter below yields an owned value; kept so a cursor answer still renders rather than panics (#2999)"
        other => panic!("unexpected result: {other:?}"), // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- the failure message for the assertions this helper serves (#2999)"
    }
}

fn jq_json(json: &[u8], filter: &str) -> String {
    one_json::<JqSemantics>(json, &parse(filter).unwrap())
}

fn yq_json(json: &[u8], filter: &str) -> String {
    let expr = parse_with_mode_and_extensions(filter, ParserMode::Yq, true).unwrap();
    one_json::<YqSemantics>(json, &expr)
}

#[test]
fn empty_combinations_and_transposes() {
    assert_eq!(jq_json(b"[]", "combinations"), "[]");
    assert_eq!(jq_json(b"[1,2]", "[combinations(0)]"), "[[]]");
    assert_eq!(jq_json(b"[]", "transpose"), "[]");
    assert_eq!(jq_json(b"[[],[]]", "transpose"), "[]");
}

#[test]
fn getpath_through_a_slice_descriptor() {
    assert_eq!(
        jq_json(b"[1,2]", r#"getpath([{"start":0,"end":1}])"#),
        "[1]"
    );
    assert_eq!(
        jq_json(b"[1,[2]]", r#"getpath([{"start":1,"end":2}, 0])"#),
        "[2]"
    );
}

/// The resolver's per-component step looks through a `?` wrapper: `.b?`
/// takes `.b`'s own step. Since #3191 promotes a bound scalar, the CLI
/// rows that used to reach this arm are answered by identity before the
/// anchor is consulted, so the arm is pinned directly.
#[test]
fn anchor_component_step_looks_through_an_optional_component() {
    let doc = OwnedValue::object_from([("b".to_string(), OwnedValue::Int(1))]);
    let field = Expr::Optional(Box::new(Expr::Field("b".to_string())));
    let (child, step) = anchor_component_step(&doc, &field).unwrap();
    assert_eq!(child, &OwnedValue::Int(1));
    assert_eq!(step, OwnedValue::string("b"));
    // A missing key still declines, `?` or not.
    let missing = Expr::Optional(Box::new(Expr::Field("z".to_string())));
    assert!(anchor_component_step(&doc, &missing).is_none());
}

/// #3464: two spellings of one position agree, two positions do not.
/// Pinned directly because most of the CLI rows are answered by the
/// value rule before position is consulted.
#[test]
#[cfg(feature = "std")]
fn same_frame_position_folds_spellings_of_one_node() {
    let field = |n: &str| Expr::Field(n.to_string());
    let index = |idx: i64, key: Option<NumberKey>| Expr::Index { idx, key };
    let slice = |start: Option<i64>, end: Option<i64>| Expr::Slice {
        start,
        end,
        start_key: None,
        end_key: None,
    };
    let chain = |parts: Vec<Expr>| PathPrefix::from_components(parts);
    let same = |invocation: u64, a: Vec<Expr>, b: Vec<Expr>| {
        same_frame_position(invocation, &chain(a), &chain(b))
    };
    let items =
        |n: usize| OwnedValue::array_from((0..n).map(|i| OwnedValue::Int(i as i64)).collect());
    let root = OwnedValue::object_from([
        ("x".to_string(), items(2)),
        ("s".to_string(), OwnedValue::string("ab")),
        ("e".to_string(), items(0)),
    ]);
    let invocation = u64::MAX - 3464;
    let _guard = invocation_roots::push(invocation, root);

    // Structural equality, and a `?` wrapper, need no root at all.
    let opt = |e: Expr| Expr::Optional(Box::new(e));
    assert!(same(0, vec![field("x")], vec![field("x")]));
    assert!(same(0, vec![opt(field("x"))], vec![field("x")]));
    assert!(same(0, vec![opt(opt(field("x")))], vec![field("x")]));
    assert!(!same(0, vec![field("x")], vec![field("s")]));
    assert!(!same(0, vec![field("x")], vec![field("x"), index(0, None)]));
    // An index ignores the spelling it reports itself by.
    let key = Some(NumberKey::Float(1.0));
    assert!(same(
        0,
        vec![field("x"), index(1, key)],
        vec![field("x"), index(1, None)]
    ));
    assert!(!same(
        0,
        vec![field("x"), index(1, None)],
        vec![field("x"), index(0, None)]
    ));

    // A negative index folds against the array, and only when it is in range.
    assert!(same(
        invocation,
        vec![field("x"), index(-1, None)],
        vec![field("x"), index(1, None)]
    ));
    assert!(same(
        invocation,
        vec![field("x"), opt(index(-2, None))],
        vec![field("x"), index(0, None)]
    ));
    assert!(!same(
        invocation,
        vec![field("x"), index(-2, None)],
        vec![field("x"), index(1, None)]
    ));
    assert!(!same(
        invocation,
        vec![field("x"), index(-3, None)],
        vec![field("x"), index(-4, None)]
    ));
    // ...and not against a container that is not an array, or a root that is not recorded.
    assert!(!same(
        invocation,
        vec![field("s"), index(-1, None)],
        vec![field("s"), index(1, None)]
    ));
    assert!(!same(
        0,
        vec![field("x"), index(-1, None)],
        vec![field("x"), index(1, None)]
    ));

    // A slice agrees with another spelling of the same non-empty range,
    // never with an index or with a different or empty range.
    assert!(same(
        invocation,
        vec![field("x"), slice(Some(-1), None)],
        vec![field("x"), slice(Some(1), None)]
    ));
    assert!(same(
        invocation,
        vec![field("x"), slice(Some(-2), Some(-1))],
        vec![field("x"), slice(Some(0), Some(1))]
    ));
    assert!(!same(
        invocation,
        vec![field("x"), slice(Some(1), None)],
        vec![field("x"), slice(Some(0), None)]
    ));
    assert!(!same(
        invocation,
        vec![field("x"), slice(Some(5), None)],
        vec![field("x"), slice(Some(6), None)]
    ));
    assert!(!same(
        invocation,
        vec![field("x"), slice(Some(1), None)],
        vec![field("x"), index(1, None)]
    ));
    assert!(!same(
        invocation,
        vec![field("s"), slice(Some(-1), None)],
        vec![field("s"), slice(Some(1), None)]
    ));
    // Below a slice the walk stands on the array's own elements.
    let nested = OwnedValue::object_from([(
        "z".to_string(),
        OwnedValue::array_from(vec![items(2), items(2)]),
    )]);
    let nested_invocation = invocation - 1;
    let _nested_guard = invocation_roots::push(nested_invocation, nested);
    assert!(same(
        nested_invocation,
        vec![
            field("z"),
            slice(Some(0), Some(1)),
            index(0, None),
            index(1, None)
        ],
        vec![
            field("z"),
            slice(Some(-2), Some(-1)),
            index(0, None),
            index(-1, None)
        ],
    ));
    assert!(!same(
        nested_invocation,
        vec![
            field("z"),
            slice(Some(0), Some(1)),
            index(0, None),
            index(1, None)
        ],
        vec![
            field("z"),
            slice(Some(-2), Some(-1)),
            index(0, None),
            index(0, None)
        ],
    ));
    // The same out-of-range index is one (null) step, not a mismatch.
    assert!(same(
        invocation,
        vec![field("x"), index(7, None), index(-1, None)],
        vec![field("x"), index(7, None), index(-1, None)],
    ));
    assert!(same(
        invocation,
        vec![field("x"), index(7, None), field("k"), index(-1, None)],
        vec![field("x"), index(7, None), field("k"), index(-1, None)],
    ));
    // #5103: a slice spanning the whole of a non-empty array is folded onto its container (jq's slice
    // shares the buffer), and so is one of a whole slice; a partial one is not.
    assert!(same(
        invocation,
        vec![field("x"), slice(Some(0), None)],
        vec![field("x")]
    ));
    assert!(same(
        invocation,
        vec![field("x")],
        vec![field("x"), slice(Some(-9), Some(2)), slice(Some(0), None)]
    ));
    assert!(!same(
        invocation,
        vec![field("x"), slice(Some(1), None)],
        vec![field("x")]
    ));
    // The slice of an empty array is a fresh `[]` in jq, never its container (#3494).
    assert!(!same(
        invocation,
        vec![field("e"), slice(Some(0), None)],
        vec![field("e")]
    ));
}

/// #5095: [`positions_provably_distinct`] answers `true` only where two positions cannot be one node --
/// a different key or in-range slot, or an ancestor -- and `false` for every pair `!same_frame_position`
/// would also answer `true` without proof: a slice against its container, a negative index with no root to
/// resolve it, another kind of step, or a key against an index.
#[test]
#[cfg(feature = "std")]
fn positions_provably_distinct_needs_a_proof_5095() {
    let field = |n: &str| Expr::Field(n.to_string());
    let index = |idx: i64| Expr::Index { idx, key: None };
    let full = Expr::Slice {
        start: Some(0),
        end: None,
        start_key: None,
        end_key: None,
    };
    let chain = |parts: Vec<Expr>| PathPrefix::from_components(parts);
    let distinct = |invocation: u64, a: Vec<Expr>, b: Vec<Expr>| {
        positions_provably_distinct(invocation, &chain(a), &chain(b))
    };
    let root = OwnedValue::object_from([(
        "x".to_string(),
        OwnedValue::array_from(vec![OwnedValue::Int(0), OwnedValue::Int(1)]),
    )]);
    let invocation = u64::MAX - 5095;
    let _guard = invocation_roots::push(invocation, root);

    assert!(distinct(0, vec![field("a")], vec![field("b")]));
    assert!(!distinct(0, vec![field("a")], vec![field("a")]));
    // An ancestor is another node; a full slice of the same array is not provably one.
    assert!(distinct(0, vec![field("a")], vec![field("a"), field("b")]));
    assert!(!distinct(
        0,
        vec![field("x"), full.clone()],
        vec![field("x")]
    ));
    assert!(!distinct(
        0,
        vec![field("x"), full, index(0)],
        vec![field("x"), index(0)]
    ));
    // Two non-negative slots differ without a root; a negative one needs the array.
    assert!(distinct(
        0,
        vec![field("x"), index(0)],
        vec![field("x"), index(1)]
    ));
    assert!(!distinct(
        0,
        vec![field("x"), index(-1)],
        vec![field("x"), index(0)]
    ));
    assert!(distinct(
        invocation,
        vec![field("x"), index(-1)],
        vec![field("x"), index(0)]
    ));
    assert!(!distinct(
        invocation,
        vec![field("x"), index(-1)],
        vec![field("x"), index(1)]
    ));
    assert!(!distinct(0, vec![field("x")], vec![index(0)]));
}

/// #5103: jq's slice is a view of the array's buffer unless its offset passes 65,535 (then a copy) or its range is
/// empty (then a new `[]`). A whole-range slice of a non-empty array is that array's node, a copy is a new array on
/// every evaluation (so a pair spelled alike is undecided: one evaluation or two), and an empty range's `[]` is no
/// node of the document. Captured against jq 1.7.1 on a 70,003-array.
#[test]
#[cfg(feature = "std")]
fn slice_identity_follows_jq_views_and_copies_5103() {
    let field = |n: &str| Expr::Field(n.to_string());
    let index = |idx: i64| Expr::Index { idx, key: None };
    let slice = |start: i64, end: Option<i64>| Expr::Slice {
        start: Some(start),
        end,
        start_key: None,
        end_key: None,
    };
    let chain = |parts: Vec<Expr>| Rc::new(PathPrefix::from_components(parts));
    let items =
        |n: usize| OwnedValue::array_from((0..n).map(|i| OwnedValue::Int(i as i64)).collect());
    let root = OwnedValue::object_from([
        ("x".to_string(), items(2)),
        ("e".to_string(), items(0)),
        ("big".to_string(), items(70_003)),
    ]);
    let invocation = u64::MAX - 5103;
    let _guard = invocation_roots::push(invocation, root);
    let same = |a: Vec<Expr>, b: Vec<Expr>| same_frame_position(invocation, &chain(a), &chain(b));
    let distinct =
        |a: Vec<Expr>, b: Vec<Expr>| positions_provably_distinct(invocation, &chain(a), &chain(b));

    // A whole-range slice of a non-empty array is the array, also through another view and below it.
    assert!(same(vec![field("x"), slice(0, None)], vec![field("x")]));
    assert!(same(
        vec![field("x"), slice(-9, Some(2)), slice(0, None)],
        vec![field("x")]
    ));
    assert!(same(
        vec![field("x"), slice(0, None), index(1)],
        vec![field("x"), index(1)]
    ));
    assert!(!distinct(
        vec![field("x"), slice(0, None)],
        vec![field("x")]
    ));
    assert!(distinct(vec![field("x"), slice(0, None)], vec![field("e")]));
    // A partial slice is not its container, nor provably another node by position alone.
    assert!(!same(vec![field("x"), slice(1, None)], vec![field("x")]));
    assert!(!distinct(
        vec![field("x"), slice(1, None)],
        vec![field("x")]
    ));

    // The slice of an empty array is a new `[]` on every evaluation: another node than every chain spelled
    // otherwise, undecided against its own spelling (one evaluation or two), and never folded onto its container
    // (#3494).
    assert!(!same(vec![field("e"), slice(0, None)], vec![field("e")]));
    assert!(distinct(vec![field("e"), slice(0, None)], vec![field("e")]));
    assert!(!distinct(
        vec![field("e"), slice(0, None)],
        vec![field("e"), slice(0, None)]
    ));
    let fresh = chain(vec![field("e"), slice(0, None)]);
    assert!(!positions_provably_distinct(invocation, &fresh, &fresh));
    assert!(!same(
        vec![field("x"), slice(1, Some(1))],
        vec![field("x"), slice(0, None), slice(1, Some(1))]
    ));
    assert!(!distinct(
        vec![field("x"), slice(1, Some(1))],
        vec![field("x"), slice(0, None), slice(1, Some(1))]
    ));

    // A view up to offset 65,535 is the same node however often it is evaluated; from 65,536 jq copies.
    assert!(same(
        vec![field("big"), slice(65_535, None)],
        vec![field("big"), slice(65_535, None)]
    ));
    assert!(!same(
        vec![field("big"), slice(65_536, None)],
        vec![field("big"), slice(65_536, None)]
    ));
    assert!(!same(
        vec![field("big"), slice(60_000, None), slice(6_000, None)],
        vec![field("big"), slice(60_000, None), slice(6_000, None)]
    ));
    assert!(!same(
        vec![field("big"), slice(70_000, None)],
        vec![field("big"), slice(70_000, None), slice(0, None)]
    ));
    // `.a[70000:] | .[0:] as $x` binds the very copy the register stands on, `.a[70000:] as $x | .a[70000:][0:]`
    // another one: the same canonical spelling either way, so neither verdict.
    assert!(!distinct(
        vec![field("big"), slice(70_000, None)],
        vec![field("big"), slice(70_000, None), slice(0, None)]
    ));
    assert!(distinct(
        vec![field("big"), slice(70_000, None)],
        vec![field("big")]
    ));
    // One evaluation shared by both chains is the same node, and a copy's elements are the array's own.
    // A slice the walk cannot place (below an out-of-range index) is no claim either way, and a pair spelled
    // alike through it keeps the structural answer.
    assert!(!same(
        vec![field("x"), index(7), slice(0, None)],
        vec![field("x"), index(7)]
    ));
    assert!(!distinct(
        vec![field("x"), index(7), slice(0, None)],
        vec![field("e")]
    ));
    assert!(same(
        vec![field("x"), index(7), slice(0, None)],
        vec![field("x"), index(7), slice(0, None)]
    ));
    let copy = chain(vec![field("big"), slice(70_000, None)]);
    assert!(same_frame_position(invocation, &copy, &copy));
    assert!(!positions_provably_distinct(invocation, &copy, &copy));
    assert!(same(
        vec![field("big"), slice(70_000, None), index(0)],
        vec![field("big"), slice(70_000, None), index(0)]
    ));
}

#[test]
fn literal_shaped_empty_array_and_reparsed_empty_array() {
    assert_eq!(jq_json(b"{}", ".a = [empty]"), r#"{"a":[]}"#);
    assert_eq!(jq_json(br#""[]""#, "fromjson"), "[]");
    assert_eq!(jq_json(b"[1]", "[path(.)]"), "[[]]");
}

#[test]
fn yq_zero_arity_path_at_the_root_is_empty() {
    assert_eq!(yq_json(br#"{"a":1}"#, "path"), "[]");
    assert_eq!(yq_json(br#"{"a":1}"#, ".a | path"), r#"["a"]"#);
}

/// What the per-def nested binding this replaces produced for a def spine
/// (#3307): install the head over everything after it, then keep binding
/// the `FuncDef` that leaves at the front, each over its own `then`, at the
/// same ambient depth -- exactly `bind_def` reached level by level.
fn nested_spine_reference(first: &Rc<FuncDefData>, then: &Expr, depth: u32) -> Expr {
    let mut cur = install_def_calls(then, first, depth, false);
    loop {
        match cur {
            Expr::FuncDef {
                name,
                params,
                body,
                then,
                ..
            } => {
                let def = Rc::new(FuncDefData::new(name, params, *body));
                cur = install_def_calls(&then, &def, depth, false);
            }
            other => return other,
        }
    }
}

/// The head of the spine `program` parses to, and the rest of it.
fn spine_head(program: &str) -> (Rc<FuncDefData>, Expr) {
    let Expr::FuncDef {
        name,
        params,
        body,
        then,
        ..
    } = parse(program).unwrap()
    else {
        panic!("{program}: expected a def"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: every corpus program starts with a def (#3307)"
    };
    (Rc::new(FuncDefData::new(name, params, *body)), *then)
}

/// The corpus the two installs are compared over: every rule the walk has
/// an arm for (#1371 binding, #1376 arity, #2738 parameter masking, #2135
/// sibling charging, shadowing, opaque `Shared`, nested defs, builtin
/// arguments), each as a spine.
const SPINE_CORPUS: &[&str] = &[
    "def a: 1; def b: 2; def c: a + b; c",
    "def a: 1; def b: 2; 3",
    "def f(n): if n < 1 then 0 else f(n - 1) end; def g: f(3); g",
    "def a: 1; def b: a; def a: 2; def c: a + b; c",
    "def a: 1; def a: a + 1; def a: a + 1; a",
    "def f(x): x + 1; def f(x; y): f(x) + y; f(2; 3)",
    "def f(x): x; def f(x; y): x + y; def g: f(1) + f(1; 2); g",
    "def b: 8; def h(b): b; h(6)",
    "def b: 8; def h(b): b + 1; def i: b; h(6) + i",
    "def a: 1; def b: (def h(a): a + 1; h(5)) + a; b",
    "def a: 1; def b: 2; (def h(a; b): a + b; h(3; 4)) + a + b",
    "def a: 1; def b: (def a: 2; a); def c: b + a; c",
    "def a: 1; def b: 2; (def a: 3; a + b) + a",
    "def a: 1; def b: def a: 5; a; b + a",
    "def a: 1; def b: 2; def h(a): a + b; h(5) + a",
    "def a: 1; def b: 2; def h(a; b): a + b; h(a; b)",
    "def f(x): x; def g(x): x * 2; g(f(3))",
    "def f($x): $x; def g: f(1); g",
    "def a: 1; def b: 2; [range(3)] | map(. + a) | select(. > b)",
    "def a: 1; def b: 2; map(a) | first(b) | limit(a; b)",
    "def a: 1; def b: 2; {x: a, y: (b | a)} | \"\\(a)-\\(b)\"",
    "def a: 1; def b: 2; (a, b) | [a, b] | {k: a} | .k",
    "def a: 1; reduce range(3) as $i (0; . + a)",
    "def a: 1; def b: 2; foreach range(3) as $i (a; . + b; . * a)",
    "def a: 1; def b: 2; . as [$p, $q] | a + b",
    "def a: 1; def b: 2; label $out | (a, b | if . > 1 then ., break $out else . end)",
    "def a: 1; def b: 2; try error(\"x\") catch (a + b)",
    "def a: 1; def b: 2; if a then b else a end",
    "def a: 1; def b: 2; .[a:b] | .[a] | .x",
    "def a: 1; def b: 2; a as $v | b + $v",
    "def a: 1; def b: def c: a; c; def d: b + a; d",
    "def a: 1; def b: 2; def c: (def d: a; def e: b; d + e); c",
    "def a(f): f; def b: a(1); def c(g): a(g) + b; c(2)",
    "def rec(n): if n == 0 then 0 else rec(n - 1) + 1 end; def a: rec(4); def b: a; b",
    "def a: 1; def b: 2; def c: 3; def d: 4; def e: 5; def f: 6; def g: 7; def h: 8; def i: 9; a+b+c+d+e+f+g+h+i",
    "def a: 1; def b: a; def c: b; def d: c; def e: d; def f: e; def g: f; def h: g; def i: h; i",
];

/// #3307: the one-pass spine install is the nested per-def binding it
/// replaces, `frames` included (`Expr`'s derived `PartialEq` compares
/// it), at several ambient depths.
#[test]
fn def_spine_install_matches_the_nested_walk_3307() {
    for program in SPINE_CORPUS {
        let (first, then) = spine_head(program);
        for depth in [0, 3, 50] {
            assert_eq!(
                install_def_spine(&first, &then, depth),
                nested_spine_reference(&first, &then, depth),
                "{program} at ambient depth {depth}"
            );
        }
    }
}

/// Spines that call an *outer* def (`o`), as `(outer def, program)`: what
/// `bind_def_call`/an enclosing `bind_def` leaves in the tree, so the spine
/// install meets `DefCall`s that already exist -- in a body, an argument,
/// a builtin's argument, a nested def, under a shadowing redefinition, and
/// inside a parameter-masked body.
const SPINE_OVER_CALLS_CORPUS: &[(&str, &str)] = &[
    (
        "def o(x): x;",
        "def a: o(1); def b: o(a); def c: o(b) + a; c",
    ),
    (
        "def o(x): x;",
        "def a: 1; def b: o(2); (def a: o(3); a + b) + o(a)",
    ),
    (
        "def o(x): x;",
        "def a(f): f; def b: a(o(1)); [range(3)] | map(o(.)) | a(b)",
    ),
    (
        "def o(x): x;",
        "def a: 1; def b: 2; {x: o(a), y: (b | o(.))} | \"\\(o(a))\"",
    ),
    ("def o(x): x;", "def a: 1; def a: o(a); def b: o(a); b"),
    (
        "def o(x): x;",
        "def a: 1; def b: 2; def h(a): o(a) + b; h(o(5)) + a",
    ),
    (
        "def o(x): x;",
        "def a: o(1); def o(x): x + 1; def b: o(a); b",
    ),
    ("def o: 1;", "def h(o): o; def a: h(1); a + o"),
    (
        "def o: 1;",
        "def a: o; def b: a + o; def c: (def o: 2; o + a); c",
    ),
    (
        "def o(x): x;",
        "def f(n): if n < 1 then o(0) else f(n - 1) + o(1) end; def g: f(3); g",
    ),
];

/// #3307: the same comparison over a spine that already holds `DefCall`s
/// -- what `bind_def_call` hands `bind_def` when a spine sits inside a
/// recursive body, or under an outer def. Their `frames` is refreshed to
/// the larger of the stale count and the outermost reaching def's
/// relative depth, which the one-pass walk has to reproduce.
#[test]
fn def_spine_install_matches_the_nested_walk_over_existing_defcalls_3307() {
    for (prefix, program) in SPINE_OVER_CALLS_CORPUS {
        let (outer, then) = spine_head(&format!("{prefix} {program}"));
        for (base, in_recursive_body) in [(0, false), (7, false), (7, true), (40, true)] {
            let Expr::FuncDef {
                name,
                params,
                body,
                then: inner_then,
                ..
            } = install_def_calls(&then, &outer, base, in_recursive_body)
            else {
                panic!("{program}: expected the spine to stay a def"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: every corpus program's first node is a def (#3307)"
            };
            let first = Rc::new(FuncDefData::new(name, params, *body));
            // The calls to `o` are real `DefCall`s already, so the walk
            // below meets pre-existing ones.
            assert!(
                format!("{first:?} {inner_then:?}").contains("DefCall"),
                "{program}: no pre-existing call to refresh"
            );
            for depth in [0, 5, 60] {
                assert_eq!(
                    install_def_spine(&first, &inner_then, depth),
                    nested_spine_reference(&first, &inner_then, depth),
                    "{program} over an existing call chain (base {base}, recursive \
                         {in_recursive_body}) at ambient depth {depth}"
                );
            }
        }
    }
}

/// The `DefCall`s the corpus above installs really are present (a
/// comparison of two trees with no calls in them proves nothing), and a
/// program with a call installs one whose `frames` counts from its def.
#[test]
fn def_spine_install_binds_calls_and_charges_frames_3307() {
    let (first, then) = spine_head("def a: 1; def b: 2; def c: a + b; c");
    let installed = install_def_spine(&first, &then, 4);
    assert!(
        format!("{installed:?}").matches("DefCall").count() >= 1,
        "{installed:?}"
    );
    // `c` is called at the main filter, two spine steps (b, c) plus its
    // own `then` past `a`'s start: the nested walk counted `frames` from
    // the ambient depth at the def's own `then`.
    match &installed {
        Expr::DefCall { frames, .. } => assert_eq!(*frames, 4, "`c`'s own then starts here"),
        other => panic!("expected the call to `c` to be bound: {other:?}"), // patchcov: coverage tolerate-line reason="unreachable in a passing suite: the last def's call is bound (#3307)"
    }
}

/// The spine is walked iteratively: a spine far deeper than the native
/// stack could recurse through installs, and matches the nested reference
/// on a size the quadratic reference can afford. Run on a big stack: the
/// parse and the drop of a 20,000-deep `then` chain recurse, and that is
/// the parser's and `Expr`'s own depth, not this install's.
#[test]
fn def_spine_install_is_iterative_and_matches_a_long_chain_3307() {
    std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(|| {
            // Built node by node: `parse` refuses this nesting (its own
            // `MAX_EXPR_DEPTH`), and the runner builds long spines the
            // same way, one def at a time.
            let chain = |m: usize| {
                let mut then = parse(&format!("f{}", m - 1)).unwrap();
                for i in (1..m).rev() {
                    then = Expr::FuncDef {
                        name: format!("f{i}"),
                        params: Vec::new(),
                        body: Box::new(parse(&format!("f{} + 1", i - 1)).unwrap()),
                        then: Box::new(then),
                        bound: FuncDefBound::default(),
                    };
                }
                let first = Rc::new(FuncDefData::new(
                    "f0".to_string(),
                    Vec::new(),
                    parse("0").unwrap(),
                ));
                (first, then)
            };
            let (first, then) = chain(150);
            assert_eq!(
                install_def_spine(&first, &then, 0),
                nested_spine_reference(&first, &then, 0)
            );
            // No reference here (it is `O(M^2)`): only that a deep spine
            // installs, to the call of the last def.
            let (first, then) = chain(20_000);
            let installed = install_def_spine(&first, &then, 0);
            assert!(matches!(installed, Expr::DefCall { .. }));
            assert_eq!(def_spine_len(&then, usize::MAX), 19_999);
            assert_eq!(def_spine_len(&then, 8), 8);
        })
        .unwrap()
        .join()
        .unwrap();
}

proptest::proptest! {
    /// #3307: the one-pass install is the nested per-def binding over
    /// *generated* spines: 2-8 defs over a three-name, three-arity
    /// alphabet (so same-key redefinitions, arity overloads and parameters
    /// named like defs are common), with bodies and a main filter built
    /// from calls, parameter references, pipes, arithmetic, constructors,
    /// builtins with arguments, `as` bindings and nested defs.
    #[test]
    fn def_spine_install_matches_the_nested_walk_generated_3307(
        defs in proptest::collection::vec(
            (
                proptest::sample::select(vec!["a", "b", "c"]),
                proptest::sample::select(vec!["", "(p)", "($p)", "(p; q)", "(a)"]),
                spine_expr(),
            ),
            2..8,
        ),
        main in spine_expr(),
        depth in 0u32..6,
    ) {
        let mut program = String::new();
        for (name, params, body) in &defs {
            program.push_str(&format!("def {name}{params}: {body}; "));
        }
        program.push_str(&main);
        let (first, then) = spine_head(&program);
        proptest::prop_assert_eq!(
            install_def_spine(&first, &then, depth),
            nested_spine_reference(&first, &then, depth),
            "{} at ambient depth {}", program, depth
        );
    }
}

/// Expressions for the generated spine test: leaves that name defs and
/// parameters, and the structural shapes the install walk has arms for.
fn spine_expr() -> impl proptest::strategy::Strategy<Value = String> {
    use proptest::prelude::*;
    let leaf = prop_oneof![
        Just("1"),
        Just("."),
        Just("a"),
        Just("b"),
        Just("c"),
        Just("p"),
        Just("$p"),
        Just("a(1)"),
        Just("b(.)"),
        Just("c(a)"),
        Just("a(1; 2)"),
        Just("b(p; $p)"),
    ]
    .prop_map(String::from);
    leaf.prop_recursive(3, 24, 3, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("({x} | {y})")),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("({x} + {y})")),
            inner.clone().prop_map(|x| format!("[{x}]")),
            inner.clone().prop_map(|x| format!("map({x})")),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("{{k: {x}, j: {y}}}")),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("\"\\({x})-\\({y})\"")),
            (
                proptest::sample::select(vec!["a", "b", "c"]),
                inner.clone(),
                inner.clone()
            )
                .prop_map(|(n, x, y)| format!("(def {n}: {x}; {y})")),
            // A nested def whose parameter is named like a spine def
            // (#2738): the body sees the parameter, not the def.
            (
                proptest::sample::select(vec!["a", "b", "p"]),
                proptest::sample::select(vec!["p", "a", "b", "c"]),
                inner.clone(),
                inner.clone()
            )
                .prop_map(|(n, param, x, y)| format!("(def {n}({param}): {x}; {y})")),
            (inner.clone(), inner).prop_map(|(x, y)| format!("({x} as $v | {y})")),
        ]
    })
}

/// A spine `def n_0: b_0; def n_1: b_1; ...` over `main`, with the whole
/// head node returned (so its `bound` cache is the one evaluation uses).
fn spine_node(defs: &[(&str, &str)], main: Expr) -> Expr {
    let mut then = main;
    for (name, body) in defs.iter().rev() {
        then = Expr::FuncDef {
            name: (*name).to_string(),
            params: Vec::new(),
            body: Box::new(parse(body).unwrap()),
            then: Box::new(then),
            bound: FuncDefBound::default(),
        };
    }
    then
}

/// Bind a spine head the way every evaluator does -- `bind_def`, then keep
/// binding while the result is still a `FuncDef` -- and return what it
/// ends on.
fn bind_through_spine(head: &Expr) -> Rc<Expr> {
    let Expr::FuncDef {
        name,
        params,
        body,
        then,
        bound,
    } = head
    else {
        panic!("expected a def"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: every caller passes a def head (#3307)"
    };
    let mut cur = bind_def(name, params, body, then, bound);
    loop {
        let node = Rc::clone(&cur);
        let Expr::FuncDef {
            name,
            params,
            body,
            then,
            bound,
        } = &*node
        else {
            return cur;
        };
        cur = bind_def(name, params, body, then, bound);
    }
}

/// The nodes the two installers visited while `f` ran on this thread.
fn install_visits(f: impl FnOnce()) -> usize {
    let before = INSTALL_VISITS.with(core::cell::Cell::get);
    f();
    INSTALL_VISITS.with(core::cell::Cell::get) - before
}

/// #3307: binding a spine costs work linear in its length, counted in
/// nodes visited rather than timed. `def f_i: f_{i-1} + 1` grows the
/// program by a constant per def, so the visits must grow by a constant
/// too; the per-def nested binding it replaced re-walked everything below
/// each def and grew quadratically. A second reach of the head at the same
/// ambient depth installs nothing, and the parsed tree's inner spine nodes
/// are never bound.
#[test]
fn binding_a_def_spine_is_linear_and_cached_3307() {
    let chain = |m: usize| {
        let names: Vec<String> = (0..m).map(|i| format!("f{i}")).collect();
        let bodies: Vec<String> = (0..m)
            .map(|i| {
                if i == 0 {
                    "0".to_string()
                } else {
                    format!("f{} + 1", i - 1)
                }
            })
            .collect();
        let defs: Vec<(&str, &str)> = names
            .iter()
            .zip(&bodies)
            .map(|(n, b)| (n.as_str(), b.as_str()))
            .collect();
        spine_node(&defs, parse(&format!("f{}", m - 1)).unwrap())
    };
    let visits = |m: usize| {
        let head = chain(m);
        install_visits(|| {
            bind_through_spine(&head);
        })
    };
    let (v100, v200, v300) = (visits(100), visits(200), visits(300));
    assert_eq!(
        v200 - v100,
        v300 - v200,
        "visits per def must be constant: {v100} / {v200} / {v300}"
    );

    let head = chain(50);
    let first = bind_through_spine(&head);
    let again = install_visits(|| {
        let second = bind_through_spine(&head);
        assert!(Rc::ptr_eq(&first, &second), "same depth is a cache hit");
    });
    assert_eq!(again, 0, "a second reach installs nothing");
    // Only the head caches the collapsed result; the parsed tree's inner
    // spine nodes were never reached.
    let Expr::FuncDef { bound, then, .. } = &head else {
        panic!("expected a def"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: `chain` builds a def head (#3307)"
    };
    assert!(bound.is_cached());
    let Expr::FuncDef { bound: inner, .. } = &**then else {
        panic!("expected a second def"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: a 50-def chain has a second def (#3307)"
    };
    assert!(!inner.is_cached(), "inner spine nodes stay unbound");
}

/// #3455: one `needs_path_context` ask of a chain of defs that each call
/// the one before (`def f_i: f_{i-1} | . + 1`) fills every level's
/// remembered answer, so no level's own ask re-walks the levels beneath
/// it. Counted by what each definition holds afterwards, not timed: the
/// chain was quadratic in its length because nothing was kept.
#[test]
fn needs_path_context_remembers_every_def_of_a_call_chain_3455() {
    let m = 40;
    for (leaf, expected) in [("0", false), ("key", true)] {
        let names: Vec<String> = (0..m).map(|i| format!("f{i}")).collect();
        let bodies: Vec<String> = (0..m)
            .map(|i| {
                if i == 0 {
                    leaf.to_string()
                } else {
                    format!("f{} | . + 1", i - 1)
                }
            })
            .collect();
        let defs: Vec<(&str, &str)> = names
            .iter()
            .zip(&bodies)
            .map(|(n, b)| (n.as_str(), b.as_str()))
            .collect();
        let bound = bind_through_spine(&spine_node(&defs, parse(&format!("f{}", m - 1)).unwrap()));

        assert_eq!(needs_path_context(&bound), expected, "leaf `{leaf}`");

        // Each level's body starts with the call to the level below.
        let mut call = &*bound;
        let mut levels = 0;
        while let Expr::DefCall { def, .. } = call {
            assert_eq!(
                def.needs_path_context_or_init(|_| unreachable!("answered from the memo")),
                expected,
                "level {levels} of leaf `{leaf}`"
            );
            levels += 1;
            let Expr::Pipe(stages) = &def.body else {
                break;
            };
            call = &stages[0];
        }
        assert_eq!(levels, m, "every level was reached through its caller");
    }
}

/// #8080: `needs_path_context_outside_errors` remembers its answer on every definition as
/// the routing answer does. In a graph of definitions that each call the one below twice
/// (`if . == null then f0 else f0 end`) with every read inside an `error`, nothing cuts the
/// walk short, so an unremembered one costs two to the depth: 2^24 bodies per ask here.
#[test]
fn needs_path_context_outside_errors_remembers_a_doubled_def_graph_8080() {
    let m = 25;
    let names: Vec<String> = (0..m).map(|i| format!("f{i}")).collect();
    let bodies: Vec<String> = (0..m)
        .map(|i| {
            if i == 0 {
                ". // error(key)".to_string()
            } else {
                format!("if . == null then f{p} else f{p} end", p = i - 1)
            }
        })
        .collect();
    let defs: Vec<(&str, &str)> = names
        .iter()
        .zip(&bodies)
        .map(|(n, b)| (n.as_str(), b.as_str()))
        .collect();
    let bound = bind_through_spine(&spine_node(&defs, parse(&format!("f{}", m - 1)).unwrap()));

    let started = std::time::Instant::now();
    assert!(needs_path_context(&bound));
    assert!(!needs_path_context_outside_errors(&bound));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "took {:?}",
        started.elapsed()
    );

    // Every level answers from its own memo; each body above the leaf is an `if` of calls.
    let mut call = &*bound;
    let mut levels = 0;
    while let Expr::DefCall { def, .. } = call {
        assert!(!def
            .needs_path_context_outside_errors_or_init(|_| unreachable!("answered from the memo")));
        levels += 1;
        let Expr::If { then_branch, .. } = &def.body else {
            break;
        };
        call = then_branch;
    }
    assert_eq!(levels, m, "every level was reached through its caller");
}

/// #8080: a shared argument remembers `needs_path_context_outside_errors` too, so an argument
/// passed down a recursion is walked once. A read inside an `error` message does not count.
#[test]
fn needs_path_context_outside_errors_remembers_a_shared_argument_8080() {
    let reads = Expr::shared(Expr::Builtin(Builtin::Key));
    let in_error = Expr::shared(Expr::Error(Some(Box::new(Expr::Builtin(Builtin::Key)))));
    assert!(needs_path_context_outside_errors(&reads));
    assert!(needs_path_context(&in_error));
    assert!(!needs_path_context_outside_errors(&in_error));
    // Answered from the memo: a fresh walk through this classifier would say `true`.
    assert!(matches!(
        &in_error,
        Expr::Shared(arg) if !arg.needs_path_context_outside_errors_or_init(|_| true)
    ));
}

/// #3455: only a definition's *body* is remembered. The arguments of a
/// call are the caller's own code (`.a | f(key)`), so the same definition
/// called with and without a path-context argument answers differently
/// whatever was asked of it first.
#[test]
fn needs_path_context_still_reads_each_calls_arguments_3455() {
    let def = Rc::new(FuncDefData::new(
        "f".into(),
        vec![Param::Bare("x".to_string())],
        Expr::Identity,
    ));
    let call = |arg: Expr| Expr::DefCall {
        def: Rc::clone(&def),
        args: vec![arg],
        frames: 0,
        bound: BoundBody::default(),
    };

    assert!(!needs_path_context(&call(Expr::Identity)));
    assert!(needs_path_context(&call(Expr::Builtin(Builtin::Key))));
    assert!(!needs_path_context(&call(Expr::Identity)));
}

/// #3307: `bind_def`'s own spine branch takes the ambient depth from
/// [`ambient_frame_depth`] (`test_bind_def_seeds_defcall_frames_from_
/// ambient_depth_1371`'s contract, for a spine): the result at each depth
/// is the nested binding's at that depth, the head's cache hits at the same
/// depth and recomputes at another.
#[test]
#[cfg(feature = "std")] // the ambient depth is a thread-local; `no_std` has none
fn bind_def_spine_seeds_frames_from_the_ambient_depth_3307() {
    let head = spine_node(
        &[("a", "1"), ("b", "a + 1"), ("c", "b + a")],
        parse("c + b").unwrap(),
    );
    let Expr::FuncDef {
        name,
        params,
        body,
        then,
        bound,
    } = &head
    else {
        panic!("expected a def"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: `spine_node` builds a def head (#3307)"
    };
    let first = Rc::new(FuncDefData::new(
        name.clone(),
        params.clone(),
        (**body).clone(),
    ));
    let mut at_zero = None;
    for depth in [0, 5, 60] {
        let _guard = enter_def_call_frame(depth);
        let bound_then = bind_def(name, params, body, then, bound);
        assert_eq!(
            *bound_then,
            nested_spine_reference(&first, then, depth),
            "ambient depth {depth}"
        );
        if depth == 0 {
            at_zero = Some(Rc::clone(&bound_then));
            let again = bind_def(name, params, body, then, bound);
            assert!(Rc::ptr_eq(&bound_then, &again), "same depth hits the cache");
        } else {
            assert!(
                !Rc::ptr_eq(at_zero.as_ref().unwrap(), &bound_then),
                "a different depth recomputes"
            );
        }
    }
}

/// #3307: `Expr::Shared` stays opaque to the spine walk -- an argument
/// captured at call time is already installed, and descending into it would
/// re-walk the whole chain of arguments from every level below. Only
/// evaluation builds a `Shared`, so the parsed corpora never hold one;
/// this splices one in, in a body and in the main filter.
#[test]
fn def_spine_install_leaves_shared_opaque_3307() {
    let defs = [("a", "1"), ("b", "2")];
    let shared_a = || Expr::shared(parse("a").unwrap());
    let mut then = Expr::Pipe(vec![shared_a(), parse("b").unwrap(), shared_a()].into());
    for (name, body) in defs.iter().rev() {
        let body = if *name == "b" {
            Expr::Pipe(vec![shared_a(), parse("a").unwrap()].into())
        } else {
            parse(body).unwrap()
        };
        then = Expr::FuncDef {
            name: (*name).to_string(),
            params: Vec::new(),
            body: Box::new(body),
            then: Box::new(then),
            bound: FuncDefBound::default(),
        };
    }
    let Expr::FuncDef {
        name,
        params,
        body,
        then,
        ..
    } = then
    else {
        panic!("expected a def"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: the loop above builds a def (#3307)"
    };
    let first = Rc::new(FuncDefData::new(name, params, *body));
    let installed = install_def_spine(&first, &then, 0);
    assert_eq!(installed, nested_spine_reference(&first, &then, 0));
    // The reference leaves the captured `a` alone, and so must this: the
    // two `Shared` nodes still hold a bare call, not a bound one.
    let Expr::Pipe(stages) = &installed else {
        panic!("expected a pipe: {installed:?}"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: the main filter is a pipe (#3307)"
    };
    for stage in [&stages[0], &stages[2]] {
        let Expr::Shared(inner) = stage else {
            panic!("expected a shared arg: {stage:?}"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: stages 0 and 2 are the spliced arguments (#3307)"
        };
        assert!(
            !format!("{inner:?}").contains("DefCall"),
            "a captured argument must stay unresolved: {inner:?}"
        );
    }
}

/// #3307: a nested def the spine's defs still apply to is rebuilt, so any
/// cached binding on it is stale and is reset; one every spine def is
/// redefined under is cloned wholesale, cache included, exactly as the
/// per-def install treats it. `Expr`'s `PartialEq` cannot see either
/// (`FuncDefBound` compares equal always), so this reads `is_cached`.
#[test]
fn def_spine_install_resets_or_keeps_nested_def_caches_3307() {
    let warm = |expr: &Expr| {
        any_subexpr(expr, &mut |e| {
            if let Expr::FuncDef { bound, .. } = e {
                bound.get_or_init_at(0, || Rc::new(Expr::Identity));
            }
            false
        });
    };
    let nested_defs_cached = |expr: &Expr| {
        let mut cached = Vec::new();
        any_subexpr(expr, &mut |e| {
            if let Expr::FuncDef { bound, .. } = e {
                cached.push(bound.is_cached());
            }
            false
        });
        cached
    };
    // `a` applies below the nested `def g`: rebuilt, cache reset.
    let (first, then) = spine_head("def a: 1; def b: 2; (def g: a; g)");
    warm(&then);
    assert!(nested_defs_cached(&then).iter().all(|c| *c), "premise");
    let installed = install_def_spine(&first, &then, 0);
    assert_eq!(nested_defs_cached(&installed), vec![false]);
    // Every spine def that applied is redefined by the nested `def a`
    // and `def b` (one visible key each is not enough: both are hidden):
    // the node is cloned wholesale and keeps its cache.
    let (first, then) = spine_head("def a: 1; def b: 2; (def a: 3; def b: 4; a + b)");
    warm(&then);
    let installed = install_def_spine(&first, &then, 0);
    // The outer nested def hides `a` only, so `b` is still visible: it is
    // rebuilt. Its inner `def b` hides the last visible key: cloned.
    assert_eq!(nested_defs_cached(&installed), vec![false, true]);
}

/// #3457: the `eval()` boundary turns the 256-level nesting panic into a
/// tagged error, and (#5526) the 384-level value-tree one into a resource
/// limit; no other panic.
#[test]
fn contain_depth_panic_catches_only_the_depth_guards_3457() {
    let caught: QueryResult<'_, Vec<u64>> = contain_depth_panic(|| {
        crate::jq::eval_generic::assert_nesting_depth(crate::jq::eval_generic::MAX_NESTING_DEPTH);
        QueryResult::None
    });
    // A decode failure (so it escapes try/catch) carrying the depth message.
    let nesting_error = matches!(
        &caught,
        QueryResult::Error(e)
            if e.is_decode_failure()
                && e.to_string() == "nesting depth exceeds limit of 256"
    );
    assert!(nesting_error, "expected the nesting error, got {caught:?}");

    // The 384 guard shares the template but is a different failure class
    // (#5526): a resource limit, not a decode failure.
    let value_tree: QueryResult<'_, Vec<u64>> = contain_depth_panic(|| {
        crate::jq::assert_value_tree_depth(crate::jq::MAX_VALUE_TREE_DEPTH);
        QueryResult::None
    });
    let value_tree_error = matches!(
        &value_tree,
        QueryResult::Error(e)
            if e.is_resource_limit()
                && !e.is_decode_failure()
                && e.to_string() == "nesting depth exceeds limit of 384"
    );
    assert!(
        value_tree_error,
        "expected the value-tree error, got {value_tree:?}"
    );

    // An unrelated panic keeps unwinding too.
    let unrelated =
        std::panic::catch_unwind(|| contain_depth_panic::<Vec<u64>>(|| panic!("unrelated")));
    assert!(unrelated.is_err());
}

/// #5526: through the public entry, a real program that builds a value past
/// the tree ceiling gets the resource-limit error, not an unwind.
#[test]
fn eval_reports_a_built_value_past_the_tree_ceiling_5526() {
    // The CLI evaluates on a large-stack thread; a test thread's default stack is
    // too small for a 400-level recursion in a debug build.
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(|| {
            let json = br"{}";
            let index = JsonIndex::build(json);
            // A fold accumulator re-indexed on every step is still refused (#5554); a loop
            // variable handed on as itself is not (`last(f)` since #5516, `. + [$x]` since
            // #5540), and answers as jq does. `[.]` is built on the moved accumulator now
            // (#5875), and so is `[., empty]` (#8468), so the step is one the owned route
            // declines: `$__loc__` is not a closed member, and `[., $__loc__][0:1]` is `[.]`
            // to jq.
            let program = "reduce range(500) as $i (0; [., $__loc__][0:1]) | length";
            let expr = parse(program).expect("parse");
            let result = eval::<Vec<u64>, JqSemantics>(&expr, index.root(json));
            let refused = matches!(
                &result,
                QueryResult::Error(e)
                    if e.is_resource_limit()
                        && e.to_string() == "nesting depth exceeds limit of 384"
            );
            assert!(refused, "expected the value-tree refusal, got {result:?}");
        })
        .expect("spawn")
        .join()
        .expect("the evaluation must not unwind");
}

/// #3457: a contained depth panic leaves no evaluation scope installed --
/// the same thread answers the next query as a fresh one would.
#[test]
fn eval_depth_panic_leaves_no_scope_behind_3457() {
    let json = br"[1]";
    let index = JsonIndex::build(json);
    let expr = parse("file_index").expect("parse");
    let probe =
        || eval::<Vec<u64>, JqSemantics>(&expr, index.root(json)).collect_owned::<JqSemantics>();
    let fresh = probe();

    let caught: QueryResult<'_, Vec<u64>> = contain_depth_panic(|| {
        let _scope = enter_file_index_scope(7);
        crate::jq::eval_generic::assert_nesting_depth(crate::jq::eval_generic::MAX_NESTING_DEPTH);
        QueryResult::None
    });
    assert!(caught.is_error());
    assert_eq!(probe(), fresh, "the unwound scope must have been restored");
}

/// #3457: the must-not-change sweep for moving `eval()` onto the cursor
/// evaluator. Every row is a well-formed document and a filter, run through
/// the entry it used to reach (`eval_full`) and through the new `eval`, in
/// jq and yq mode; the two must give the same outputs (or the same error).
/// Where they do not, that is a bug in one evaluator or a documented
/// improvement -- [`MOVED`] pins those, each with its reason, so a row
/// moving is a decision rather than drift.
#[test]
fn eval_matches_the_previous_entry_on_well_formed_input_3457() {
    /// (control kind, outputs, error message): everything a caller can see
    /// of a result, with a decode failure kept distinct from a value.
    fn observe<S: EvalSemantics>(r: QueryResult<'_, Vec<u64>>) -> (&'static str, String, String) {
        // No sweep row breaks or halts, but one that starts to is reported
        // as its own kind rather than folded into `values`. A table, not a
        // `match`, so those never-taken kinds are not arms a passing suite
        // leaves unexecuted.
        let kind = [
            (matches!(&r, QueryResult::Error(_)), "error"),
            (matches!(&r, QueryResult::Break(_)), "break"),
            (matches!(&r, QueryResult::Halt(_)), "halt"),
            (matches!(&r, QueryResult::Partial(..)), "partial"),
        ]
        .into_iter()
        .find_map(|(is_kind, name)| is_kind.then_some(name))
        .unwrap_or("values");
        let message = match &r {
            QueryResult::Error(e) | QueryResult::Partial(_, Control::Error(e)) => e.message.clone(),
            _ => String::new(),
        };
        // Every sweep row is well-formed, so none fails to decode; one that
        // did would be reported as a decode failure rather than a value.
        let values = r
            .collect_owned_checked::<S>()
            .map(|vs| {
                vs.iter()
                    .map(OwnedValue::to_json)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .map_err(|e| format!("decode failure: {}", e.message))
            .unwrap_or_else(std::convert::identity);
        (kind, values, message)
    }
    fn both<S: EvalSemantics>(
        json: &str,
        filter: &str,
    ) -> (
        (&'static str, String, String),
        (&'static str, String, String),
    ) {
        let index = JsonIndex::build(json.as_bytes());
        let expr = parse(filter).unwrap_or_else(|e| panic!("`{filter}` must parse: {e:?}"));
        (
            observe::<S>(eval_full::<Vec<u64>, S>(&expr, index.root(json.as_bytes()))),
            observe::<S>(eval::<Vec<u64>, S>(&expr, index.root(json.as_bytes()))),
        )
    }

    const DOC: &str = r#"{"a":[1,2,{"b":null}],"c":"x","d":{"e":[3,4]},"f":true,"g":1.5}"#;
    const ARR: &str = "[3,1,2]";
    const STR: &str = r#""héllo wörld""#;
    const FILTERS: &[(&str, &[&str])] = &[
        (
            DOC,
            &[
                ".a",
                ".a[]",
                ".a[2].b",
                ".d.e | add",
                "[.a[] | numbers]",
                "keys",
                "to_entries | map(.key)",
                "path(..)",
                "[paths]",
                "[leaf_paths]",
                "[paths(type == \"number\")]",
                r#"getpath(["d","e",1])"#,
                r#"getpath(["z"])"#,
                "[.. | numbers]",
                "map_values(type)",
                "with_entries(.value |= type)",
                "del(.a)",
                ".d.e[1] = 9",
                ".g += 1",
                "reduce .d.e[] as $x (0; . + $x)",
                "[foreach .d.e[] as $x (0; . + $x)]",
                "[limit(2; .a[])]",
                "first(.a[])",
                "[.a[] | select(. != null)]",
                ".c | ascii_upcase",
                ".c * 3",
                "tojson",
                "{(.c): .f}",
                "[.a[] | type]",
                "def f: .d.e[]; [f]",
                ". as {a: [$x]} | $x",
                ".a | length",
                "[.[] | type]",
                "[(.a, .d) | length]",
                r#"try error("x") catch ."#,
                "label $out | .a[] | if . == 2 then ., break $out else . end",
                "[limit(3; repeat(1))]",
                "[tostream] | length",
                "path(.a[1:])",
                ".a[-1]",
                ".a[1:] | length",
                "$__loc__",
                "path(.a[2].b)",
                "path(first(.a[]))",
                "[path(.a[] | select(. == 2))]",
                ".a | to_entries | length",
                "[.d.e[] | . * 2] | @csv",
                "walk(if type == \"number\" then . + 1 else . end)",
                "[splits(\"x\")]?",
                "to_entries[0]",
                "with_entries(select(.key == \"c\"))",
                ".a as [$p, $q] | [$p, $q]",
                "any(.a[]; . == 2)",
                "isvalid(.a[9])",
                "input_line_number",
                "getpath([\"a\",2,\"b\"])",
                "[.. | scalars]",
                "del(.a[0], .d)",
                "delpaths([[\"a\",0],[\"c\"]])",
                "setpath([\"c\"]; 1)",
                "to_entries | from_entries",
                "[range(3)] | map(. * 2)",
                "ltrimstr(\"x\")",
                "tostring",
                "@json",
                "@text",
                "[.a[]?]",
                ".a[]?",
                ".c[]?",
                ".c.d?",
                "(.a | first), (.a | last)",
                "[.a[] | tojson]",
                "map(.)?",
                "env | type",
            ],
        ),
        (
            ARR,
            &[
                "sort",
                "min",
                "add",
                ".[1:]",
                "map(. * 2)",
                "to_entries",
                "reverse",
                "index(1)",
                "any",
                "all",
                "flatten",
                "[.[] | tostring] | join(\",\")",
                "@csv",
                "@sh",
                "sort_by(-.)",
                "group_by(. > 1)",
                "unique",
                "[.[] | . as $x | $x]",
                "path(.[1])",
                "[paths]",
                "getpath([1])",
                "del(.[0])",
                ".[1] = 9",
                "first",
                "last",
                "nth(1)",
                "length",
                "bsearch(2)",
                "combinations?",
                "tojson | fromjson",
                "limit(2; .[])",
                "[.[:2], .[2:]]",
                "min_by(-.)",
                "transpose?",
                "@json",
            ],
        ),
        (
            STR,
            &[
                "length",
                "utf8bytelength",
                "explode | implode",
                "test(\"w\")",
                "ascii_downcase",
                "split(\" \")",
                "@uri",
                "@base64",
                "@base64 | @base64d",
                "ltrimstr(\"h\")",
                "[match(\"l+\"; \"g\") | .offset]",
                "sub(\"l\"; \"L\")",
                "gsub(\"l\"; \"L\")",
                "capture(\"(?<w>w\\\\S+)\")",
                "@html",
                "tojson",
                "ascii",
                ".[1:3]",
                "path(.)",
                "[paths]",
                "getpath([])",
                "try tonumber catch \"nan\"",
            ],
        ),
    ];
    // Duplicate keys: jq keeps the last, and so does the cursor evaluator.
    const DUP: &str = r#"{"a":1,"a":2,"b":3}"#;
    const DUP_FILTERS: &[&str] = &[
        "to_entries | length",
        "pick(.a)",
        "keys",
        "length",
        ".a",
        "[paths]",
        "with_entries(.)",
        "map_values(. + 1)",
        "[.[]]",
        "tojson",
        "del(.a)",
    ];
    const YQ_FILTERS: &[(&str, &[&str])] = &[(
        DOC,
        &[
            ".a[]",
            ".a[-1]",
            "del(.a)",
            ".a[0] = 5",
            "path(.d.e[0])",
            "keys",
            ".d | to_entries",
            "[..] | length",
            "[paths] | length",
            ".a[(1*-5)]?",
            ".a[(1*-5)]",
            "([1,2]+[])[(1*-5)]",
            "(.a, .d) | key",
            ".a[] | key",
            ".d.e | parent",
            ".c | line",
            ".. | select(tag == \"!!int\")",
            ".a | length",
            "with_entries(.value |= tag)",
            "pick([\"c\"])",
            "[.a[] | select(. == 2)]",
            // A non-string scalar key stringifies in yq (#2508). Since
            // #3479 moved the DOM route off eval.rs's evaluator, these
            // rows are what run its eager object construction in yq mode.
            "{(.a[0]): \"x\"}",
            "{(.f): 1}",
            "{(.a[2].b): 1}",
            "{(.g): 1}",
        ],
    )];

    // Rows whose answer moved on purpose: (mode, doc, filter). Each is
    // the cursor evaluator answering where eval.rs's own answer was the
    // outlier, with the reason beside it.
    const MOVED: &[(&str, &str, &str)] = &[
        // `line` answered a fixed default here; the cursor evaluator reads
        // the real position (the two evaluators' cursor-metadata stubs).
        ("yq", DOC, ".c | line"),
        // jq collapses a duplicate key (last wins), so `to_entries` has two
        // entries (captured from jq 1.7.1); eval.rs's owned walk kept all
        // three. The cursor evaluator, and so the CLI, always answered 2.
        ("jq", DUP, "to_entries | length"),
    ];

    let mut differ = Vec::new();
    let is_moved = |mode: &str, doc: &str, filter: &str| {
        MOVED
            .iter()
            .any(|(m, d, f)| *m == mode && *d == doc && *f == filter)
    };
    let mut rows: Vec<(&str, &str, &str)> = Vec::new();
    for (doc, filters) in FILTERS {
        rows.extend(filters.iter().map(|f| ("jq", *doc, *f)));
    }
    rows.extend(DUP_FILTERS.iter().map(|f| ("jq", DUP, *f)));
    for (doc, filters) in YQ_FILTERS {
        rows.extend(filters.iter().map(|f| ("yq", *doc, *f)));
    }
    let checked = rows.len();
    for (mode, doc, filter) in rows {
        let (old, new) = if mode == "jq" {
            both::<JqSemantics>(doc, filter)
        } else {
            both::<YqSemantics>(doc, filter)
        };
        let report =
            format!("{mode} `{filter}` on {doc}:\n    eval_full {old:?}\n    eval      {new:?}");
        differ.extend((old != new && !is_moved(mode, doc, filter)).then_some(report));
    }
    assert!(checked >= 150, "the sweep shrank: {checked} rows");
    let moved = differ.join("\n");
    assert!(differ.is_empty(), "eval moved from eval_full:\n{moved}");
}

/// #3479: the DOM route evaluates a value it re-indexed into throwaway
/// text, so a cursor-metadata builtin has no position of the user's to
/// report. Whatever entry evaluates it must answer the fixed defaults
/// `eval_full` always has (`line` `0`, `at_offset` the "requires document
/// cursor context" error), never a position inside the synthetic text
/// (`.c | line` is `1` there, through plain `eval` on the same document).
/// Pinned against both entries the route can take, so neither drifts.
#[test]
fn reindexed_document_cursor_metadata_is_positionless_3479() {
    let input = OwnedValue::object_from([
        ("a".to_string(), OwnedValue::Int(1)),
        ("c".to_string(), OwnedValue::Int(2)),
    ]);
    let doc = alloc::rc::Rc::new(
        input
            .reindexed_without_provenance::<JqSemantics>()
            .expect("shallow"),
    );
    let run = |entry: &str, filter: &str| {
        let expr = parse(filter).expect("filter parses");
        let root = doc.root();
        let result = match entry {
            "eval_reindexed_document" => eval_reindexed_document::<YqSemantics>(&expr, &doc),
            _ => eval_full::<Vec<u64>, YqSemantics>(&expr, root),
        };
        match result {
            QueryResult::Error(e) => format!("error: {e}"),
            other => other
                .collect_owned::<YqSemantics>()
                .iter()
                .map(OwnedValue::to_json)
                .collect::<Vec<_>>()
                .join(" "),
        }
    };
    for (filter, expected) in [
        (".c | line", "0"),
        (".c | column", "0"),
        (".a | line", "0"),
        (".c | document_index", "0"),
        (".c | anchor", r#""""#),
        (".c | style", r#""""#),
        (".c | line_comment", r#""""#),
        (".c | head_comment", r#""""#),
        (".c | foot_comment", r#""""#),
        ("[.[] | line]", "[0,0]"),
        ("to_entries | map(.value | column)", "[0,0]"),
        (
            "at_offset(1)",
            "error: at_offset requires document cursor context",
        ),
        (
            ".c | at_offset(0)",
            "error: at_offset requires document cursor context",
        ),
        (
            "at_position(1; 1)",
            "error: at_position requires document cursor context",
        ),
    ] {
        for entry in ["eval_reindexed_document", "eval_full"] {
            assert_eq!(run(entry, filter), expected, "{entry}: {filter}");
        }
    }
    // The same filters against a document the user supplied keep their
    // real positions: only the bridge's own text is positionless.
    let real = JsonIndex::build(br#"{"a":1,"c":2}"#);
    let root = real.root(br#"{"a":1,"c":2}"#);
    let line = eval::<Vec<u64>, YqSemantics>(&parse(".c | line").unwrap(), root);
    assert_eq!(
        line.collect_owned::<YqSemantics>()
            .iter()
            .map(OwnedValue::to_json)
            .collect::<Vec<_>>(),
        ["1"]
    );
    let at = eval::<Vec<u64>, YqSemantics>(&parse("at_offset(5)").unwrap(), root);
    assert_eq!(
        at.collect_owned::<YqSemantics>()
            .iter()
            .map(OwnedValue::to_json)
            .collect::<Vec<_>>(),
        ["1"]
    );
}

/// #2783: the eager evaluator collects a `{...}` holding a bare entry the way
/// yq's `COLLECT_OBJECT` does. Every row was captured from yq v4.53.3 over
/// `{"a":1,"l":[1,2]}`.
#[test]
fn yq_bare_object_entries_collect_like_collect_object_2783() {
    let json = br#"{"a":1,"l":[1,2]}"#;
    let index = JsonIndex::build(json);
    let run = |filter: &str, extensions: bool| {
        let expr = parse_with_mode_and_extensions(filter, ParserMode::Yq, extensions)
            .expect("filter parses");
        match eval::<Vec<u64>, YqSemantics>(&expr, index.root(json)) {
            QueryResult::Error(e) => format!("error: {e}"),
            result => result
                .collect_owned::<YqSemantics>()
                .iter()
                .map(OwnedValue::to_json)
                .collect::<Vec<_>>()
                .join(" "),
        }
    };
    for (filter, expected) in [
        ("{.a: 5}", r#"{"1":5}"#),
        (r#"{"x": .a, "y": (.l[])}"#, r#"{"x":1,"y":1} {"x":1,"y":2}"#),
        ("1 as $a | {$a}", ""),
        (r#"{"b", "a": 1}"#, ""),
        ("{$undefined}", "{}"),
        (r#"[[{"k":1}]] as $a | {$a}"#, r#"{"k":1}"#),
        (r#"[["k",1]] as $a | {$a}"#, r#""k" 1"#),
        (r#"{"k":{"x":1}} as $a | {$a}"#, "1"),
        (r#"{"z": (1,2), 5}"#, "error: CollectObject: mismatching node sizes; are you creating a map with mismatching key value pairs?"),
        (r#"{"a": 1, "b"}"#, "error: CollectObject: mismatching node sizes; are you creating a map with mismatching key value pairs?"),
        (r#"{"a": error("boom"), $a}"#, "error: boom"),
    ] {
        assert_eq!(run(filter, false), expected, "{filter}");
    }
    // `--jq-extensions` keeps the identifier key and the `{x}` shorthand.
    assert_eq!(run("{a}", true), r#"{"a":1}"#);
    assert_eq!(run("{k: .a}", true), r#"{"k":1}"#);
}

/// #4182: the owned evaluator and the closed-literal folder agree with the
/// generic one (`yq_repeated_object_keys_deep_merge_4182`) that a repeated
/// key deep-merges in yq. The folder is the sharp one: a closed
/// `{"a": {..}, "a": {..}}` is answerable without evaluating anything, and
/// folding it straight into an `IndexMap` would keep the last.
#[test]
fn yq_repeated_object_keys_deep_merge_in_the_owned_evaluator_and_folder_4182() {
    let json = br#"{"k":"a"}"#;
    let index = JsonIndex::build(json);
    for (filter, expected) in [
        (r#"{"a":{"x":1},"a":{"y":2}}"#, r#"{"a":{"x":1,"y":2}}"#),
        (
            r#"{"a":({"x":1},{"x":2}),"a":{"y":3}}"#,
            r#"{"a":{"x":1,"y":3}} {"a":{"x":2,"y":3}}"#,
        ),
        (r#"{.k:{"x":1}, ("a"):{"y":2}}"#, r#"{"a":{"x":1,"y":2}}"#),
        (
            r#"{"a":{"x":1},"b":{"y":2}}"#,
            r#"{"a":{"x":1},"b":{"y":2}}"#,
        ),
    ] {
        let expr =
            parse_with_mode_and_extensions(filter, ParserMode::Yq, false).expect("filter parses");
        for (entry, result) in [
            (
                "eval",
                eval::<Vec<u64>, YqSemantics>(&expr, index.root(json)),
            ),
            (
                "eval_full",
                eval_full::<Vec<u64>, YqSemantics>(&expr, index.root(json)),
            ),
        ] {
            let got = result
                .collect_owned::<YqSemantics>()
                .iter()
                .map(OwnedValue::to_json)
                .collect::<Vec<_>>()
                .join(" ");
            assert_eq!(got, expected, "{entry}: {filter}");
        }
    }
    // The folder merges a repeated key as the evaluators do, in yq mode only.
    let closed = |filter: &str, mode: ParserMode| {
        let expr = parse_with_mode_and_extensions(filter, mode, false).expect("filter parses");
        match mode {
            ParserMode::Yq => closed_expr_to_owned::<YqSemantics>(&expr),
            _ => closed_expr_to_owned::<JqSemantics>(&expr),
        }
        .map(|v| v.to_json())
    };
    assert_eq!(
        closed(r#"{"a":{"x":1},"a":{"y":2}}"#, ParserMode::Yq).as_deref(),
        Some(r#"{"a":{"x":1,"y":2}}"#)
    );
    assert_eq!(
        closed(r#"{"a":{"x":1},"a":{"y":2}}"#, ParserMode::Jq).as_deref(),
        Some(r#"{"a":{"y":2}}"#)
    );
    assert_eq!(
        closed(r#"{"a":{"x":1},"b":{"y":2}}"#, ParserMode::Yq).as_deref(),
        Some(r#"{"a":{"x":1},"b":{"y":2}}"#)
    );
}

/// #4193: the owned evaluator folds a construction with an empty pair as yq's
/// `COLLECT_OBJECT` does (the generic one is `yq_empty_pair_in_object_4193` in
/// the CLI suite), jq keeps its cross product, and only an operand that is not
/// provably total sends a construction there.
#[test]
fn yq_object_with_an_empty_pair_is_collected_in_the_owned_evaluator_4193() {
    let json = br#"{"k":"a","v":[1,2]}"#;
    let index = JsonIndex::build(json);
    let run = |filter: &str, mode: ParserMode| {
        let expr = parse_with_mode_and_extensions(filter, mode, true).expect("parses");
        let result = match mode {
            ParserMode::Yq => eval::<Vec<u64>, YqSemantics>(&expr, index.root(json))
                .collect_owned::<YqSemantics>(),
            _ => eval::<Vec<u64>, JqSemantics>(&expr, index.root(json))
                .collect_owned::<JqSemantics>(),
        };
        result
            .iter()
            .map(OwnedValue::to_json)
            .collect::<Vec<_>>()
            .join(" ")
    };
    for (filter, yq, jq) in [
        (r#"{"a":empty,"b":2}"#, r#"{"b":2}"#, ""),
        (r#"{"a":1,"b":empty,"c":3}"#, r#"{"c":3}"#, ""),
        (r#"{"a":1,"b":empty}"#, "", ""),
        (r#"{(empty):1,"b":2}"#, r#"{"b":2}"#, ""),
        (
            r#"{"a":(1,2),"b":empty,"c":(3,4)}"#,
            r#"{"c":3} {"c":4}"#,
            "",
        ),
        (r#"{"a":1,"b":2}"#, r#"{"a":1,"b":2}"#, r#"{"a":1,"b":2}"#),
    ] {
        assert_eq!(run(filter, ParserMode::Yq), yq, "yq: {filter}");
        assert_eq!(run(filter, ParserMode::Jq), jq, "jq: {filter}");
    }

    // What decides it: `yields_at_least_one_value` must refuse every shape that
    // can come back empty, and admit the total ones so the fan-out is all there is.
    let route = |filter: &str| {
        let expr = parse_with_mode_and_extensions(filter, ParserMode::Yq, true).unwrap();
        let Expr::Object(entries) = expr else {
            panic!("not a construction: {filter}")
        };
        yq_object_route::<YqSemantics>(&entries, false)
    };
    for total in [
        r#"{"a": 1}"#,
        r#"{"a": 1, "c": $__loc__, "d": (1 + 2)}"#,
        r#"{"n": ("abc" | length), "m": ([1, 2] | map(. + 1))}"#,
        r#"{"a": (1 // 2), "b": ("K" | ascii_downcase), "c": "x\(1)"}"#,
        r#"{"a": ([3, 1] | sort_by(.)), "b": [.v[]], "c": {"d": 1}}"#,
        // One item of a comma that yields is enough.
        r#"{"a": (1, empty)}"#,
        r#"{"a": [$x], "b": (1, $x)}"#,
    ] {
        assert_eq!(route(total), ObjectRoute::Fanout, "{total}");
    }
    // A path is not total: yq yields nothing, not null, for a key or an index on a scalar
    // (#4240). Plain paths cost no walk to classify.
    for path in [
        r#"{"a": .k, "b": .v[0]}"#,
        r"{(.k): .v}",
        r#"{"a": .k.id, "b": .v[0].p}"#,
    ] {
        assert_eq!(route(path), ObjectRoute::FanoutThenUnion, "{path}");
    }
    for maybe_empty in [
        r#"{"a": empty}"#,
        r#"{"a": select(false)}"#,
        r#"{"a": .v[]}"#,
        r#"{"a": .k?}"#,
        r#"{"a": (.k | select(. == "a"))}"#,
        r#"{"a": first(. == 1)}"#,
        r"{(.v[]): 1}",
        r#"{"a": {"b": empty}}"#,
        r#"{"a": (.x // empty)}"#,
        r#"{"a": (empty, empty)}"#,
        r#"{"a": try .k}"#,
        r#"{"n": (.v | length), "m": (.v | map(. + 1))}"#,
        // A variable still in the program when it runs has no value in yq (#10255).
        r#"{"a": $x, "b": 2}"#,
        r#"{"a": ($x | length), "b": 2}"#,
        r"{($x): 1}",
    ] {
        assert_eq!(
            route(maybe_empty),
            ObjectRoute::FanoutThenUnion,
            "{maybe_empty}"
        );
    }
    // A bare entry is always folded, and so is an operand that might be empty and has a side
    // effect, which building twice would run twice.
    for union in [
        r#"{"a": 1, "b"}"#,
        r#"{"a": (.k | debug | select(.))}"#,
        r#"{"a": (.k | stderr | select(.)), "b": 1}"#,
        "{(.k | debug | select(.)): 1}",
        r#"def f: debug; {"a": (.k | f | select(.))}"#,
    ] {
        let expr = parse_with_mode_and_extensions(union, ParserMode::Yq, true).unwrap();
        let entries = match expr {
            Expr::Object(entries) => entries,
            Expr::FuncDef { then, .. } => match *then {
                Expr::Object(entries) => entries,
                other => panic!("{union}: {other:?}"),
            },
            other => panic!("{union}: {other:?}"),
        };
        assert_eq!(
            yq_object_route::<YqSemantics>(&entries, false),
            ObjectRoute::Union,
            "{union}"
        );
    }
    // jq has no such rule: its cross product is the answer whatever the operands are.
    let jq = parse_with_mode_and_extensions(r#"{"a": empty}"#, ParserMode::Jq, false).unwrap();
    let Expr::Object(entries) = jq else { panic!() };
    assert_eq!(
        yq_object_route::<JqSemantics>(&entries, false),
        ObjectRoute::Fanout
    );
}

/// #8167: in a program known to have no effect, the first entry that holds a call streams.
#[cfg(feature = "std")]
#[test]
fn yq_object_route_streams_a_pure_call_8167() {
    use crate::jq::parser::{parse_with_mode_and_extensions, ParserMode};
    let route = |src: &str, optional| {
        let expr = parse_with_mode_and_extensions(src, ParserMode::Yq, true).unwrap();
        set_yq_calls_are_pure(Some(&expr));
        let Expr::FuncDef { then, .. } = &expr else {
            panic!("{src}: {expr:?}")
        };
        let Expr::Object(entries) = &**then else {
            panic!("{src}: {then:?}")
        };
        yq_object_route::<YqSemantics>(entries, optional)
    };
    let lone = r#"def f: 1; {"a": f}"#;
    assert_eq!(route(lone, false), ObjectRoute::Fanout);
    assert_eq!(route(lone, true), ObjectRoute::Union);
    for around in [
        r#"def f: 1; {"a": .k, "b": f, "c": f}"#,
        r#"def f: 1; {(f): f, "b": f}"#,
    ] {
        assert_eq!(route(around, false), ObjectRoute::Around(1), "{around}");
    }
    for union in [
        "def f: 1; {(f): 1}",
        r#"def f: 1; {"a": f, "b"}"#,
        r#"def f: debug; {"a": f, "b": 2}"#,
        r#"def f: load("x"); {"a": f, "b": 2}"#,
    ] {
        assert_eq!(route(union, false), ObjectRoute::Union, "{union}");
    }
}

/// #4236: `min`/`max` of an empty array or a scalar, and `to_entries`/`with_entries`/`split` of
/// `null`, answer nothing in yq (pinned in the CLI suite) where jq answers `null` or raises;
/// a mapping is the extremum of its values. The owned evaluator's own arms, which the
/// CLI's generic evaluator bridges to.
#[test]
fn yq_builtins_with_nothing_to_work_on_answer_nothing_in_the_owned_evaluator_4236() {
    let run = |json: &[u8], filter: &str, yq: bool| {
        let index = JsonIndex::build(json);
        let expr = parse_with_mode_and_extensions(
            filter,
            if yq { ParserMode::Yq } else { ParserMode::Jq },
            true,
        )
        .expect("parses");
        let join = |values: Vec<OwnedValue>| {
            values
                .iter()
                .map(OwnedValue::to_json)
                .collect::<Vec<_>>()
                .join(" ")
        };
        if yq {
            let result = eval::<Vec<u64>, YqSemantics>(&expr, index.root(json));
            if matches!(result, QueryResult::Error(_)) {
                return "error".to_string();
            }
            join(result.collect_owned::<YqSemantics>())
        } else {
            let result = eval::<Vec<u64>, JqSemantics>(&expr, index.root(json));
            if matches!(result, QueryResult::Error(_)) {
                return "error".to_string();
            }
            join(result.collect_owned::<JqSemantics>())
        }
    };
    for (json, filter, yq, jq) in [
        (&b"[]"[..], "min", "", "null"),
        (b"[]", "max", "", "null"),
        (b"{}", "min", "", "error"),
        (b"1", "max", "", "error"),
        (b"null", "to_entries", "", "error"),
        (b"null", "with_entries(.)", "", "error"),
        (b"null", "split(\",\")", "", "error"),
        (b"{\"a\":2,\"b\":1}", "min", "1", "error"),
        (b"{\"a\":2,\"b\":1}", "max", "2", "error"),
        (b"[3,1,2]", "min", "1", "1"),
        (b"\"a,b\"", "split(\",\")", "[\"a\",\"b\"]", "[\"a\",\"b\"]"),
    ] {
        assert_eq!(run(json, filter, true), yq, "yq: {filter}");
        assert_eq!(run(json, filter, false), jq, "jq: {filter}");
    }
}

/// #4139: yq's `as` runs its body once, with the variable unset, when the
/// source has no output. The CLI is served by the generic evaluator, so the
/// owned evaluator's two `as` implementations (`eval_as` through `eval_full`,
/// `each_as` through `eval_each`) are pinned here; every row was captured from
/// yq v4.53.3 and the jq half keeps its generator model.
#[test]
fn yq_empty_as_source_runs_the_body_once_in_the_owned_evaluators_4139() {
    let json = br"[1,2,3]";
    let index = JsonIndex::build(json);
    let join = |values: Vec<OwnedValue>| {
        values
            .iter()
            .map(OwnedValue::to_json)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let streamed = |expr: &Expr| {
        let mut items = Vec::new();
        let flow = eval_each::<Vec<u64>, YqSemantics>(
            expr,
            index.root(json).value(),
            false,
            &mut |item| {
                items.push(item);
                Demand::Continue
            },
        );
        assert!(matches!(flow, Flow::Exhausted), "{expr:?}");
        join(items_to_result_checked::<_, YqSemantics>(items).collect_owned::<YqSemantics>())
    };
    for (filter, expected) in [
        ("select(false) as $y | 3", "3"),
        (".[] as $y | select(false) as $z | $y", "1 2 3"),
        ("[.[] | select(false) as $z | .]", "[1,2,3]"),
        ("select(false) as $y | $y", ""),
        (r#"(.[] | select(. > 5)) as $y | "ran""#, r#""ran""#),
        (".[] as $x | $x * 2", "2 4 6"),
    ] {
        let expr =
            parse_with_mode_and_extensions(filter, ParserMode::Yq, false).expect("filter parses");
        let full = eval_full::<Vec<u64>, YqSemantics>(&expr, index.root(json));
        assert_eq!(
            join(full.collect_owned::<YqSemantics>()),
            expected,
            "eval_full: {filter}"
        );
        assert_eq!(streamed(&expr), expected, "eval_each: {filter}");
    }
    // jq: the body runs per output of the source, so none.
    let expr = parse("select(false) as $y | 3").expect("filter parses");
    let jq = eval_full::<Vec<u64>, JqSemantics>(&expr, index.root(json));
    assert_eq!(jq.collect_owned::<JqSemantics>().len(), 0);
}

/// #5261: a source that bound nothing still runs its context-free stages against
/// the empty context it left, in the owned evaluators' two `as` implementations
/// (`eval_as` through `eval_full`, `each_as` through `eval_each`) as on the CLI's
/// generic one. Every row was captured from yq v4.53.3.
#[cfg(feature = "std")] // the read-only absent-key scope is a no-op without `std`
#[test]
fn yq_as_source_runs_context_free_stages_on_the_empty_context_in_the_owned_evaluators_5261() {
    let json = br#"{"a":1}"#;
    let index = JsonIndex::build(json);
    let join = |values: Vec<OwnedValue>| {
        values
            .iter()
            .map(OwnedValue::to_json)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let streamed = |expr: &Expr| {
        let mut items = Vec::new();
        let flow = eval_each::<Vec<u64>, YqSemantics>(
            expr,
            index.root(json).value(),
            false,
            &mut |item| {
                items.push(item);
                Demand::Continue
            },
        );
        (
            flow,
            join(items_to_result_checked::<_, YqSemantics>(items).collect_owned::<YqSemantics>()),
        )
    };
    let yq = |filter: &str| {
        parse_with_mode_and_extensions(filter, ParserMode::Yq, false).expect("filter parses")
    };
    for (filter, expected) in [
        (r#"(.zz | "s") as $y | [$y]"#, r#"["s"]"#),
        ("(.zz | [.]) as $y | [$y]", "[[]]"),
        ("(.zz | 1 + 1) as $y | $y", "2"),
        ("(.zz | length) as $y | [$y]", "[]"),
        (r#"(.zz | "s" | length) as $y | $y"#, "1"),
    ] {
        let expr = yq(filter);
        let full = eval_full::<Vec<u64>, YqSemantics>(&expr, index.root(json));
        assert_eq!(
            join(full.collect_owned::<YqSemantics>()),
            expected,
            "eval_full: {filter}"
        );
        let (flow, out) = streamed(&expr);
        assert!(matches!(flow, Flow::Exhausted), "eval_each: {filter}");
        assert_eq!(out, expected, "eval_each: {filter}");
    }
    // `error` raises however empty the context it runs against is.
    for filter in [
        r#"(.zz | error("x")) as $y | 1"#,
        r#"(.zz | length | error("x")) as $y | $y"#,
        r#"(select(false) | error("x")) as $y | 1"#,
    ] {
        let expr = yq(filter);
        let full = eval_full::<Vec<u64>, YqSemantics>(&expr, index.root(json));
        assert!(
            matches!(&full, QueryResult::Error(e) if e.message == "x"),
            "eval_full: {filter}: {full:?}"
        );
        let (flow, out) = streamed(&expr);
        assert!(matches!(flow, Flow::Escaped(_)), "eval_each: {filter}");
        assert_eq!(out, "", "eval_each: {filter}");
    }
    // jq mode binds the absent key as `null`, so `error` runs on it as before.
    let expr = parse(r#"(.zz | "s") as $y | $y"#).expect("filter parses");
    let jq = eval_full::<Vec<u64>, JqSemantics>(&expr, index.root(json));
    assert_eq!(join(jq.collect_owned::<JqSemantics>()), r#""s""#);
}

/// #4182: `object_from_pairs` is where a construction's pairs become an
/// object. jq keeps the last value of a repeated key; yq deep-merges a map
/// over a map and otherwise takes the later value, folding left, and a
/// repeated key keeps the position of its first appearance.
#[test]
fn object_from_pairs_merges_a_repeated_key_in_yq_only_4182() {
    let value = |json: &str| {
        let index = JsonIndex::build(json.as_bytes());
        crate::jq::eval_generic::to_owned_cursor::<JqSemantics, _>(&index.root(json.as_bytes()))
            .expect("decodes")
    };
    let pairs = |rows: &[(&str, &str)]| {
        rows.iter()
            .map(|(k, v)| ((*k).to_string(), value(v)))
            .collect::<Vec<_>>()
    };
    let render = |map: ObjectMapOf<OwnedValue>| OwnedValue::Object(map).to_json();
    for (rows, jq, yq) in [
        (
            &[("a", r#"{"x":1}"#), ("a", r#"{"y":2}"#)][..],
            r#"{"a":{"y":2}}"#,
            r#"{"a":{"x":1,"y":2}}"#,
        ),
        (
            &[("a", r#"{"x":1}"#), ("b", "0"), ("a", r#"{"y":2}"#)][..],
            r#"{"a":{"y":2},"b":0}"#,
            r#"{"a":{"x":1,"y":2},"b":0}"#,
        ),
        // Three of a kind fold left, and nested maps merge at every level.
        (
            &[
                ("a", r#"{"p":{"q":1}}"#),
                ("a", r#"{"p":{"r":2}}"#),
                ("a", r#"{"p":{"q":3}}"#),
            ][..],
            r#"{"a":{"p":{"q":3}}}"#,
            r#"{"a":{"p":{"q":3,"r":2}}}"#,
        ),
        // Anything but a map over a map: the later value wins in both.
        (
            &[("a", "[1]"), ("a", "[2]")][..],
            r#"{"a":[2]}"#,
            r#"{"a":[2]}"#,
        ),
        (
            &[("a", r#"{"x":1}"#), ("a", "2")][..],
            r#"{"a":2}"#,
            r#"{"a":2}"#,
        ),
        (
            &[("a", "2"), ("a", r#"{"x":1}"#)][..],
            r#"{"a":{"x":1}}"#,
            r#"{"a":{"x":1}}"#,
        ),
        (
            &[("a", r#"{"x":1}"#), ("a", "null")][..],
            r#"{"a":null}"#,
            r#"{"a":null}"#,
        ),
        (
            &[("a", "null"), ("a", r#"{"x":1}"#)][..],
            r#"{"a":{"x":1}}"#,
            r#"{"a":{"x":1}}"#,
        ),
        (
            &[("a", "[1]"), ("a", r#"{"x":1}"#)][..],
            r#"{"a":{"x":1}}"#,
            r#"{"a":{"x":1}}"#,
        ),
        // Distinct keys are untouched.
        (
            &[("a", r#"{"x":1}"#), ("b", r#"{"y":2}"#)][..],
            r#"{"a":{"x":1},"b":{"y":2}}"#,
            r#"{"a":{"x":1},"b":{"y":2}}"#,
        ),
        (&[][..], "{}", "{}"),
    ] {
        assert_eq!(
            render(object_from_pairs::<JqSemantics, _>(pairs(rows)).unwrap()),
            jq,
            "jq: {rows:?}"
        );
        assert_eq!(
            render(object_from_pairs::<YqSemantics, _>(pairs(rows)).unwrap()),
            yq,
            "yq: {rows:?}"
        );
    }
}

/// #6833: a call to a `def` with no parameters whose body is a string's `length` costs what the
/// `length` written inline costs, in the stages that hold a bound computed string: it used to
/// write the string out and index it again once per call. `reindex_count` counts every
/// serialize-and-index of an `OwnedValue`. The answers are the same, and a `def` the door
/// declines (a parameter) still takes the bridge once per call, so the counter is not one that
/// reads zero for everything.
#[test]
fn a_parameterless_def_of_length_is_answered_from_the_string_6833() {
    use crate::jq::value::reindex_count;
    fn run<S: EvalSemantics>(filter: &str) -> (String, usize) {
        let expr = parse(filter).expect("filter parses");
        let doc = alloc::rc::Rc::new(
            OwnedValue::String("h\u{e9}llo".into())
                .reindexed_without_provenance::<JqSemantics>()
                .expect("shallow"),
        );
        let before = reindex_count::get();
        let answer = eval::<Vec<u64>, S>(&expr, doc.root())
            .collect_owned::<S>()
            .iter()
            .map(OwnedValue::to_json)
            .collect::<Vec<_>>()
            .join(" ");
        (answer, reindex_count::get() - before)
    }
    // jq mode takes the range body (the bound-value route), both modes the `reduce` step.
    let jq = |body: &str| {
        run::<JqSemantics>(&format!(
            "ascii_downcase | . as $t | [range(40) | ($t | {body})] | length"
        ))
    };
    let reduce = |body: &str| {
        format!("ascii_downcase | . as $t | reduce range(40) as $i (0; . + ($t | {body}))")
    };
    let (inline, inline_count) = jq("length");
    assert_eq!(inline, "40");
    let (called, called_count) = run::<JqSemantics>(
        "def f: length; ascii_downcase | . as $t | [range(40) | ($t | f)] | length",
    );
    assert_eq!(called, "40");
    // Not once per call: the bridge reads 82 here with the door off, the door 3 or fewer.
    assert!(
        called_count <= inline_count && called_count < 10,
        "the call is answered from the string: {called_count} against {inline_count}"
    );
    let (bridged, bridged_count) = run::<JqSemantics>(
        "def f(x): length; ascii_downcase | . as $t | [range(40) | ($t | f(1))] | length",
    );
    assert_eq!(bridged, "40");
    assert!(
        bridged_count >= inline_count + 40,
        "a parameter keeps the bridge: {bridged_count} against {inline_count}"
    );
    // A container is counted off the tree by the same door, which is not the string's.
    for input in ["[1,2,3] | map(.)", "{\"a\":1,\"b\":2} | with_entries(.)"] {
        let program =
            |body: &str| format!("{input} | . as $t | [range(40) | ($t | {body})] | length");
        let (inline, inline_count) = run::<JqSemantics>(&program("length"));
        let (called, called_count) =
            run::<JqSemantics>(&format!("def f: length; {}", program("f")));
        assert_eq!(called, inline, "{input}");
        assert!(
            called_count <= inline_count && called_count < 10,
            "{input}: {called_count} against {inline_count}"
        );
    }
    for (name, run) in [
        ("jq", run::<JqSemantics> as fn(&str) -> (String, usize)),
        ("yq", run::<YqSemantics>),
    ] {
        let (inline, inline_count) = run(&reduce("length"));
        let (called, called_count) = run(&format!("def f: length; {}", reduce("f")));
        assert_eq!(called, inline, "{name}");
        assert!(
            called_count <= inline_count,
            "{name}: {called_count} against {inline_count}"
        );
    }
}

/// #3479: a construct the generic evaluator bridges to the owned evaluator
/// evaluates over the DOM document's existing text and index when it is
/// handed the whole document, instead of writing the decoded value out and
/// indexing it again. `reindex_count` counts every serialize-and-index of an
/// `OwnedValue`: building the document is one, and the registered route adds
/// no second, where the unregistered `eval` over the same document adds one
/// per bridged call.
#[cfg(feature = "regex")]
#[test]
fn registered_document_bridges_without_reindexing_3479() {
    use crate::jq::value::reindex_count;
    let line = OwnedValue::String(r#"{"id":7,"name":"User7"}"#.into());
    let run = |filter: &str, registered: bool| {
        let expr = parse(filter).expect("filter parses");
        let before = reindex_count::get();
        let doc = alloc::rc::Rc::new(
            line.reindexed_without_provenance::<JqSemantics>()
                .expect("shallow"),
        );
        let result = if registered {
            eval_reindexed_document::<YqSemantics>(&expr, &doc)
        } else {
            eval::<Vec<u64>, YqSemantics>(&expr, doc.root())
        };
        let answer = result
            .collect_owned::<YqSemantics>()
            .iter()
            .map(OwnedValue::to_json)
            .collect::<Vec<_>>()
            .join(" ");
        (answer, reindex_count::get() - before)
    };
    for (filter, expected) in [
        (r#"test("User")"#, "true"),
        (
            r#"select(test("User"))"#,
            r#""{\"id\":7,\"name\":\"User7\"}""#,
        ),
        (r#". + "x""#, r#""{\"id\":7,\"name\":\"User7\"}x""#),
        ("fromjson | .id", "7"),
        (r#"fromjson | .name + "x""#, r#""User7x""#),
        (r#"sub("User";"U")"#, r#""{\"id\":7,\"name\":\"U7\"}""#),
        // A partial slice has no native arm: it reaches `eval_single`'s
        // catch-all, which bridged without consulting the registered
        // document and paid a second serialize-and-index per line.
        (".[0:3]", r#""{\"i""#),
        (".[2:]", r#""id\":7,\"name\":\"User7\"}""#),
        (".[:2]", r#""{\"""#),
    ] {
        let (plain, plain_reindexes) = run(filter, false);
        let (rooted, rooted_reindexes) = run(filter, true);
        assert_eq!(plain, expected, "unregistered: {filter}");
        assert_eq!(rooted, expected, "registered: {filter}");
        // Building the document is the only serialization the registered
        // route performs; the unregistered one adds one per bridged call
        // (`. + "x"` is answered natively there, so it adds none).
        if filter.contains(r#".name + "x""#) {
            // An arithmetic stage that is not `. + <literal>` still
            // writes its owned operand out; only the document is reused.
            assert!(rooted_reindexes < plain_reindexes, "{filter}");
        } else {
            assert_eq!(rooted_reindexes, 1, "{filter}: registered");
        }
        assert!(plain_reindexes >= 1, "{filter}: unregistered");
        if filter != r#". + "x""# {
            assert!(
                plain_reindexes >= 2,
                "{filter}: the unregistered route bridges ({plain_reindexes})"
            );
        }
    }
    // A value the filter computed is not the document, so it still bridges.
    assert!(run(r#"[.] | .[0] | test("User")"#, true).1 >= 1);
}

/// #3479: the fast path the registered bridge takes answers every outcome
/// the round trip would have, without writing the decoded value out again:
/// no output (in yq a scalar has no fields), an error, and an error `?`
/// leaves alone (a negative index past the front of an array raises in yq
/// whatever `?` says, #2254). The unregistered route is the oracle, and
/// `reindex_count` shows which one answered.
#[test]
fn registered_document_bridge_fast_path_outcomes_3479() {
    use crate::jq::value::reindex_count;
    let run = |line: &str, filter: &str, registered: bool| {
        let expr = parse(filter).expect("filter parses");
        let before = reindex_count::get();
        let doc = alloc::rc::Rc::new(
            OwnedValue::String(line.into())
                .reindexed_without_provenance::<JqSemantics>()
                .expect("shallow"),
        );
        let result = if registered {
            eval_reindexed_document::<YqSemantics>(&expr, &doc)
        } else {
            eval::<Vec<u64>, YqSemantics>(&expr, doc.root())
        };
        let answer = match result {
            QueryResult::Error(e) => format!("error: {e}"),
            other => other
                .collect_owned::<YqSemantics>()
                .iter()
                .map(OwnedValue::to_json)
                .collect::<Vec<_>>()
                .join(" "),
        };
        (answer, reindex_count::get() - before)
    };
    for (line, filter, expected, bridged) in [
        ("7", "fromjson | .a", "", true),
        (
            "[1]",
            "fromjson | .a",
            r#"error: Cannot index array with string "a""#,
            true,
        ),
        (
            "[1]",
            "fromjson | .[-5]?",
            "error: index [-5] out of range, array size is 1",
            false,
        ),
    ] {
        let (plain, plain_reindexes) = run(line, filter, false);
        let (rooted, rooted_reindexes) = run(line, filter, true);
        assert_eq!(plain, expected, "unregistered: {filter} on {line}");
        assert_eq!(rooted, expected, "registered: {filter} on {line}");
        if bridged {
            // Building the document is the registered route's only
            // serialization; the unregistered one adds one for the stage
            // after `fromjson`.
            assert_eq!(rooted_reindexes, 1, "{filter} on {line}: registered");
            assert!(plain_reindexes >= 2, "{filter} on {line}: unregistered");
        }
    }
}

/// #3479: the scalar door answers a scalar the way the index route does,
/// errors and the yq-mode empty field of a scalar included, and declines a
/// container and every filter the owned fast path does not know, so the
/// caller goes on to the index route for them. The index route
/// (`eval_reindexed_document` over the re-indexed value) is the oracle.
///
/// Each filter says whether the door must answer it. Without that, a filter
/// the door stopped answering would only skip the comparison below and the
/// test would pass on a speed-only regression. A filter marked `false` is
/// compared whenever the door does answer it, but is not required to.
#[test]
fn registered_document_scalar_door_agrees_with_the_index_route_3479() {
    // A non-finite float shows as itself: `to_json` prints all of them as
    // `null`, which would let a NaN that came back as `null` pass.
    let show = |value: &OwnedValue| match value {
        OwnedValue::Float(f) if !f.is_finite() => format!("float {f}"),
        other => other.to_json(),
    };
    let render = |result: QueryResult<'_, Vec<u64>>| match result {
        QueryResult::Error(e) => format!("error: {e}"),
        other => other
            .collect_owned::<YqSemantics>()
            .iter()
            .map(show)
            .collect::<Vec<_>>()
            .join(" "),
    };
    let scalars = [
        OwnedValue::String("User7".into()),
        OwnedValue::String("a\"b\\c\n".into()),
        OwnedValue::String(String::new().into()),
        // Past the width an error message previews a value to.
        OwnedValue::String("a line of raw text that is well past any error preview".into()),
        OwnedValue::Int(7),
        OwnedValue::Int(i64::MAX),
        OwnedValue::Float(1.5),
        OwnedValue::Float(-0.0),
        OwnedValue::Float(f64::NAN),
        OwnedValue::Float(f64::INFINITY),
        OwnedValue::Float(f64::NEG_INFINITY),
        // A number that keeps the spelling it was read with.
        OwnedValue::from_number_literal::<YqSemantics>("1e3"),
        OwnedValue::from_number_literal::<YqSemantics>("1.50"),
        OwnedValue::from_number_literal::<YqSemantics>("100000000000000000000"),
        OwnedValue::Bool(true),
        OwnedValue::Null,
    ];
    for (filter, door_must_answer) in [
        (".", true),
        (r#". + "x""#, true),
        (". + 1", true),
        (". + {}", true),
        (".a", true),
        (".[0]", true),
        (".[-1]", true),
        ("tostring", true),
        (r#"type == "string""#, true),
        (r#". == "User7""#, true),
        ("length", false),
        (".[0:3]", false),
        ("[.]", false),
    ] {
        let expr = parse(filter).expect("filter parses");
        for value in &scalars {
            let Some(door) = eval_owned_scalar_fast::<YqSemantics>(&expr, value) else {
                assert!(!door_must_answer, "{filter} on {value:?}: declined");
                continue;
            };
            let doc = alloc::rc::Rc::new(
                value
                    .reindexed_without_provenance::<JqSemantics>()
                    .expect("shallow"),
            );
            let oracle = eval_reindexed_document::<YqSemantics>(&expr, &doc);
            assert_eq!(render(door), render(oracle), "{filter} on {value:?}");
        }
    }
    // A container, and a filter outside the fast path, are declined.
    let object = OwnedValue::object_from([("a".to_string(), OwnedValue::Int(1))]);
    let expr = parse(".a").expect("filter parses");
    assert!(eval_owned_scalar_fast::<YqSemantics>(&expr, &object).is_none());
    let expr = parse("ascii_downcase").expect("filter parses");
    assert!(eval_owned_scalar_fast::<YqSemantics>(&expr, &scalars[0]).is_none());
}

/// #3479: `path(f)` at the root of a registered document. A `-R` line is a
/// string, which the document remembers, so the bridge reads it back
/// instead of decoding the text; any other root is decoded from its cursor.
/// The unregistered route is the oracle for both.
#[test]
fn registered_document_path_builtin_at_the_root_3479() {
    for (root, filter, expected) in [
        (
            OwnedValue::String("abc".into()),
            r#"path(select(. == "abc"))"#,
            "[]",
        ),
        (
            OwnedValue::object_from([
                ("a".to_string(), OwnedValue::Int(1)),
                ("b".to_string(), OwnedValue::Int(2)),
            ]),
            "path(.[] | select(. > 1))",
            r#"["b"]"#,
        ),
    ] {
        let expr = parse(filter).expect("filter parses");
        let doc = alloc::rc::Rc::new(
            root.reindexed_without_provenance::<JqSemantics>()
                .expect("shallow"),
        );
        let render = |result: QueryResult<'_>| match result {
            QueryResult::Error(e) => format!("error: {e}"),
            other => other
                .collect_owned::<YqSemantics>()
                .iter()
                .map(OwnedValue::to_json)
                .collect::<Vec<_>>()
                .join(" "),
        };
        assert_eq!(
            render(eval::<Vec<u64>, YqSemantics>(&expr, doc.root())),
            expected,
            "unregistered: {filter}"
        );
        assert_eq!(
            render(eval_reindexed_document::<YqSemantics>(&expr, &doc)),
            expected,
            "registered: {filter}"
        );
    }
}

/// #3479: `path(f)` over a document holding a NaN literal (`nan` in JSON
/// input, `.nan` in YAML). A NaN literal is not an identity of the bridge
/// (`reindex_bridge_is_identity`), so the resolver cannot walk the tree it
/// decoded: the builtin crosses to the owned evaluator over a document
/// written from it, here with no registered document to reuse. jq 1.7.1
/// answers `["a"]` and `["b"]` for the same query on the same text.
#[test]
fn path_builtin_over_a_nan_literal_crosses_to_the_owned_evaluator_3479() {
    let text: &[u8] = br#"{"a":nan,"b":2}"#;
    let index = JsonIndex::build(text);
    let expr = parse("path(.[] | select(. != 1))").expect("filter parses");
    let show = |values: Vec<OwnedValue>| {
        values
            .iter()
            .map(OwnedValue::to_json)
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(
        show(eval::<Vec<u64>, JqSemantics>(&expr, index.root(text)).collect_owned::<JqSemantics>()),
        r#"["a"] ["b"]"#
    );
    assert_eq!(
        show(eval::<Vec<u64>, YqSemantics>(&expr, index.root(text)).collect_owned::<YqSemantics>()),
        r#"["a"] ["b"]"#
    );
}

/// #3479: two shapes whose coverage came from `succinctly yq`'s old DOM
/// route, which ran on eval.rs's own evaluator, and now has to be pinned
/// on the one it runs on.
///
/// A `select` whose condition produces no output keeps nothing
/// (`push_generic_truthiness`' empty arm), in both modes. And a path
/// walked over an owned value -- what a write leaves behind -- that
/// iterates a scalar under `?` finds nothing to step into: an error the
/// `?` swallows in jq, an empty answer in yq (`walk_path`'s `Iterate` arm).
#[test]
fn empty_select_condition_and_scalar_iteration_after_a_write_3479() {
    let text: &[u8] = br#"{"a":[1,2],"b":3}"#;
    let index = JsonIndex::build(text);
    let show = |values: Vec<OwnedValue>| {
        values
            .iter()
            .map(OwnedValue::to_json)
            .collect::<Vec<_>>()
            .join(" ")
    };
    for (filter, expected) in [
        ("select(empty)", ""),
        ("[.a[] | select(empty)]", "[]"),
        ("select(.a[] | select(. > 5))", ""),
        (".x = 1 | [path(.b[]?)]", "[]"),
    ] {
        let expr = parse(filter).expect("filter parses");
        assert_eq!(
            show(
                eval::<Vec<u64>, JqSemantics>(&expr, index.root(text))
                    .collect_owned::<JqSemantics>()
            ),
            expected,
            "jq: {filter}"
        );
        assert_eq!(
            show(
                eval::<Vec<u64>, YqSemantics>(&expr, index.root(text))
                    .collect_owned::<YqSemantics>()
            ),
            expected,
            "yq: {filter}"
        );
    }
}

/// #3479: the registration is a stack of dynamic extents. It ends with the
/// call, nests without hiding the outer document, and unwinds with a panic,
/// so a later evaluation never matches a stale document.
#[test]
fn reindexed_document_registration_is_scoped_3479() {
    use crate::jq::eval_generic::with_reindexed_document;
    let make = |text: &str| {
        alloc::rc::Rc::new(
            OwnedValue::String(text.into())
                .reindexed_without_provenance::<JqSemantics>()
                .expect("shallow"),
        )
    };
    let (outer, inner) = (make("outer"), make("inner"));
    let witness = |doc: &alloc::rc::Rc<crate::jq::ReindexedDoc>| RootWitness::of(Some(&doc.root()));
    let found = |doc: &alloc::rc::Rc<crate::jq::ReindexedDoc>| {
        crate::jq::eval_generic::registered_reindexed_root(&witness(doc)).is_some()
    };
    assert!(!found(&outer));
    with_reindexed_document(&outer, || {
        assert!(found(&outer) && !found(&inner));
        with_reindexed_document(&inner, || assert!(found(&outer) && found(&inner)));
        assert!(found(&outer) && !found(&inner));
    });
    assert!(!found(&outer) && !found(&inner));
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        with_reindexed_document(&outer, || panic!("unwinds"));
    }));
    assert!(unwound.is_err());
    assert!(!found(&outer), "a panic leaves no document registered");
    // A cursor into any other document, and a child of the registered one,
    // are not its root.
    let plain = JsonIndex::build(b"[1]");
    with_reindexed_document(&outer, || {
        assert!(
            crate::jq::eval_generic::registered_reindexed_root(&RootWitness::of(Some(
                &plain.root(b"[1]")
            )))
            .is_none()
        );
        assert!(crate::jq::eval_generic::registered_reindexed_root(&RootWitness::Owned).is_none());
    });
}

/// #3457: `collect_owned_checked` reports a cursor over an unreadable value as
/// an error where `collect_owned` (documented lossy) yields `null`, and
/// keeps a partial result's prefix.
#[test]
fn collect_owned_checked_reports_what_collect_owned_loses_3457() {
    let run = |json: &str, filter: &str| {
        let index = JsonIndex::build(json.as_bytes());
        let expr = parse(filter).expect("filter parses");
        let root = index.root(json.as_bytes());
        let lossy = eval::<Vec<u64>, JqSemantics>(&expr, root)
            .collect_owned::<JqSemantics>()
            .iter()
            .map(OwnedValue::to_json)
            .collect::<Vec<_>>();
        let checked = eval::<Vec<u64>, JqSemantics>(&expr, root)
            .collect_owned_checked::<JqSemantics>()
            .map(|vs| vs.iter().map(OwnedValue::to_json).collect::<Vec<_>>());
        (lossy, checked)
    };
    // `getpath(["b"])` is a cursor naming the malformed `tru`.
    let (lossy, checked) = run(r#"{"a":1,"b":tru}"#, r#"getpath(["b"])"#);
    assert_eq!(lossy, ["null"]);
    assert!(checked
        .expect_err("must not become null")
        .is_decode_failure());
    // A navigated value that reads fine, one and many, is the same both ways.
    let (lossy, checked) = run(r#"{"a":1,"b":2}"#, ".a");
    assert_eq!(
        (lossy, checked),
        (vec!["1".to_string()], Ok(vec!["1".to_string()]))
    );
    let (lossy, checked) = run(r#"{"a":1,"b":2}"#, ".[]");
    assert_eq!(checked, Ok(vec!["1".to_string(), "2".to_string()]));
    assert_eq!(lossy, ["1", "2"]);
    // Identity is a `OneCursor`; the unreadable element is `null` in the
    // lossy form and an error in the checked one.
    let (lossy, checked) = run("[1.2.3]", ".");
    assert_eq!(lossy, ["[null]"]);
    assert!(checked
        .expect_err("must not become null")
        .is_decode_failure());
    // Owned results and a partial result's prefix.
    assert_eq!(
        run("[]", "1, 2").1,
        Ok(vec!["1".to_string(), "2".to_string()])
    );
    assert_eq!(run("[]", r#"1, error("x")"#).1, Ok(vec!["1".to_string()]));
    assert_eq!(run("[]", "empty").1, Ok(vec![]));
    assert_eq!(run("[]", r#"error("x")"#).1, Ok(vec![]));
}

/// #3457: `eval_lenient` keeps an owned result made only of `null`/booleans
/// (so `.missing` still yields `null`) and drops any owned result holding
/// another value whole, rather than returning a truncated list.
#[test]
fn eval_lenient_keeps_owned_null_and_bool_3457() {
    let run = |json: &str, filter: &str| {
        let index = JsonIndex::build(json.as_bytes());
        let expr = parse(filter).expect("filter parses");
        eval_lenient::<Vec<u64>, JqSemantics>(&expr, index.root(json.as_bytes()))
            .iter()
            .map(|v| to_owned_lossy::<JqSemantics, _>(v).to_json())
            .collect::<Vec<_>>()
    };
    assert_eq!(run(r#"{"a":1}"#, ".missing"), ["null"]);
    assert_eq!(run("[1]", ". == [1]"), ["true"]);
    assert_eq!(run("[1]", "1 + 1"), Vec::<String>::new());
    assert_eq!(run("[1]", r#""a" + "b""#), Vec::<String>::new());
    assert_eq!(run("[1]", "(true, false, null)"), ["true", "false", "null"]);
    // Not `["true", "false", "null"]`: the `5` cannot be carried, and a
    // list without it would read as the whole answer.
    assert_eq!(run("[1]", "(true, 5, false, null)"), Vec::<String>::new());
    assert_eq!(
        run("[1,2,3]", r#".[] | if . > 1 then "big" else null end"#),
        Vec::<String>::new()
    );
    assert_eq!(run("[1]", "empty"), Vec::<String>::new());
}

/// #3862: `fans_out` lets a comma through only when every sibling is a pipe or
/// cannot move the register. The second predicate must also accept everything
/// [`cannot_move_register`] accepts, or a body that cannot split would be
/// withheld, and must refuse a sibling that navigates without a pipe.
#[test]
fn test_sibling_sees_register_uniformly_agrees_with_cannot_move_register_3862() {
    use crate::jq::parser::parse;
    for src in [
        "$w",
        "1",
        ".",
        "{a: .a}",
        "($w, 1)",
        "(($w | .a) // $w)",
        "($w | .a)?",
        "try ($w | .a)",
        "($w | .a[]), $w",
        "\"x\"",
    ] {
        let expr = parse(src).unwrap();
        if cannot_move_register(&expr) {
            assert!(sibling_sees_register_uniformly(&expr), "{src}");
        }
    }
    for (src, uniform) in [
        ("$w | .a", true),
        ("($w | .a)?", true),
        ("try ($w | .a)", true),
        ("(($w | .a) // $w)", true),
        ("(($w | .a), $w)", true),
        ("$w", true),
        // #3932: a plain navigation is read, alone or under a wrapper that adds no movement.
        (".a", true),
        (".a?", true),
        ("first(.a)", true),
        ("(($w | .a) // .b)", true),
        // #3974: `select(f)` forwards the branch it keeps, whatever its condition reads.
        ("select(.a)", true),
        ("select(true)", true),
        ("select(.a[.b])", true),
        // A handler, a computed key and an unlisted builtin are not.
        ("try (.a) catch 1", false),
        (".a[.b]", false),
        ("now", false),
    ] {
        assert_eq!(
            sibling_sees_register_uniformly(&parse(src).unwrap()),
            uniform,
            "sibling_sees_register_uniformly({src})"
        );
    }
    // `fans_out` follows it: a comma of such siblings stays, one with a sibling it cannot
    // read still counts (#3145), and a call above the pipes does too.
    for (src, fans) in [
        ("try (($w | .a[]), $w)", false),
        ("($w | .a), ($w | .b)", false),
        ("try ($w | .a, .b?)", false),
        // #3932: a sibling that is a plain navigation no longer withholds -- it resolves
        // against the accumulator and raises where jq raises.
        ("try (.a?, $w)", false),
        ("try (($w | .a), first(.b))", false),
        ("try (($w | .a), .b)", false),
        ("try (($w | .a), .[]?)", false),
        // A bare register-neutral builtin is read by the comma itself (#3960, `abs` since
        // #4041); one the register analysis does not list and that can hand its input back
        // by pointer (`min`) is not one, nor is a call or a navigation that wraps something
        // else, so the register stays withheld.
        ("try (($w | .a), now)", false),
        ("try (($w | .a), input_line_number)", false),
        ("try (($w | .a), floor)", false),
        ("try (($w | .a), abs)", false),
        ("try (($w | .a), min)", true),
        ("try (($w | .a), pow(.; 2))", true),
        ("try (($w | .a), (.a | length))", false),
        ("try (($w | .a), .a[.b])", true),
        // The wrappers that add no movement recurse: a navigation one layer down counts.
        ("try (($w | .a), (.a, .b))", false),
        ("try (($w | .a), first(.a, .b))", false),
        ("try (($w | .a), last(.a))", false),
        ("try (($w | .a), (.b // 3))", false),
        ("try (($w | .a), limit(1; .a))", false),
        // `select(f)` forwards the branch it keeps and runs `f` as a subexp (#3974).
        ("try (($w | .a), select(.a))", false),
        ("try (($w | .a), select(.a[.b]))", false),
        ("try (($w | .a), f)", true),
        // #4492: a fold is one flow, not siblings, wherever the walk meets it above a pipe;
        // what it nests is its own to judge. A comma that has a fold as a sibling still
        // counts, and so does a fold that reads a frozen `$var`.
        ("foreach (1,2) as $i (1; try .a; .)", false),
        ("reduce (1,2) as $i (1; try .a)", false),
        ("-(foreach (1,2) as $i (1; try .a; .))", false),
        ("try (foreach (1,2) as $i ((1,2); (.a, .b); .))", false),
        // #4499: a fold is a uniform sibling, like a pipe: it reads the register from the frame.
        ("(foreach (1,2) as $i (1; try .a; .), 1)", false),
        (
            "(foreach (1,2) as $i (1; try .a; .), foreach (1,2) as $j (1; .a; .))",
            false,
        ),
        ("(foreach (1,2) as $i (1; try .a; .), ($w | .b))", false),
        ("(foreach (1,2) as $i (1; try .a; .), now)", false),
        ("(foreach (1,2) as $i (1; try .a; .), f)", true),
        ("(foreach (1,2) as $i (1; try .a; .), min)", true),
        // #4499: ...and so is a fold inside an `isempty` operand, which the exemption for the
        // operand's own fan-out (a `?//` bind, #4354) does not change; a call beside it
        // still counts.
        ("isempty(foreach (1,2) as $i (1; .a; .))", false),
        ("isempty(foreach (1,2) as $i (1; try .a; .))", false),
        ("isempty(reduce (1,2) as $i (1; try .a))", false),
        (
            "isempty(first(foreach (1,2) as $i (null; try .a; .)))",
            false,
        ),
        ("isempty((foreach (1,2) as $i (1; try .a; .), f))", true),
    ] {
        assert_eq!(fans_out(&parse(src).unwrap()), fans, "fans_out({src})");
    }
    // #4499: ...but one that reads a frozen `$var` marker still counts. The parser spells
    // a bound variable `Expr::Var`, so the marker is spliced in as a bind would.
    let marker = Expr::TrackedVar(Rc::new(Tracked {
        value: OwnedValue::Null,
        origin: Origin::Untracked,
        node: None,
        fold_share: false,
        detached_origin: None,
        src: None,
        at_doc_root: None,
        yq_bind_slot: None,
        yq_var: false,
    }));
    let Expr::Builtin(Builtin::IsEmpty(operand)) =
        parse("isempty(foreach (1,2) as $i (1; try .a; .))").unwrap()
    else {
        panic!("expected isempty");
    };
    let Expr::Foreach {
        input,
        patterns,
        init,
        update,
        extract,
    } = *operand
    else {
        panic!("expected a foreach");
    };
    let reads_marker = Expr::Builtin(Builtin::IsEmpty(Box::new(Expr::Foreach {
        input,
        patterns,
        init,
        update: Box::new(Expr::Pipe(vec![marker, *update].into())),
        extract,
    })));
    assert!(
        fans_out(&reads_marker),
        "an isempty over a fold that reads a frozen variable counts"
    );
}
