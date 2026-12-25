use super::*;
use crate::jq::parse;
use crate::json::JsonIndex;

/// Every output of a filter over a document (as compact JSON), and how the
/// stream ended.
type Outcome = (Vec<String>, Option<String>);

/// A way of running a filter over a document.
type Runner = fn(&str, &str) -> Outcome;

/// How a stream ended, as text.
fn ended(control: Control) -> String {
    match control {
        Control::Error(e) => format!("error: {}", e.message),
        Control::Break(label) => format!("break {label}"), // patchcov: coverage tolerate-line reason="unreachable in a passing suite: no generated body breaks (#3856)"
        Control::Halt(code) => format!("halt {code}"), // patchcov: coverage tolerate-line reason="unreachable in a passing suite: no generated body halts (#3856)"
    }
}

/// [`Outcome`] of `filter` over `json`, through the collecting entry.
fn run(json: &str, filter: &str) -> Outcome {
    let index = JsonIndex::build(json.as_bytes());
    let cursor = index.root(json.as_bytes());
    let expr = parse(filter).expect("filter parses");
    let result = eval_with_cursor_using::<JqSemantics, _>(&expr, cursor);
    let mut out = Vec::new();
    let control = push_generic_owned_values::<_, JqSemantics>(result, &mut out);
    (
        out.iter().map(OwnedValue::to_json).collect(),
        control.map(ended),
    )
}

/// [`run`] through the streaming entry the CLI drives, whose sink-based
/// stages differ from the collecting entry's.
fn run_streaming(json: &str, filter: &str) -> Outcome {
    let index = JsonIndex::build(json.as_bytes());
    let cursor = index.root(json.as_bytes());
    let expr = parse(filter).expect("filter parses");
    let mut out = Vec::new();
    let mut stopped = None;
    let control = eval_each_with_cursor_using::<JqSemantics, _>(&expr, cursor, &mut |item| {
        stopped = push_generic_owned_values::<_, JqSemantics>(item, &mut out);
        stopped.is_none()
    });
    (
        out.iter().map(OwnedValue::to_json).collect(),
        stopped.or(control).map(ended),
    )
}

/// What a sweep over filters and documents tallies: both binds are run
/// through both entries, and a disagreement or an escape of the internal
/// error is recorded rather than asserted, so one run names them all.
#[derive(Default)]
struct Tally {
    mismatches: Vec<String>,
    backstop: Vec<String>,
    answers: usize,
    deferred_before: u64,
}

impl Tally {
    fn start() -> Self {
        Self {
            deferred_before: DEFERRED_TAKEN.with(core::cell::Cell::get),
            ..Self::default()
        }
    }

    /// Runs `filter` over `doc` with the node left undecoded and decoded.
    fn check(&mut self, doc: &str, filter: &str) {
        let routes: [(&str, Runner); 2] = [("collecting", run), ("streaming", run_streaming)];
        for (route, run) in routes {
            let deferred = run(doc, filter);
            let eager = with_eager_binds(|| run(doc, filter));
            // Built every time and kept only on a failure, so the recording
            // path is one executed line.
            let report = format!(
                "{filter} on {doc} ({route})\n  deferred: {deferred:?}\n  eager:    {eager:?}"
            );
            let fired = deferred
                .1
                .as_deref()
                .is_some_and(|e| e.contains("deferred variable"));
            self.mismatches
                .extend((deferred != eager).then(|| report.clone()));
            self.backstop.extend(fired.then_some(report));
            self.answers += deferred.0.len();
        }
    }

    /// Asserts nothing disagreed, the internal error never fired, and the
    /// sweep was not vacuous: it answered, and it really deferred binds.
    fn finish(self, min_answers: usize, min_deferred: u64) {
        let first = |list: &[String]| list.iter().take(5).cloned().collect::<Vec<_>>().join("\n");
        let backstop = format!(
            "the internal error fired {} times, first 5:\n{}",
            self.backstop.len(),
            first(&self.backstop)
        );
        let mismatches = format!(
            "{} disagreements, first 5:\n{}",
            self.mismatches.len(),
            first(&self.mismatches)
        );
        let deferred = DEFERRED_TAKEN.with(core::cell::Cell::get) - self.deferred_before;
        assert!(self.backstop.is_empty(), "{backstop}");
        assert!(self.mismatches.is_empty(), "{mismatches}");
        assert!(self.answers > min_answers, "only {} outputs", self.answers);
        assert!(deferred > min_deferred, "only {deferred} binds deferred");
    }
}

/// A small deterministic generator, so a failure names its seed.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, bound: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % bound
    }
}

