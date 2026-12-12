//! #8332 Phase 1: the value entry (`eval_generic::eval`) and `eval_lenient`, and their `Prepared`
//! twins (#8322), run a program the call machine takes on it, where from #8315 they declined it
//! for every program. These pin what that changes for an in-process caller:
//!
//! - a recursion past the shipped evaluators' native-stack floor answers through all four entries,
//!   as jq 1.7.1 answers it, where it was refused;
//! - the value entry answers under #8315's contract: borrowed where the machine hands back a node of
//!   the document unchanged, owned otherwise, so a sub-node a recursion hands back comes back
//!   borrowed where it came back owned; a JSON scalar runs over its copy, and every other value (a
//!   list advanced by `uncons`, which names no node and does not materialize, and a YAML value)
//!   answers as before, without the machine;
//! - `eval_lenient` runs the machine first, and runs a program again on the route without it where
//!   the machine answered an owned value its result cannot carry; a program with an effect takes
//!   that route from the start, so its effect happens once;
//! - #8321's empty `repeat` under a collector is refused through the value entry, as on the machine
//!   elsewhere;
//! - yq mode's `eval_lenient` decides nothing about the machine and runs once;
//! - each `Prepared` twin answers as its entry does.
//!
//! Every answer to a program without one of succinctly's extensions was captured from `/usr/bin/jq`
//! (1.7.1, macOS arm64). The `[key, path]` answer is the shipped route's (`tests/jq_cli/i8314.rs`).
//! Tests that switch the machine off take [`SWITCH`] for their whole body, and so does every other
//! test here: the switch is process-wide.

use std::sync::Mutex;

#[cfg(feature = "std")]
use succinctly::jq::document::DocumentValue;
use succinctly::jq::eval_generic::GenericResult;
use succinctly::jq::{eval_lenient, parse, prepare, set_call_machine, JqSemantics, OwnedValue};
use succinctly::json::{JsonIndex, StandardJson};

/// Held by every test in this file: some switch the machine off for a while.
static SWITCH: Mutex<()> = Mutex::new(());

fn switch() -> std::sync::MutexGuard<'static, ()> {
    SWITCH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Turns the machine back on when it drops, also when a test panics with it off.
struct MachineOn;

impl Drop for MachineOn {
    fn drop(&mut self) {
        set_call_machine(true);
    }
}

/// A borrowed value as an owned one.
fn owned(v: &StandardJson<'_, Vec<u64>>) -> OwnedValue {
    succinctly::jq::eval_generic::to_owned::<JqSemantics, _>(v).expect("decodes")
}

/// How an entry answered: each output as JSON (or `error: <message>`), and whether every output
/// came back borrowed (a node of the document) rather than owned.
type Answer = (Vec<String>, bool);

fn from_generic(result: GenericResult<StandardJson<'_, Vec<u64>>>) -> Answer {
    match result {
        GenericResult::One(v) => (vec![owned(&v).to_json()], true),
        GenericResult::OneCursor(c) => (vec![owned(&c.value()).to_json()], true),
        GenericResult::Many(vs) => (vs.iter().map(|v| owned(v).to_json()).collect(), true),
        GenericResult::ManyCursor(cs) => (
            cs.iter().map(|c| owned(&c.value()).to_json()).collect(),
            true,
        ),
        GenericResult::Owned(v) => (vec![v.to_json()], false),
        GenericResult::ManyOwned(vs) => (vs.iter().map(OwnedValue::to_json).collect(), false),
        GenericResult::None => (Vec::new(), true),
        GenericResult::Error(e) => (vec![format!("error: {}", e.message)], true),
        other => panic!("{other:?}"),
    }
}

fn from_lenient(values: Vec<StandardJson<'_, Vec<u64>>>) -> Vec<String> {
    values.iter().map(|v| owned(v).to_json()).collect()
}

/// `program` over `value` through the value entry and its `Prepared` twin.
fn value_entries(program: &str, value: StandardJson<'_, Vec<u64>>) -> [Answer; 2] {
    let expr = parse(program).expect("parses");
    let prepared = prepare(&expr);
    [
        from_generic(succinctly::jq::eval_generic::eval(&expr, value.clone())),
        from_generic(prepared.eval_value(value)),
    ]
}

/// `program` over `json` through `eval_lenient` and its `Prepared` twin.
fn lenient_entries(program: &str, json: &[u8]) -> [Vec<String>; 2] {
    let expr = parse(program).expect("parses");
    let prepared = prepare(&expr);
    let index = JsonIndex::build(json);
    [
        from_lenient(eval_lenient::<Vec<u64>, JqSemantics>(
            &expr,
            index.root(json),
        )),
        from_lenient(prepared.eval_lenient::<Vec<u64>, JqSemantics>(index.root(json))),
    ]
}

/// `program` over the root of `json` through the value entry and its twin.
fn value_entries_over(program: &str, json: &[u8]) -> [Answer; 2] {
    let index = JsonIndex::build(json);
    value_entries(program, index.root(json).value())
}

/// `f` on a thread with a 64 MiB stack and as much stack budget, as a caller that registers one
/// runs it: the shipped evaluators refuse a recursion there, at their native-stack floor, rather
/// than overflow (`no_std` registers no budget).
fn on_a_budgeted_thread<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    const STACK: usize = 64 * 1024 * 1024;
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || succinctly::jq::with_stack_budget(STACK, f))
        .expect("spawns")
        .join()
        .expect("joins")
}

/// The recursions 100,000 deep: `(program, document, jq's answer)`.
#[cfg(feature = "std")]
const DEEP: [(&str, &str, &str); 3] = [
    (
        "def f: if . > 0 then (. - 1 | f) and true else true end; .n | f",
        r#"{"n":100000}"#,
        "true",
    ),
    (
        "def f($n): if $n == 0 then . else f($n - 1) | select(true) end; .a | f(100000)",
        r#"{"a":{"b":1}}"#,
        r#"{"b":1}"#,
    ),
    // A scalar root: the value entry runs the machine over its copy.
    (
        "def f: if . > 0 then (. - 1 | f) and true else true end; f",
        "100000",
        "true",
    ),
];

