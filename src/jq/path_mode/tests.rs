//! Every expected answer here was captured from `/usr/bin/jq` 1.7.1 (macOS
//! arm64); the comment on a row says what in jq's bytecode it pins.

// STYLE-0004: jq object literals, not format strings.
#![allow(clippy::literal_string_with_formatting_args)]

use super::*;
use crate::jq::eval_generic::to_owned;
use crate::jq::ScalarKind;
use crate::json::JsonIndex;
use indexmap::IndexMap;

/// What jq printed: each output compactly, then the uncaught error's message,
/// if any.
#[derive(Debug, PartialEq)]
struct Answer {
    outputs: Vec<String>,
    error: Option<String>,
}

fn answer(doc: &str, filter: &str) -> Answer {
    let index = JsonIndex::build(doc.as_bytes());
    let input = to_owned::<JqSemantics, _>(&index.root(doc.as_bytes()).value()).expect("doc");
    let run = run(filter, input).expect("parses");
    if let Outcome::Halt(_) | Outcome::Unsupported(_) = run.outcome {
        panic!("{filter}: {:?}", run.outcome);
    }
    answer_of(run)
}

/// A run's outputs, compactly, and how it ended: the uncaught error's message, or the outcome
/// itself when it is not an error.
fn answer_of(run: Run) -> Answer {
    let error = match run.outcome {
        Outcome::Done => None,
        Outcome::Error(error) => Some(match error.payload() {
            OwnedValue::String(s) => s.as_str().to_string(),
            other => other.to_json_jq_preserve(),
        }),
        other => Some(format!("{other:?}")),
    };
    Answer {
        outputs: run
            .outputs
            .iter()
            .map(OwnedValue::to_json_jq_preserve)
            .collect(),
        error,
    }
}

/// The name a [`through_calls`] program's identity function has.
const THROUGH: &str = "__through";

/// `program` with every sub-expression handed on through a call of `def __through: .;`
/// (#7977 step 8). A call moves no path (`CALL_JQ` leaves jq's register as it is), so jq answers
/// the result exactly as it answers `program`; but nearly nothing of it is call-free any more, so
/// the call machine runs it with its own instructions, where `program` itself would be one leaf
/// that `Interp` runs. Three places are left as they are, where wrapping would change jq's
/// bytecode: a constant (one `jv` per site, where a constructor around a call builds a new one
/// each time), the operand of a `?` that compiles to an `_OPT` opcode (it would become a `try`),
/// and range/1's spelling-less `0` start.
fn through_calls(program: &Expr) -> Expr {
    fn call() -> Expr {
        Expr::FuncCall {
            name: String::from(THROUGH),
            args: Vec::new(),
            builtin_fallback: None,
        }
    }
    fn wrap(e: &Expr) -> Expr {
        if constant_value(EvalTag::Jq, e).is_some() {
            return Expr::Pipe(vec![e.clone(), call()].into());
        }
        let inner = match e {
            Expr::Optional(inner)
                if matches!(
                    **inner,
                    Expr::Field(_)
                        | Expr::Index { .. }
                        | Expr::Slice { .. }
                        | Expr::Iterate
                        | Expr::IndexExpr { .. }
                        | Expr::SliceExpr { .. }
                ) =>
            {
                Expr::Optional(Box::new(crate::jq::walk::map_subexprs(inner, &mut wrap)))
            }
            Expr::Range {
                from,
                to: Some(to),
                step: None,
            } if matches!(**from, Expr::Literal(Literal::Int(0))) => Expr::Range {
                from: from.clone(),
                to: Some(Box::new(wrap(to))),
                step: None,
            },
            Expr::As { var, body, .. } if is_bound_inside(var, body) => e.clone(),
            _ => crate::jq::walk::map_subexprs(e, &mut wrap),
        };
        Expr::Pipe(vec![inner, call()].into())
    }
    let Ok(Expr::FuncDef {
        name,
        params,
        body,
        bound,
        ..
    }) = parse(&format!("def {THROUGH}: .; ."))
    else {
        panic!("the identity definition parses");
    };
    Expr::FuncDef {
        name,
        params,
        body,
        then: Box::new(wrap(program)),
        bound,
    }
}

/// The call machine's answers to `filter` on `doc` (#7977 step 8), each named for how it ran:
/// as written and [`through_calls`], with step 3's leaves and with step 1's narrow ones. A run the
/// machine's compiler declines is left out.
fn machine_answers(doc: &str, filter: &str) -> Vec<(&'static str, Answer)> {
    let program = compile(filter).expect("parses");
    let through = through_calls(&program);
    let mut answers = Vec::new();
    for (how, program, leaves) in [
        ("machine", &program, true),
        ("machine, narrow leaves", &program, false),
        ("machine, through calls", &through, true),
        ("machine, through calls, narrow leaves", &through, false),
    ] {
        if let Ok(run) = super::vm::run_forced(program, parse_doc(doc), leaves) {
            answers.push((how, answer_of(run)));
        }
    }
    answers
}

/// The stack a test body runs on, registered as the native-stack floor's
/// budget, as the CLI registers its own evaluation thread's.
const TEST_STACK: usize = 256 << 20;

/// Run a test body on a thread with room for the continuation-threaded
/// evaluator in a debug build (the binary runs it on a large stack too).
fn on_big_stack(body: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(TEST_STACK)
        .spawn(|| crate::jq::with_stack_budget(TEST_STACK, body))
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e));
}

fn ok(outputs: &[&str]) -> Answer {
    Answer {
        outputs: outputs.iter().map(|s| String::from(*s)).collect(),
        error: None,
    }
}

fn err(outputs: &[&str], message: &str) -> Answer {
    Answer {
        outputs: outputs.iter().map(|s| String::from(*s)).collect(),
        error: Some(message.to_string()),
    }
}

/// Each row's answer from the interpreter alone: for the rows that pin its own bounds (its loop
/// caps, its depth guard), where jq has none and the call machine keeps the shipped evaluators'
/// (`vm/tests.rs` pins those).
fn check_interp(rows: &[(&str, &str, Answer)]) {
    for (doc, filter, want) in rows {
        assert_eq!(&answer(doc, filter), want, "{doc} | {filter}");
    }
}

/// Each row's answer, from the interpreter and (#7977 step 8, ADR-0026's amendment) from the
/// call machine however it runs the row ([`machine_answers`]).
fn check(rows: &[(&str, &str, Answer)]) {
    for (doc, filter, want) in rows {
        assert_eq!(&answer(doc, filter), want, "{doc} | {filter}");
        for (how, got) in machine_answers(doc, filter) {
            assert_eq!(&got, want, "{how}: {doc} | {filter}");
        }
    }
}