fn random_json(rng: &mut Lcg, depth: u32) -> String {
    const KEYS: [&str; 4] = ["a", "b", "users", "k"];
    match rng.next(if depth == 0 { 4 } else { 7 }) {
        0 => rng.next(100).to_string(),
        1 => format!("\"s{}\"", rng.next(10)),
        2 => "null".into(),
        3 => ["true", "false"][rng.next(2) as usize].into(),
        4 | 5 => {
            let n = rng.next(4);
            let members: Vec<String> = (0..n)
                .map(|_| {
                    format!(
                        "\"{}\":{}",
                        KEYS[rng.next(4) as usize],
                        random_json(rng, depth - 1)
                    )
                })
                .collect();
            format!("{{{}}}", members.join(","))
        }
        _ => {
            let n = rng.next(4);
            let items: Vec<String> = (0..n).map(|_| random_json(rng, depth - 1)).collect();
            format!("[{}]", items.join(","))
        }
    }
}

/// Bodies built around `$x`: the shapes `deferred_bind_is_sound` admits,
/// the ones it refuses, and the ones that lose the cursor on the way to
/// the read.
fn bodies() -> Vec<String> {
    let navs = [
        ".", ".a", ".b", ".users", ".users[]", ".[0]", ".[]", ".missing", ".a[]?", ".[]?",
    ];
    let uses = [
        "$x",
        "$x.a",
        "$x.users",
        "$x[]?",
        "$x.users[]?",
        "($x | length)",
        "($x | keys?)",
        "($x | tojson)",
        "($x == .)",
        "($x.a // 1)",
        "[$x]",
        "{k: $x, j: .}",
        "[$x, 1]",
        "($x | type)",
        "(.a == $x.a)",
        "(. , $x)",
        "\"v=\\($x.a)\"",
    ];
    let mut out = Vec::new();
    for nav in navs {
        for read in uses {
            out.push(format!("{nav} | {read}"));
            out.push(format!("[{nav} | {read}]"));
            out.push(format!("{nav} | select({read} == .)"));
            out.push(format!("{nav} | if . then {read} else 1 end"));
            out.push(format!("({nav}, {nav}) | {read}"));
            out.push(format!("({read}, {nav})"));
            out.push(format!("try ({nav} | {read}) catch \"e\""));
            out.push(format!("{nav} as $y | {read}, $y"));
            out.push(format!("{nav} | map({read})"));
            out.push(format!("{nav} | [.[]? | {read}]"));
            out.push(format!("[limit(2; {nav} | {read})]"));
            out.push(format!("first({nav} | {read})"));
            out.push(format!(
                "reduce ({nav}) as $i (0; . + ({read} | length? // 0))"
            ));
            out.push(format!("[{nav} | path({read})?]"));
            out.push(format!("[{nav} | ({read}, 1)]"));
            out.push(format!("{nav} | {{a: {read}, b: .}}"));
            out.push(format!("{nav} | ({read} and true)"));
            out.push(format!("{nav} | ({read} or false)"));
            out.push(format!("{nav} | ({read} // 0)"));
            out.push(format!("[{nav} | .[]? | select(. == {read})]"));
            out.push(format!("{nav} as $z | $z | .a? as $w | [{read}, $w]"));
            out.push(format!("[{nav} | {read} | .. ]"));
        }
    }
    // A body that never reads the variable.
    for nav in navs {
        out.push(format!("{nav} | 1"));
        out.push(format!("[{nav}]"));
    }
    out
}

/// The deferred and the decoding bind agree on every output and on how the
/// stream ends, over every generated body and document. The internal error
/// a deferred read with no cursor raises is never among the answers.
#[test]
fn deferred_bind_agrees_with_the_decoding_bind_3856() {
    let mut docs = vec![
        r#"{"a":{"b":1},"b":2,"users":[{"a":1},{"a":2,"users":[3]}],"k":null}"#.to_string(),
        r#"{"users":[],"a":[1,[2,3]],"b":"s"}"#.to_string(),
        r#"[{"a":1},{"b":[1,2]},3,null,"x"]"#.to_string(),
        "[]".into(),
        "{}".into(),
        "7".into(),
    ];
    let mut rng = Lcg(3856);
    docs.extend((0..12).map(|_| random_json(&mut rng, 3)));

    let mut tally = Tally::start();
    for body in bodies() {
        // Bound at the root, and bound per element of an iteration.
        for filter in [
            format!(". as $x | {body}"),
            format!(".[]? | . as $x | {body}"),
            format!(".a as $x | {body}"),
            format!(".users as $x | {body}"),
            format!(".users[]? as $x | {body}"),
        ] {
            for doc in &docs {
                tally.check(doc, &filter);
            }
        }
    }
    tally.finish(1000, 5000);
}