/// A recursion 100,000 deep answers through the value entry, `eval_lenient` and both `Prepared`
/// twins, as jq does, on a thread whose caller registered a stack budget; with the machine off
/// (the route these entries took for every program from #8315 to #8332) the value entries refuse
/// it at the shipped evaluators' floor and `eval_lenient` answers nothing.
#[cfg(feature = "std")]
#[test]
fn a_deep_recursion_answers_through_the_value_entry_and_lenient_8332() {
    let _switch = switch();
    let _on = MachineOn;
    let rows = on_a_budgeted_thread(|| {
        DEEP.map(|(program, json, _)| {
            let mut both = Vec::new();
            for on in [true, false] {
                set_call_machine(on);
                both.push((
                    value_entries_over(program, json.as_bytes()),
                    lenient_entries(program, json.as_bytes()),
                ));
            }
            set_call_machine(true);
            both
        })
    });
    for ((program, _, want), both) in DEEP.iter().zip(rows) {
        let (on_value, on_lenient) = &both[0];
        let (off_value, off_lenient) = &both[1];
        for answer in on_value {
            assert_eq!(answer.0, [*want], "value entry, machine on: {program}");
        }
        for answer in on_lenient {
            assert_eq!(answer, &[*want], "eval_lenient, machine on: {program}");
        }
        for answer in off_value {
            assert_eq!(answer.0.len(), 1, "{program}");
            assert!(
                answer.0[0].ends_with("exceeded maximum recursion depth"),
                "value entry, machine off: {program}: {:?}",
                answer.0
            );
        }
        for answer in off_lenient {
            assert!(answer.is_empty(), "eval_lenient, machine off: {program}");
        }
    }
}

/// `[key, path]` at the base of a recursion 100,000 deep. The value entry keeps the shipped route
/// for a program that reads one of succinctly's extensions (over a value, `path` and `parent` must
/// not see the document around it), so it still meets the shipped floor there: the depth decision
/// D1 of #8332 is about this route. `eval_lenient` runs it on the machine, whose answer is a value
/// the program built, which its result cannot carry: it runs it again on the shipped route, which
/// refuses it, and answers nothing either way.
#[cfg(feature = "std")]
#[test]
fn an_extension_at_the_base_of_a_deep_recursion_8332() {
    let _switch = switch();
    let _on = MachineOn;
    let program = "def f($n): if $n == 0 then [key, path] else f($n - 1) end; .a.b | f(100000)";
    let json = br#"{"a":{"b":1}}"#;
    let (value, lenient) = on_a_budgeted_thread(move || {
        set_call_machine(true);
        (
            value_entries_over(program, json),
            lenient_entries(program, json),
        )
    });
    for answer in value {
        assert_eq!(answer.0.len(), 1);
        assert!(
            answer.0[0].ends_with("exceeded maximum recursion depth"),
            "{:?}",
            answer.0
        );
    }
    for answer in lenient {
        assert!(answer.is_empty(), "{answer:?}");
    }
}