/// The issue's live-probe table, row for row.
#[test]
fn the_issues_live_probes_match_jq_5223() {
    on_big_stack(|| {
        let ab = r#"{"a":{"b":1}}"#;
        check(&[
            // `UPDATE` is checked against the register `SOURCE` left, not the state's.
            (
                ab,
                "path(reduce (.a,.a) as $x (.; .a))",
                err(
                    &[],
                    r#"Invalid path expression near attempt to access element "a" of {"a":{"b":1}}"#,
                ),
            ),
            // The result carries the register after `INIT`.
            (ab, "path(reduce .a as $v (.; .))", ok(&["[]"])),
            // `EXTRACT` sees `UPDATE`'s register; step 2 restarts from `SOURCE`'s.
            (
                ab,
                "path(foreach (1,2) as $x (.; .a; .b))",
                err(
                    &[r#"["a","b"]"#],
                    r#"Invalid path expression near attempt to access element "a" of {"b":1}"#,
                ),
            ),
            (
                ab,
                "path(foreach .a as $v (.; .; .))",
                err(&[], r#"Invalid path expression with result {"a":{"b":1}}"#),
            ),
            // A pattern is tracked: its `INDEX` checks the bound value.
            (
                ab,
                "path(.a as {b:$v} | .)",
                err(
                    &[],
                    r#"Invalid path expression near attempt to access element "b" of {"b":1}"#,
                ),
            ),
            // `[E]`'s `E` is tracked, and the array carries the entry register.
            (
                ab,
                "path([{} | .a])",
                err(
                    &[],
                    r#"Invalid path expression near attempt to access element "a" of {}"#,
                ),
            ),
            (ab, "path(. as $x | [.a] | $x)", ok(&["[]"])),
            // A handler runs at the `try`-entry register.
            (ab, "path(. as $x | try (.a | error) catch $x)", ok(&["[]"])),
            (ab, "path(. as $x | (.a | empty) // $x)", ok(&["[]"])),
            // Arithmetic operands are subexps: the register stays at `.a`.
            (
                ab,
                "path(. as $x | .a | (1 + (.b)) | $x)",
                err(&[], r#"Invalid path expression with result {"a":{"b":1}}"#),
            ),
            // `getpath` on a non-register input is transparent; `PATH_END` checks.
            (
                ab,
                r#"path(.a | {c:2} | getpath(["c"]))"#,
                err(&[], "Invalid path expression with result 2"),
            ),
            (
                r#"{"a":"x"}"#,
                r#"path(.a | ltrimstr("x"))"#,
                err(&[], r#"Invalid path expression with result """#),
            ),
            // A jq-defined builtin's own body is tracked (`explode | map(..)`).
            (
                r#"{"a":"x"}"#,
                "path(.a | ascii_downcase)",
                err(
                    &[],
                    "Invalid path expression near attempt to iterate through [120]",
                ),
            ),
            // Equal literals parsed from different places are not identical.
            (
                r#"{"a":1,"b":1}"#,
                "path(.a as $v | .b | select(. == $v) | $v)",
                err(&[], "Invalid path expression with result 1"),
            ),
        ]);
    });
}

/// `ltrimstr` with no match returns its input in jq (`f_ltrimstr`), so the
/// path survives; the C-builtin table (`c_builtin_identity`) says so.
#[test]
fn a_c_builtin_that_returns_its_input_keeps_the_path_5223() {
    on_big_stack(|| {
        check(&[(
            r#"{"a":"x"}"#,
            r#"path(.a | ltrimstr("z"))"#,
            ok(&[r#"["a"]"#]),
        )]);
    });
}

/// `LOADK` hands out one `jv` per constant site: the same site evaluated
/// twice is identical, two equal constants at different sites are not.
#[test]
fn a_constant_is_one_value_per_site_5223() {
    on_big_stack(|| {
        check(&[
            (
                "null",
                r#"def f: {"a":1}; f | path(f | .a)"#,
                ok(&[r#"["a"]"#]),
            ),
            (
                "null",
                r#"{"a":1} | path({"a":1} | .a)"#,
                err(
                    &[],
                    r#"Invalid path expression near attempt to access element "a" of {"a":1}"#,
                ),
            ),
            ("null", "def f: [1]; f | path(f | .[0])", ok(&["[0]"])),
            (
                "null",
                "[1] | path([1] | .[0])",
                err(
                    &[],
                    "Invalid path expression near attempt to access element 0 of [1]",
                ),
            ),
            (
                "null",
                r#"def f: "s"; f | path(f | .[0:1])"#,
                ok(&[r#"[{"start":0,"end":1}]"#]),
            ),
        ]);
    });
}

/// `jvp_array_slice` returns a view into the same allocation: the whole
/// range is the array itself, and equal ranges of one array (a slice of a
/// slice included) are one value.
#[test]
fn an_array_slice_is_a_view_with_jqs_identity_5223() {
    on_big_stack(|| {
        check(&[
            ("[1,2]", "path(reduce (.[0:2]) as $k (.; $k))", ok(&["[]"])),
            (
                "[1,2]",
                "path(foreach (.[0:2]) as $k (.; .[0]))",
                ok(&[r#"[{"start":0,"end":2},0]"#]),
            ),
            (
                "[1,2,3]",
                "path(.[0:2] as $a | .[0:2] | $a)",
                ok(&[r#"[{"start":0,"end":2}]"#]),
            ),
            (
                "[1,2,3]",
                "path(.[1:3] | .[0:1] as $a | . as $b | $b[0:1] | $a)",
                ok(&[r#"[{"start":1,"end":3},{"start":0,"end":1}]"#]),
            ),
            (
                "[1,2,3]",
                "[.[1:], .[-2:], .[:-1], .[1.5:2.5], .[5:], .[null:2]]",
                ok(&["[[2,3],[2,3],[1,2],[2,3],[],[1,2]]"]),
            ),
        ]);
    });
}

/// `jv_identical` by kind and payload: `null`/`true`/`false` of the same kind
/// always are; a computed number never equals a literal.
#[test]
fn scalar_identity_follows_jv_identical_5223() {
    on_big_stack(|| {
        check(&[
            (r#"{"a":null}"#, "path(.a | null)", ok(&[r#"["a"]"#])),
            (r#"{"a":true}"#, "path(.a | true)", ok(&[r#"["a"]"#])),
            (
                r#"{"a":true}"#,
                "path(.a | false)",
                err(&[], "Invalid path expression with result false"),
            ),
            (
                r#"{"a":1}"#,
                "path(1 + 1 as $x | 2 | $x)",
                err(&[], "Invalid path expression with result 2"),
            ),
            (
                r#"{"a":1}"#,
                "path(1 as $x | $x)",
                err(&[], "Invalid path expression with result 1"),
            ),
            // `$v` bound by navigation is the node itself.
            (
                r#"{"a":1}"#,
                "[.[] as $v | path(.a | select(. == $v))]",
                ok(&[r#"[["a"]]"#]),
            ),
        ]);
    });
}

/// `.k?` is `INDEX_OPT`: it suppresses the get's own error but still raises a
/// `path_intact` failure; `(E)?` is `try E` and swallows it.
#[test]
fn an_opt_index_still_raises_a_path_error_and_try_does_not_5223() {
    on_big_stack(|| {
        check(&[
            (
                "null",
                "path(1|.a?)",
                err(
                    &[],
                    r#"Invalid path expression near attempt to access element "a" of 1"#,
                ),
            ),
            ("null", "[path(1|(.a)?)]", ok(&["[]"])),
            (
                r#"{"a":1}"#,
                "try path(1 | .b) catch .",
                ok(&[r#""Invalid path expression near attempt to access element \"b\" of 1""#]),
            ),
        ]);
    });
}

/// `TRY_END` wraps an error raised downstream of a body output, so the `try`
/// re-raises it; a `break` is an error a `try` catches (`GENLABEL`'s
/// `{"__jq": n}`); `?//` retries on any error after it, downstream included.
#[test]
fn try_label_and_alternatives_handle_errors_as_jq_5223() {
    on_big_stack(|| {
        check(&[
            ("null", r#"(try 1) | error("d")"#, err(&[], "d")),
            (
                "null",
                "label $f | try (break $f) catch .",
                ok(&[r#"{"__jq":0}"#]),
            ),
            (
                "null",
                r#"[[1] | . as [$a] ?// $a | if ($a|type) == "number" then error("retry") else $a end]"#,
                ok(&["[[1]]"]),
            ),
            (
                r#"{"a":{"b":1},"b":2}"#,
                "[. as [$q] ?// $q | $q]",
                ok(&[r#"[{"a":{"b":1},"b":2}]"#]),
            ),
        ]);
    });
}

/// `gen_array_matcher` emits the last element's `INDEX` first, so the second
/// `INDEX` of a two-element pattern is off the register.
#[test]
fn an_array_pattern_indexes_its_last_element_first_5223() {
    on_big_stack(|| {
        check(&[
            (
                "[1,2]",
                "path(. as [$a,$b] | .)",
                err(
                    &[],
                    "Invalid path expression near attempt to access element 0 of [1,2]",
                ),
            ),
            (
                r#"{"a":1,"b":2}"#,
                "path(. as {a:$a,b:$b} | .)",
                err(
                    &[],
                    r#"Invalid path expression near attempt to access element "b" of {"a":1,"b":2}"#,
                ),
            ),
        ]);
    });
}

/// `DUPN` moves a `reduce`'s input out of a slot `INIT`'s fork point shares, so
/// every `INIT` output after the first runs `SOURCE` on `null`, in jq 1.7.1 and
/// 1.8.2. jq 1.8 dropped `foreach`'s `DUPN` (jqlang/jq#3266, #7519): every one of
/// its `INIT` outputs runs `SOURCE` on the input, and the `foreach` rows are jq
/// 1.8.2's (pins moved from 1.7.1's `[[1,1],[null,2],[null,3]]` and its raise on
/// the second fork).
#[test]
fn a_reduces_later_init_outputs_see_a_null_source_input_5223() {
    on_big_stack(|| {
        check(&[
            (
                r#"{"a":1}"#,
                "[reduce .a as $i ((1,2); [$i,.])]",
                ok(&["[[1,1],[null,2]]"]),
            ),
            (
                r#"{"a":1}"#,
                "[foreach .a as $i ((1,2,3); [$i,.])]",
                ok(&["[[1,1],[1,2],[1,3]]"]),
            ),
            (
                r#"{"a":{"a":null}}"#,
                "path(foreach .a as $i ((.,.); .; $i))",
                ok(&[r#"["a"]"#, r#"["a"]"#]),
            ),
        ]);
    });
}

/// `gen_index` evaluates the key on the node's own input, before the target;
/// 1.7.1 keeps a negative index as written; `getpath` moves the register only
/// from an identical input; `range/2` emits its start value itself first.
#[test]
fn navigation_records_jqs_own_components_5223() {
    on_big_stack(|| {
        check(&[
            (r#"{"a":{"x":1},"b":"x"}"#, "[.a[.b]]", ok(&["[1]"])),
            ("[1,2,3]", "path(.[-1])", ok(&["[-1]"])),
            (
                r#"{"a":[1,2]}"#,
                "path(.a | first, last)",
                ok(&[r#"["a",0]"#, r#"["a",-1]"#]),
            ),
            (
                r#"{"a":[1,2]}"#,
                "path(.a[1:] | .[0])",
                ok(&[r#"["a",{"start":1,"end":null},0]"#]),
            ),
            (
                r#"{"a":{"b":1}}"#,
                r#"path(.a | getpath(["b"]) | getpath([]))"#,
                ok(&[r#"["a","b"]"#]),
            ),
            (
                r#"{"a":{"b":1}}"#,
                r#"path(getpath(["x","y"]))"#,
                ok(&[r#"["x","y"]"#]),
            ),
            (
                r#"{"a":{"b":1}}"#,
                r#"path(.a | {} | getpath(["b"]))"#,
                err(&[], "Invalid path expression with result null"),
            ),
            (
                r#"{"a":{"b":1},"b":2}"#,
                "path(range(.a.b; 3))",
                err(&[r#"["a","b"]"#], "Invalid path expression with result 2"),
            ),
        ]);
    });
}

/// `range/3` is `def range($init; $upto; $by): ... $init | while(...)`, so its first output is
/// `$init` itself: a start that navigated keeps its identity, and the path answers for it
/// (#7977 step 8: the call machine had made it a computed number). Each row is jq 1.7.1's.
#[test]
fn range3_hands_out_its_start_itself_7977() {
    on_big_stack(|| {
        check(&[
            (
                r#"{"b":1}"#,
                "first(.b | range(.; 9; 2)) |= 5",
                ok(&[r#"{"b":5}"#]),
            ),
            (
                r#"{"b":0}"#,
                "[path(.b | range(.; 3; 1))]",
                err(&[], "Invalid path expression with result 1"),
            ),
            (
                r#"{"a":3,"b":0}"#,
                "del(first(.b | range(.;3;1)))",
                ok(&[r#"{"a":3}"#]),
            ),
        ]);
    });
}

/// The write doors run `builtin.jq`'s `_modify`/`_assign`/`del` over the
/// interpreter's own `path()`.
#[test]
fn writes_and_jq_defined_builtins_run_from_the_prelude_5223() {
    on_big_stack(|| {
        let doc = r#"{"a":{"b":1},"b":2}"#;
        check(&[
            (doc, "del(.a)", ok(&[r#"{"b":2}"#])),
            (doc, ".a.b |= .+1", ok(&[r#"{"a":{"b":2},"b":2}"#])),
            (doc, ".a.b += 5", ok(&[r#"{"a":{"b":6},"b":2}"#])),
            (doc, ".c //= 3", ok(&[r#"{"a":{"b":1},"b":2,"c":3}"#])),
            (doc, ".a = 9", ok(&[r#"{"a":9,"b":2}"#])),
            // 1.7.1's `_modify` collects every emptied path and deletes them
            // all at the end.
            (doc, ".[] |= empty", ok(&["{}"])),
            (doc, "[paths]", ok(&[r#"[["a"],["a","b"],["b"]]"#])),
            (doc, "del(..|select(. == 1))", ok(&[r#"{"a":{},"b":2}"#])),
            (doc, "pick(.a.b)", ok(&[r#"{"a":{"b":1}}"#])),
            (doc, "[limit(2; .[])]", ok(&[r#"[{"b":1},2]"#])),
            (doc, "to_entries | from_entries", ok(&[doc])),
            ("[1,[2,[3]]]", "flatten", ok(&["[1,2,3]"])),
            ("[1,2]", r#"join(",")"#, ok(&[r#""1,2""#])),
        ]);
    });
}

/// A construct the interpreter does not implement ends the run as unsupported,
/// never as a jq error a `try` could swallow.
#[test]
fn an_unimplemented_construct_is_unsupported_not_an_error_5223() {
    on_big_stack(|| {
        let run = run("try at_offset(0) catch 1", OwnedValue::Null).expect("parses");
        assert!(
            matches!(run.outcome, Outcome::Unsupported(_)),
            "{:?}",
            run.outcome
        );
    });
}

/// jq rejects an unbound variable at compile time, before the input is read;
/// the interpreter reports it the same way rather than when evaluation reaches it.
#[test]
fn an_unbound_variable_is_a_compile_error_5223() {
    on_big_stack(|| {
        assert!(run(
            "reduce .a? as $i (.; try ($x as $q | $a))",
            OwnedValue::Null
        )
        .is_err());
    });
}

/// The prelude parsed one definition at a time is the chain [`PRELUDE`] spells,
/// each definition's own `FuncDef` with the rest of the chain cut off. (Parsed
/// as one chain it needs more stack than a 2 MiB debug thread has; one
/// definition at a time it fits the bound the next test pins.)
#[test]
fn the_prelude_parses_one_definition_at_a_time_5223() {
    on_big_stack(|| {
        let prelude = Prelude::new();
        let mut chain = parse(PRELUDE).expect("the prelude parses");
        let mut defs = Vec::new();
        while let Expr::FuncDef { then, .. } = &mut chain {
            let rest = core::mem::replace(&mut **then, Expr::Identity);
            defs.push(mark_loadvn(&chain));
            chain = rest;
        }
        assert_eq!(chain, Expr::Identity);
        let parsed: Vec<&Expr> = prelude.defs.iter().map(PreludeDef::expr).collect();
        assert_eq!(parsed.len(), defs.len());
        for (parsed, expected) in parsed.into_iter().zip(&defs) {
            assert_eq!(parsed, expected);
        }
    });
}

/// The most native stack a parse run under `with_native_stack_floor_lifted` may take (#7676), a
/// prelude definition's or the `_nwise` template's. Measured on aarch64 as the smallest
/// thread each parses on (the thread's own start included, 36 KiB debug and 12 KiB release): the
/// deepest definition, `modify`, took 632 KiB in a debug build and 100 KiB in a release one, and the
/// template 388 KiB and 52 KiB. The bound is about 1.6 and 2.5 times those.
const TRUSTED_PARSE_STACK: usize = if cfg!(debug_assertions) {
    1024 * 1024
} else {
    256 * 1024
};

/// #7676: a definition is parsed on its first use, which can be at the native-stack floor, so it
/// is parsed with the floor lifted, and the stack below the floor pays for it. Every definition
/// parses there, at the floor, on a thread of `TRUSTED_PARSE_STACK`: the bound the floor's other
/// half has to cover (ADR-0025). A definition that outgrew it would overflow this thread and abort
/// the test binary.
#[cfg(feature = "std")]
#[test]
fn every_prelude_definition_parses_at_the_floor_within_its_stack_bound_7676() {
    std::thread::Builder::new()
        .stack_size(TRUSTED_PARSE_STACK)
        .spawn(|| {
            let prelude = Prelude::new();
            crate::jq::with_stack_budget(0, || {
                for def in &prelude.defs {
                    def.expr();
                }
            });
            // The `_nwise` template is the other text parsed with the floor lifted.
            crate::jq::with_stack_budget(0, || {
                parse("[1,2,3] | [_nwise(2)], [_nwise(.; 2)]").expect("parses")
            });
        })
        .expect("spawn")
        .join()
        .expect("the prelude parses at the floor within the stated bound");
}

/// A definition's name and arity are read off its source text, so a call finds
/// it without parsing it (#5858): they are the parsed `FuncDef`'s, and no
/// (name, arity) is defined twice, which is what lets a body see the whole
/// prelude where it used to see only the definitions before it.
#[test]
fn a_prelude_definitions_header_is_its_funcdefs_and_is_unique_5858() {
    on_big_stack(|| {
        let prelude = Prelude::new();
        let mut seen = std::collections::BTreeSet::new();
        for def in &prelude.defs {
            let Expr::FuncDef { name, params, .. } = def.expr() else {
                panic!("{}: not a FuncDef", def.source);
            };
            assert_eq!((def.name, def.arity), (name.as_str(), params.len()));
            assert!(seen.insert((def.name, def.arity)), "{} twice", def.name);
            // Only a `_sp_` name can bind to a prelude definition, and one that
            // an earlier body calls must be defined before it, as the nested
            // `Frame::Def` chain it replaced required.
            assert!(def.name.starts_with("_sp_"), "{}", def.name);
        }
        for (at, def) in prelude.defs.iter().enumerate() {
            any_subexpr(def.expr(), &mut |e| {
                if let Expr::FuncCall { name, args, .. } = e {
                    if let Some(&callee) = prelude.index.get(&(name.as_str(), args.len())) {
                        assert!(callee <= at, "{} calls {name}, defined after it", def.name);
                    }
                }
                false
            });
        }
        assert!(prelude.defs.len() > 100, "{}", prelude.defs.len());
    });
}

/// A new prelude parses no definition, and a program parses only the ones it
/// reaches (#5858): the cost a library caller without `std` paid per `eval`.
#[test]
fn a_prelude_definition_is_parsed_on_its_first_call_5858() {
    on_big_stack(|| {
        let parsed = |prelude: &Prelude| {
            prelude
                .defs
                .iter()
                .filter(|def| def.parsed.get().is_some())
                .count()
        };
        let prelude = Prelude::new();
        assert_eq!(parsed(&prelude), 0);
        let program = parse("path(limit(2; .[]))").expect("parses");
        let run = Interp::new(&prelude).run(&program, parse_doc("[1,2,3]"));
        assert!(matches!(run.outcome, Outcome::Done));
        assert_eq!(run.outputs.len(), 2);
        let after = parsed(&prelude);
        assert!(
            (1..prelude.defs.len()).contains(&after),
            "{after} of {}",
            prelude.defs.len()
        );
    });
}

/// Every jq-defined builtin [`prelude_call`] maps resolves to a definition of
/// the right arity in [`PRELUDE`].
#[test]
fn every_prelude_call_resolves_5223() {
    on_big_stack(|| {
        let prelude = Prelude::new();
        let interp = Interp::new(&prelude);
        let calls = [
            "select(.)",
            "map(.)",
            "map_values(.)",
            "recurse",
            "recurse(.[]?)",
            "recurse(.[]?; .)",
            "add",
            "del(.a)",
            "to_entries",
            "from_entries",
            "with_entries(.)",
            "reverse",
            "paths",
            "paths(.)",
            "arrays",
            "objects",
            "iterables",
            "booleans",
            "numbers",
            "normals",
            "finites",
            "strings",
            "nulls",
            "values",
            "scalars",
            r#"join(",")"#,
            "flatten",
            "flatten(1)",
            "first",
            "last",
            "nth(0)",
            "isempty(.)",
            "any",
            "all",
            "any(.)",
            "all(.)",
            "any(.[]; .)",
            "all(.[]; .)",
            "in({})",
            "inside({})",
            "IN(1)",
            "IN(1; 1)",
            "ascii_downcase",
            "ascii_upcase",
            "walk(.)",
            "pick(.a)",
            "abs",
            "sort_by(.)",
            "group_by(.)",
            "unique",
            "unique_by(.)",
            "min_by(.)",
            "max_by(.)",
            "indices(1)",
            "index(1)",
            "rindex(1)",
            "debug(.)",
            "isfinite",
            "halt_error",
            "todate",
            "fromdate",
            "todateiso8601",
            "fromdateiso8601",
            r#"match("a")"#,
            r#"match("a"; "g")"#,
            r#"test("a")"#,
            r#"test("a"; "g")"#,
            r#"capture("a")"#,
            r#"capture("a"; "g")"#,
            r#"scan("a")"#,
            r#"scan("a"; "g")"#,
            r#"splits("a")"#,
            r#"splits("a"; "g")"#,
            r#"split("a"; "g")"#,
            r#"sub("a"; "b")"#,
            r#"sub("a"; "b"; "g")"#,
            r#"gsub("a"; "b")"#,
            r#"gsub("a"; "b"; "g")"#,
            "combinations",
            "combinations(2)",
            "transpose",
            "truncate_stream(.)",
            "fromstream(.)",
            "tostream",
            "bsearch(1)",
            "INDEX(.)",
            "INDEX(.; .)",
            "leaf_paths",
            "skip(1; .)",
            "isvalid(.)",
            "recurse_down",
        ];
        for call in calls {
            let expr = parse(call).expect(call);
            let Expr::Builtin(builtin) = &expr else {
                panic!("{call} parsed as {expr:?}");
            };
            let (name, args) =
                prelude_call(builtin).unwrap_or_else(|| panic!("{call} is not mapped"));
            assert!(
                interp.prelude_env.lookup_func(name, args.len()).is_some(),
                "{call} -> {name}/{} is not in the prelude",
                args.len()
            );
        }
    });
}

/// `sort_by`/`group_by`/`unique`/`min_by`/`max_by` run their `builtin.jq` bodies over
/// native `_sort_by_impl`-style helpers, errors included.
#[test]
fn the_sort_group_and_min_max_helpers_keep_jqs_answers_5223() {
    on_big_stack(|| {
        check(&[
            (
                r"[3,1,2]",
                r"sort_by(-.), group_by(. > 1), unique, unique_by(. % 2), min_by(.), max_by(.)",
                ok(&[r"[3,2,1]", r"[[1],[3,2]]", r"[1,2,3]", r"[2,3]", r"1", r"3"]),
            ),
            (
                r"[[1],[1]]",
                r"[min_by(.), max_by(.)] | map(. == [1])",
                ok(&[r"[true,true]"]),
            ),
            (
                r"[]",
                r"min_by(.), max_by(.), sort_by(.), group_by(.)",
                ok(&[r"null", r"null", r"[]", r"[]"]),
            ),
            (
                r#"{"a":1}"#,
                r"try sort_by(.) catch .",
                ok(&[
                    r#""object ({\"a\":1}) and array ([[1]]) cannot be sorted, as they are not both arrays""#,
                ]),
            ),
            (
                r#"{"a":1}"#,
                r"try group_by(.) catch .",
                ok(&[
                    r#""object ({\"a\":1}) and array ([[1]]) cannot be sorted, as they are not both arrays""#,
                ]),
            ),
            (
                r#"{"a":1}"#,
                r"try min_by(.) catch .",
                ok(&[r#""object ({\"a\":1}) and array ([[1]]) cannot be iterated over""#]),
            ),
            (
                r"[3,1,2]",
                r"path(min_by(.))",
                err(&[], r"Invalid path expression with result 1"),
            ),
        ]);
    });
}

/// `indices`/`index`/`rindex` and `debug(msg)` run their `builtin.jq` bodies, so
/// `index` navigates its fresh `indices` result (jq raises on it in path mode).
#[test]
fn the_index_family_runs_its_builtin_jq_body_5223() {
    on_big_stack(|| {
        check(&[
            (
                r#""xyxy""#,
                r#"indices("x"), index("y"), rindex("x"), indices("")"#,
                ok(&[r"[0,2]", r"1", r"2", r"[]"]),
            ),
            (
                r"[1,2,1,2]",
                r"indices(1), indices([1,2]), index(2), rindex(2)",
                ok(&[r"[0,2]", r"[0,2]", r"1", r"3"]),
            ),
            (r#"{"a":1}"#, r#"try indices("a") catch ."#, ok(&[r"1"])),
            (
                r#""xyx""#,
                r#"path(.[0:1] | index("x"))"#,
                err(
                    &[],
                    r"Invalid path expression near attempt to access element 0 of [0]",
                ),
            ),
            (
                r"[1,2]",
                r#"debug("m"), [debug(.)]"#,
                ok(&[r"[1,2]", r"[[1,2]]"]),
            ),
        ]);
    });
}

/// The update-assignment operators, negation, interpolation, the generator
/// builtins, constants and object construction.
#[test]
fn operators_folds_and_generators_match_jq_5223() {
    on_big_stack(|| {
        check(&[
            (
                r#"{"a":5}"#,
                r".a -= 1, .a *= 2, .a /= 2, .a %= 3, .b //= 7",
                ok(&[
                    r#"{"a":4}"#,
                    r#"{"a":10}"#,
                    r#"{"a":2.5}"#,
                    r#"{"a":2}"#,
                    r#"{"a":5,"b":7}"#,
                ]),
            ),
            (
                r#"{"a":5}"#,
                r"-(.a), (.a | not), ([.a, 1] | not)",
                ok(&[r"-5", r"false", r"false"]),
            ),
            (
                r#"{"a":5}"#,
                r"-1.5, [-1.5, 1+2, 1 < 2, {b:1, b:2}]",
                ok(&[r"-1.5", r#"[-1.5,3,true,{"b":2}]"#]),
            ),
            (
                r#"{"a":5}"#,
                r#""x\(.a)y\(.a + 1)", @base64 "\(.a)", @text"#,
                ok(&[r#""x5y6""#, r#""NQ==""#, r#""{\"a\":5}""#]),
            ),
            (
                r#"{"a":5}"#,
                r"first(range(3; 10)), last(range(3)), nth(1; range(5)), [limit(2; repeat(.a))]",
                ok(&[r"3", r"2", r"1", r"[5,5]"]),
            ),
            (
                r#"{"a":5}"#,
                r"[.a | until(. > 20; . * 2)], [.a | while(. < 20; . * 2)], [range(0; 10; 3)], [range(0.5; 2)]",
                ok(&[r"[40]", r"[5,10]", r"[0,3,6,9]", r"[0.5,1.5]"]),
            ),
            (
                r#"{"a":5}"#,
                r#"try ([range("a"; 2)]) catch ., [limit(3; range(0; nan))]"#,
                ok(&[r#""Range bounds must be numeric""#, r"[0,1,2]"]),
            ),
            (
                r#"{"a":5}"#,
                r#"$__loc__, {a: 1, a: 2}, [1 + 1, 2 < 1], {(.a | tostring): 1, ("5"): 2}"#,
                ok(&[
                    r#"{"file":"<top-level>","line":1}"#,
                    r#"{"a":2}"#,
                    r"[2,false]",
                    r#"{"5":2}"#,
                ]),
            ),
            (
                r#"{"a":5}"#,
                r"try {(.a): 1} catch .",
                ok(&[r#""Cannot use number (5) as object key""#]),
            ),
        ]);
    });
}

/// Every index, slice and iterate form, optional or not, including the shapes
/// `jv_get` delegates and the errors they raise.
#[test]
fn index_slice_and_iterate_forms_match_jq_5223() {
    on_big_stack(|| {
        check(&[
            (
                r"[1,2,3]",
                r".[0]?, .[1:]?, (2 as $k | .[$k]?), (1 as $a | .[$a:]?), (1 as $b | .[:$b]), (1 as $b | .[:$b]?)",
                ok(&[r"1", r"[2,3]", r"3", r"[2,3]", r"[1]", r"[1]"]),
            ),
            (
                r"[1,2,3]",
                r#".[nan], .[-1], .[10], (try .["a"] catch .), (try .[[1]] catch .), .[[2,3]]"#,
                ok(&[
                    r"null",
                    r"3",
                    r"null",
                    r#""Cannot index array with string \"a\"""#,
                    r"[0]",
                    r"[1]",
                ]),
            ),
            (
                r#"{"a":1}"#,
                r"(1 | .a?), (try (1 | .a) catch .), [.[]?], (try (1 | .[]) catch .), [1 | .[]?]",
                ok(&[
                    r#""Cannot index number with string \"a\"""#,
                    r"[1]",
                    r#""Cannot iterate over number (1)""#,
                    r"[]",
                ]),
            ),
            (
                r#""abcd""#,
                r#".[1:3], .[nan:2], .[1:nan], (try .["x":2] catch .), .[-2:]"#,
                ok(&[
                    r#""bc""#,
                    r#""ab""#,
                    r#""bcd""#,
                    r#""Array/string slice indices must be integers""#,
                    r#""cd""#,
                ]),
            ),
            (
                r"null",
                r".a, .[0], .[1:2], path(.a.b[0])",
                ok(&[r"null", r"null", r"null", r#"["a","b",0]"#]),
            ),
            (
                r#"{"a":[1,2]}"#,
                r#"getpath(["a",1]), (try getpath("a") catch .), [paths], path(getpath(["a"]) | .[0])"#,
                ok(&[
                    r"2",
                    r#""Path must be specified as an array""#,
                    r#"[["a"],["a",0],["a",1]]"#,
                    r#"["a",0]"#,
                ]),
            ),
        ]);
    });
}

/// Object and array patterns, `$name: pattern` binds, computed keys and `?//`
/// chains, in `as` and in a fold.
#[test]
fn destructuring_patterns_and_alternatives_match_jq_5223() {
    on_big_stack(|| {
        check(&[
            (
                r#"{"a":1,"b":[2]}"#,
                r". as {a:$x, $b} | [$x, $b]",
                ok(&[r"[1,[2]]"]),
            ),
            (
                r#"{"a":1,"b":[2]}"#,
                r". as {$a: $v} | [$a, $v]",
                ok(&[r"[1,1]"]),
            ),
            (
                r#"{"a":1,"b":[2]}"#,
                r#". as {("a","b"): $v} | $v"#,
                ok(&[r"1", r"[2]"]),
            ),
            (
                r#"{"a":1,"b":[2]}"#,
                r"[. as {a: [$x]} ?// {b: [$x]} | $x]",
                ok(&[r"[2]"]),
            ),
            (
                r#"{"a":1,"b":[2]}"#,
                r"[.[] as [$x] ?// $x | $x]",
                ok(&[r"[1,2]"]),
            ),
            (
                r#"{"a":1,"b":[2]}"#,
                r"reduce .b[] as [$q] ?// $q (0; . + $q)",
                ok(&[r"2"]),
            ),
        ]);
    });
}

/// `try`, nested labels, a label's downstream error, and delegated C builtins
/// (several outputs, an error, a variable in an argument).
#[test]
fn try_labels_and_delegated_builtins_match_jq_5223() {
    on_big_stack(|| {
        check(&[
            (
                r#"{"a":1}"#,
                r#"try .a catch ., (try error({}) catch .), [.[] | try error("x") catch .]"#,
                ok(&[r"1", r"{}", r#"["x"]"#]),
            ),
            (
                r#"{"a":1}"#,
                r#"(label $f | 1, 2) | if . == 2 then error("e") else . end"#,
                err(&[r"1"], r"e"),
            ),
            (
                r#"{"a":1}"#,
                r#"try ((label $f | 1) | error("x")) catch ."#,
                ok(&[r#""x""#]),
            ),
            (
                r#"{"a":1}"#,
                r"label $f | label $g | 1, break $f",
                ok(&[r"1"]),
            ),
            (
                r#"{"a":1}"#,
                r"[label $out | foreach (1,2,3) as $i (0; . + $i; ., if . > 2 then break $out else empty end)]",
                ok(&[r"[1,3]"]),
            ),
            (
                r#"{"a":1}"#,
                r#".a as $x | "\($x)" as $s | [$s, ($x | has(0)?)]"#,
                ok(&[r#"["1"]"#]),
            ),
            (
                r#"{"a":1}"#,
                r"(.a | keys)",
                err(&[], r"number (1) has no keys"),
            ),
            (
                r#"{"a":1}"#,
                // `combinations` is delegated and answers several values (no
                // regex builtin here: `cargo test --lib` builds without it).
                r#""a,b" | ([[1,2],[3]] | [combinations]), ascii_downcase, ascii_upcase, ltrimstr("a"), tostring"#,
                ok(&[
                    r"[[1,3],[2,3]]",
                    r#""a,b""#,
                    r#""A,B""#,
                    r#"",b""#,
                    r#""a,b""#,
                ]),
            ),
            (
                r#"{"a":1}"#,
                r#"path(1 | getpath(["a"])?), [path(..)]"#,
                ok(&[r#"[[],["a"]]"#]),
            ),
        ]);
    });
}

/// `jv_identical` on values built directly: computed numbers by their bits,
/// a document's numbers as literals, containers and strings by allocation.
#[test]
fn identity_is_jv_identical_on_every_kind_5223() {
    on_big_stack(|| {
        // The SVal reference and `jv_identical` on promoted `OwnedValue`s give
        // every kind the same answer.
        use super::reference::{identical, SVal};
        let two = SVal::computed(OwnedValue::Int(2));
        assert!(identical(&two, &SVal::computed(OwnedValue::Float(2.0))));
        assert!(jv_identical(&OwnedValue::Int(2), &OwnedValue::Float(2.0)));
        assert!(!identical(&two, &SVal::computed(OwnedValue::Float(-0.0))));
        assert!(!jv_identical(&OwnedValue::Int(2), &OwnedValue::Float(-0.0)));
        let doc = literal(NumberRepr::Int(2), "2");
        assert!(jv_identical(&doc, &doc.clone()));
        assert!(!jv_identical(&doc, &OwnedValue::Int(2)));
        assert!(!jv_identical(&doc, &literal(NumberRepr::Int(2), "2")));
        let text = string("s");
        assert!(jv_identical(&text, &text.clone()));
        assert!(!jv_identical(&text, &string("s")));
        assert!(identical(&SVal::Null, &SVal::Null));
        assert!(jv_identical(&OwnedValue::Null, &OwnedValue::Null));
        assert!(!jv_identical(
            &OwnedValue::Bool(true),
            &OwnedValue::Bool(false)
        ));
        assert!(!jv_identical(&OwnedValue::Null, &OwnedValue::Bool(false)));
        let _ = Prelude::default();
    });
}

/// `halt_error` halts with jq's exit status (5 by default, or its argument),
/// after the shipped builtin has written its message; `input` without an
/// input queue raises `break`, as jq's does, and a `try` catches it. Every expected
/// status is jq 1.7.1's.
#[test]
fn halt_error_and_input_run_as_c_builtins_5223() {
    on_big_stack(|| {
        for (filter, code) in [
            (r#""bye\n" | halt_error"#, 5),
            (r#"{"a":1} | halt_error(3)"#, 3),
        ] {
            let run = crate::jq::with_stderr_muted(|| run(filter, OwnedValue::Null)).expect(filter);
            assert!(
                matches!(run.outcome, Outcome::Halt(c) if c == code),
                "{filter}: {:?}",
                run.outcome
            );
        }
        // `no_std` has no input queue to read.
        #[cfg(feature = "std")]
        check(&[("null", "try input catch .", ok(&[r#""break""#]))]);
    });
}

/// The jq-defined builtins Phase 0 stubbed run their `builtin.jq` bodies
/// now: their values, and in path mode the register effect of the body
/// (`transpose` and `tostream` build fresh arrays; `combinations` indexes its
/// input). Every expected answer is jq 1.7.1's.
#[test]
fn the_rest_of_builtin_jq_runs_from_its_definitions_5223() {
    on_big_stack(|| {
        check(&[
            ("[[1,2],[3]]", "transpose", ok(&["[[1,3],[2,null]]"])),
            (
                "[1,[2]]",
                "[tostream]",
                ok(&["[[[0],1],[[1,0],2],[[1,0]],[[1]]]"]),
            ),
            (
                "[[1,2],[3,4]]",
                "[combinations]",
                ok(&["[[1,3],[1,4],[2,3],[2,4]]"]),
            ),
            (
                "[1,2]",
                "[combinations(2)]",
                ok(&["[[1,1],[1,2],[2,1],[2,2]]"]),
            ),
            (
                "[1,2,3]",
                "bsearch(2), bsearch(0), bsearch(4)",
                ok(&["1", "-1", "-4"]),
            ),
            (
                r#"[{"id":1},{"id":2}]"#,
                "INDEX(.id)",
                ok(&[r#"{"1":{"id":1},"2":{"id":2}}"#]),
            ),
            (
                "null",
                r#"INDEX(({"id":"a"},{"id":"b"}); .id)"#,
                ok(&[r#"{"a":{"id":"a"},"b":{"id":"b"}}"#]),
            ),
            (
                "null",
                "[1|truncate_stream([[0],1],[[1,0],2],[[1,0]],[[1]])]",
                ok(&["[[[0],2],[[0]]]"]),
            ),
            (
                "null",
                "fromstream(1|truncate_stream([[0],1],[[1,0],2],[[1,0]],[[1]]))",
                ok(&["[2]"]),
            ),
            ("null", "1e1000 | isfinite", ok(&["false"])),
            (
                "[[1]]",
                "path(transpose)",
                err(&[], "Invalid path expression with result [[1]]"),
            ),
            (
                "[1,2]",
                "path(tostream)",
                err(&[], "Invalid path expression with result [[0],1]"),
            ),
            (
                r#""abc""#,
                "path(combinations)",
                err(&[], "Cannot index string with number"),
            ),
        ]);
    });
}

/// A spelled index or slice bound is recorded as written (`.[1.0]` is
/// `[1.0]`), and a string slice counts codepoints.
#[test]
fn spelled_keys_and_string_slices_match_jq_5223() {
    on_big_stack(|| {
        check(&[
            (
                "[1,2,3]",
                "path(.[1.0]), .[1.0], path(.[1.0:2.50]), path(.[1.0]?)",
                ok(&["[1.0]", "2", r#"[{"start":1.0,"end":2.50}]"#, "[1.0]"]),
            ),
            (
                "[1,2,3]",
                "path(.[1.5:3]), .[1.5:3]",
                ok(&[r#"[{"start":1.5,"end":3}]"#, "[2,3]"]),
            ),
            (
                "null",
                r#"path(.[1.5:"a"])"#,
                ok(&[r#"[{"start":1.5,"end":"a"}]"#]),
            ),
            (r#""äöü""#, ".[1:]", ok(&[r#""öü""#])),
            // jq 1.7.1 slices to the end on a NaN end bound; succinctly jq's own
            // value route answers "" here (a separate bug).
            (r#""abcd""#, ".[1:nan]", ok(&[r#""bcd""#])),
        ]);
    });
}

/// One run, as the differential test compares it: each output compactly, then
/// how the run ended.
type Summary = (Vec<String>, String);

fn summary(outputs: &[OwnedValue], ending: String) -> Summary {
    (
        outputs
            .iter()
            .map(OwnedValue::to_json_jq_preserve)
            .collect(),
        ending,
    )
}

fn owned_summary(prelude: &Prelude, program: &Expr, doc: &OwnedValue) -> Summary {
    let run = Interp::new(prelude).run(program, doc.clone());
    let ending = match run.outcome {
        Outcome::Done => String::from("done"),
        Outcome::Error(e) => format!("error {}", e.payload().to_json_jq_preserve()),
        Outcome::Halt(code) => format!("halt {code}"),
        Outcome::Unsupported(what) => format!("unsupported {what}"),
    };
    summary(&run.outputs, ending)
}

/// The reference's answer, or `None` when it answered a builtin through its
/// fresh stub, which the C-builtin table now answers as jq does (its rows are
/// pinned against jq in `c_builtin_identity`).
fn reference_summary(
    prelude: &super::reference::Prelude,
    program: &Expr,
    doc: &OwnedValue,
) -> Option<Summary> {
    use super::reference::{Interp as RefInterp, Outcome as RefOutcome};
    let run = RefInterp::new(prelude).run(program, doc);
    if !run.stubbed.is_empty() {
        return None;
    }
    let ending = match run.outcome {
        RefOutcome::Done => String::from("done"),
        RefOutcome::Error(payload) => format!("error {}", payload.to_json_jq_preserve()),
        RefOutcome::Halt(code) => format!("halt {code}"),
        RefOutcome::Unsupported(what) => format!("unsupported {what}"),
    };
    Some(summary(&run.outputs, ending))
}

fn parse_doc(doc: &str) -> OwnedValue {
    let index = JsonIndex::build(doc.as_bytes());
    to_owned::<JqSemantics, _>(&index.root(doc.as_bytes()).value()).expect("doc")
}

/// The differential corpus: every issue repro, and a grid of two-stage path
/// programs over the construct forms these tests pin, on a handful of
/// documents. The builtins whose identity the Phase 0 stub got wrong
/// (`. + null` and the other operands `binop_plus` hands back) are pinned
/// against jq by the C-builtin table's own tests instead.
fn differential_corpus() -> Vec<(String, String)> {
    let mut rows = Vec::new();
    for line in include_str!("../../../scripts/jq-path-mode-rows/repros.jsonl").lines() {
        let row: serde_json::Value = serde_json::from_str(line).expect("a JSON row");
        let args = row["args"].as_array().expect("args");
        let filter = args.last().and_then(|a| a.as_str()).expect("a filter");
        let stdin = row["stdin"].as_str().expect("stdin").trim().to_string();
        rows.push((stdin, filter.to_string()));
    }
    let stages = [
        ".",
        ".a",
        ".b",
        ".[]",
        ".[]?",
        ".a?",
        ".[0]",
        ".[1:]",
        "..",
        "(.a, .b)",
        ". as $x | $x",
        ". as $x | .a | $x",
        ".a as $x | .b | $x",
        ". as [$p] | $p",
        ". as {a: $p} ?// [$p] | $p",
        "select(.)",
        "select(type == \"object\")",
        "if . then .a else .b end",
        "try .a catch .",
        "try error(.) catch .",
        ".a // .b",
        "(.a | empty) // .",
        "first(.[])",
        "last(.[])",
        "limit(1; .[])",
        "label $l | .[] | ., break $l",
        "reduce .[] as $x (.; .)",
        "reduce .a as $x (.; .b)",
        "foreach .[] as $x (.; .; .)",
        "foreach (1,2) as $x (.; .a; .)",
        "getpath([\"a\"])",
        "getpath([\"a\",\"b\"])",
        "[.a][0]",
        "{k: .}.k",
        "1",
        "\"x\"",
        "null",
        ". - 1",
        "tostring",
        "ltrimstr(\"x\")",
        "recurse",
        "to_entries",
        "map(.)",
        "paths",
        "def f: .a; f",
        "def f(g): g | g; f(.[]?)",
        ".a |= 1",
        "del(.a)",
    ];
    let docs = [
        r#"{"a":{"b":1},"b":[1,"x",null]}"#,
        r#"[1,[2],{"a":"x"}]"#,
        r#"{"a":"x","b":"x"}"#,
        r#"{"a":1,"b":1}"#,
        r#""s""#,
    ];
    for doc in docs {
        for s1 in stages {
            for s2 in stages {
                rows.push((doc.to_string(), format!("path({s1} | {s2})")));
            }
            rows.push((doc.to_string(), format!("[{s1}]")));
            rows.push((doc.to_string(), format!("del({s1})")));
            rows.push((doc.to_string(), format!("({s1}) |= 7")));
        }
        // Each arithmetic update-assignment, which the prelude spells as its
        // own `_sp_upd_*` call.
        for op in ["+", "-", "*", "/", "%"] {
            rows.push((doc.to_string(), format!("(.a, .b) {op}= 2")));
        }
    }
    rows
}

/// The `OwnedValue` interpreter answers exactly what the Phase 0 `SVal`
/// reference answers, on every row of [`differential_corpus`] the reference
/// answered without its fresh stub.
#[test]
fn owned_interpreter_matches_the_sval_reference_5223() {
    on_big_stack(|| {
        let prelude = Prelude::new();
        let reference = super::reference::Prelude::new();
        let mut differ = Vec::new();
        let mut compared = 0;
        for (doc, filter) in differential_corpus() {
            let Ok(program) = parse(&filter) else {
                continue;
            };
            if !crate::jq::resolve::resolve_all_jq(&mut program.clone()).is_empty() {
                continue;
            }
            let input = parse_doc(&doc);
            let Some(expected) = reference_summary(&reference, &program, &input) else {
                continue;
            };
            let owned = owned_summary(&prelude, &program, &input);
            compared += 1;
            if owned != expected {
                differ.push(format!(
                    "{doc} | {filter}\n  owned: {owned:?}\n  ref:   {expected:?}"
                ));
            }
        }
        assert!(compared > 10_000, "{compared}");
        assert!(
            differ.is_empty(),
            "{} rows differ:\n{}",
            differ.len(),
            differ.join("\n")
        );
    });
}

/// #7977 step 8 (ADR-0026's amendment): the call machine answers every row of
/// [`differential_corpus`] as the interpreter does, run as written (mostly one leaf, which
/// `Interp` runs from the register the machine hands it) and [`through_calls`] (the machine's own
/// instructions, `PATH_BEGIN`, `PATH_END` and the register in every fork point), with step 3's
/// leaves and with step 1's narrow ones. The rows the machine declines are the ones holding a
/// form it does not run yet ([`super::vm`]'s compiler names it).
#[test]
fn the_call_machine_answers_the_differential_corpus_as_the_interpreter_7977() {
    on_big_stack(|| {
        let prelude = Prelude::new();
        let mut differ = Vec::new();
        let mut declined: BTreeMap<String, usize> = BTreeMap::new();
        let mut compared = 0;
        for (doc, filter) in differential_corpus() {
            let Ok(mut program) = parse(&filter) else {
                continue;
            };
            if !crate::jq::resolve::resolve_all_jq(&mut program).is_empty() {
                continue;
            }
            let input = parse_doc(&doc);
            let want = owned_summary(&prelude, &program, &input);
            let through = through_calls(&program);
            for (how, program, leaves) in [
                ("as written, narrow leaves", &program, false),
                ("through calls", &through, true),
                ("through calls, narrow leaves", &through, false),
            ] {
                match super::vm::run_forced(program, input.clone(), leaves) {
                    Ok(run) => {
                        compared += 1;
                        let ending = match run.outcome {
                            Outcome::Done => String::from("done"),
                            Outcome::Error(e) => {
                                format!("error {}", e.payload().to_json_jq_preserve())
                            }
                            Outcome::Halt(code) => format!("halt {code}"),
                            Outcome::Unsupported(what) => format!("unsupported {what}"),
                        };
                        let got = summary(&run.outputs, ending);
                        if got != want {
                            differ.push(format!(
                                "{how}: {doc} | {filter}\n  machine: {got:?}\n  interp:  {want:?}"
                            ));
                        }
                    }
                    Err(why) => *declined.entry(why).or_default() += 1,
                }
            }
        }
        assert!(compared > 25_000, "{compared}, declined {declined:?}");
        assert!(
            differ.is_empty(),
            "{} rows differ:\n{}",
            differ.len(),
            differ.join("\n")
        );
        assert_eq!(declined, BTreeMap::new(), "declined");
    });
}

/// A negative number is `_negate` of a literal, which jq 1.8 answers with a
/// fresh literal (#7453, jqlang/jq#3242): identical to nothing else, so a path
/// expression ending in one is refused, however it is spelled. A zero negates
/// to positive zero. Each row is jq 1.8.2's answer (jq 1.7.1 answered `[0]`
/// for the first five and kept `-0`'s sign in the last three).
#[test]
fn a_negative_number_is_a_fresh_literal_however_spelled_7453() {
    on_big_stack(|| {
        check(&[
            (
                "null",
                "[-01] | path(.[0] | -01)",
                err(&[], "Invalid path expression with result -1"),
            ),
            (
                "null",
                "[-1.5e0] | path(.[0] | -01.5)",
                err(&[], "Invalid path expression with result -1.5"),
            ),
            (
                "null",
                "[-1] | path(.[0] | -1)",
                err(&[], "Invalid path expression with result -1"),
            ),
            (
                "null",
                "[-00] | path(.[0] | -00)",
                err(&[], "Invalid path expression with result 0"),
            ),
            (
                "null",
                "[-0] | path(.[0] | -0)",
                err(&[], "Invalid path expression with result 0"),
            ),
            ("null", "-0 | del(empty)", ok(&["0"])),
            ("null", "[-0 | try path(error) catch .]", ok(&["[0]"])),
            ("null", "[-00 | try pick(error) catch .]", ok(&["[0]"])),
        ]);
    });
}

/// A C builtin's arguments and an interpolation's slots are subexps the
/// interpreter evaluates itself, the last the outermost loop, so a closure
/// call in one resolves (every expected answer is jq 1.7.1's).
#[test]
fn c_arguments_and_interpolation_slots_run_last_outermost_5223() {
    on_big_stack(|| {
        check(&[
            ("null", r#"def f: 1; "\(f)""#, ok(&[r#""1""#])),
            ("null", "def f: 2; pow(f; 3)", ok(&["8"])),
            ("null", "[pow((1,2);(3,4))]", ok(&["[1,8,1,16]"])),
            (
                "null",
                r#"["\(1,2)-\(3,4)"]"#,
                ok(&[r#"["1-3","2-3","1-4","2-4"]"#]),
            ),
            (
                "null",
                r#"[@base64 "x\(1,2)y\(3,4)"]"#,
                ok(&[r#"["xMQ==yMw==","xMg==yMw==","xMQ==yNA==","xMg==yNA=="]"#]),
            ),
        ]);
    });
}

/// The regex family runs `builtin.jq`'s bodies over the `_match_impl` hook:
/// `match/2` iterates the array of matches (so `path(match(..))` raises at
/// `EACH`), and `sub`'s replacement is a closure over each match's captures,
/// a generator included. Every expected answer is jq 1.7.1's.
#[test]
#[cfg(feature = "regex")]
fn the_regex_family_runs_from_builtin_jq_5223() {
    on_big_stack(|| {
        check(&[
            (
                r#""a1b2""#,
                r#"[match("[0-9]";"g") | .offset]"#,
                ok(&["[1,3]"]),
            ),
            (
                r#""abc""#,
                r#"test("B"; "i"), test("x")"#,
                ok(&["true", "false"]),
            ),
            (
                r#""xyz-123""#,
                r#"capture("(?<a>[a-z]+)-(?<n>[0-9]+)")"#,
                ok(&[r#"{"a":"xyz","n":"123"}"#]),
            ),
            (r#""a1b22""#, r#"[scan("[0-9]+")]"#, ok(&[r#"["1","22"]"#])),
            (
                r#""a1b2c""#,
                r#"[splits("[0-9]")]"#,
                ok(&[r#"["a","b","c"]"#]),
            ),
            (
                r#""a,b, c""#,
                r#"split(", *"; null)"#,
                ok(&[r#"["a","b","c"]"#]),
            ),
            (
                r#""aaa""#,
                r#"sub("a";"X"), gsub("a";"X")"#,
                ok(&[r#""Xaa""#, r#""XXX""#]),
            ),
            (
                r#""abc""#,
                r#"sub("(?<x>b)"; "[\(.x)]")"#,
                ok(&[r#""a[b]c""#]),
            ),
            (
                r#""abab""#,
                r#"gsub("(?<l>a)"; "\(.l|ascii_upcase)", "-")"#,
                ok(&[r#""AbAb""#, r#""-b-b""#]),
            ),
            (
                r#""ab""#,
                r#"[match(["a","g"]) | .string]"#,
                ok(&[r#"["a"]"#]),
            ),
            (
                r#""a""#,
                "match(1)",
                err(&[], "number not a string or array"),
            ),
            (
                r#"{"a":"x"}"#,
                r#"path(.a | match("x"))"#,
                err(
                    &[],
                    r#"Invalid path expression near attempt to iterate through [{"offset":0,"length":1,"s..."#,
                ),
            ),
            (
                r#""a""#,
                r#"path(test("a"))"#,
                err(&[], "Invalid path expression with result true"),
            ),
        ]);
    });
}

/// `leaf_paths` (a succinctly extension) answers what the shipped evaluator
/// answers: every childless node's path, the root's `[]` included.
#[test]
fn leaf_paths_matches_the_shipped_extension_5223() {
    on_big_stack(|| {
        check(&[
            (
                r#"{"a":{"b":1,"c":null},"d":[],"e":[2,3]}"#,
                "[leaf_paths]",
                ok(&[r#"[["a","b"],["a","c"],["d"],["e",0],["e",1]]"#]),
            ),
            (r#""x""#, "[leaf_paths]", ok(&["[[]]"])),
            ("[]", "[leaf_paths]", ok(&["[[]]"])),
            ("[[[]]]", "[leaf_paths]", ok(&["[[0,0]]"])),
        ]);
    });
}

/// The CLI environment reads as the shipped builtins answer it: `$__loc__`
/// (a constant), `$ENV` and `env`, and `input_filename` with no file (jq
/// 1.7.1's answers).
#[test]
fn the_cli_environment_reads_as_jq_5223() {
    on_big_stack(|| {
        check(&[(
            "null",
            "$__loc__, ($ENV|type), (env|type), input_filename",
            ok(&[
                r#"{"file":"<top-level>","line":1}"#,
                r#""object""#,
                r#""object""#,
                "null",
            ]),
        )]);
    });
}

/// A value substituted into the program (`Expr::TrackedVar`, as a library
/// caller or a CLI binding hands it over) is one `jv` however often it is
/// read, as `$t` is in jq 1.7.1: `--argjson t '[1]' '$t as $a | $t | path($a)'`
/// is `[]`.
#[test]
fn a_substituted_value_is_one_value_5223() {
    on_big_stack(|| {
        let marker = Expr::tracked_value(parse_doc("[1]"));
        fn substitute(expr: &Expr, marker: &Expr) -> Expr {
            match expr {
                Expr::Var(name) if name == "t" => marker.clone(),
                other => crate::jq::walk::map_subexprs(other, &mut |e| substitute(e, marker)),
            }
        }
        let program = substitute(&parse("$t as $a | $t | path($a)").expect("parses"), &marker);
        let prelude = Prelude::new();
        let run = Interp::new(&prelude).run(&program, OwnedValue::Null);
        assert!(matches!(run.outcome, Outcome::Done), "{:?}", run.outcome);
        let outputs: Vec<String> = run
            .outputs
            .iter()
            .map(OwnedValue::to_json_jq_preserve)
            .collect();
        assert_eq!(outputs, ["[]"]);
    });
}

/// The interpreter runs the resolved program, as the CLI hands it over, so a
/// `def` that shadows a builtin's name wins only at its own arity (jq 1.7.1).
#[test]
fn shadowed_builtins_resolve_as_jq_5223() {
    on_big_stack(|| {
        check(&[
            ("null", "def length: 5; length", ok(&["5"])),
            ("null", "def length(x): x; [1,2,3] | length", ok(&["3"])),
        ]);
    });
}

/// A recursion deeper than the native stack can hold is refused with the
/// shipped evaluator's uncatchable resource limit, never an overflow, and a
/// `try` does not catch it; one the stack holds still answers (a debug
/// build's frames are large, so the answering depth here is modest).
#[test]
// The floor lives in a thread-local, which `no_std` does not have.
#[cfg(feature = "std")]
fn a_recursion_too_deep_is_refused_not_overflowed_5223() {
    on_big_stack(|| {
        let def = "def f(n): if n == 0 then 0 else f(n - 1) end;";
        check_interp(&[("null", &format!("{def} f(300)"), ok(&["0"]))]);
        // Which check trips first -- the call (`f/1 exceeded ...`) or an
        // argument read (`exceeded ...`) -- depends on where the floor
        // falls, as in the shipped evaluator.
        let dollar = "def f($n): if $n == 0 then 0 else f($n - 1) end;";
        for filter in [
            format!("{dollar} f(10000000)"),
            format!("{dollar} try f(10000000) catch 1"),
            format!("{def} f(10000000)"),
        ] {
            let run = run(&filter, OwnedValue::Null).expect("parses");
            match run.outcome {
                Outcome::Error(e) => {
                    assert!(e.is_uncatchable(), "{filter}: {e:?}");
                    assert!(
                        e.message.ends_with("exceeded maximum recursion depth"),
                        "{filter}: {}",
                        e.message
                    );
                }
                other => panic!("{filter}: {other:?}"),
            }
        }
    });
}

/// `until`, `while`, `range/3` and `recurse` run jq's tail-recursive bodies
/// on a heap work list when their arguments are pure, in jq's order, so a
/// long loop costs no native stack per iteration; an impure argument keeps
/// the `builtin.jq` body. The shipped evaluator's caps stay, each a
/// documented divergence from jq's unbounded loop: 100,000 forks and 16.7M
/// rounds for `until`/`while` (#5292), 2^20 nodes for a `recurse(f)` that is
/// not a tree descent (#5378), and `repeat`'s round limits. Every expected
/// answer under a cap is jq 1.7.1's; the capped rows are the shipped
/// evaluator's, and `until_while_caps_hold_in_the_path_interpreter_5292` pins
/// the loop caps.
#[test]
fn loops_run_in_constant_stack_and_in_jqs_order_5223() {
    on_big_stack(|| {
        check_interp(&[
            ("0", "until(. >= 99999; . + 1)", ok(&["99999"])),
            // #5292: past 100,000 states `until` goes on, as jq's does.
            ("0", "until(. >= 300000; . + 1)", ok(&["300000"])),
            ("0", "[range(0; 100000; 1)] | length", ok(&["100000"])),
            // #5292: past 100,000 values `range` goes on, as jq's does.
            ("0", "[range(100001)] | length", ok(&["100001"])),
            (
                "0",
                "[recurse(if . < 9999 then . + 1 else empty end)] | length",
                ok(&["10000"]),
            ),
            // #5378: the cap is 2^20 nodes, so 50,001 answers as jq's does.
            (
                "0",
                "[recurse(if . < 50000 then . + 1 else empty end)] | length",
                ok(&["50001"]),
            ),
            (
                "0",
                "[recurse(if . < 1100000 then . + 1 else empty end)] | length",
                err(&[], "recurse: maximum nodes exceeded"),
            ),
            (
                "1",
                "[while(. < 20; . * 2, . * 3)]",
                ok(&["[1,2,4,8,16,12,6,12,18,3,6,12,18,9,18]"]),
            ),
            (
                "1",
                "[until(. > 10; . * 2, . * 3)]",
                ok(&["[16,24,12,12,18,12,18,18,27]"]),
            ),
            (
                "[[1,[2]],3]",
                "[recurse(.[]?; type == \"array\")]",
                ok(&["[[[1,[2]],3],[1,[2]],[2]]"]),
            ),
            ("0", "[limit(3; repeat(1))]", ok(&["[1,1,1]"])),
            ("1", "[limit(5; repeat(. * 2))]", ok(&["[2,2,2,2,2]"])),
            ("0", "[limit(3; repeat(empty))]", ok(&["[]"])),
            ("[1,2]", "[path(repeat(.))] | length", ok(&["1000"])),
            (
                "[1,2]",
                "[path(limit(20000; repeat(.[])))] | length",
                ok(&["2000"]),
            ),
            ("0", "[until(. > 2; . + 1, error(\"x\"))]", err(&[], "x")),
            ("0", "[until(. > 2; (. + 1 | debug))] | length", ok(&["1"])),
        ]);
    });
}

/// #5379: a call with no arguments, last in the body of a `def`, runs as a loop, as jq's
/// `TAIL_CALL_JQ` does. The nested form was refused at `MAX_EVAL_FRAMES` live calls (about
/// 13,000 levels here, on the native-stack floor). The register follows the input from stage to
/// stage, so a path through the loop is the path jq reports.
#[test]
fn a_tail_recursive_def_runs_as_a_loop_5379() {
    on_big_stack(|| {
        check_interp(&[
            (
                "0",
                "def f: if . < 300000 then . + 1 | f else . end; f",
                ok(&["300000"]),
            ),
            (
                r#"{"a":0}"#,
                "def f: if . < 200000 then . + 1 | f else . end; [(.a | f), path(.a)]",
                ok(&[r#"[200000,["a"]]"#]),
            ),
            // The register is carried through the stages in front of the call.
            (
                r#"{"a":{"a":{"a":0}}}"#,
                r#"def f: if type == "object" then .a | f else . end; [path(f)]"#,
                ok(&[r#"[["a","a","a"]]"#]),
            ),
            (
                r#"{"a":{"a":{"a":0}}}"#,
                r#"def f: if type == "object" then .a | f else . end; path(f)"#,
                ok(&[r#"["a","a","a"]"#]),
            ),
            (
                "[0]",
                "def f: if (.[0] // 0) < 200000 then .[0] += 1 | f else .[0] end; [f, path(.[0])]",
                ok(&["[200000,[0]]"]),
            ),
            // An outer def called from a nested one.
            (
                "0",
                "def f: def h: f; if . < 200000 then . + 1 | h else . end; f",
                ok(&["200000"]),
            ),
            // An `as` binding in front of the call: the body runs from the register at
            // entry, the source from `reg.sub()`.
            (
                "0",
                "def f: if . < 200000 then . as $x | ($x + 1) as $y | $y | f else . end; f",
                ok(&["200000"]),
            ),
            (
                r#"{"a":0}"#,
                "def f: .a as $n | if $n < 200000 then .a = $n + 1 | f else $n end; [f, path(.a)]",
                ok(&[r#"[200000,["a"]]"#]),
            ),
            // A comma emits its front branches before the call, and a consumer that
            // stops ends the loop.
            (
                "0",
                "def f: if . < 5 then ., (. + 1 | f) else . end; [f]",
                ok(&["[0,1,2,3,4,5]"]),
            ),
            (
                "0",
                "[limit(3; def f: ., (. + 1 | f); f)]",
                ok(&["[0,1,2]"]),
            ),
            (
                "0",
                r#"def f: if . < 200000 then . + 1 | f else error("boom") end; try f catch ."#,
                ok(&[r#""boom""#]),
            ),
            // The stages the loop passes through do not make a path of what they build.
            (
                "0",
                "def f: if . < 3 then . + 1 | f else . end; [path(f)]",
                err(&[], "Invalid path expression with result 3"),
            ),
            // A condition, a stage or an `as` source that yields nothing ends the round with
            // nothing, as it ends the nested one.
            (
                "0",
                "def f: if (. < 3 | select(false)) then 1 else f end; [f]",
                ok(&["[]"]),
            ),
            ("0", "def f: select(false) | f; [f]", ok(&["[]"])),
            ("0", "def f: (empty) as $x | f; [f]", ok(&["[]"])),
            // jq loops on this forever; the round budget stops it with the refusal the
            // nested form raised.
            (
                "0",
                "def f: f; f",
                err(&[], "f/0 exceeded maximum recursion depth"),
            ),
        ]);
        // Not a call jq jumps from: it still nests, and still reaches the guard. The
        // guard is the native-stack floor, a thread-local `no_std` does not have.
        #[cfg(feature = "std")]
        check(&[(
            "0",
            "def f: [f]; f",
            err(&[], "f/0 exceeded maximum recursion depth"),
        )]);
    });
}

/// #5379: the tail loop asks the shared question about a stage, not the interpreter's own
/// `single`, so what a loop does does not depend on the route a program takes, and the
/// closure parameters the interpreter caches an answer for are read as they always were. A
/// long chain of `+ 0` is a stage the shared question settles (the program answers
/// `[0,[]]` in jq 1.7.1, and a `def r(n)` with a long argument must not turn lazy), so the
/// loop runs on this route too.
#[test]
fn the_tail_loops_settle_question_is_the_shared_one_5379() {
    on_big_stack(|| {
        let plus_zeros = " + 0".repeat(40);
        let deep_arg = format!(
            "def r(n): def g: r(n - 1{plus_zeros}); def f: if n > 0 then g else . end; f; \
             [(0 | r(100)), path(if true then . else . end)]"
        );
        let long_stage = format!(
            "def f: if . < 20000 then . + 1{plus_zeros} | f else . end; \
             [(0 | f), path(if true then .a else .b end)]"
        );
        check(&[
            ("0", &deep_arg, ok(&["[0,[]]"])),
            (r#"{"a":1}"#, &long_stage, ok(&[r#"[20000,["a"]]"#])),
        ]);
    });
}

/// A generator that tail-calls itself under a collector holds every output until its end: the
/// outputs emitted ahead of the calls are bounded, as on the shipped routes (2^20, once the
/// loop has run a few rounds).
#[test]
fn a_tail_generator_under_a_collector_is_bounded_5379() {
    on_big_stack(|| {
        check_interp(&[(
            "0",
            "[def f: ., (. + 1 | f); f] | length",
            err(&[], "f/0: maximum outputs exceeded"),
        )]);
    });
}

/// Every routed library entry answers a dynamic path program as jq 1.7.1
/// does, through the interpreter: the collecting cursor entry, `eval_using` on
/// a document value and eval.rs's owned entry. A document that cannot be
/// materialized whole (a lone surrogate) stays on the shipped route, which
/// reads only what the program does (#4412).
#[test]
fn the_routed_library_entries_run_the_interpreter_5223() {
    fn json(values: &[OwnedValue]) -> Vec<String> {
        values.iter().map(OwnedValue::to_json_jq_preserve).collect()
    }
    on_big_stack(|| {
        // The shipped resolver refuses this row (`Invalid path expression with
        // result {"b":1,...}`), so an answer shows the interpreter ran.
        let doc = br#"{"a":{"b":1,"c":{"b":3}},"b":2}"#;
        let expr = parse("[path(. as $x | .a | $x | .a as $q | $q)]").expect("parses");
        let want = [r#"[["a"]]"#];
        let index = JsonIndex::build(doc);
        let collected = crate::jq::eval_generic::eval_with_cursor(&expr, index.root(doc))
            .collect_owned::<JqSemantics>()
            .expect("materializes");
        assert_eq!(json(&collected), want, "eval_with_cursor");
        let using =
            crate::jq::eval_generic::eval_using::<JqSemantics, _>(&expr, index.root(doc).value())
                .collect_owned::<JqSemantics>()
                .expect("materializes");
        assert_eq!(json(&using), want, "eval_using");
        let owned = to_owned::<JqSemantics, _>(&index.root(doc).value()).expect("doc");
        let result = crate::jq::eval::eval_owned_with_file_index::<Vec<u64>, JqSemantics>(
            &expr,
            &owned,
            &[],
        );
        assert_eq!(
            json(&result.collect_owned::<JqSemantics>()),
            want,
            "eval_owned_with_file_index"
        );

        // A document the interpreter cannot materialize whole (a lone surrogate)
        // raises the decode error on every entry, where jq rejects the document
        // when it parses it (#5233). The shipped route no longer answers a
        // dynamic target in its place.
        let lone = br#"{"a":"\ud800","d":5}"#;
        let index = JsonIndex::build(lone);
        let expr = parse("[.d | path(if . then . else empty end)]").expect("parses");
        assert!(matches!(route(&expr), Route::Interpreter));
        use crate::jq::eval_generic::GenericResult;
        let collected = crate::jq::eval_generic::eval_with_cursor(&expr, index.root(lone));
        assert!(
            matches!(&collected, GenericResult::Error(e) if e.is_decode_failure()),
            "eval_with_cursor: {collected:?}"
        );
        let using =
            crate::jq::eval_generic::eval_using::<JqSemantics, _>(&expr, index.root(lone).value());
        assert!(
            matches!(&using, GenericResult::Error(e) if e.is_decode_failure()),
            "eval_using: {using:?}"
        );
        let mut streamed = 0;
        let escape =
            crate::jq::eval_generic::eval_each_with_cursor(&expr, index.root(lone), &mut |_| {
                streamed += 1;
                true
            });
        assert_eq!(streamed, 0);
        assert!(
            matches!(&escape, Some(Control::Error(e)) if e.is_decode_failure()),
            "eval_each_with_cursor: {escape:?}"
        );

        // A taken program that raises ends the owned entry's run with the error,
        // after what it emitted.
        let doc = br#"{"a":1}"#;
        let index = JsonIndex::build(doc);
        let owned = to_owned::<JqSemantics, _>(&index.root(doc).value()).expect("doc");
        let expr = parse("path(.a | if . then ., error(\"boom\") else empty end)").expect("parses");
        match crate::jq::eval::eval_owned_with_file_index::<Vec<u64>, JqSemantics>(
            &expr,
            &owned,
            &[],
        ) {
            crate::jq::eval::QueryResult::Partial(outputs, Control::Error(e)) => {
                assert_eq!(json(&outputs), [r#"["a"]"#]);
                assert_eq!(e.message, "boom");
            }
            other => panic!("expected a partial result, got {other:?}"),
        }
    });
}

/// The interpreter's internals a CLI run does not reach: `unshare_top` gives
/// a result identical to a builtin's input storage of its own (a container at
/// the top only, a string or a literal whole); `raise_eval` keeps a resource
/// limit uncatchable; and a consumer that stops ends `run_program` cleanly
/// after the outputs it took.
#[test]
fn the_interpreter_internals_a_cli_run_does_not_reach_5223() {
    on_big_stack(|| {
        let inner = OwnedValue::from(alloc::vec![OwnedValue::Int(1)]);
        let array = OwnedValue::from(alloc::vec![inner.clone()]);
        let unshared = unshare_top(array.clone());
        assert!(!jv_identical(&unshared, &array));
        assert_eq!(unshared, array);
        let OwnedValue::Array(items) = &unshared else {
            panic!("an array")
        };
        assert!(jv_identical(&items[0], &inner), "the contents stay shared");
        let mut map = IndexMap::new();
        map.insert(String::from("k"), inner.clone());
        let object = OwnedValue::Object(map.into());
        let unshared = unshare_top(object.clone());
        assert!(!jv_identical(&unshared, &object));
        assert_eq!(unshared, object);
        for scalar in [string("s"), literal(NumberRepr::Int(5), "5")] {
            let unshared = unshare_top(scalar.clone());
            assert!(!jv_identical(&unshared, &scalar));
            assert_eq!(unshared, scalar);
        }
        assert!(matches!(
            raise_eval(EvalError::resource_limit("cap")),
            Raise::Fatal(_)
        ));

        let program = parse(".[]").expect("parses");
        let input = OwnedValue::from(alloc::vec![OwnedValue::Int(1), OwnedValue::Int(2)]);
        let mut taken = Vec::new();
        let control = run_program(&program, input, &mut |v| {
            taken.push(v);
            false
        });
        assert!(control.is_none());
        assert_eq!(taken, [OwnedValue::Int(1)]);
    });
}

/// #5292: the interpreter's `until`/`while` are bounded without a counter of their
/// own length: a fork spends the fork budget (an `update`, a `cond`, or a trailing
/// error that makes a round answer other than once), a loop that never ends the round
/// cap, a `while` that keeps emitting the emission cap -- each the uncatchable
/// resource limit, whatever the program wraps it in.
#[test]
fn until_while_caps_hold_in_the_path_interpreter_5292() {
    on_big_stack(|| {
        check_interp(&[
            (
                "0",
                "until(false; ., .)",
                err(&[], "until: maximum iterations exceeded"),
            ),
            (
                "0",
                "[while(true; ., .)] | length",
                err(&[], "while: maximum iterations exceeded"),
            ),
            // A round that answers once and then raises is a fork: it used to park
            // one error per round and run all 2^24 of them.
            (
                "0",
                "[until((false, error(\"x\")); .)] | length",
                err(&[], "until: maximum iterations exceeded"),
            ),
            (
                "0",
                "[until(false; (., error(\"x\")))] | length",
                err(&[], "until: maximum iterations exceeded"),
            ),
            // ...uncatchable.
            (
                "0",
                "try (until(false; ., .)) catch \"caught\"",
                err(&[], "until: maximum iterations exceeded"),
            ),
            (
                "0",
                "[while(true; .+1)] | length",
                err(&[], "while: maximum iterations exceeded"),
            ),
            // A branch is charged when it is entered, not when its siblings are
            // queued: a consumer that stops never enters the rest (this spent the
            // fork budget at the first element of a 200,000-element array).
            (
                "null",
                "[range(200000)] | first(path(until(type == \"number\"; .[])))",
                ok(&["[0]"]),
            ),
            // A round whose `cond` and `step` both fork spends one fork per branch
            // entered, as the value evaluator does (131,070 here before: over 100,000).
            (
                "{\"a\":{\"a\":{\"a\":{\"a\":{\"a\":{\"a\":{\"a\":{\"a\":1}}}}}}}}",
                "[path(until(type != \"object\", type != \"object\"; .a, .a))] | length",
                ok(&["131072"]),
            ),
            // A trailing error makes the round a fork, so it is not an unbounded
            // lineage: the pre-change interpreter answered 150,000 states here.
            (
                "0",
                "[limit(150000; path(while((true, error(\"x\")); .)))] | length",
                err(&[], "while: maximum iterations exceeded"),
            ),
            // A loop that forks once and then steps in place is as long as it is.
            (
                "0",
                "[until(. >= 150000; if . == 0 then (1, 2) else .+1 end)]",
                ok(&["[150000,150000]"]),
            ),
        ]);
    });
}

/// Rows that reach the interpreter's less common arms, each jq 1.7.1's answer.
#[test]
fn less_common_interpreter_arms_answer_as_jq_does_5223() {
    on_big_stack(|| {
        check(&[
            ("null", "[range(0; 200000; 1)] | length", ok(&["200000"])),
            // A zero-arity def as a C builtin's argument.
            ("null", r#"def f: "a"; "ab" | ltrimstr(f)"#, ok(&[r#""b""#])),
            // An `until` condition that raises.
            (
                "null",
                r#"try (0 | until(error("c"); . + 1)) catch ."#,
                ok(&[r#""c""#]),
            ),
            // A `recurse` condition that forks.
            (
                "[[1],[2]]",
                "[recurse(.[]?; (true, true))] | length",
                ok(&["13"]),
            ),
            // A constant sum that hands back its left operand is that constant.
            (
                "null",
                "[path(([1] + []) as $c | $c | .[0])]",
                err(
                    &[],
                    "Invalid path expression near attempt to access element 0 of [1]",
                ),
            ),
            // An object slice key, and a `null` bound.
            (
                "[1,2,3]",
                r#"[path(.[{"start":1,"end":null}])]"#,
                ok(&[r#"[[{"start":1,"end":null}]]"#]),
            ),
            (
                "[1,2,3]",
                "[path(.[null:2])]",
                ok(&[r#"[[{"start":null,"end":2}]]"#]),
            ),
            // A def, and a closure parameter, named twice in a write's paths.
            ("{\"a\":1}", "def f: .a; (f, f) |= 1", ok(&[r#"{"a":1}"#])),
            (
                "{\"a\":1}",
                "def h(g): (g, g) |= 1; h(.a)",
                ok(&[r#"{"a":1}"#]),
            ),
        ]);
    });
}

/// `error({"__jq": n})` raised by hand is the break of the label numbered `n`
/// (jq numbers them from 0 per run, as `GENLABEL` does): the label stops, as
/// for `break $f`. A payload naming no live label is an ordinary error.
#[test]
fn a_hand_raised_label_payload_breaks_its_label_5223() {
    on_big_stack(|| {
        check(&[
            (
                "{}",
                r#"[path(label $f | .a, error({"__jq": 0}), .b)]"#,
                ok(&[r#"[["a"]]"#]),
            ),
            (
                "{}",
                r#"[path(label $f | .a, error({"__jq": 1}), .b)]"#,
                err(&[], r#"{"__jq":1}"#),
            ),
        ]);
    });
}

/// Every routed library entry raises the refusal for a program `route` refuses
/// (the CLI reports it at compile time, before any entry runs): a library
/// caller reaches it through the entry itself (#5233).
#[test]
fn every_routed_library_entry_raises_the_refusal_5233() {
    on_big_stack(|| {
        let doc = br#"{"a":{"b":1}}"#;
        let index = JsonIndex::build(doc);
        let expr = parse("path(.a as $x | .b), key").expect("parses");
        let Route::Refused(want) = route(&expr) else {
            panic!("not refused");
        };
        use crate::jq::eval::QueryResult;
        use crate::jq::eval_generic::GenericResult;

        let result = crate::jq::eval::eval_full::<Vec<u64>, JqSemantics>(&expr, index.root(doc));
        assert!(
            matches!(&result, QueryResult::Error(e) if e.message == want.message),
            "eval_full"
        );
        let owned = to_owned::<JqSemantics, _>(&index.root(doc).value()).expect("doc");
        let result = crate::jq::eval::eval_owned_with_file_index::<Vec<u64>, JqSemantics>(
            &expr,
            &owned,
            &[],
        );
        assert!(
            matches!(&result, QueryResult::Error(e) if e.message == want.message),
            "eval_owned_with_file_index"
        );
        let result = crate::jq::eval_generic::eval_with_cursor(&expr, index.root(doc));
        assert!(
            matches!(&result, GenericResult::Error(e) if e.message == want.message),
            "eval_with_cursor"
        );
        let result =
            crate::jq::eval_generic::eval_using::<JqSemantics, _>(&expr, index.root(doc).value());
        assert!(
            matches!(&result, GenericResult::Error(e) if e.message == want.message),
            "eval_using"
        );
        let escape =
            crate::jq::eval_generic::eval_each_with_cursor(&expr, index.root(doc), &mut |_| true);
        assert!(
            matches!(&escape, Some(Control::Error(e)) if e.message == want.message),
            "eval_each_with_cursor"
        );
    });
}

/// A program that skipped `resolve_all_jq` (a library caller parsing it
/// itself) raises the shipped evaluator's errors for an unbound variable or a
/// `break` with no enclosing label, rather than an internal error.
#[test]
fn an_unresolved_program_raises_the_shipped_errors_5223() {
    on_big_stack(|| {
        for (filter, message) in [
            ("path(if $x then .a else .b end)", "undefined variable: $x"),
            ("path(.a | (break $out))", "$*label-out is not defined"),
        ] {
            let program = parse(filter).expect(filter);
            let control = run_program(&program, OwnedValue::Null, &mut |_| true);
            match control {
                Some(Control::Error(e)) => assert_eq!(e.message, message, "{filter}"),
                other => panic!("{filter}: {other:?}"),
            }
        }
    });
}

/// `route` sends a program to the interpreter exactly when it holds a path
/// target that is neither navigation nor a value filter over it, and nothing
/// the interpreter declines; with something it declines, it refuses it (#5233).
#[test]
fn route_sends_dynamic_path_targets_to_the_interpreter_only_5223() {
    let takes = |filter: &str| matches!(route(&parse(filter).expect(filter)), Route::Interpreter);
    for filter in [
        "del(.users[] | .score as $y | select($y < 100))",
        "path(.a as $x | $x)",
        "(.. | numbers) |= . + 1 | path(first(.[] | . as $x | $x))",
        "[paths(type == \"number\") ] as $p | .a | path(first(.[] | if . then .a else .b end))",
        "def f: .a; f |= 1",
        "pick(first(.[] | . as $x | $x))",
        ".a //= (path(if . then .b else .c end) | length)",
        // A condition that can retry, call a function or nest a dynamic path.
        "path(.a | select(. as [$q] ?// $z | $z))",
        "def ok: true; del(.[] | select(ok))",
        "del(.[] | select(path(if . then .a else .b end) == [\"a\"]))",
        // A handler that does more than drop the error.
        "path(try .a catch .b)",
        // An index key that can retry, calls a function, or holds a dynamic
        // target of its own (#5243).
        ".[. as [$a] ?// $a | $a] = 1",
        "def k: \"a\"; .[k] = 1",
        ".[path(if . then .a else .b end) | length] = 1",
    ] {
        assert!(takes(filter), "{filter}");
    }
    for filter in [
        ".users[] | .name",
        "del(.a, .b[0])",
        "[path(.users[] | .age)] | length",
        "(.users[] | .score) = 1",
        ".a |= (.b | select(. > 1))",
        "path(..)",
        "[paths]",
        "to_entries",
        "path(.a | select(.)) | line",
        // Value filters over navigation.
        "del(.users[] | select(.score < 100))",
        "pick(first(.[]))",
        "path(try .a catch empty)",
        "path(.a // .b)",
        "[path(.[$k])]",
        "path(recurse(.[]?))",
        // The jq-defined type selectors keep `.` or drop it by its type (#6359).
        "(.. | numbers) |= . + 1",
        "[path(.. | nulls)]",
        "del(.. | nulls)",
        "path(.. | objects | .a)",
        "del(.[] | scalars, iterables)",
        "[path(.. | strings, booleans, arrays, values)]",
        // A value-only index key, which jq runs as a subexpression (#5243).
        "reduce .[] as $r ({}; .[$r.name] = $r.score)",
        "reduce .[] as $r ({}; .x[$r.name | tostring] += 1)",
        ".[.k] = 1",
        "del(.[(0, 1)])",
        "path(.a[$i + 1][length - 1])",
        "(.[$x // \"z\"] | select(. > 1)) |= . + 1",
        // A NaN key, which the walker carries as jq does (#5245).
        "path(.[nan])",
        "path(.a[$x | . / nan])",
    ] {
        assert!(!takes(filter), "{filter}");
        assert!(
            matches!(route(&parse(filter).expect(filter)), Route::Shipped),
            "{filter}"
        );
    }
}

/// A program with a dynamic path target that also uses an extension builtin
/// the interpreter does not run is refused, naming it, wherever the builtin is
/// (#5233). Every one is a succinctly extension jq 1.7.1 does not define
/// (`key/0 is not defined`, ...), so jq rejects each program whole; the same
/// construct beside static targets only stays on the shipped route.
#[test]
fn route_refuses_a_dynamic_path_target_beside_a_declined_construct_5233() {
    for (filter, name) in [
        ("path(.a as $x | .b), key", "key"),
        ("[path(.a | key as $k | .b)]", "key"),
        ("file_index, del(.[] | . as $x | $x)", "file_index"),
        ("path(.a | if . then path else . end)", "path"),
        ("path(.a as $x | .b) | parent", "parent"),
        ("path(.a as $x | .b) | parent(1)", "parent"),
        ("del(.a | . as $x | .b), line", "line"),
        ("column, (.a as $x | .b) |= 1", "column"),
        (
            "document_index, path(first(.[] | . as $x | $x))",
            "document_index",
        ),
        ("anchor, path(.a as $x | .b)", "anchor"),
        ("style, path(.a as $x | .b)", "style"),
        ("line_comment, path(.a as $x | .b)", "line_comment"),
        ("head_comment, path(.a as $x | .b)", "head_comment"),
        ("foot_comment, path(.a as $x | .b)", "foot_comment"),
        ("at_offset(0), path(.a as $x | .b)", "at_offset"),
        ("at_position(1; 1), path(.a as $x | .b)", "at_position"),
    ] {
        let program = parse(filter).expect(filter);
        let Route::Refused(error) = route(&program) else {
            panic!("{filter}: not refused");
        };
        assert_eq!(
            error.message,
            format!(
                "{name} is not supported in a program whose path expression does more than navigate"
            ),
            "{filter}"
        );
    }
    let namespaced = Expr::Pipe(
        vec![
            Expr::NamespacedCall {
                namespace: "m".into(),
                name: "f".into(),
                args: Vec::new(),
            },
            parse("path(.a as $x | .b)").expect("parses"),
        ]
        .into(),
    );
    // A module call (rewritten away by the CLI) and the shipped evaluator's own
    // rewrites keep the shipped route, as before #5233: a `Shared` argument
    // under a target that only its substitution made dynamic is one.
    assert!(matches!(route(&namespaced), Route::Shipped));
    let rewritten = Expr::Pipe(
        vec![
            Expr::Builtin(Builtin::Key),
            Expr::Builtin(Builtin::Path(Box::new(Expr::shared(Expr::Identity)))),
        ]
        .into(),
    );
    assert!(matches!(route(&rewritten), Route::Shipped));
    for filter in ["path(.a) | key", "del(.a), line", "[paths] | at_offset(0)"] {
        assert!(
            matches!(route(&parse(filter).expect(filter)), Route::Shipped),
            "{filter}"
        );
    }
}

/// `skip`, `isvalid` and `recurse_down` (succinctly extensions) answer what
/// the shipped evaluator answers, in path mode too.
#[test]
fn the_extension_builtins_match_the_shipped_evaluator_5223() {
    on_big_stack(|| {
        check(&[
            (
                "null",
                "[skip(2; 1,2,3,4)], [skip(0; 1,2)], [skip(5; 1,2)]",
                ok(&["[3,4]", "[1,2]", "[]"]),
            ),
            (
                "null",
                "try [skip(-1; 1,2)] catch .",
                ok(&[r#""skip doesn't support negative count""#]),
            ),
            (
                "null",
                "isvalid(1), isvalid(empty), isvalid(error), isvalid(1, error)",
                ok(&["true", "false", "false", "false"]),
            ),
            ("[1,[2]]", "[recurse_down]", ok(&["[[1,[2]],1,[2],2]"])),
            (
                r#"{"a":[1,2,3]}"#,
                "[path(skip(1; .a[]))]",
                ok(&[r#"[["a",1],["a",2]]"#]),
            ),
        ]);
    });
}

/// `|=`, `=`, the update-assignments and `//=` write in place outside path
/// mode, with `_modify`'s meaning: the update's first output is written, an
/// update with none deletes the path (all deletions at the end), and a `?//`
/// in the update (which can catch the fold's `break`) runs jq's own body,
/// quirk included. Every expected answer is jq 1.7.1's.
#[test]
fn updates_and_assignments_follow_modify_and_assign_5223() {
    on_big_stack(|| {
        check(&[
            (
                r#"{"a":[1,2]}"#,
                ".a[] |= . * 10",
                ok(&[r#"{"a":[10,20]}"#]),
            ),
            (
                r#"{"a":[1,{"b":2}],"c":"x"}"#,
                "(.. | numbers) |= . + 1",
                ok(&[r#"{"a":[2,{"b":3}],"c":"x"}"#]),
            ),
            (r#"{"a":1,"b":2}"#, ".a |= empty", ok(&[r#"{"b":2}"#])),
            (
                r#"{"a":1,"b":2,"c":3}"#,
                "(.a, .b) |= empty",
                ok(&[r#"{"c":3}"#]),
            ),
            ("[1,2,3]", ".[] |= select(. > 1)", ok(&["[2,3]"])),
            (r#"{"a":1}"#, ".a |= (1,2)", ok(&[r#"{"a":1}"#])),
            (
                r#"{"a":[1]}"#,
                ".a |= (. as [$x] ?// $x | $x)",
                err(&[], "Paths must be specified as an array"),
            ),
            (r#"{"a":0}"#, "[.a = (1,2)]", ok(&[r#"[{"a":1},{"a":2}]"#])),
            (
                r#"{"a":1}"#,
                ".a += 1, .a //= 3, (.b //= 3)",
                ok(&[r#"{"a":2}"#, r#"{"a":1}"#, r#"{"a":1,"b":3}"#]),
            ),
            (
                r#"{"a":1}"#,
                ".a.b |= 1",
                err(&[], r#"Cannot index number with string "b""#),
            ),
            (
                r#"{"a":1}"#,
                "try (.a.b = 1) catch .",
                ok(&[r#""Cannot index number with string \"b\"""#]),
            ),
            (
                r#"{"a":{"b":1}}"#,
                "(.a | select(.b) | .b) |= . + 1",
                ok(&[r#"{"a":{"b":2}}"#]),
            ),
            ("null", "(.a[2] |= 5)", ok(&[r#"{"a":[null,null,5]}"#])),
            ("[1,2,3]", "(.[] | select(. == 2)) |= empty", ok(&["[1,3]"])),
            (
                r#"{"a":[1,2,3]}"#,
                "del(.a[] | select(. >= 2))",
                ok(&[r#"{"a":[1]}"#]),
            ),
            // A `?//` in the paths catches the write's error (the fold runs in
            // the path generator's fork) and retries into `LOADVN`-emptied
            // variables.
            (
                "[1]",
                "(. as $x ?// $y | .[if $x == null then 0 else -5 end]) |= 1",
                err(&[], "Paths must be specified as an array"),
            ),
            (
                r#"[1,"a"]"#,
                r#"(. as $x ?// $y | .[if $x == null then 1 else 0 end]) += "x""#,
                err(&[], "Paths must be specified as an array"),
            ),
        ]);
    });
}

/// Rows the shadow run found the interpreter wrong on, fixed from jq's
/// source: a slice descriptor missing a bound is not a slice (`jv_object_get`
/// answers *invalid*), `range/1`'s argument is a `$x` binding (a subexp), and
/// a slice 65,536 or more elements into its root is a copy, not a view (`jv`'s
/// 16-bit `offset`). Every expected answer is jq 1.7.1's.
#[test]
fn shadow_findings_match_jq_5223() {
    on_big_stack(|| {
        check(&[
            (
                "[1,2,3]",
                r#"path(.[{"start":1}])"#,
                err(&[], "Array/string slice indices must be integers"),
            ),
            (
                r#"{"a":{"b":1}}"#,
                "path(reduce range([1] as [$a]|$a) as $k (.; .))",
                ok(&["[]"]),
            ),
            (
                "null",
                r#"{"a":[range(70003)]} | try path(.a[70000:] as $x | .a[70000:][0:] | $x) catch "c""#,
                ok(&[r#""c""#]),
            ),
            (
                "null",
                "[range(70003)] | .[60000:] | [path(.[5535:] as $x | .[5535:] | $x)]",
                ok(&[r#"[[{"start":5535,"end":null}]]"#]),
            ),
            (
                "null",
                r#"[range(70003)] | .[60000:] | try path(.[5536:] as $x | .[5536:] | $x) catch "c""#,
                ok(&[r#""c""#]),
            ),
        ]);
    });
}

/// A program's own `$__lvn_x` is an ordinary variable (the prelude's `LOADVN`
/// spelling is renamed to one no jq name can hold), and a closure argument
/// that is a generator stays lazy, so `limit`/`first` stop it after the
/// outputs they take. Every expected answer is jq 1.7.1's.
#[test]
fn loadvn_and_generator_arguments_keep_jqs_meaning_5223() {
    on_big_stack(|| {
        check(&[
            (
                "null",
                "1 as $x | 2 as $__lvn_x | [$__lvn_x, $x]",
                ok(&["[2,1]"]),
            ),
            ("null", "3 as $__lvn_y | $__lvn_y", ok(&["3"])),
            (
                "null",
                "def g(x): x; [limit(3; g(range(100000000)))]",
                ok(&["[0,1,2]"]),
            ),
            (
                "null",
                "def g(x): first(x); g(range(100000000))",
                ok(&["0"]),
            ),
        ]);
    });
}

/// `filename` is a yq builtin, so the jq parser never hands it to the router,
/// but the name table is shared: each path-context builtin is named, and a
/// builtin that reads no path context is not (#5233).
#[test]
fn path_context_builtins_are_named_5233() {
    assert_eq!(path_context_name(&Builtin::Key), Some("key"));
    assert_eq!(path_context_name(&Builtin::FileIndex), Some("file_index"));
    assert_eq!(path_context_name(&Builtin::Filename), Some("filename"));
    assert_eq!(path_context_name(&Builtin::PathNoArg), Some("path"));
    assert_eq!(path_context_name(&Builtin::Parent), Some("parent"));
    assert_eq!(
        path_context_name(&Builtin::ParentN(Box::new(Expr::Identity))),
        Some("parent")
    );
    assert_eq!(path_context_name(&Builtin::Length), None);
}

/// An index key that reads a succinctly extension (`line`, `key`, ...) keeps the
/// target dynamic, so the program is refused as before #5243: the walker would
/// evaluate the key off the cursor and read the wrong node.
#[test]
fn an_extension_in_an_index_key_keeps_the_target_dynamic_5243() {
    for filter in [
        ".a[line | tostring] = 9",
        "[path(.a[line | tostring])]",
        "del(.[key])",
        ".x[$v + column] |= 1",
    ] {
        assert!(
            matches!(route(&parse(filter).expect(filter)), Route::Refused(_)),
            "{filter}"
        );
    }
}

/// Routing a key that nests path targets inside index keys inside path targets
/// is linear in the nesting: `is_value_only_condition` does not re-walk a
/// nested target `is_static_target` already judged (it was exponential, about
/// 4x per two levels, before the #5243 review).
#[test]
fn nested_index_keys_route_in_linear_time_5243() {
    on_big_stack(|| {
        let mut target = ".a".to_string();
        for _ in 0..64 {
            target = format!(".[path({target}) | length]");
        }
        let program = parse(&format!("{target} = 1")).expect("parses");
        assert!(matches!(route(&program), Route::Shipped));
    });
}

/// A key or condition holding a path construct of its own is judged by that
/// construct's parts: static when its target is static and an assignment's
/// right side only computes a value, dynamic otherwise (#5243).
#[test]
fn an_index_key_holding_an_assignment_is_judged_by_its_parts_5243() {
    for filter in [
        ".[(.a = 7) | .a | tostring] = 2",
        ".[(.a |= . + 1) | .a | tostring] = 2",
        ".[(.a += 3) | .a | tostring] = 2",
        ".[(.z //= \"q\") | .z] = 2",
        "[path(.[(.b = \"a\") | .b])]",
    ] {
        assert!(
            matches!(route(&parse(filter).expect(filter)), Route::Shipped),
            "{filter}"
        );
    }
    for filter in [
        "def f: 9; .[(.a = f) | .a | tostring] = 2",
        ".[(path(if . then .a else .b end) | length)] = 2",
        ".[(del(.a as $x | $x)) | length] = 2",
    ] {
        assert!(
            matches!(route(&parse(filter).expect(filter)), Route::Interpreter),
            "{filter}"
        );
    }
}

/// #7244: every route that decides truthiness over an `OwnedValue` answers what
/// `OwnedValue::is_truthy` does, so a spelled scalar (#2802) has one place to be
/// taught about. Only `null` and `false` are falsy, whatever else a value holds.
#[test]
fn owned_value_truthiness_agrees_across_routes_7244() {
    use crate::jq::stream::StreamableValue;
    let values = [
        OwnedValue::Null,
        OwnedValue::Bool(false),
        OwnedValue::Bool(true),
        OwnedValue::SpelledScalar(ScalarKind::Null, "~".into()),
        OwnedValue::SpelledScalar(ScalarKind::True, "True".into()),
        OwnedValue::SpelledScalar(ScalarKind::False, "FALSE".into()),
        OwnedValue::Int(0),
        OwnedValue::Float(0.0),
        OwnedValue::String("".into()),
        OwnedValue::String("false".into()),
        OwnedValue::Array(crate::jq::ArrayOf::default()),
        OwnedValue::Object(crate::jq::ObjectMapOf::default()),
    ];
    for v in &values {
        let expected = !matches!(*v.canonical(), OwnedValue::Null | OwnedValue::Bool(false));
        assert_eq!(v.is_truthy(), expected, "is_truthy of {v:?}");
        assert_eq!(truthy(v), expected, "path_mode::truthy of {v:?}");
        assert_eq!(v.is_falsy(), !expected, "is_falsy of {v:?}");
    }
}

/// `keys`, `keys_unsorted` and `.[]` hand out the object's own key `jv`
/// (`jv_object_iter_key`), so a key read twice is identical; another object's
/// key, a fresh string and a constructor's literal key (one per site) are
/// not (#7401). Writes keep a key the object has and store the key they are
/// given (`jv_object_set`).
#[test]
fn an_object_key_is_one_value_per_object_7401() {
    on_big_stack(|| {
        let refused = r#"Invalid path expression with result "a""#;
        check(&[
            (
                r#"{"a":1}"#,
                "keys[0] as $k | keys[0] | path($k)",
                ok(&["[]"]),
            ),
            (
                r#"{"b":1,"a":2}"#,
                "keys_unsorted[1] as $k | keys[0] | path($k)",
                ok(&["[]"]),
            ),
            (
                r#"{"a":1}"#,
                "[paths][0][0] as $k | to_entries[0].key | path($k)",
                ok(&["[]"]),
            ),
            (
                r#"{"a":1}"#,
                r#""a" as $k | keys[0] | path($k)"#,
                err(&[], refused),
            ),
            (
                r#"{"a":1,"b":{"a":2}}"#,
                "keys[0] as $k | .b | keys[0] | path($k)",
                err(&[], refused),
            ),
            (
                "null",
                "[range(2) | {a: .}] | (.[0] | keys[0]) as $k | .[1] | keys[0] | path($k)",
                ok(&["[]"]),
            ),
            (
                "null",
                "[{a: 1}, {a: 2}] | (.[0] | keys[0]) as $k | .[1] | keys[0] | path($k)",
                err(&[], refused),
            ),
            (
                r#"{"a":1}"#,
                "keys[0] as $k | {($k): 2} | keys[0] | path($k)",
                ok(&["[]"]),
            ),
            (
                r#"{"a":1}"#,
                "keys[0] as $k | . + {b: 2} | keys[0] | path($k)",
                ok(&["[]"]),
            ),
            (
                r#"{"a":1}"#,
                "keys[0] as $k | {a: 3} + . | keys[0] | path($k)",
                err(&[], refused),
            ),
            (
                r#"{"b":{"a":1},"a":"b"}"#,
                "keys[0] as $k | {z: 1} * . | keys_unsorted[-1] | path($k)",
                ok(&["[]"]),
            ),
            (
                r#"{"a":{"b":1}}"#,
                ".a as $x | . * {a: {}} | .a | path($x)",
                ok(&["[]"]),
            ),
            (
                r#"{"a":1}"#,
                "keys[0] as $k | null | setpath([$k]; 1) | keys[0] | path($k)",
                ok(&["[]"]),
            ),
            (
                "null",
                r#""[{\"a\":1},{\"a\":2}]" | fromjson | (.[0] | keys[0]) as $k | .[1] | keys[0] | path($k)"#,
                err(&[], refused),
            ),
        ]);
    });
}

/// Which programs can hand a key out as a value (#7489): only those that reach
/// `EACH` on an object or `keys`/`keys_unsorted`, directly, through a `def` of
/// their own, or through a jq-defined builtin's prelude body.
#[test]
fn a_program_hands_out_keys_only_through_each_or_keys_7489() {
    on_big_stack(|| {
        let blind = [
            ". as $d | path($d)",
            "path(getpath([\"a\", \"b\"]))",
            "path(.a | select(.b))",
            "path(first(.a, .b))",
            "path(limit(1; .a, .b))",
            "path(if .a then .b else .c end)",
            ".a as $x | path(.b | $x)",
            "path(.[0] | .[1:])",
            "del(.a, .b) | .c |= 1",
            "(.a, .b) += 1",
            ".a //= 3",
            "path(until(. == null; .a))",
            "path(recurse(.a; . != null))",
            "def f: .a; path(f | f)",
            "path(\"\\(.a)\" as $s | .b)",
            "[path(.a), (.b | length)]",
            "path(.a | tostring)",
        ];
        let reaching = [
            "keys",
            "keys_unsorted",
            "path(.[])",
            "path(.[]?)",
            "path(..)",
            "[paths]",
            "[leaf_paths]",
            "to_entries",
            "with_entries(.)",
            "map(.)",
            "map_values(.)",
            "add",
            "any",
            "del(.[] | select(. == 1))",
            "walk(.)",
            "recurse",
            "path(recurse)",
            "tostream",
            "unique",
            "def f: keys[0]; f as $k | path($k)",
            "def f(g): g; path(f(.[]))",
            "reduce .[] as $x (0; . + 1)",
            "first(.[])",
            "input | keys",
        ];
        let classify = |filter: &str| {
            let program = compile(filter).unwrap_or_else(|e| panic!("{filter}: {e}"));
            hands_out_keys(&program)
        };
        let wrong: Vec<String> = blind
            .iter()
            .filter(|f| classify(f))
            .map(|f| format!("{f}: reaches a key"))
            .chain(
                reaching
                    .iter()
                    .filter(|f| !classify(f))
                    .map(|f| format!("{f}: blind")),
            )
            .collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
    });
}

/// A walk over an expression that asks its second argument about each prelude definition the
/// expression calls ([`reaches_a_key`], [`reaches_a_descent`]).
type PreludeWalk = fn(&Expr, &mut dyn FnMut(&str, usize) -> bool) -> bool;

/// The prelude definitions whose body `walk` answers `true` for, looking inside each definition
/// it calls (a recursive one is looked inside once), sorted: how [`KEY_HANDING_PRELUDE_DEFS`]
/// and [`DESCENDING_PRELUDE_DEFS`] are derived.
fn derive_prelude_table(prelude: &Prelude, walk: PreludeWalk) -> Vec<(&'static str, usize)> {
    fn reaches(
        prelude: &Prelude,
        walk: PreludeWalk,
        name: &str,
        arity: usize,
        seen: &mut Vec<(&'static str, usize)>,
    ) -> bool {
        let Some(def) = prelude.find(name, arity) else {
            return false;
        };
        if seen.contains(&(def.name, def.arity)) {
            return false;
        }
        seen.push((def.name, def.arity));
        walk(def.expr(), &mut |name, arity| {
            reaches(prelude, walk, name, arity, seen)
        })
    }
    let mut derived: Vec<(&'static str, usize)> = prelude
        .defs
        .iter()
        .filter(|def| reaches(prelude, walk, def.name, def.arity, &mut Vec::new()))
        .map(|def| (def.name, def.arity))
        .collect();
    derived.sort_unstable();
    derived
}

/// #7697: [`DESCENDING_PRELUDE_DEFS`] is what [`reaches_a_descent`] answers over every parsed
/// [`PRELUDE`] definition, as [`KEY_HANDING_PRELUDE_DEFS`] is for [`reaches_a_key`].
#[test]
fn the_descending_prelude_table_is_derived_from_the_prelude_7697() {
    on_big_stack(|| {
        let prelude = Prelude::new();
        let derived = derive_prelude_table(&prelude, reaches_a_descent);
        assert!(derived.contains(&("_sp_paths", 0)), "{derived:?}");
        assert!(!derived.contains(&("_sp_to_entries", 0)), "{derived:?}");
        assert_eq!(
            DESCENDING_PRELUDE_DEFS,
            derived.as_slice(),
            "DESCENDING_PRELUDE_DEFS disagrees with the prelude; the derived table is\n{derived:?}"
        );
        assert!(DESCENDING_PRELUDE_DEFS.windows(2).all(|w| w[0] < w[1]));
    });
}

/// [`KEY_HANDING_PRELUDE_DEFS`] is what [`reaches_a_key`] answers over every
/// parsed [`PRELUDE`] definition, looking inside each definition it calls
/// (#7489): the walk is the one definition of the answer, and the table only
/// spares a run parsing the prelude to find it.
#[test]
fn the_key_handing_prelude_table_is_derived_from_the_prelude_7489() {
    on_big_stack(|| {
        let prelude = Prelude::new();
        let derived = derive_prelude_table(&prelude, reaches_a_key);
        assert!(derived.contains(&("_sp_to_entries", 0)), "{derived:?}");
        assert!(prelude.find("_sp_first", 1).is_some());
        assert!(!derived.contains(&("_sp_first", 1)), "{derived:?}");
        assert_eq!(
            KEY_HANDING_PRELUDE_DEFS,
            derived.as_slice(),
            "KEY_HANDING_PRELUDE_DEFS disagrees with the prelude; the derived table is\n{derived:?}"
        );
        // Sorted and without repeats, as its binary search needs.
        assert!(KEY_HANDING_PRELUDE_DEFS.windows(2).all(|w| w[0] < w[1]));
    });
}

/// ADR-0025 (#3262, #7475): a run that starts at the native-stack floor,
/// where the parser refuses, still decides [`hands_out_keys`], which parses
/// nothing (#7489). Through the library entry, a path program that calls its
/// own `def` first is then refused at that call, as eval.rs's
/// `every_route_checks_the_native_stack_floor_3262` pins, where deciding by
/// parsing the prelude's bodies panicked before the run began. Without `std`
/// there is no floor ([`crate::jq::with_stack_budget`] is a no-op).
#[cfg(feature = "std")]
#[test]
fn the_key_decision_is_reached_at_the_native_stack_floor_7489() {
    on_big_stack(|| {
        let json = br#"{"a":{"b":1}}"#;
        let index = JsonIndex::build(json);
        for (filter, keys) in [
            ("def f: .a; [path(f)]", false),
            ("def f(g): g; [path(f(.a))]", false),
            ("def f(g): g; f(.a) |= 2", false),
            ("def f: .a; first(f)", false),
            ("def f: .a; [path(f | first(.b, .c))]", false),
            ("def f: .; [path(f | .a | to_entries)]", true),
            ("def f: .; [path(f | paths)]", true),
            ("def f: .; del(f | .[] | select(. == 1))", true),
            ("[path(first(.a, .b))]", false),
            ("[path(.a | select(.b))]", false),
            ("[paths]", true),
            ("[path(..)]", true),
        ] {
            let program = compile(filter).unwrap_or_else(|e| panic!("{filter}: {e}"));
            let at_floor = crate::jq::with_stack_budget(0, || hands_out_keys(&program));
            assert_eq!(at_floor, keys, "{filter}");
            assert_eq!(hands_out_keys(&program), keys, "{filter}: off the floor");
            if !filter.starts_with("def f") {
                continue;
            }
            let expr = crate::jq::parse(filter).expect("parses");
            match crate::jq::with_stack_budget(0, || {
                crate::jq::eval_full::<Vec<u64>, JqSemantics>(&expr, index.root(json))
            }) {
                crate::jq::QueryResult::Error(e) => assert!(
                    e.message.ends_with("exceeded maximum recursion depth"),
                    "{filter}: {}",
                    e.message
                ),
                other => panic!("{filter}: expected a refusal, got {other:?}"),
            }
        }
    });
}

/// A run that cannot hand a key out leaves the document's keys as they were
/// read: an inline key stays inline, and a key the reader shares between
/// sibling records (#7260) stays shared, where a run that can splits and
/// promotes each (#7401). That is the allocation per key #7489 saves.
#[test]
fn a_run_that_cannot_hand_out_a_key_leaves_the_keys_as_read_7489() {
    on_big_stack(|| {
        let prelude = Prelude::new();
        let doc = || {
            let mut doc =
                crate::jq::parse_plain(r#"[{"a":1,"b":2},{"a":3,"b":4}]"#).expect("plain");
            if let OwnedValue::Array(items) = &mut doc {
                if let Some(OwnedValue::Object(map)) = items.iter_mut().next() {
                    map.insert(String::from("inline"), OwnedValue::Null);
                }
            }
            doc
        };
        let key = |doc: &OwnedValue, record: usize, at: usize| -> SharableString {
            let records = doc.as_array().expect("an array");
            let map = records[record].as_object().expect("an object");
            map.key_at(at).cloned().expect("a key")
        };
        for (filter, keys) in [(". as $d | path($d)", false), ("keys", true)] {
            let program = compile(filter).expect("compiles");
            let interp = Interp::new(&prelude);
            let mut input = doc();
            assert!(
                key(&input, 0, 0).ptr_eq(&key(&input, 1, 0)),
                "the reader shares a sibling's key"
            );
            assert!(!key(&input, 0, 2).is_shared(), "built inline");
            interp.prepare(&program, &mut input);
            assert_eq!(interp.key_ids.get(), keys, "{filter}");
            assert_eq!(
                key(&input, 0, 0).ptr_eq(&key(&input, 1, 0)),
                !keys,
                "{filter}: siblings' keys"
            );
            assert_eq!(key(&input, 0, 2).is_shared(), keys, "{filter}: inline key");
        }
    });
}

/// Leaving the keys as read changes no answer (#7489): every program of the
/// differential corpus that cannot hand a key out answers the same as with
/// one identity per key, as every run had before.
#[test]
fn leaving_the_keys_as_read_changes_no_answer_7489() {
    on_big_stack(|| {
        let prelude = Prelude::new();
        let mut compared = 0;
        let mut differ = Vec::new();
        for (doc, filter) in differential_corpus() {
            let Ok(program) = compile(&filter) else {
                continue;
            };
            if hands_out_keys(&program) {
                continue;
            }
            let input = parse_doc(&doc);
            let gated = owned_summary(&prelude, &program, &input);
            let interp = Interp::new(&prelude);
            let mut every_key = input.clone();
            every_key.promote_identities(true);
            let mut outputs = Vec::new();
            let result = interp.eval(
                &program,
                &Env::default(),
                every_key,
                Reg::top(),
                &mut |v, _| {
                    outputs.push(v);
                    Ok(())
                },
            );
            let ending = match result.map_or_else(Interp::outcome, |()| Outcome::Done) {
                Outcome::Done => String::from("done"),
                Outcome::Error(e) => format!("error {}", e.payload().to_json_jq_preserve()),
                Outcome::Halt(code) => format!("halt {code}"),
                Outcome::Unsupported(what) => format!("unsupported {what}"),
            };
            compared += 1;
            let exact = summary(&outputs, ending);
            if gated != exact {
                differ.push(format!(
                    "{doc} | {filter}\n  gated: {gated:?}\n  exact: {exact:?}"
                ));
            }
        }
        assert!(compared > 2_000, "{compared}");
        assert!(
            differ.is_empty(),
            "{} rows differ:\n{}",
            differ.len(),
            differ.join("\n")
        );
    });
}

/// The `reduce` update of a prelude definition.
fn prelude_reduce_update(prelude: &Prelude, name: &str, arity: usize) -> Expr {
    let Expr::FuncDef { body, .. } = prelude.find(name, arity).expect(name).expr() else {
        panic!("{name} is a definition");
    };
    match &**body {
        Expr::Reduce { update, .. } => (**update).clone(),
        other => panic!("{name}'s body is a reduce: {other:?}"),
    }
}

/// builtin.jq's `add` and `_flatten` only append to their state, so their steps run in place
/// (#7564); an update that reads its input, or adds anything but its operand, does not.
#[test]
fn add_and_flatten_steps_append_in_place_7564() {
    with_prelude(|prelude| {
        assert!(is_append_update(&prelude_reduce_update(
            prelude, "_sp_add", 0
        )));
        assert!(is_append_update(&prelude_reduce_update(
            prelude,
            "_sp__flatten",
            1
        )));
    });
    let update = |src: &str| match parse(&format!("reduce empty as $x ([]; {src})")) {
        Ok(Expr::Reduce { update, .. }) => *update,
        other => panic!("{src}: {other:?}"),
    };
    for src in [
        ". + $x",
        "(. + [$x, {k: $x}])",
        "if $x | type == \"array\" then . + $x else . + [$x] end",
        ".",
        ". + ($x | length | [.])",
        ". + {(\"k\\($x)\"): $x}",
        ". + \"<\\($x)>\"",
    ] {
        assert!(is_append_update(&update(src)), "{src}");
    }
    for src in [". + {(\"k\\(.)\"): $x}", ". + \"\\(.a)\""] {
        assert!(!is_append_update(&update(src)), "{src}");
    }
    for src in [
        ". + [.[0]]",
        ". + [length]",
        "$x + .",
        ". - $x",
        "if . == [] then . + $x else . end",
        ". + f($x)",
        ". + {a}",
    ] {
        assert!(!is_append_update(&update(src)), "{src}");
    }
}

/// The in-place step's answers, each captured from jq 1.7.1 (jq 1.8.2 agrees): an operand per
/// generator output added to the state as it was, `null` and `[]` adding nothing (a state the
/// input shares then stays that value, which `path` sees), no output leaving `null`, and a
/// scalar operand raising with the state as it was (#7564).
#[test]
fn the_append_step_answers_as_jq_7564() {
    check(&[
        (
            "null",
            "reduce range(2) as $i ([0]; . + ([$i], [$i*10]))",
            ok(&["[0,0,10]"]),
        ),
        (
            "null",
            "reduce (null, [], [1], [[2]]) as $x ([]; . + $x)",
            ok(&["[1,[2]]"]),
        ),
        (
            "[[1,[2]],[[3,[4]]]]",
            "flatten, flatten(1)",
            ok(&["[1,2,3,4]", "[1,[2],[3,[4]]]"]),
        ),
        (
            "null",
            "reduce range(3) as $i ([]; if $i == 1 then . else . + [$i] end)",
            ok(&["[0,2]"]),
        ),
        ("null", "reduce range(3) as $i ([]; empty)", ok(&["null"])),
        (
            "null",
            "[1] as $a | reduce range(2) as $i ($a; . + (null, [$i]))",
            ok(&["[1,0,1]"]),
        ),
        ("[[1,2],[3],null,[]]", "add", ok(&["[1,2,3]"])),
        (
            "null",
            r#"reduce range(2) as $i ([]; . + ([1], 2, error("x")))"#,
            err(&[], "array ([]) and number (2) cannot be added"),
        ),
        (
            "null",
            r#"reduce range(2) as $i ([]; . + ([1], error("x")))"#,
            err(&[], "x"),
        ),
        (
            "[[1]]",
            "path(.[0] | reduce (null,[]) as $x (.; . + $x))",
            ok(&["[0]"]),
        ),
        (
            "[[1]]",
            "path(.[0] | reduce (1) as $x (.; . + ([2], null)))",
            ok(&["[0]"]),
        ),
        (
            "[[1]]",
            "path(.[0] | reduce ([1]) as $x (.; . + $x))",
            err(&[], "Invalid path expression with result [1,1]"),
        ),
        (
            "[[1],[2]]",
            "path(add)",
            err(&[], "Invalid path expression with result [1,2]"),
        ),
    ]);
}

/// `PathList::to_array` gathers a path of up to `SHORT_PATH` keys on the stack
/// and builds its array at that exact length (#7465); a longer one takes the
/// `Vec` route. Both answer the keys root first, at and either side of the
/// boundary.
#[test]
fn path_list_to_array_answers_keys_root_first_either_side_of_short_path_7465() {
    for len in [0, 1, 3, SHORT_PATH - 1, SHORT_PATH, SHORT_PATH + 1, 40] {
        let mut path = PathList::default();
        for i in 0..len {
            path = path.push(OwnedValue::Int(i as i64));
        }
        let expected: Vec<OwnedValue> = (0..len).map(|i| OwnedValue::Int(i as i64)).collect();
        assert_eq!(
            path.to_array(),
            OwnedValue::Array(expected.into()),
            "len {len}"
        );
    }
}

/// End to end: `path()` of a 17-key path (one past `SHORT_PATH`) and of a
/// three-key one, collected and counted.
#[test]
fn path_answers_long_and_short_paths_7465() {
    let deep = "[[[[[[[[[[[[[[[[[1]]]]]]]]]]]]]]]]]";
    check(&[
        (deep, "[path(..)] | length", ok(&["18"])),
        (deep, "[path(..)] | last | length", ok(&["17"])),
        (
            r#"{"a":[{"b":1}]}"#,
            "[path(.a[0].b)]",
            ok(&[r#"[["a",0,"b"]]"#]),
        ),
    ]);
}

/// The object and string step's answers, each captured from jq 1.7.1 (jq 1.8.2 agrees): only a
/// generator's last operand is the next state, `null` and `{}` add nothing (a state the input
/// shares then stays that value, which `path` sees), an existing key keeps its place, no output
/// leaves `null`, and an operand of another kind raises with the state as it was (#7610).
#[test]
fn the_grow_step_answers_as_jq_7610() {
    check(&[
        (
            "null",
            "reduce range(3) as $i ({}; . + ({a: $i}, {b: $i}))",
            ok(&[r#"{"b":2}"#]),
        ),
        (
            r#"[{"b":1,"a":2},{"a":3,"c":4},null,{}]"#,
            "add",
            ok(&[r#"{"b":1,"a":3,"c":4}"#]),
        ),
        (
            "null",
            r#"reduce range(3) as $i ({}; . + {("k\($i)"): $i})"#,
            ok(&[r#"{"k0":0,"k1":1,"k2":2}"#]),
        ),
        ("null", "reduce range(3) as $i ({}; empty)", ok(&["null"])),
        (
            "null",
            "reduce range(2) as $i ({}; . + ({x: 1}, 2))",
            err(&[], "object ({}) and number (2) cannot be added"),
        ),
        (r#"["a","b",null,"",  "c"]"#, "add", ok(&[r#""abc""#])),
        (
            "null",
            r#"reduce range(3) as $i (""; . + ("x", "y\($i)"))"#,
            ok(&[r#""y0y1y2""#]),
        ),
        (
            "null",
            r#"reduce (1, 2) as $x ("a"; . + ("b", {}))"#,
            err(&[], r#"string ("a") and object ({}) cannot be added"#),
        ),
        (
            r#"{"a":{"x":1}}"#,
            "path(.a | reduce (null, {}) as $x (.; . + $x))",
            ok(&[r#"["a"]"#]),
        ),
        (
            r#"{"a":"s"}"#,
            r#"path(.a | reduce ("") as $x (.; . + $x))"#,
            err(&[], r#"Invalid path expression with result "s""#),
        ),
    ]);
}

/// #7697: a run asked to keep its document leaves a handle on the whole tree it ran on,
/// whatever the program let go of, for the CLI to forget at the end of the process; the
/// answers do not move, a write copies what the handle shares, and a request is used up by
/// the one run that took it.
#[cfg(feature = "std")]
#[test]
fn a_run_asked_to_keep_its_document_leaves_the_whole_tree_7697() {
    on_big_stack(|| {
        let doc = r#"{"meta":{"n":[1,2]},"data":[{"name":"a"},{"x":1},{"name":"b"}]}"#;
        let materialize = || {
            let index = JsonIndex::build(doc.as_bytes());
            to_owned::<JqSemantics, _>(&index.root(doc.as_bytes()).value()).expect("doc")
        };
        let run_on_doc = |filter: &str, keep: bool| {
            let program = compile(filter).expect("compiles");
            if keep {
                kept_document::keep_next();
            }
            let mut outputs = Vec::new();
            let control = run_program(&program, materialize(), &mut |v| {
                outputs.push(v.to_json_jq_preserve());
                true
            });
            assert!(control.is_none(), "{filter}");
            (outputs, kept_document::take())
        };
        // `.data` lets go of `meta` as it reads `data`; the handle keeps both.
        let (outputs, kept) = run_on_doc("[path(.data[] | .name // empty)]", true);
        assert_eq!(outputs, [r#"[["data",0,"name"],["data",2,"name"]]"#]);
        assert_eq!(kept, Some(materialize()));
        // A write through what the handle shares copies it: the kept tree is the document.
        let (outputs, kept) = run_on_doc("(.data[] | .name // empty) |= 1 | .data", true);
        assert_eq!(outputs, [r#"[{"name":1},{"x":1},{"name":1}]"#]);
        assert_eq!(kept, Some(materialize()));
        // Nothing is kept unasked, and a request is not left for a later run.
        let (_, kept) = run_on_doc("[path(.data[] | .name // empty)]", false);
        assert_eq!(kept, None);
        kept_document::keep_next();
        let (_, kept) = run_on_doc("[path(.data[] | .name // empty)]", false);
        assert_eq!(kept, Some(materialize()));
        let (_, kept) = run_on_doc("[path(.data[] | .name // empty)]", false);
        assert_eq!(kept, None);
    });
}

/// #7697: the CLI keeps the document only for a program that cannot walk it with
/// [`Interp::recurse`], which frees a document it owns as it walks it.
#[test]
fn walks_recursively_names_every_way_to_run_a_descent_7697() {
    on_big_stack(|| {
        let walks = |filter: &str| walks_recursively(&compile(filter).expect("compiles"));
        for filter in [
            r#"[path(.. | if type == "string" then . else empty end)] | length"#,
            "(.. | select(type == \"string\") // empty) |= . + \"x\" | length",
            "[path(recurse(.[]?; . != null) | .a? // empty)]",
            "[path(recurse(.a) | .b // empty)]",
            "[paths] | length",
            "[paths(type == \"number\")] | length",
            "[leaf_paths] | length",
            "def p: path(.. | .a? // empty); [p]",
            "[path(.data[] | .name // empty)] | [recurse] | length",
        ] {
            assert!(walks(filter), "{filter}");
        }
        for filter in [
            "[path(.data[] | .name // empty)] | length",
            "(.data[] | .name // empty) |= 1 | .data | length",
            "[path(.data[] | to_entries[] | .value // empty)] | length",
            ". as $d | path($d)",
        ] {
            assert!(!walks(filter), "{filter}");
        }
    });
}

/// #7719, #7736: a jq-mode program that can observe jq's label values runs on
/// this interpreter, and every other program keeps the shipped route.
#[test]
fn route_takes_programs_that_observe_label_values_7719() {
    for filter in [
        // A handler that reads a caught `break`.
        "label $f | try (1, break $f) catch error",
        "[label $f | try break $f catch type]",
        // A call in the `try` body may break.
        "label $f | def g: break $f; try g catch .",
        // `__jq` spelled: a hand-made label value, or a read of one.
        r#"[limit(3; 1, error({"__jq":0}), 2)]"#,
        "{__jq: 0} | error",
        ".__jq",
        r#""\(1)__jq""#,
        // A `break` through a same-named label.
        "[label $f | (def g: break $f; label $f | g), 3]",
        // A `break` passed to a definition that holds a label.
        "def f(g): label $out | g; [label $out | f(break $out), 2]",
        // A `?//` in a `while`/`repeat` that feeds a label-entering builtin: its retry
        // catches the `break` (#7736).
        "1 | [limit(3; while(. as [$x] ?// $x | $x; .))]",
        "[limit(4; [1] | repeat(. as [$x] ?// $x | $x))]",
        "[1] | first(while(. as [$x] ?// $x | $x; .))",
        "isempty(while(. as [$x] ?// $x | $x; .))",
    ] {
        let expr = parse(filter).expect("parses");
        assert!(
            matches!(route(&expr), Route::Interpreter),
            "{filter} runs on the interpreter"
        );
    }
    for filter in [
        ".a",
        "first(.[])",
        "limit(2; .[])",
        "try error(\"x\") catch .",
        "label $out | foreach .[] as $x (0; . + $x; if . > 3 then ., break $out else empty end)",
        // No `break` to catch, or a handler that ignores what it catches.
        "label $f | try .a catch .",
        "label $f | try (1, break $f) catch \"c\"",
        "label $f | try (1, break $f) catch empty",
        "label $f | (1, break $f)?",
        // Two labels of one name side by side, not nested.
        "[label $f | 1, break $f], [label $f | 2, break $f]",
        // A `break` in an argument, but no definition holds a label.
        "label $f | first(1, break $f)",
        // A `?//` with nothing that enters a label, and a label-entering builtin without one.
        ". as [$x] ?// $x | $x + 1",
        // A `?//` the shipped evaluator already retries after a native stop (#1519), or in the
        // update of `|=`, which stays shipped (#7736).
        "[limit(1; [1] as [$x] ?// $x | $x)]",
        "[label $f | [1] as [$x] ?// $x | $x, break $f]",
        ".[] |= (. as [$x] ?// $x | $x)",
        ".[] |= select((. as [$x] ?// $x | $x) != null)",
        // A `while` with a `?//` that no label-entering builtin consumes.
        "[while(. as [$x] ?// $x | $x; .)] | length",
        "first(.[] as [$x] | $x)",
        // An extension the interpreter declines keeps the shipped route.
        "label $f | try (key, break $f) catch .",
    ] {
        let expr = parse(filter).expect("parses");
        assert!(
            matches!(route(&expr), Route::Shipped),
            "{filter} keeps the shipped route"
        );
    }
    // `walk`'s definition is recursive, so the call machine, on by default in the library since
    // #8315, takes this one (jq 1.7.1: `[1,[2]] | walk(...)` is `[1,[2]]`); it kept the shipped
    // route while the library's default was off.
    let expr = parse("walk(select((. as [$x] ?// $x | $x) != null))").expect("parses");
    assert!(matches!(route(&expr), Route::Interpreter));
}

/// #8271: a program that raises with `error` a value it computes or reads, and enters a label
/// (its own, or one of `builtin.jq`'s), can raise a label value no text of the run spells, which
/// jq's label stops on: it runs on the interpreter. One that raises only what cannot be a label
/// value, or enters no label, keeps the shipped route.
#[test]
fn route_takes_programs_that_raise_a_computed_value_into_a_label_8271() {
    for filter in [
        ".e as $e | map_values(.) | [first(error($e))]",
        r#".k as $k | map_values(.) | [first(error({($k + "jq"): 3}))]"#,
        r#"map_values(.) | [first(error({"x":2} | with_entries(.key = "__" + "jq")))]"#,
        "[label $f | 1, error(.e), 2]",
        "[limit(3; 1, error(.e), 2)]",
        "isempty(error(input))",
        "any(error(.); .)",
        "IN(error(.))",
        "[nth(1; 1, error(.e))]",
        ".a |= error(.)",
        ".a += error(.)",
        ".a //= error(.)",
        "walk(error)",
        r#"sub("a"; error(.))"#,
        "def f: error(.); first(f)",
        // A closure argument may run inside the label of the def it is handed to.
        "def g(h): first(h); g(error(.))",
        // A helper that raises a computed value, called inside a label.
        "def die: error(.); first(.[] | die)",
        r"def assert(c; $m): if c then . else error($m) end; first(.[] | assert(.id == 5; .))",
        // One call hands the message a value that may be an object, so every call may raise it.
        r#"def assert(c; $m): if c then . else error($m) end; first(.[] | assert(false; "x")), assert(false; .e)"#,
        // A raising helper handed to a def that runs it inside its own label, through another def.
        "def g(h): first(h); def f: error(.); g(f)",
        "def k(x): first(x); def j(x): k(x); j(error(.))",
        // A parameter's name bound again in the body: the raised value is not the string the call
        // passes (#8271 re-review 2).
        r#"def f($m): . as $m | error($m); [first(.[] | f("x"))]"#,
        r#"def f(m): . as $m | error($m); [first(.[] | f("x"))]"#,
        r#"def f($m): reduce . as $m (0; error($m)); [first(.[] | f("x"))]"#,
        r#"def f($m): foreach . as $m (0; .; error($m)); [first(.[] | f("x"))]"#,
        r#"def f($m): . as [$m] ?// $m | error($m); [first(.[] | f("x"))]"#,
        r#"def f($m): . as {a: $m} ?// $m | error($m); [first(.[] | f("x"))]"#,
        r#"def f(m): def m: .; error(m); [first(.[] | f("x"))]"#,
        r#"def f(m): def g(m): error(m); g(.); [first(.[] | f("x"))]"#,
        r#"def f($m): [.[] as $m | error($m)]; [first(f("x"))]"#,
        // A `$m` under a bare parameter `m` comes from outside the def (#8271 re-review 3).
        r#".[0] as $m | def f(m): error($m); [first(.[] | f("x"))]"#,
        r#".[] as [$m] | def f(m): error($m); [first(f("x"))]"#,
        r#"def outer($m): def f(m): error($m); [first(f("x"))]; outer(.[0])"#,
        r#"reduce .[] as $m (null; def f(m): error($m); [first(f("x"))])"#,
        // `ltrimstr` hands a non-string input back unchanged, and `null + x` is `x`.
        r#"first(error(.a | ltrimstr("x")))"#,
        "first(error(null + .a))",
    ] {
        let expr = parse(filter).expect("parses");
        assert!(
            matches!(route(&expr), Route::Interpreter),
            "{filter} runs on the interpreter"
        );
    }
    for filter in [
        // Raises a computed value, but enters no label.
        "error(.e)",
        "[.[] | error]",
        "try error(.) catch .",
        "map(error(.))",
        // Raises a computed value only where no label is left to stop it.
        "[.[] | error] | first(.[])",
        "from_entries | error",
        "first(.[]) | error(.)",
        // Enters a label, but raises only what cannot be a label value.
        r#"first(error("x"))"#,
        r#"[limit(2; .[] | error("bad: \(.)"))]"#,
        "first(error(1))",
        "first(error([.]))",
        r#"first(error({"x": .}))"#,
        r#"first(error(@json "\(.)"))"#,
        r#"first(error("x" + .))"#,
        r#"first(error(. + "x"))"#,
        r#"first(error("a" + .b + "c"))"#,
        "first(error(.a | tostring))",
        "first(error(tojson))",
        "first(error(.a | ascii_downcase))",
        r#"first(error([.[] | tostring] | join(",")))"#,
        r#"first(error(if . then "a" else "b" end))"#,
        "first(error(@base64))",
        "first(error(length))",
        "first(error(type))",
        // An assert/die helper called only where no label is left to stop it, or handed only a
        // string message (#8271 re-review).
        r#"def assert(c; $m): if c then . else error($m) end; first(.[] | select(.id == 5)) | assert(.id == 5; "bad")"#,
        r#"def assert(c; m): if c then . else error(m) end; first(.[] | select(.id == 5)) | assert(.id == 5; "bad")"#,
        r#"def assert(c; $m): if c then . else error($m) end; first(.[] | assert(.id == 5; "bad"))"#,
        r#"def die($m): error($m); [limit(2; .[] | if .id < 0 then die("neg \(.id)") else . end)]"#,
        "def die: error(.); first(.[]) | die",
        r#"def f($m): error(m); [first(.[] | f("x"))]"#,
        r#"def f(m): error(m); [first(.[] | f("x"))]"#,
        // The everyday shapes the #8271 review measured (peak RSS on the interpreter).
        r#"first(.[] | select(.id == 5)) // error("no id " + "5")"#,
        r#"with_entries(if .value == null then error(.key + " is null") else . end)"#,
        r#"[.[] | .name | sub("user"; "u")] | length | if . == 0 then error("none" + "!") else . end"#,
    ] {
        let expr = parse(filter).expect("parses");
        assert!(
            matches!(route(&expr), Route::Shipped),
            "{filter} keeps the shipped route"
        );
    }
}

/// #8271: one program per entry of [`enters_a_builtin_label`], each of which raises a computed
/// value inside that builtin's label and enters no other, so dropping an entry is caught: the
/// program then no longer reads as raising into a label. Each names the variant it parses to. A
/// builtin with no argument (`any`, `all`, `from_entries`) holds no raise of its own; its row hands
/// a raise to a def that enters it, which the routing reads as running the raise inside it.
#[test]
fn each_builtin_label_entry_routes_a_computed_raise_8271() {
    for (filter, variant) in [
        ("first(error(.))", "FirstExpr"),
        ("[nth(1; error(.))]", "NthStream"),
        ("[limit(2; error(.))]", "Limit"),
        ("isempty(error(.))", "IsEmpty"),
        ("def g(h): [h] | any; g(error(.))", "Any"),
        ("def g(h): [h] | all; g(error(.))", "All"),
        ("any(error(.))", "AnyF"),
        ("all(error(.))", "AllF"),
        ("any(.[]; error(.))", "AnyCond"),
        ("all(.[]; error(.))", "AllCond"),
        ("IN(error(.))", "UpperIn"),
        ("IN(.[]; error(.))", "UpperInSrc"),
        ("map_values(error(.))", "MapValues"),
        ("walk(error(.))", "Walk"),
        ("def g(h): [h] | from_entries; g(error(.))", "FromEntries"),
        ("with_entries(error(.))", "WithEntries"),
        (r#"sub("a"; error(.))"#, "Sub"),
        (r#"sub("a"; error(.); "g")"#, "SubFlags"),
        (r#"gsub("a"; error(.))"#, "Gsub"),
        (r#"gsub("a"; error(.); "g")"#, "GsubFlags"),
        (".a |= error(.)", "Update"),
        (".a += error(.)", "CompoundAssign"),
        (".a //= error(.)", "AlternativeAssign"),
    ] {
        let expr = parse(filter).expect("parses");
        let entered: Vec<String> = {
            let mut found = Vec::new();
            any_subexpr(&expr, &mut |e| {
                if enters_a_builtin_label(e) {
                    found.push(format!("{e:?}"));
                }
                false
            });
            found
        };
        assert_eq!(entered.len(), 1, "{filter}: {entered:?}");
        let shown = &entered[0];
        assert!(
            [
                format!("{variant}("),
                format!("{variant} {{"),
                format!("Builtin({variant}("),
            ]
            .iter()
            .any(|head| shown.starts_with(head.as_str()))
                || *shown == format!("Builtin({variant})"),
            "{filter} enters {variant}: {entered:?}"
        );
        let mut hints = LabelHints::default();
        any_subexpr(&expr, &mut |e| {
            hints.note(e);
            false
        });
        assert!(
            hints.observes_label_values(&expr),
            "{filter} raises into {variant}'s label"
        );
    }
    // The forms the parser does not write but a rewrite may (`first/1` as a stream builtin,
    // `limit` and `nth` as builtins or the expression form): each still enters its label.
    let raise = || Box::new(Expr::Error(Some(Box::new(Expr::Identity))));
    let two = || Box::new(parse("2").expect("parses"));
    for built in [
        Expr::Builtin(Builtin::FirstStream(raise())),
        Expr::Builtin(Builtin::Limit(two(), raise())),
        Expr::NthExpr {
            n: two(),
            expr: raise(),
        },
    ] {
        assert!(enters_a_builtin_label(&built), "{built:?}");
        assert!(raises_inside_a_label(&built), "{built:?}");
    }
    // The call machine's extension gate reads a spelled sentinel only: the machine numbers
    // labels itself, so a computed raise into one runs there.
    let expr = parse("first(error(.))").expect("parses");
    let mut hints = LabelHints::spelled_only();
    any_subexpr(&expr, &mut |e| {
        hints.note(e);
        false
    });
    assert!(!hints.observes_label_values(&expr));
}

/// #7880: whether a run spells `__jq` is noted from the program as written, and from an
/// argument's value only for a program that holds an `error`; the route walk of the substituted
/// program then reads no name or string, so a `--rawfile` value is not read at all by a program
/// that only measures it.
#[test]
fn sentinel_note_reads_argument_values_only_for_a_program_that_raises_7880() {
    let object = |key: &str| {
        let mut fields = IndexMap::new();
        fields.insert(key.to_string(), OwnedValue::Int(0));
        OwnedValue::Object(fields.into())
    };
    let note = |filter: &str, values: &[OwnedValue]| {
        SentinelNote::of(&parse(filter).expect("parses"), values, || false).0
    };
    // The environment is asked only by a program that raises and reads it.
    let asks = |filter: &str| {
        let mut asked = false;
        let noted = SentinelNote::of(&parse(filter).expect("parses"), &[], || {
            asked = true;
            true
        });
        assert_eq!(noted.0, asked, "{filter}");
        asked
    };
    for filter in [
        "error($ENV.K)",
        "error(env.K)",
        "$ENV | error",
        "try error catch env",
    ] {
        assert!(asks(filter), "{filter} may raise the environment");
    }
    for filter in ["$ENV.K", "env | length", "error(1)", "error($s)"] {
        assert!(!asks(filter), "{filter} does not ask");
    }
    // The program's own text, as `route` reads it.
    for filter in [
        ".__jq",
        r#"error({"__jq":0})"#,
        r#""\(1)__jq""#,
        "{__jq: 0}",
    ] {
        assert!(note(filter, &[]), "{filter} spells the sentinel");
    }
    assert!(!note("$s | length", &[]));
    assert!(!note("error($s)", &[]));
    // A value: in a string, in a key, at any depth; only beside an `error`.
    let nested = OwnedValue::Array(
        vec![string("a"), OwnedValue::Array(vec![object("x__jq")].into())].into(),
    );
    for value in [string("__jq"), string("a__jqb"), object("__jq"), nested] {
        let values = [OwnedValue::Null, value];
        for filter in [
            "$s | length",
            "$s",
            "[limit(3; 1, $s, 2)]",
            "label $f | $s, break $f",
        ] {
            assert!(!note(filter, &values), "{filter} cannot raise {values:?}");
        }
        for filter in [
            "[limit(3; 1, error($s), 2)]",
            "$s | error",
            "try error catch $s",
            "def error: 1; $s | error",
            "def f: error; 1",
        ] {
            assert!(note(filter, &values), "{filter} may raise {values:?}");
        }
    }
    for value in [
        string("__j"),
        string("_jq__"),
        object("__jx"),
        OwnedValue::Int(0),
    ] {
        assert!(!note("error($s)", &[value]));
    }

    // The walk takes the note's word and reads no string: a program that spells the sentinel
    // keeps the shipped route when the note says it does not, and the reverse. `no_std` pins
    // nothing, so there `route` walks the program afresh and reads its text.
    let spelled = parse(r#""__jq" | length"#).expect("parses");
    let plain = parse("[limit(3; 1, error(1), 2)]").expect("parses");
    for (program, noted, interpreter) in [
        (&spelled, false, false),
        (&spelled, true, true),
        (&plain, false, false),
        (&plain, true, true),
    ] {
        let pin = pin_route_noted(program, SentinelNote(noted)).expect("not refused");
        if cfg!(feature = "std") {
            assert_eq!(
                matches!(route(program), Route::Interpreter),
                interpreter,
                "noted {noted}"
            );
        }
        drop(pin);
    }
    // Unpinned, the walk reads the program's text as before.
    assert!(matches!(route(&spelled), Route::Interpreter));
    assert!(matches!(route(&plain), Route::Shipped));

    // A refused program is refused by the same walk, with `refusal`'s message.
    let refused = parse("del(.[key])").expect("parses");
    assert_eq!(
        pin_route_noted(&refused, SentinelNote(false)).err(),
        refusal(&refused)
    );
    assert!(refusal(&refused).is_some());
}

/// #8371: `Interp::modify_native` catches an update error equal to its own `_modify` label value
/// (`{"__jq": N}`, jq equality), resetting the fold state `[doc, deletions]` to `null`. Every
/// expected answer was captured from `/usr/bin/jq` 1.7.1.
#[test]
fn modify_native_stops_on_own_label_value_8371() {
    on_big_stack(|| {
        check(&[
            (
                r#"{"a":1,"b":2}"#,
                r#".a |= error({"__jq":0})"#,
                err(&[], "Paths must be specified as an array"),
            ),
            (
                r#"{"a":1,"b":2,"e":{"__jq":0.0}}"#,
                ".e as $e | .a |= error($e)",
                err(&[], "Paths must be specified as an array"),
            ),
            (
                r#"{"a":1,"b":2}"#,
                r#"try (.a |= error({"__jq":0})) catch ."#,
                ok(&[r#""Paths must be specified as an array""#]),
            ),
            (
                r#"{"a":1,"b":2}"#,
                r#"(.a, .b) |= if . == 1 then error({"__jq":0}) else empty end"#,
                ok(&["null"]),
            ),
            (
                r#"{"a":1,"b":2}"#,
                r#"(.a, .b) |= if . == 2 then error({"__jq":1}) else . + 1 end"#,
                err(&[], "Paths must be specified as an array"),
            ),
            (
                r#"{"a":1,"b":2}"#,
                r#"(.a, .b) |= if . == 2 then error({"__jq":0}) else . + 1 end"#,
                err(&[], r#"{"__jq":0}"#),
            ),
            (
                r#"{"a":1,"b":2}"#,
                r#"label $x | try (.a |= error({"__jq":1})) catch ."#,
                ok(&[r#""Paths must be specified as an array""#]),
            ),
            (
                r#"{"a":{"b":1}}"#,
                r"try ((.a, .a.b) |= 1) catch (label $x | try break $x catch .)",
                ok(&[r#"{"__jq":2}"#]),
            ),
            (
                r#"{"a":1,"b":2,"c":3}"#,
                r#"(.a, .b, .c) |= (label $k | (try break $k catch .).__jq as $n | if $n == 1 then error({"__jq":0}) elif $n == 3 then empty else 42 end)"#,
                ok(&[r#"{"c":42}"#]),
            ),
        ]);
    });
}

/// #8358: `mutates_document` identifies programs that mutate containers in place so the CLI does
/// not hold a second `kept_document` handle that would force copy-on-write copies.
#[cfg(feature = "std")]
#[test]
fn mutates_document_distinguishes_writes_from_reads_8358() {
    on_big_stack(|| {
        let mutates = |filter: &str| mutates_document(&compile(filter).expect("compiles"));
        for filter in [
            "def d($n): if $n <= 0 then . else d($n - 1) end; .users[].score |= d(1) + 1 | .users | length",
            ".a = 1",
            ".a += 1",
            ".a //= 1",
            "setpath([\"a\"]; 1)",
            "map_values(. + 1)",
            "walk(.)",
        ] {
            assert!(mutates(filter), "{filter}");
        }
        for filter in [
            "[path(.data[] | .name // empty)] | length",
            "def d($n): if $n <= 0 then . else d($n - 1) end; [.users[] | d(1)] | length",
            ".users | length",
            "del(.users[] | .score as $y | select($y < 100))",
            "delpaths([[\"a\"]])",
        ] {
            assert!(!mutates(filter), "{filter}");
        }
    });
}