/// The gate defers a subtree of the ambient cursor's own document and
/// nothing else (unless the body never names the variable, or a decode
/// that failed would be raised for nothing).
#[test]
fn bind_gate_defers_only_a_subtree_of_the_ambient_document_3856() {
    let (a_text, b_text) = (r#"{"k":[1,2],"s":"x","e":[]}"#, r#"{"k":[1,2]}"#);
    let a = JsonIndex::build(a_text.as_bytes());
    let b = JsonIndex::build(b_text.as_bytes());
    let a_root = a.root(a_text.as_bytes());
    let b_root = b.root(b_text.as_bytes());
    fn member<'a>(
        root: crate::json::light::JsonCursor<'a, Vec<u64>>,
        name: &str,
    ) -> crate::json::light::JsonCursor<'a, Vec<u64>> {
        root.value()
            .as_object()
            .and_then(|fields| fields.find_cursor(name).ok().flatten())
            .expect("member exists")
    }
    let (never, always) = (|| false, || true);
    fn gate<C: DocumentCursor>(
        bound: &C,
        ambient: Option<&C>,
        failed: bool,
        unused: bool,
        sound: bool,
    ) -> bool {
        may_defer_bind(bound, ambient, failed, move || unused, move || sound)
    }

    // A subtree, in the ambient document, whose reads are all sound.
    assert!(gate(&a_root, Some(&a_root), false, false, true));
    assert!(gate(
        &member(a_root, "k"),
        Some(&a_root),
        false,
        false,
        true
    ));
    // The predicate is the last word: a refused body keeps the bind eager.
    assert!(!gate(&a_root, Some(&a_root), false, false, false));
    // A node of another document cannot be resolved from the ambient cursor.
    assert!(!gate(&b_root, Some(&a_root), false, false, true));
    // Nor can any node if there is no ambient cursor at all.
    assert!(!gate(&a_root, None, false, false, true));
    // A scalar and an empty container cost nothing worth skipping.
    assert!(!gate(
        &member(a_root, "s"),
        Some(&a_root),
        false,
        false,
        true
    ));
    assert!(!gate(
        &member(a_root, "e"),
        Some(&a_root),
        false,
        false,
        true
    ));
    // An unused variable has no use site, so the document does not matter.
    assert!(gate(&a_root, Some(&a_root), false, true, false));
    assert!(gate(&b_root, None, false, true, false));
    // ... but a scalar is still decoded first, and kept only if that failed
    // and nothing reads it.
    assert!(!gate(
        &member(a_root, "s"),
        Some(&a_root),
        false,
        true,
        true
    ));
    assert!(gate(&member(a_root, "s"), Some(&a_root), true, true, false));
    assert!(!gate(
        &member(a_root, "s"),
        Some(&a_root),
        true,
        false,
        true
    ));
    // The body walk is not paid for when an earlier test already decided.
    let (s_node, other) = (member(a_root, "s"), Some(&a_root));
    assert!(may_defer_bind(&a_root, None, false, always, not_asked));
    assert!(!may_defer_bind(&s_node, other, false, never, not_asked));
    assert!(may_defer_bind(&s_node, None, true, always, not_asked));
}

/// The body walk, which a gate that already decided must not ask for.
// patchcov: coverage tolerate reason="unreachable in a passing suite: being asked is the failure this stands in for (#3856)"
fn not_asked() -> bool {
    unreachable!("not asked")
}
// patchcov: coverage end