/// The value entry's representation with the machine on and off: `(program, document, jq's
/// outputs, borrowed on, borrowed off)`. A node the machine hands back unchanged stays borrowed;
/// one through a constructor and a run that reaches a path form the machine runs itself come back
/// owned, where the shipped route borrowed them (#8315's contract, which the value entry follows
/// since #8332). A scalar root comes back owned on both routes.
#[cfg(feature = "std")]
#[test]
fn the_value_entry_answers_under_the_machines_contract_8332() {
    let _switch = switch();
    let _on = MachineOn;
    let f = r#"def f: if type == "object" then .a | f else . end; "#;
    let doc = r#"{"a":{"a":"x"}}"#;
    let rows: [(String, &str, &[&str], bool, bool); 6] = [
        (format!("{f}f"), doc, &[r#""x""#], true, true),
        (format!("{f}[f] | .[0]"), doc, &[r#""x""#], false, true),
        (
            format!("{f}[path(.a)] as $p | f"),
            doc,
            &[r#""x""#],
            false,
            true,
        ),
        (
            "def f($n): if $n == 0 then . else f($n - 1) end; f(3)".to_string(),
            "5",
            &["5"],
            false,
            false,
        ),
        // A program without a `def` keeps the shipped route.
        (".a.a".to_string(), doc, &[r#""x""#], true, true),
        (
            r#"def f: if type == "array" then .[] | f else . end; f"#.to_string(),
            r#"[[1,"s"],[[true]]]"#,
            &["1", r#""s""#, "true"],
            true,
            true,
        ),
    ];
    for (program, json, want, borrowed_on, borrowed_off) in &rows {
        for (on, borrowed) in [(true, borrowed_on), (false, borrowed_off)] {
            set_call_machine(on);
            for (entry, answer) in ["eval", "Prepared::eval_value"]
                .iter()
                .zip(value_entries_over(program, json.as_bytes()))
            {
                assert_eq!(answer.0, *want, "{entry}, machine {on}: {program}");
                assert_eq!(
                    answer.1, *borrowed,
                    "{entry} borrowed, machine {on}: {program}"
                );
            }
        }
        set_call_machine(true);
    }
}

/// `eval_lenient` answers with the machine on as with it off on every row: where the machine
/// answers a node owned (`[f] | .[0]`, a path form), it runs the program again on the route without
/// the machine, which borrows it; where every answer is a node, `null` or a boolean, the machine's
/// answer stands; an owned value both routes build is dropped either way.
#[test]
fn eval_lenient_falls_back_where_the_machine_owns_a_node_8332() {
    let _switch = switch();
    let _on = MachineOn;
    let f = r#"def f: if type == "object" then .a | f else . end; "#;
    let doc = r#"{"a":{"a":"x"}}"#;
    let rows: [(String, &str, &[&str]); 7] = [
        (format!("{f}f"), doc, &[r#""x""#]),
        (format!("{f}[f] | .[0]"), doc, &[r#""x""#]),
        (format!("{f}[path(.a)] as $p | f"), doc, &[r#""x""#]),
        (format!("{f}f | . == \"x\""), doc, &["true"]),
        (format!("{f}.b | f"), doc, &["null"]),
        // Built by the program: dropped on both routes.
        (format!("{f}[f]"), doc, &[]),
        (
            r#"def f: if type == "array" then .[] | f else . end; f"#.to_string(),
            r#"[[1,"s"],[[true]]]"#,
            &["1", r#""s""#, "true"],
        ),
    ];
    for (program, json, want) in &rows {
        set_call_machine(false);
        let off = lenient_entries(program, json.as_bytes());
        set_call_machine(true);
        let on = lenient_entries(program, json.as_bytes());
        for (entry, (on, off)) in ["eval_lenient", "Prepared::eval_lenient"]
            .iter()
            .zip(on.iter().zip(&off))
        {
            assert_eq!(on, want, "{entry}, machine on: {program}");
            assert_eq!(off, want, "{entry}, machine off: {program}");
        }
    }
}

/// The `debug` lines written while [`eval_lenient_runs_an_effect_once_8332`] counts them.
#[cfg(feature = "std")]
static DEBUG_LINES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A program with an effect a second run would repeat keeps the route without the machine from
/// the start: `[f] | .[0] | debug`, whose machine run answers a node owned and would be run again,
/// writes its `debug` line once through each entry, as jq writes it once (`["DEBUG:","x"]`). Its
/// answer, jq's `"x"`, is `debug`'s owned output on that route, which `eval_lenient` drops, as it
/// did before #8332.
#[cfg(feature = "std")]
#[test]
fn eval_lenient_runs_an_effect_once_8332() {
    use std::sync::atomic::Ordering;
    let _switch = switch();
    let _on = MachineOn;
    // The only renderer this test binary installs: it counts the lines `debug` writes.
    assert!(succinctly::jq::set_debug_line_renderer(|line| {
        DEBUG_LINES.fetch_add(1, Ordering::SeqCst);
        line.to_json()
    }));
    let program = r#"def f: if type == "object" then .a | f else . end; [f] | .[0] | debug"#;
    let expr = parse(program).expect("parses");
    let prepared = prepare(&expr);
    let json = br#"{"a":{"a":"x"}}"#;
    let index = JsonIndex::build(json);
    DEBUG_LINES.store(0, Ordering::SeqCst);
    let free = from_lenient(eval_lenient::<Vec<u64>, JqSemantics>(
        &expr,
        index.root(json),
    ));
    assert_eq!(DEBUG_LINES.load(Ordering::SeqCst), 1, "eval_lenient");
    DEBUG_LINES.store(0, Ordering::SeqCst);
    let held = from_lenient(prepared.eval_lenient::<Vec<u64>, JqSemantics>(index.root(json)));
    assert_eq!(
        DEBUG_LINES.load(Ordering::SeqCst),
        1,
        "Prepared::eval_lenient"
    );
    assert!(free.is_empty(), "{free:?}");
    assert!(held.is_empty(), "{held:?}");
}

/// A list advanced by `uncons` is a suffix of its container, not the container: it names no node
/// (`own_cursor` is `None`), and it does not materialize (its first element is read as the
/// container's first, behind the `,`). So the value entry keeps the shipped route for it, and
/// answers each program over it with the machine on as with it off; the whole list names its
/// container, and runs on the machine over it.
/// Needs `std`: without it no thread can decline the machine (`with_nodes_only` is the identity), so
/// the value entry runs it over the value's copy with or without #8332, and an answer with it on
/// differs from one with it off there as on main.
#[cfg(feature = "std")]
#[test]
fn an_advanced_list_keeps_the_shipped_route_8332() {
    let _switch = switch();
    let _on = MachineOn;
    let json = br"[1,[2,3],4]";
    let index = JsonIndex::build(json);
    let StandardJson::Array(elements) = index.root(json).value() else {
        panic!("an array");
    };
    let (_, rest) = elements.uncons().expect("a first element");
    let whole = StandardJson::Array(elements);
    let suffix = StandardJson::Array(rest);
    assert!(whole.own_cursor().is_some());
    assert!(suffix.own_cursor().is_none());
    let g = "def g($n): if $n == 0 then . else g($n - 1) end; ";
    for tail in [
        "g(2) | length",
        "g(2) | .[1]",
        "[g(2) | .[]?] | length",
        "g(2) | type",
    ] {
        let program = format!("{g}{tail}");
        set_call_machine(false);
        let off = value_entries(&program, suffix.clone());
        set_call_machine(true);
        let on = value_entries(&program, suffix.clone());
        assert_eq!(on, off, "{program}");
    }
    for answer in value_entries(&format!("{g}g(2)"), whole) {
        assert_eq!(answer, (vec!["[1,[2,3],4]".to_string()], true));
    }
}

/// #8321: a `repeat` that outputs nothing under a collector, behind a call. jq 1.7.1 never answers
/// `[repeat(.[]?) | r(1) | type]` over `null` (it spins). The value entry now runs it on the machine,
/// which refuses it with the eager `repeat`'s cap, where the shipped route answered `[]`;
/// `eval_lenient` answers nothing either way (an error, and a value the program built).
#[test]
fn an_empty_repeat_under_a_collector_is_refused_through_the_value_entry_8321() {
    let _switch = switch();
    let _on = MachineOn;
    let program = "def r($n): if $n <= 0 then . else r($n - 1) end; [repeat(.[]?) | r(1) | type]";
    for (on, want) in [
        (true, "error: repeat: maximum iterations exceeded"),
        (false, "[]"),
    ] {
        set_call_machine(on);
        for answer in value_entries_over(program, b"null") {
            assert_eq!(answer.0, [want], "machine {on}");
        }
        for answer in lenient_entries(program, b"null") {
            assert!(answer.is_empty(), "machine {on}: {answer:?}");
        }
    }
}

/// Each `Prepared` twin answers as its entry does, value and representation, with the machine on
/// and off, over programs with and without a recursive `def`, with an extension, an effect, a
/// dynamic path target and a label, over a container root and a scalar one.
#[test]
fn the_prepared_twins_answer_as_their_entries_8332() {
    let _switch = switch();
    let _on = MachineOn;
    // The shipped route's debug frames outgrow a test thread's stack on some of these programs.
    assert_eq!(on_a_budgeted_thread(prepared_twin_rows), 2 * 4 * 26);
}

/// [`the_prepared_twins_answer_as_their_entries_8332`]'s body: the rows it compared.
fn prepared_twin_rows() -> usize {
    let docs: [&str; 4] = [
        r#"{"a":{"a":"x","b":[1,2]},"c":[1,2,3]}"#,
        r#"[[1,"s"],[[true]],null]"#,
        "7",
        "null",
    ];
    let f =
        r#"def f: if type == "object" then .a | f elif type == "array" then .[] | f else . end; "#;
    let programs: Vec<String> = [
        ".",
        ".a",
        ".c | length",
        "[.c[]? | select(. > 1)] | length",
        "def inc: . + 1; [.c[]? | inc]",
        "f",
        "[f]",
        "[f] | .[0]",
        "f, null",
        "f | type",
        "[path(..)] as $p | f",
        "path(f)",
        "first(f)",
        "f as $x | [$x] | .[0]",
        "[f] | length",
        "try (f | error) catch .",
        "label $out | f | ., break $out",
        "[paths] | length",
        "def g($n): if $n == 0 then . else g($n - 1) end; g(4)",
        "def g($n): if $n == 0 then 0 else g($n - 1) + 1 end; g(50)",
        "f | debug | type",
        "f | key",
        "[f | [key, path]]",
        "f | parent",
        "getpath([\"a\",\"a\"]) as $v | f",
        ".a |= f",
    ]
    .iter()
    .map(|p| {
        if p.contains('f') && !p.starts_with("def") {
            format!("{f}{p}")
        } else {
            (*p).to_string()
        }
    })
    .collect();
    let mut rows = 0;
    for on in [true, false] {
        set_call_machine(on);
        for doc in docs {
            for program in &programs {
                assert!(parse(program).is_ok(), "{program}");
                let [value, value_twin] = value_entries_over(program, doc.as_bytes());
                assert_eq!(
                    value, value_twin,
                    "value entry, machine {on}: {program} over {doc}"
                );
                let [lenient, lenient_twin] =
                    succinctly::jq::with_stderr_muted(|| lenient_entries(program, doc.as_bytes()));
                assert_eq!(
                    lenient, lenient_twin,
                    "eval_lenient, machine {on}: {program} over {doc}"
                );
                rows += 1;
            }
        }
    }
    set_call_machine(true);
    rows
}

/// A recursion that hands its input back unchanged, for the rows below.
const G: &str = "def g($n): if $n == 0 then . else g($n - 1) end; ";

/// The value `path` reaches in `json`, as `jq::eval` hands it back: a node of the document.
#[cfg(feature = "std")]
fn sub_value<'a>(index: &'a JsonIndex, json: &'a [u8], path: &str) -> StandardJson<'a, Vec<u64>> {
    let expr = parse(path).expect("parses");
    match succinctly::jq::eval::<Vec<u64>, JqSemantics>(&expr, index.root(json)) {
        succinctly::jq::QueryResult::One(v) => v,
        succinctly::jq::QueryResult::OneCursor(c) => c.value(),
        other => panic!("{path}: {other:?}"),
    }
}

/// A value that is a node below the root, the reason `own_cursor` exists: the value entry runs over
/// that node, so a node the recursion hands back unchanged comes back borrowed, where with the
/// machine off it came back owned. A node bound to a variable moves the same way. Empty containers
/// (with whitespace inside too) and a value 250 levels down answer alike. Each twin answers as its
/// entry.
#[cfg(feature = "std")]
#[test]
fn a_sub_node_value_answers_through_its_node_8332() {
    let _switch = switch();
    let _on = MachineOn;
    let depth = 250;
    let deep = format!(
        r#"{{"a":[1,[2,3],{{"k":"v"}}],"o":{{"k":"v","n":5}},"e":{{ }},"ea":[ ],"d":{}{{"v":[1]}}{}}}"#,
        "[".repeat(depth - 1),
        "]".repeat(depth - 1)
    );
    let json = deep.as_bytes();
    let index = JsonIndex::build(json);
    let deep_path = format!(".d{}", "[0]".repeat(depth - 1));
    // (path to the value, program over it, jq's answer, borrowed on, borrowed off)
    let rows: [(&str, String, &[&str], bool, bool); 12] = [
        (
            ".a",
            format!("{G}g(2)"),
            &[r#"[1,[2,3],{"k":"v"}]"#],
            true,
            false,
        ),
        (
            ".a",
            format!("{G}g(1) as $x | $x"),
            &[r#"[1,[2,3],{"k":"v"}]"#],
            true,
            false,
        ),
        (
            ".a",
            format!("{G}g(1) | .[2]"),
            &[r#"{"k":"v"}"#],
            true,
            true,
        ),
        (".a", format!("{G}g(1) | length"), &["3"], false, false),
        (
            ".a",
            format!("{G}[g(1)] | .[0] | .[2]"),
            &[r#"{"k":"v"}"#],
            false,
            false,
        ),
        (
            ".o",
            format!("{G}g(1)"),
            &[r#"{"k":"v","n":5}"#],
            true,
            false,
        ),
        (".o", format!("{G}g(1) | .n + 1"), &["6"], false, false),
        (".e", format!("{G}g(1)"), &["{}"], true, false),
        (".e", format!("{G}g(1) | length"), &["0"], false, false),
        (".ea", format!("{G}g(1)"), &["[]"], true, false),
        (
            deep_path.as_str(),
            format!("{G}g(1)"),
            &[r#"{"v":[1]}"#],
            true,
            false,
        ),
        (
            deep_path.as_str(),
            format!("{G}g(1) | .v[0]"),
            &["1"],
            true,
            true,
        ),
    ];
    for (path, program, want, borrowed_on, borrowed_off) in &rows {
        for (on, borrowed) in [(true, borrowed_on), (false, borrowed_off)] {
            set_call_machine(on);
            let [free, twin] = value_entries(program, sub_value(&index, json, path));
            assert_eq!(free, twin, "twin, machine {on}: {path} | {program}");
            assert_eq!(free.0, *want, "machine {on}: {path} | {program}");
            assert_eq!(
                free.1, *borrowed,
                "borrowed, machine {on}: {path} | {program}"
            );
        }
    }
}

/// An empty container at the root, with whitespace inside or around it, answers as a sub-node does.
#[test]
fn an_empty_root_answers_through_its_node_8332() {
    let _switch = switch();
    let _on = MachineOn;
    for (json, want) in [("{}", "{}"), ("{ }", "{}"), ("[]", "[]"), (" [ ] ", "[]")] {
        for (on, borrowed) in [(true, true), (false, false)] {
            set_call_machine(on);
            let [free, twin] = value_entries_over(&format!("{G}g(1)"), json.as_bytes());
            assert_eq!(free, twin, "twin, machine {on}: {json:?}");
            assert_eq!(
                free,
                (vec![want.to_string()], borrowed),
                "machine {on}: {json:?}"
            );
        }
    }
}

/// A JSON scalar runs over its copy, which is the scalar: the answers are the shipped route's for
/// every spelling of a number and for a string that does not decode, which answers as before
/// rather than failing to copy.
/// Needs `std`: without it no thread can decline the machine (`with_nodes_only` is the identity), so
/// the value entry runs it over the value's copy with or without #8332, and an answer with it on
/// differs from one with it off there as on main.
#[cfg(feature = "std")]
#[test]
fn a_json_scalar_answers_as_before_8332() {
    let _switch = switch();
    let _on = MachineOn;
    let programs = [
        "g(1)",
        "g(1) | tostring",
        "g(1) | length",
        "g(1) | type",
        "[g(1)] | .[0]",
    ];
    let scalars = [
        "1.000",
        "1e3",
        "1E+2",
        "-0",
        "100000000000000000001",
        r#""aé\n""#,
        r#""\ud800x""#,
    ];
    for json in scalars {
        for program in programs {
            let program = format!("{G}{program}");
            set_call_machine(false);
            let off = value_entries_over(&program, json.as_bytes());
            set_call_machine(true);
            let on = value_entries_over(&program, json.as_bytes());
            assert_eq!(on, off, "{json} | {program}");
            assert_eq!(on[0], on[1], "twin: {json} | {program}");
        }
    }
}

/// A YAML value in jq mode keeps the route it had (#8332 review): it names no node, and its copy
/// follows YAML's scalar rules (`0x1F` copies as 31) where the shipped route reads its text, so a
/// recursion over it answers as with the machine off.
/// Needs `std`: without it no thread can decline the machine (`with_nodes_only` is the identity), so
/// the value entry runs it over the value's copy with or without #8332, and an answer with it on
/// differs from one with it off there as on main.
#[cfg(feature = "std")]
#[test]
fn a_yaml_value_keeps_its_answers_8332() {
    use succinctly::jq::document::DocumentCursor;
    use succinctly::yaml::YamlIndex;
    fn answers<V: DocumentValue>(result: GenericResult<V>) -> Vec<String> {
        let json = |v: &V| {
            succinctly::jq::eval_generic::to_owned::<JqSemantics, _>(v)
                .map_or_else(|e| format!("error: {}", e.message), |o| o.to_json())
        };
        match result {
            GenericResult::One(v) => vec![json(&v)],
            GenericResult::OneCursor(c) => vec![json(&c.value())],
            GenericResult::Many(vs) => vs.iter().map(json).collect(),
            GenericResult::ManyCursor(cs) => cs.iter().map(|c| json(&c.value())).collect(),
            GenericResult::Owned(v) => vec![v.to_json()],
            GenericResult::ManyOwned(vs) => vs.iter().map(OwnedValue::to_json).collect(),
            GenericResult::None => Vec::new(),
            GenericResult::Error(e) => vec![format!("error: {}", e.message)],
            _ => panic!("an escape (break, halt or a partial run)"),
        }
    }
    let _switch = switch();
    let _on = MachineOn;
    // (document, `g(1) | length` with the machine off, as before #8332)
    let rows = [
        ("0x1F\n", "4"),
        ("True\n", "4"),
        ("1e3\n", "3"),
        (".nan\n", "4"),
        ("007\n", "3"),
        ("!!str 5\n", "1"),
    ];
    for (yaml, length) in rows {
        for program in ["g(1) | length", "g(1) | type", "g(1)", "[g(1)] | .[0]"] {
            let expr = parse(&format!("{G}{program}")).expect("parses");
            let prepared = prepare(&expr);
            let index = YamlIndex::build(yaml.as_bytes()).expect("builds");
            let root = index.root(yaml.as_bytes());
            let value = root.first_child().expect("a document").value();
            let mut seen = Vec::new();
            for on in [true, false] {
                set_call_machine(on);
                let free = answers(succinctly::jq::eval_generic::eval(&expr, value.clone()));
                let twin = answers(prepared.eval_value(value.clone()));
                assert_eq!(free, twin, "twin, machine {on}: {yaml:?} | {program}");
                seen.push(free);
            }
            assert_eq!(
                seen[0], seen[1],
                "machine on against off: {yaml:?} | {program}"
            );
            if program == "g(1) | length" {
                assert_eq!(seen[0], [length], "{yaml:?} | {program}");
            }
        }
    }
}

/// Events the call machine reported while [`yq_mode_eval_lenient_runs_once_without_the_machine_8332`]
/// watched.
#[cfg(feature = "std")]
static EVENTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(feature = "std")]
fn count_event(_: succinctly::jq::path_mode::CallMachineEvent) {
    EVENTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Turns the yq-mode machine back off when it drops.
#[cfg(feature = "std")]
struct YqMachineOff;

#[cfg(feature = "std")]
impl Drop for YqMachineOff {
    fn drop(&mut self) {
        succinctly::jq::path_mode::observe_call_machine(None);
        succinctly::jq::path_mode::set_call_machine_yq(false);
    }
}

/// yq mode decides nothing about the machine in `eval_lenient` and runs once, with the machine
/// declined, as before #8332, through the free entry and the twin. With the yq-mode machine on and
/// the program pinned to it, a run outside `with_nodes_only` reports `OverDocument` (the control
/// below), so a first run there, or the jq-mode route the free entry would decide and compile for
/// it, reports an event where a single declined run reports none.
#[cfg(feature = "std")]
#[test]
fn yq_mode_eval_lenient_runs_once_without_the_machine_8332() {
    use std::sync::atomic::Ordering;
    use succinctly::jq::path_mode::{observe_call_machine, pin_yq_route, set_call_machine_yq};
    use succinctly::jq::YqSemantics;
    let _switch = switch();
    let _on = MachineOn;
    let _off = YqMachineOff;
    let json = br#"{"n":3}"#;
    let index = JsonIndex::build(json);
    let expr = parse("def f: if . > 0 then . - 1 | f else . end; .n | f").expect("parses");
    let prepared = prepare(&expr);
    set_call_machine(true);
    set_call_machine_yq(true);
    let _pin = pin_yq_route(&expr);
    EVENTS.store(0, Ordering::Relaxed);
    observe_call_machine(Some(count_event));
    let free = from_lenient(eval_lenient::<Vec<u64>, YqSemantics>(
        &expr,
        index.root(json),
    ));
    let twin = from_lenient(prepared.eval_lenient::<Vec<u64>, YqSemantics>(index.root(json)));
    observe_call_machine(None);
    assert_eq!(
        EVENTS.load(Ordering::Relaxed),
        0,
        "lenient reached the machine"
    );
    // The output is a computed number, which lenient cannot carry, on either route.
    assert!(free.is_empty() && twin.is_empty(), "{free:?} {twin:?}");
    // The control: the same pinned program run once outside `with_nodes_only` reports its run.
    observe_call_machine(Some(count_event));
    let _ = succinctly::jq::eval::<Vec<u64>, YqSemantics>(&expr, index.root(json));
    observe_call_machine(None);
    assert!(
        EVENTS.load(Ordering::Relaxed) >= 1,
        "the control reports no run"
    );
}

/// `eval_lenient`'s second runs while [`eval_lenient_reruns_only_where_a_node_was_copied_8332`]
/// counts them.
#[cfg(feature = "std")]
static RERUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(feature = "std")]
fn count_rerun(event: succinctly::jq::path_mode::CallMachineEvent) {
    if event == succinctly::jq::path_mode::CallMachineEvent::LenientRerun {
        RERUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// `eval_lenient` runs a program again without the machine only where the machine's run answered
/// an owned value it cannot carry *and* copied a node of the document on the way (#8332). A run
/// that copied none (a number computed from nodes it only read: `length`, arithmetic on two
/// numbers) answers owned only what the shipped route answers owned, and its answer, empty, stands
/// with no second run; a run that copied a node into an array, an object or a variable, or added
/// `null` to it, runs again, and the second run's answer, borrowed, is the one returned. So does a
/// run whose leaf over a node built a container of the node's members (`sort`, `to_entries`:
/// `Vm::note_built`), which the run indexes into, and a run whose outputs mix a node with a built
/// value (`collect_machine_outputs`), which holds the node owned. jq 1.7.1 answers `8`, `1`, `3`,
/// `"x"`, `[1,{"b":2}]`, `{"b":2}`, `1`, `{"c":true}`, `[2,3]` and `{"k":[2,3]}` then `null`;
/// lenient carries only the borrowed ones, on either route.
#[cfg(feature = "std")]
#[test]
fn eval_lenient_reruns_only_where_a_node_was_copied_8332() {
    use std::sync::atomic::Ordering;
    use succinctly::jq::path_mode::observe_call_machine;
    let _switch = switch();
    let _on = MachineOn;
    let d = "def d($n): if $n == 0 then 0 else d($n - 1) + 1 end; ";
    let f = r#"def f: if type == "object" then .a | f else . end; "#;
    // (program, document, reruns per entry, the answer where it is pinned)
    let h = "def h($n): if $n <= 0 then . else h($n - 1) end; ";
    let doc = r#"{"a":"x","b":[1,"y",{"c":true}],"o":{"k":[2,3]}}"#;
    let rows: [(String, &str, usize, Option<&[&str]>); 10] = [
        (
            format!("{d}.a | d(3) + .[0]"),
            r#"{"a":[5,6]}"#,
            0,
            Some(&[]),
        ),
        (format!("{f}f | length"), r#"{"a":{"a":"x"}}"#, 0, Some(&[])),
        (format!("{G}.a | g(1) | . + 1"), r#"{"a":2}"#, 0, Some(&[])),
        (
            format!("{f}[f] | .[0]"),
            r#"{"a":{"a":"x"}}"#,
            1,
            Some(&[r#""x""#]),
        ),
        (
            format!("{G}.a | g(2) as $x | {{k: $x}} | .k"),
            r#"{"a":[1,{"b":2}]}"#,
            1,
            None,
        ),
        (
            format!("{G}.a | g(1) | . + null"),
            r#"{"a":{"b":2}}"#,
            1,
            None,
        ),
        (format!("{h}h(1) | .b | sort | .[0]"), doc, 1, Some(&["1"])),
        (format!("{h}h(1) | .b | sort | .[2]"), doc, 1, None),
        (format!("{h}h(1) | .o | to_entries[0].value"), doc, 1, None),
        (format!("{h}h(1) | (.o, null)"), doc, 1, None),
    ];
    for (program, json, reruns, want) in &rows {
        set_call_machine(false);
        let off = lenient_entries(program, json.as_bytes());
        set_call_machine(true);
        RERUNS.store(0, Ordering::Relaxed);
        observe_call_machine(Some(count_rerun));
        let on = lenient_entries(program, json.as_bytes());
        observe_call_machine(None);
        assert_eq!(
            RERUNS.load(Ordering::Relaxed),
            2 * reruns,
            "second runs through both entries: {program}"
        );
        assert_eq!(on, off, "machine on against off: {program}");
        assert_eq!(on[0], on[1], "twin: {program}");
        if let Some(want) = want {
            assert_eq!(on[0], *want, "{program}");
        }
    }
}

/// Walk-shaped programs that collect document nodes into an array only to emit a newly built
/// container or derived value (`length`, `add`, `tostring`, `{n: ...}`, `if`/`try`/`?`/`label`,
/// or a stream containing a computed integer) do not rerun `eval_lenient` (#8643), while programs
/// that extract a copied node (`[.pad | f] | .[0]`) or shadow a builtin (`def length: .;`,
/// `def type: .;`) still rerun and return the shipped route's borrowed node.
#[cfg(feature = "std")]
#[test]
fn eval_lenient_skips_rerun_for_walk_and_owned_outputs_8643() {
    use std::sync::atomic::Ordering;
    use succinctly::jq::path_mode::observe_call_machine;
    let _switch = switch();
    on_a_budgeted_thread(|| {
        let _on = MachineOn;
        let w = r#"def f: if type == "array" then .[] | f else . end; "#;
        let doc = r#"{"a":"x","b":[1,"y",{"c":true}],"pad":[1,[2,3],4]}"#;
        let rows: [(String, usize, Option<&[&str]>); 16] = [
            (format!("{w}[.pad | f] | length"), 0, Some(&[])),
            (format!("{w}[.pad | f]"), 0, Some(&[])),
            (format!("{w}[.pad | f] | add"), 0, Some(&[])),
            (format!("{w}[.pad | f] | tostring"), 0, Some(&[])),
            (format!("{w}{{n: ([.pad | f] | length)}}"), 0, Some(&[])),
            (format!("{w}([.pad | f] | length), .a"), 0, Some(&[])),
            (
                format!("{w}if true then [.pad | f] else [.pad | f] | length end"),
                0,
                Some(&[]),
            ),
            (
                format!(r#"{w}try ([.pad | f] | length) catch "err""#),
                0,
                Some(&[]),
            ),
            (format!("{w}([.pad | f] | length)?"), 0, Some(&[])),
            (
                format!("{w}. as $x | label $l | ([.pad | f], [.pad | f] | length)"),
                0,
                Some(&[]),
            ),
            (
                format!(r#"{w}. as {{a: $a}} | "\([.pad | f] | length)""#),
                0,
                Some(&[]),
            ),
            (format!("{w}[.pad | f] | @json"), 0, Some(&[])),
            (format!("{w}([.pad | f] | length) == 4"), 0, Some(&["true"])),
            // Extracting a node from the collected array still reruns and borrows.
            (format!("{w}[.pad | f] | .[0]"), 1, Some(&["1"])),
            // Shadowing a builtin must not skip the rerun.
            (
                format!("{w}def length: .; [.pad | f] | .[0] | length"),
                1,
                Some(&["1"]),
            ),
            (
                format!("{G}def type: .; [.a | g(1)] | .[0] | type"),
                1,
                Some(&[r#""x""#]),
            ),
        ];
        for (program, reruns, want) in &rows {
            set_call_machine(false);
            let off = lenient_entries(program, doc.as_bytes());
            set_call_machine(true);
            RERUNS.store(0, Ordering::Relaxed);
            observe_call_machine(Some(count_rerun));
            let on = lenient_entries(program, doc.as_bytes());
            observe_call_machine(None);
            assert_eq!(
                RERUNS.load(Ordering::Relaxed),
                2 * reruns,
                "second runs through both entries: {program}"
            );
            assert_eq!(on, off, "machine on against off: {program}");
            assert_eq!(on[0], on[1], "twin: {program}");
            if let Some(want) = want {
                assert_eq!(on[0], *want, "{program}");
            }
        }
    });
}

/// Differential regression matrix for #8643: lenient JSON number spellings, every shadowed
/// builtin in `expr_always_owns` (plus `_equal` and `format`), and `if`/`elif`/`try`/`catch`/
/// `//`/`label`/`break`/comma combinations agree between call machine on and off in
/// `eval_lenient`, and dropping a `Prepared` program from a thread-local at thread exit does not
/// panic when recycling `Spare` buffers.
#[cfg(feature = "std")]
#[test]
fn eval_lenient_differential_edge_cases_and_tls_drop_8643() {
    let _switch = switch();
    on_a_budgeted_thread(|| {
        let _on = MachineOn;
        let w = r#"def f: if type == "array" then .[] | f else . end; "#;

        // Lenient JSON numbers must still materialize as `NumberLiteral` (or `Float`), never
        // `OwnedValue::Int`, so extracting a copied node still reruns and borrows identically.
        let lenient_docs: [&[u8]; 8] = [
            b"[007]", b"[-007]", b"[+5]", b"[5.]", b"[.5]", b"[1e2]", b"[1.2.3]", b"[nan]",
        ];
        let lenient_progs = [
            format!("{w}[f] | .[0]"),
            format!("{w}[f] | length"),
            format!("{w}([f] | .[0]), null"),
            format!("{w}([f] | length), .[0]"),
        ];
        for doc in lenient_docs {
            for prog in &lenient_progs {
                set_call_machine(false);
                let off = lenient_entries(prog, doc);
                set_call_machine(true);
                let on = lenient_entries(prog, doc);
                assert_eq!(
                    on,
                    off,
                    "lenient doc {:?} prog {prog}",
                    core::str::from_utf8(doc)
                );
                assert_eq!(on[0], on[1]);
            }
        }

        // Shadowing any builtin listed in `expr_always_owns`, plus operator/format shadowing and
        // control-flow forms that can yield a borrowed node on one branch.
        let doc = br#"{"a":"x","n":7,"arr":[1,[2,3],4],"t":true}"#;
        let edge_progs = [
            format!("{G}def length: .; [.a | g(1)] | .[0] | length"),
            format!("{G}def type: .; [.a | g(1)] | .[0] | type"),
            format!("{G}def tostring: .; [.a | g(1)] | .[0] | tostring"),
            format!("{G}def tojson: .; [.a | g(1)] | .[0] | tojson"),
            format!("{G}def keys: .; [.a | g(1)] | .[0] | keys"),
            format!("{G}def keys_unsorted: .; [.a | g(1)] | .[0] | keys_unsorted"),
            format!("{G}def utf8bytelength: .; [.a | g(1)] | .[0] | utf8bytelength"),
            format!("{G}def _equal: .[0]; [[.a | g(1)] | .[0], 1] | (.[0] == .[1])"),
            format!("{G}def format($x): .; [.a | g(1)] | .[0] | @json"),
            format!(
                "{w}if false then [.arr | f] | length elif true then [.arr | f] | .[0] else 0 end"
            ),
            format!(
                "{w}if false then [.arr | f] | length elif false then 0 else [.arr | f] | .[0] end"
            ),
            format!("{w}try ([.arr | f] | .[0] | error) catch ."),
            format!("{w}try ([.arr | f] | error) catch [.arr | f] | .[0]"),
            format!("{w}([.arr | f] | .[0]) // 0"),
            format!("{w}false // ([.arr | f] | .[0])"),
            format!("{w}label $out | (([.arr | f] | .[0]), break $out)"),
            format!("{w}label $out | (([.arr | f] | length), break $out)"),
            format!("{w}([.arr | f] | .[0]), .a"),
            format!("{w}.a, ([.arr | f] | length)"),
        ];
        for prog in &edge_progs {
            set_call_machine(false);
            let off = lenient_entries(prog, doc);
            set_call_machine(true);
            let on = lenient_entries(prog, doc);
            assert_eq!(on, off, "edge prog {prog}");
            assert_eq!(on[0], on[1], "edge twin {prog}");
        }
    });

    // Dropping a `Prepared` holding a `Compiled` from a thread-local during thread teardown must
    // never panic when TLS `Spare` pools have already been destroyed.
    //
    // Thread-local destructors run in LIFO order of first initialization on the thread:
    // 1. Touch `HELD` first so it registers before `TLS_DOC_SPARE` and `TLS_OWN_SPARE`.
    // 2. Run both a document eval (`prepared.eval`, initializing `TLS_DOC_SPARE` and populating
    //    `Compiled::doc_spare`) and a scalar value eval (`prepared.eval_value`, initializing
    //    `TLS_OWN_SPARE` and populating `Compiled::spare`).
    // 3. Store `prepared` into `HELD`. On thread exit, `TLS_OWN_SPARE` and `TLS_DOC_SPARE`
    //    destroy first, then `HELD` drops `Prepared` -> `Drop for Compiled` hits
    //    `Err(AccessError)` in `try_with` on both pools without panicking.
    std::thread::spawn(|| {
        std::thread_local! {
            static HELD: std::cell::RefCell<Option<succinctly::jq::Prepared<'static>>> =
                const { std::cell::RefCell::new(None) };
        }
        HELD.with(|cell| assert!(cell.borrow().is_none()));
        let expr: &'static _ = Box::leak(Box::new(
            parse(r#"def f: if type == "array" then .[] | f else . end; [. | f] | length"#)
                .expect("parse"),
        ));
        let prepared = succinctly::jq::prepare(expr);
        let doc = b"[1,[2,3],4]";
        let idx = JsonIndex::build(doc);
        let _ = prepared.eval::<_, JqSemantics>(idx.root(doc));
        let scalar = b"1";
        let scalar_idx = JsonIndex::build(scalar);
        let _ = prepared.eval_value(scalar_idx.root(scalar).value());
        HELD.with(|cell| *cell.borrow_mut() = Some(prepared));
    })
    .join()
    .expect("thread teardown with TLS-held Prepared must not panic");
}

/// #8643: `eval_prepared_lenient`'s `lenient_may_borrow` assumes every non-bridge JSON document
/// integer in jq mode materializes as `OwnedValue::NumberLiteral`, never `OwnedValue::Int`.
/// Pin that invariant directly across strict and lenient integer/number spellings so any future
/// change that returns `OwnedValue::Int` for a JSON document number fails loudly here.
#[test]
fn json_document_integers_materialize_as_number_literal_8643() {
    let _switch = switch();
    let _on = MachineOn;
    let max_i64 = i64::MAX.to_string();
    let min_i64 = i64::MIN.to_string();
    let numbers = [
        "0",
        "1",
        "-42",
        max_i64.as_str(),
        min_i64.as_str(),
        "007",
        "+5",
        "5.",
    ];
    let expr =
        parse(r#"def f: if type == "array" then .[] | f else . end; [f] | .[0]"#).expect("parses");
    set_call_machine(true);
    for num in numbers {
        let json = format!("[{num}]");
        let bytes = json.as_bytes();
        let idx = JsonIndex::build(bytes);
        let elem = idx.root(bytes).first_child().expect("element").value();
        let direct = succinct_to_owned_jq(&elem);
        assert!(
            matches!(direct, OwnedValue::NumberLiteral(..)),
            "direct to_owned for JSON document number {num:?} must be NumberLiteral, got {direct:?}"
        );
        let res = succinctly::jq::eval::<Vec<u64>, JqSemantics>(&expr, idx.root(bytes));
        let succinctly::jq::QueryResult::Owned(val) = res else {
            panic!("expected QueryResult::Owned from [f] | .[0] on {json}, got {res:?}");
        };
        assert!(
            matches!(val, OwnedValue::NumberLiteral(..)),
            "machine [f] | .[0] for JSON document number {num:?} must be NumberLiteral, got {val:?}"
        );
    }
}

fn succinct_to_owned_jq(v: &StandardJson<'_, Vec<u64>>) -> OwnedValue {
    succinctly::jq::eval_generic::to_owned::<JqSemantics, _>(v).expect("decodes")
}