/// A deferred variable with nothing to resolve it from raises the internal
/// error, in every evaluator that can meet one, and never answers a value.
#[test]
fn deferred_variable_without_a_cursor_of_its_document_is_an_error_3856() {
    let text = r#"{"a":1}"#;
    let index = JsonIndex::build(text.as_bytes());
    let other = JsonIndex::build(text.as_bytes());
    let cursor = index.root(text.as_bytes());
    let foreign = other.root(text.as_bytes());

    let node = |c: &crate::json::light::JsonCursor<'_, Vec<u64>>| {
        Expr::DeferredVar(Rc::new(bind_origin_of_cursor(c)))
    };
    let message = |r: GenericResult<_>| match r {
        GenericResult::Error(e) => e.message,
        _ => panic!("not an error"), // patchcov: coverage tolerate-line reason="unreachable in a passing suite: every probe answers the internal error (#3856)"
    };

    // Resolved against its own document: the node itself.
    let resolved = eval_with_cursor_using::<JqSemantics, _>(&node(&cursor), cursor);
    assert!(matches!(&resolved, GenericResult::OneCursor(c) if c.same_node(&cursor)));
    // Resolved from a cursor of another document: the token is checked
    // before the id is trusted.
    assert_eq!(
        message(eval_with_cursor_using::<JqSemantics, _>(
            &node(&cursor),
            foreign
        )),
        crate::jq::eval::DEFERRED_BIND_UNRESOLVED
    );
    // A handle that names no node of a document at all (a marker built by
    // hand: the bind only ever makes the node form).
    let owned_origin = Expr::DeferredVar(Rc::new(BindOrigin::Owned {
        base: None,
        chain: Vec::new(),
        key_node: KeyNode::None,
        exact: false,
        root: 0,
        navigated: false,
        unplaced: false,
        meta: 0,
        slice_members: None,
        meta_node: None,
        pos_tree: None,
    }));
    assert_eq!(
        message(eval_with_cursor_using::<JqSemantics, _>(
            &owned_origin,
            cursor
        )),
        crate::jq::eval::DEFERRED_BIND_UNRESOLVED
    );
    // With no cursor at all: a value carried without one.
    assert_eq!(
        message(eval_single::<JqSemantics, _>(
            &node(&cursor),
            cursor.value(),
            false,
            None
        )),
        crate::jq::eval::DEFERRED_BIND_UNRESOLVED
    );
    // The owned evaluator has no node of the original document to resolve.
    let QueryResult::Error(owned) =
        crate::jq::eval::eval_full::<Vec<u64>, JqSemantics>(&node(&cursor), cursor)
    else {
        panic!("not an error") // patchcov: coverage tolerate-line reason="unreachable in a passing suite: the owned evaluator answers the internal error (#3856)"
    };
    assert_eq!(owned.message, crate::jq::eval::DEFERRED_BIND_UNRESOLVED);
}

/// A random expression over `$x`, from the forms the predicate admits and
/// the ones it refuses, nested to `depth`.
fn random_body(rng: &mut Lcg, depth: u32) -> String {
    const LEAVES: [&str; 20] = [
        "$x",
        "$x.a",
        "$x.users",
        "$x.users[0]",
        ".",
        ".a",
        ".b",
        ".users",
        ".[0]",
        ".[]?",
        "1",
        "\"s\"",
        "null",
        "empty",
        "length",
        "keys?",
        "type",
        "tojson",
        "not",
        "..",
    ];
    if depth == 0 || rng.next(10) < 2 {
        return LEAVES[rng.next(LEAVES.len() as u64) as usize].to_string();
    }
    let choice = rng.next(20);
    let mut sub = || random_body(rng, depth - 1);
    match choice {
        0 | 1 => format!("{} | {}", sub(), sub()),
        2 => format!("({}, {})", sub(), sub()),
        3 => format!("[{}]", sub()),
        4 => format!("{{k: {}, j: {}}}", sub(), sub()),
        5 => format!("({}) == ({})", sub(), sub()),
        6 => format!("({}) + ({})", sub(), sub()),
        7 => format!("if {} then {} else {} end", sub(), sub(), sub()),
        8 => format!("({}) // ({})", sub(), sub()),
        9 => format!("try ({}) catch ({})", sub(), sub()),
        10 => format!("select({})", sub()),
        11 => format!("({}) as $y | ({}), $y", sub(), sub()),
        12 => format!("map({})", sub()),
        13 => format!("first({})", sub()),
        14 => format!("limit(2; {})", sub()),
        15 => format!("reduce ({}) as $i (0; . + ({} | length?))", sub(), sub()),
        16 => format!("path({})?", sub()),
        17 => format!("\"v=\\({})\"", sub()),
        // A nested binder of the same name shadows `$x` in its body only.
        18 => format!("({}) as $x | ({}), $x", sub(), sub()),
        _ => format!("({}) and ({})", sub(), sub()),
    }
}

/// The same, over random bodies: the sweep above is templates, which cover
/// the shapes someone thought of. Whatever the generator builds that parses
/// must answer the same with the node left undecoded as with it decoded,
/// and never reach the internal error.
#[test]
fn deferred_bind_agrees_on_random_bodies_3856() {
    let mut rng = Lcg(0x3856);
    let docs: Vec<String> = [
        r#"{"a":{"b":1},"b":2,"users":[{"a":1},{"a":2,"users":[3]}],"k":null}"#,
        r#"{"users":[],"a":[1,[2,3]],"b":"s"}"#,
        r#"[{"a":1},{"b":[1,2]},3,null,"x"]"#,
    ]
    .into_iter()
    .map(String::from)
    .chain((0..3).map(|_| random_json(&mut rng, 3)))
    .collect();

    let mut tally = Tally::start();
    let mut parsed = 0usize;
    for _ in 0..6000 {
        let body = random_body(&mut rng, 4);
        for prefix in [". as $x | ", ".[]? | . as $x | ", ".users as $x | "] {
            let filter = format!("{prefix}{body}");
            // A combination that does not parse (a stray `..` operand) is
            // not a filter.
            parsed += usize::from(parse(&filter).is_ok());
            for doc in docs.iter().filter(|_| parse(&filter).is_ok()) {
                tally.check(doc, &filter);
            }
        }
    }
    assert!(parsed > 3000, "only {parsed} filters parsed");
    tally.finish(1000, 3000);
}

/// Which reads defer (#3856, #4036). A whole-node read under an iteration
/// used to keep the eager decode, because the eager bind's embed-table entry
/// shared one copy and a deferred read had no entry to hit; the lazy entry
/// is that copy now. What still keeps it is a member read something goes on
/// to consume, which navigates a cursor per element where the eager bind
/// walked an owned value. Pinned by whether a bind was deferred.
#[test]
fn reads_that_keep_the_eager_bind_are_the_consumed_member_chains_4036() {
    let doc = r#"{"users":[{"id":1},{"id":2}],"meta":{"n":3}}"#;
    let deferred = |filter: &str| {
        let before = DEFERRED_TAKEN.with(core::cell::Cell::get);
        let _ = run(doc, filter);
        DEFERRED_TAKEN.with(core::cell::Cell::get) - before
    };
    // One read per bind, however it is consumed, and member reads under
    // an iteration, defer.
    assert_eq!(deferred(". as $x | {r: $x}"), 1);
    assert_eq!(deferred(". as $x | $x | tojson"), 1);
    assert_eq!(deferred(". as $x | .users[] | $x.meta.n"), 1);
    assert_eq!(deferred(". as $x | .users[] | select(.id < $x.meta.n)"), 1);
    assert_eq!(deferred(". as $x | .users[] | .id"), 1);
    // The whole node under an iteration shares the lazy entry's copy, where
    // there is a table to hold it.
    let whole = u64::from(cfg!(feature = "std"));
    assert_eq!(deferred(". as $x | .users[] | {r: $x}"), whole);
    assert_eq!(deferred(". as $x | .users[] | select($x == .)"), whole);
    assert_eq!(deferred(". as $x | .users[] | $x | tojson"), whole);
    assert_eq!(deferred(". as $x | .users[] | [$x]"), whole);
    // A member chain something consumes keeps the eager walk.
    assert_eq!(deferred(". as $x | .users[] | $x.users | length"), 0);
    assert_eq!(deferred(". as $x | .users[] | $x.users[0]"), 0);
}

/// The lazy entry (#4036): the first materialization of the bound node
/// builds it, every later one is handed the same `Rc`, and nothing but the
/// materializer sees the entry.
// `std` for the thread-local table.
#[cfg(feature = "std")]
#[test]
fn lazy_entry_fills_once_and_shares_the_copy_4036() {
    let doc = br#"{"a":[1,2],"b":{"c":3}}"#;
    let index = JsonIndex::build(doc);
    let root = index.root(doc);

    // No entry: every materialization builds its own copy.
    let first = to_owned_cursor::<JqSemantics, _>(&root).unwrap();
    let second = to_owned_cursor::<JqSemantics, _>(&root).unwrap();
    assert!(!first.shares_storage_with(&second), "premise: no entry");

    let guard = embed_lazy_push(&root, false);
    assert!(!embed_table_active(), "an unfilled entry is not a binding");
    let built = to_owned_cursor::<JqSemantics, _>(&root).unwrap();
    assert!(!embed_table_active(), "one read does not make it one");
    let shared = to_owned_cursor::<JqSemantics, _>(&root).unwrap();
    assert!(built.shares_storage_with(&shared), "the second read shares");
    assert_eq!(built, first, "sharing never changes the value");
    assert!(embed_table_active(), "a reused entry counts as a binding");
    // It certifies nothing: the identity readers see no binding.
    assert_eq!(embed_witness_of(&built), None);
    assert!(embed_anchor_for(root.node_id(), root.document_token()).is_none());
    // Another node of the document is not the entry's.
    let a = root.first_child().unwrap().next_sibling().unwrap();
    let other = to_owned_cursor::<JqSemantics, _>(&a).unwrap();
    assert!(!other.shares_storage_with(&built));

    // Gone with the guard: nothing is shared, nothing is live, and a fill
    // that comes late finds no entry.
    drop(guard);
    assert!(!embed_table_active());
    assert!(!embed_table::live());
    let after = to_owned_cursor::<JqSemantics, _>(&root).unwrap();
    assert!(!after.shares_storage_with(&built));
    embed_table::lazy_fill(root.node_id(), root.document_token(), &built);
    let again = to_owned_cursor::<JqSemantics, _>(&root).unwrap();
    assert!(!again.shares_storage_with(&built), "a late fill is a no-op");
}

/// An entry for a body that reads the node once per element counts as a
/// binding from its fill, not its first reuse, in both jq and yq mode
/// (#4036, #8743).
#[cfg(feature = "std")]
#[test]
fn sharing_entry_is_active_from_its_fill_4036() {
    let doc = br#"{"a":[1,2]}"#;
    let index = JsonIndex::build(doc);
    let root = index.root(doc);
    let guard = embed_lazy_push(&root, true);
    assert!(!embed_table_active(), "nothing built yet");
    let built = to_owned_cursor::<JqSemantics, _>(&root).unwrap();
    assert!(embed_table_active(), "filled by the first build");
    drop(guard);
    assert!(!embed_table_active(), "the guard's drop empties it");

    // yq mode shares its first materialization through the lazy entry too (#8743).
    let guard = embed_lazy_push(&root, true);
    assert!(!embed_table_active(), "nothing built yet");
    let one = to_owned_cursor::<YqSemantics, _>(&root).unwrap();
    assert!(embed_table_active(), "filled by the first build");
    let two = to_owned_cursor::<YqSemantics, _>(&root).unwrap();
    assert!(one.shares_storage_with(&two));
    assert_eq!(one, built);
    drop(guard);
    assert!(!embed_table_active(), "the guard's drop empties it");
}

/// Nested and shadowing entries for one node: the first build fills every
/// entry waiting on it, and each guard pops its own (#4036).
#[cfg(feature = "std")]
#[test]
fn lazy_entries_nest_and_pop_in_order_4036() {
    let doc = br#"{"a":[1,2]}"#;
    let index = JsonIndex::build(doc);
    let root = index.root(doc);
    let outer = embed_lazy_push(&root, false);
    let inner = embed_lazy_push(&root, false);
    let built = to_owned_cursor::<JqSemantics, _>(&root).unwrap();
    drop(inner);
    assert!(embed_table::live(), "the outer entry is still in scope");
    let shared = to_owned_cursor::<JqSemantics, _>(&root).unwrap();
    assert!(
        shared.shares_storage_with(&built),
        "the outer was filled too"
    );
    drop(outer);
    assert!(!embed_table::live());

    // A bind of the node pushed after the first one was filled takes that
    // copy at its first read.
    let outer = embed_lazy_push(&root, false);
    let built = to_owned_cursor::<JqSemantics, _>(&root).unwrap();
    let inner = embed_lazy_push(&root, false);
    assert_eq!(embed_table::lazy_filled(), 1, "only the outer is filled");
    let shared = to_owned_cursor::<JqSemantics, _>(&root).unwrap();
    assert!(shared.shares_storage_with(&built));
    assert_eq!(embed_table::lazy_filled(), 2, "the inner took the copy");
    drop(inner);
    assert!(embed_table::live());
    drop(outer);
    assert!(!embed_table::live());
}

/// A binding's entry coming and going does not take the lazy entry's claim
/// on `active()` with it (#4036).
#[cfg(feature = "std")]
#[test]
fn lazy_entry_keeps_the_table_active_across_other_bindings_4036() {
    let doc = br#"{"a":{"b":[1]},"c":2}"#;
    let index = JsonIndex::build(doc);
    let root = index.root(doc);
    let a = root.first_child().unwrap().next_sibling().unwrap();
    let _lazy = embed_lazy_push(&root, true);
    let _ = to_owned_cursor::<JqSemantics, _>(&root).unwrap();
    assert!(embed_table_active());
    let mut bound = to_owned_cursor::<JqSemantics, _>(&a).unwrap();
    let origin = bind_origin_of_cursor(&a);
    drop(embed_table_push::<JqSemantics>(Some(&origin), &mut bound));
    assert!(
        embed_table_active(),
        "a binding's pop is not the lazy one's"
    );
}

/// A node whose materialization fails fills nothing: each read raises the
/// same error again, and the entry never holds a half-built value (#4036).
#[cfg(feature = "std")]
#[test]
fn lazy_entry_stays_empty_when_the_build_fails_4036() {
    let doc = br#"{"a":[1.2.3]}"#;
    let index = JsonIndex::build(doc);
    let root = index.root(doc);
    let _guard = embed_lazy_push(&root, true);
    let first = to_owned_cursor::<JqSemantics, _>(&root);
    let second = to_owned_cursor::<JqSemantics, _>(&root);
    assert!(first.is_err());
    assert_eq!(
        first.unwrap_err().message,
        second.unwrap_err().message,
        "the same error each time"
    );
    assert!(!embed_table_active(), "nothing was filled");
}

/// The repeated whole-node reads defer and answer what the eager bind
/// answers, including while a path expression that does not name `$x` runs
/// beside them (#4036).
#[cfg(feature = "std")]
#[test]
fn repeated_whole_node_reads_match_the_decoding_bind_4036() {
    let docs = [
        r#"{"users":[{"id":1},{"id":2}],"meta":{"n":3}}"#,
        r#"{"users":[],"meta":null}"#,
        r#"[{"id":1},[2,3],"x",null]"#,
    ];
    // Whether the bind defers: a read after a construction has no cursor
    // to resolve from, so `{a: $x} | .a == $x` keeps the eager decode.
    let filters = [
        (". as $x | .users[]? | {r: $x}", true),
        (". as $x | .users[]? | select($x == .)", true),
        (". as $x | .[]? | [$x, .]", true),
        (". as $x | .users[]? | $x | tojson", true),
        (". as $x | .users[]? | $x | length", true),
        (". as $x | .[]? | ($x == $x, $x)", true),
        (". as $x | [.[]? | $x] | length", true),
        (". as $x | .users[]? | ({r: $x}, path(.id?))", true),
        (". as $x | .users[]? | {r: $x} | .r.users[0]?", true),
        (". as $x | $x == .", true),
        (". as $x | [$x, $x] | .[0] == .[1]", true),
        (". as $x | .[]? | {a: $x} | .a == $x", false),
    ];
    for doc in docs {
        for (filter, defers) in filters {
            let deferred = run(doc, filter);
            let eager = with_eager_binds(|| run(doc, filter));
            assert_eq!(deferred, eager, "{filter} over {doc}");
            assert_eq!(run_streaming(doc, filter), eager, "{filter} (streaming)");
            let taken = DEFERRED_TAKEN.with(core::cell::Cell::get);
            let _ = run(doc, filter);
            let took = DEFERRED_TAKEN.with(core::cell::Cell::get) - taken;
            assert_eq!(took, u64::from(defers), "{filter} over {doc}");
        }
    }
}

fn run_yq(yaml: &str, filter: &str) -> Outcome {
    use crate::jq::{parse_with_mode_and_extensions, ParserMode, YqSemantics};
    let index = crate::yaml::YamlIndex::build_yq(yaml.as_bytes()).expect("valid yaml");
    let cursor = index
        .root(yaml.as_bytes())
        .first_child()
        .expect("a document");
    let expr = parse_with_mode_and_extensions(filter, ParserMode::Yq, true).expect("filter parses");
    let result = eval_with_cursor_using::<YqSemantics, _>(&expr, cursor);
    let mut out = Vec::new();
    let control = push_generic_owned_values::<_, YqSemantics>(result, &mut out);
    (
        out.iter().map(OwnedValue::to_json).collect(),
        control.map(ended),
    )
}

/// #8743: in yq mode, binding the root (or any container) leaves the node
/// undecoded when the body never reads it or reads it lazily via cursor
/// navigation / metadata / length, and builds no copy for `path(.[$k])`.
#[cfg(feature = "std")]
#[test]
fn yq_deferred_bind_skips_copy_8743() {
    let seq = "- 10\n- 20\n- 30\n";
    let map = "a: 1\nb: 2\n";
    let cases: &[(&str, &str, u64)] = &[
        (seq, ". as $d | 1", 1),
        (seq, ". as $d | .[1]", 1),
        (seq, ". as $d | $d[1]", 1),
        (seq, ". as $d | 1 as $k | path(.[$k])", 1),
        (seq, ". as $d | ($d | length)", 1),
        (seq, ". as $d | ($d | line)", 1),
        (seq, ". as $d | ($d | path)", 1),
        (seq, ". as $d | ($d[1] | [path, key, line, column])", 1),
        (seq, ". as $d | 1 as $d | $d", 1),
        (seq, ". as $d | $d as $e | $e[1]", 2),
        (map, ". as $d | 1", 1),
        (map, ". as $d | .missing", 1),
        (map, ". as $d | $d.a", 1),
        (map, ". as $d | ($d.b | [path, key, line, column])", 1),
    ];
    for &(doc, filter, min_deferred) in cases {
        let roots_before = slot_memo::root_built();
        let taken_before = DEFERRED_TAKEN.with(core::cell::Cell::get);
        let deferred = run_yq(doc, filter);
        let took = DEFERRED_TAKEN.with(core::cell::Cell::get) - taken_before;
        let roots = slot_memo::root_built() - roots_before;
        let eager = with_eager_binds(|| run_yq(doc, filter));
        assert_eq!(deferred, eager, "{filter} over {doc:?}");
        assert!(
            took >= min_deferred,
            "{filter}: expected >= {min_deferred} deferred binds, got {took}"
        );
        assert_eq!(roots, 0, "{filter}: unexpected root copy");
    }
}

/// #8743: differential check in yq mode (deferred vs eager) across unused,
/// member, whole, repeated, metadata, path, empty-context re-emit, union,
/// owned-identity, write, alias, and error-ordering shapes.
#[test]
fn yq_deferred_bind_matches_eager_8743() {
    let docs = [
        "a: 1\nb: 2\n",
        "[10, 20, 30]\n",
        "[]\n",
        "{}\n",
        "a: &x [1, 2]\nb: *x\n",
        "a:\n  - x: 1\nb: 2\n",
        "- &x\n  p:\n    q: 1\n- *x\n",
        "# doc head\na: 1 # inline\nb:\n  c: [p, q]\n",
    ];
    let filters = [
        ". as $d | 1",
        ". as $d | .[1]",
        ". as $d | $d[1]",
        ". as $d | $d.a",
        ". as $d | $d",
        ". as $d | ($d | length)",
        ". as $d | ($d | line)",
        ". as $d | ($d | column)",
        ". as $d | ($d | path)",
        ". as $d | ($d | [path, key, line, column])",
        ". as $d | ($d.b | [path, key, line, column])",
        ". as $d | ($d.missing | path)",
        ". as $d | ($d | parent)",
        ". as $d | ($d.b | parent)",
        ". as $d | ($d | head_comment)",
        ". as $d | ($d | line_comment)",
        ". as $d | .missing",
        ".missing as $d | 1",
        ". as $d | 1 as $d | $d",
        ". as $d | $d as $e | $e",
        ". as $d | [$d, $d]",
        ". as $d | {\"a\": $d, \"b\": $d}",
        ". as $d | .[] | {\"r\": $d}",
        ". as $d | select(false) | $d",
        ". as $d | select(false) | {\"k\": $d}",
        ". as $d | select(false) | [$d]",
        ". as $d | select(false) | $d.a",
        ". as $d | .[] | select(false) | $d",
        ". as $d | .[] | select(false) | {\"k\": $d}",
        ". as $d | .[] | $d",
        ". as $d | (select(false), select(false)) | $d",
        ". as $d | ($d, .) | path",
        ". as $d | ($d + [4]) | path",
        ". as $d | ($d | length) | path",
        ". as $d | ($d | length) | line",
        ". as $d | [$d] | .[0] | path",
        ". as $d | ($d.a // 1) | path",
        ". as $d | select(.a == $d.a) | path",
        ". as $d | .a[] | $d.b as $x | key | path",
        ". as $d | .a[] | (($d.b == 2) as $ok | key | path)",
        ". as $d | .a[] | select($d.b == 2 and (key | path) == [\"a\", \"0\"])",
        ". as $d | .a[] | ($d.b as $x | (. + {}) | path)",
        ".[1:2][0] | .p as $d | $d | document_index",
        ". as $d | .a = 9",
        ". as $d | .a = 9 | $d",
        ". as $d | .a = $d.b",
        "(.a, error(\"boom\")) as $d | 1",
        "(.missing | error(\"boom\")) as $d | 1",
    ];
    for doc in docs {
        for filter in filters {
            let deferred = run_yq(doc, filter);
            let eager = with_eager_binds(|| run_yq(doc, filter));
            assert!(
                !deferred
                    .1
                    .as_deref()
                    .is_some_and(|e| e.contains("deferred variable")),
                "internal error on {filter} over {doc:?}: {deferred:?}"
            );
            assert_eq!(deferred, eager, "{filter} over {doc:?}");
        }
    }
}
