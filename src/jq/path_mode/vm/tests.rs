//! The call machine's unit tests (#7977). Every expected output and jq error was captured from
//! `/usr/bin/jq` 1.7.1 (macOS arm64) with `jq -nc`; the budget's refusal wording is succinctly's
//! own (ADR-0025), which jq, having no such bound, never prints.

// STYLE-0004: jq object literals, not format strings.
#![allow(clippy::literal_string_with_formatting_args)]

use super::*;
use alloc::collections::BTreeSet;
use proptest::prelude::*;

/// Every instruction, by [`compile::insn_name`].
const INSTRUCTIONS: [&str; 65] = [
    "Dup",
    "DupN",
    "Pop",
    "Swap",
    "Const",
    "Leaf",
    "Each",
    "Range",
    "Input",
    "Inputs",
    "InputLineNumber",
    "Fork",
    "Jump",
    "JumpF",
    "JumpIfSet",
    // jq's type filters over a value (#7946's review).
    "Kinds",
    // `..` over a value (#7946's review).
    "Descend",
    "SetSlot",
    "Count",
    "FoldAdd",
    "FoldNth",
    "FoldLastNth",
    "LoadLastNth",
    "Backtrack",
    "TryBegin",
    "TryEnd",
    "Label",
    "Break",
    "Store",
    "StoreN",
    "DestructureAlt",
    "Load",
    "LoadMove",
    "LoadLast",
    "Kill",
    "NewAcc",
    "Append",
    "LoadAcc",
    "Bin",
    "Cmp",
    "BinK",
    "CmpK",
    "ToBool",
    "Not",
    "Negate",
    // A value root and jq position/metadata extensions (#8314, #8611).
    "Own",
    "Ext",
    "Index",
    "IndexK",
    "Insert",
    "Raise",
    "SetPath",
    "GetPath",
    "ChainWalk",
    "MatchImpl",
    "Hook",
    "Call",
    "TailJump",
    "Ret",
    // The path register (#7977 step 8).
    "SubexpBegin",
    "SubexpEnd",
    "PathBegin",
    "PathEnd",
    "IndexOpt",
    "IsType",
];

/// Programs that between them compile to every instruction, with jq's outputs.
const INSTRUCTION_ROWS: &[(&str, &[&str])] = &[
    // `map(f) | length` over an input that may be a node, as a fold: `Count` (#8377).
    (
        "def r($n): if $n <= 0 then . else r($n - 1) end; [1,2,3] as $a | $a | map(., .) | length",
        &["6"],
    ),
    // `type == "<lit>"` / `type != "<lit>"` directly: `IsType` (#8643).
    (
        r#"def f: if type == "array" then .[] | f else . end; [[1, [2, 3], 4] | f] | length, ([1, "a", null] | map(type != "number"))"#,
        &["4", "[false,true,true]"],
    ),
    // `map(f) | add`, `.[k]` (`k > 0`) and `.[-n]` (`2 <= n <= 64`) as folds: `FoldAdd`,
    // `FoldNth`, `FoldLastNth`, `LoadLastNth` (#8571).
    (
        "def r($n): if $n <= 0 then . else r($n - 1) end; [1,2,3] | map(. + 1) | add",
        &["9"],
    ),
    (
        "def r($n): if $n <= 0 then . else r($n - 1) end; [10,20,30] | map(. + 1) | .[1]",
        &["21"],
    ),
    (
        "def r($n): if $n <= 0 then . else r($n - 1) end; [10,20,30,40] | map(. + 1) | .[-2]",
        &["31"],
    ),
    // A program that reads a jq position extension (#8611 Decision D2-b) runs `Ext` directly on
    // the call machine and `Own` at value-root boundaries (e.g. `try ... catch`).
    (
        r#"def r($n): if $n <= 0 then . else r($n - 1) end; {"a":1} | (.a | key), (try error(1) catch (r(1) | path))"#,
        &[r#""a""#, "[]"],
    ),
    // Every type filter over every kind of value, natively: `Kinds` (#7946's review).
    (
        r#"def r($n): if $n <= 0 then . else r($n - 1) end; [null, true, false, 1, 1.5, nan, "a", [], {}, [1], {"a":null}] | r(1) | [.[] | nulls], [.[] | values], [.[] | booleans], [.[] | numbers], [.[] | strings], [.[] | arrays], [.[] | objects], [.[] | iterables], [.[] | scalars]"#,
        &[
            "[null]",
            r#"[true,false,1,1.5,null,"a",[],{},[1],{"a":null}]"#,
            "[true,false]",
            "[1,1.5,null]",
            r#"["a"]"#,
            "[[],[1]]",
            r#"[{},{"a":null}]"#,
            r#"[[],{},[1],{"a":null}]"#,
            r#"[null,true,false,1,1.5,null,"a"]"#,
        ],
    ),
    // `..` and `recurse` over a value, natively: `Descend` (#7946's review); an early stop, and
    // `path(..)`, which tracks the register and so runs the prelude's walk.
    (
        r#"def r($n): if $n <= 0 then . else r($n - 1) end; [{"a":[1,{"b":null}],"c":"x"}, [], {}, 2] | r(1) | [..], [recurse], first(..), [limit(3; ..)], [path(..)], [.. | numbers], ([..] | length), (null | [..]), ([[[1]]] | [.. | length])"#,
        &[
            r#"[[{"a":[1,{"b":null}],"c":"x"},[],{},2],{"a":[1,{"b":null}],"c":"x"},[1,{"b":null}],1,{"b":null},null,"x",[],{},2]"#,
            r#"[[{"a":[1,{"b":null}],"c":"x"},[],{},2],{"a":[1,{"b":null}],"c":"x"},[1,{"b":null}],1,{"b":null},null,"x",[],{},2]"#,
            r#"[{"a":[1,{"b":null}],"c":"x"},[],{},2]"#,
            r#"[[{"a":[1,{"b":null}],"c":"x"},[],{},2],{"a":[1,{"b":null}],"c":"x"},[1,{"b":null}]]"#,
            r#"[[],[0],[0,"a"],[0,"a",0],[0,"a",1],[0,"a",1,"b"],[0,"c"],[1],[2],[3]]"#,
            "[1,2]",
            "10",
            "[null]",
            "[1,1,1,1]",
        ],
    ),
    // The type filters under a path expression, where each keeps the path.
    (
        r#"def r($n): if $n <= 0 then . else r($n - 1) end; [{"a":[1,"x",null]}] | r(1) | [paths(numbers)], [path(.. | strings)], [path(..|nulls)], (.[0].a[] |= (numbers |= . + 1))"#,
        &[
            r#"[[0,"a",0]]"#,
            r#"[[0,"a",1]]"#,
            r#"[[0,"a",2]]"#,
            r#"[{"a":[2,"x",null]}]"#,
        ],
    ),
    // `|=` compiled in place (#8248, #8358): `ChainWalk` walks a static chain's paths lazily.
    (
        r#"def r($n): if $n <= 0 then . else r($n - 1) end; {"a":[1,2]} | .a[] |= r(1) + 1"#,
        &[r#"{"a":[2,3]}"#],
    ),
    (
        r#"def r($n): if $n <= 0 then . else r($n - 1) end; [1, [2, 3]] as [$a, [$b, $c]] | {k: 4, j: 5} as {k: $k, ("j"): $j} | r(2) | [$a, $b, $c, $k, $j]"#,
        &["[1,2,3,4,5]"],
    ),
    (
        "def f: if . > 0 then (. - 1 | f) + 1 else 0 end; [(3 | f) * 2, (3 | f) == 3, -(3 | f), ((3 | f) | not), ((3|f) > 1 and (2|f) < 1), (false or (1|f) == 1)]",
        &["[6,true,-3,false,false,true]"],
    ),
    (
        "def r($n): if $n <= 0 then . else r($n - 1) end; [r(1) | (1, 2), (if . then 3 else 4 end), empty, ([5, 6] | .[]), ({a: 7} | .[]), range(1; 3), ([1, null] | .[] | .[]?)]",
        &["[1,2,4,5,6,7,1,2]"],
    ),
    (
        "def r($n): if $n <= 0 then . else r($n - 1) end; [(null, false) // 1, (2, null) // 3, (empty // 4), (r(1) | (null // 5))]",
        &["[1,2,4,5]"],
    ),
    (
        r#"def r($n): if $n <= 0 then . else r($n - 1) end; [try error("x") catch ., try (1, error({a: 1})) catch .a, (try error("y")), (error(null)?), ([1] | try (.[] | error) catch .)]"#,
        &[r#"["x",1,1,1]"#],
    ),
    (
        "def r($n): if $n <= 0 then . else r($n - 1) end; [label $out | range(10) | ., (select(. == 2) | break $out)]",
        &["[0,1,2]"],
    ),
    (
        "def r($n): if $n <= 0 then . else r($n - 1) end; [reduce range(5) as $i (0; . + $i), foreach (1, 2, 3) as $i (0; . + $i; [$i, .])]",
        &["[10,[1,1],[2,3],[3,6]]"],
    ),
    (
        "def r($n): if $n <= 0 then . else r($n - 1) end; [[], [range(3)], [r(1) | 1, 2]]",
        &["[[],[0,1,2],[1,2]]"],
    ),
    (
        "def g($n): if $n == 0 then [0, 0, 0] else g($n - 1) | setpath([$n]; $n) end; [1, 2] as $a | ([$a] | length) as $l | [g(2), $l]",
        &["[[0,1,2],1]"],
    ),
    (
        r#"def f(g; $n): if $n <= 0 then g else f(g; $n - 1) end; def h(g): f(g | tostring; 2); [h(1), h(. + 1), "c"]"#,
        &[r#"["1","1","c"]"#],
    ),
    (
        "def r($n): if $n <= 0 then . else r($n - 1) end; [1, 2] as $a | r(1) | $a | setpath([0]; 9)",
        &["[9,2]"],
    ),
    (
        "def r($n): if $n <= 0 then . else r($n - 1) end; try setpath(1; 2) catch .",
        &[r#""Path must be specified as an array""#],
    ),
    (
        "def r($n): if $n <= 0 then . else r($n - 1) end; try (1 | .[]) catch .",
        &[r#""Cannot iterate over number (1)""#],
    ),
    (
        "def f: if . < 3 then . + 1 | f else . end; [0 | f] | [.[0] + .[0], .[0] < .[0]]",
        &["[6,false]"],
    ),
    (
        "def r($n): if $n <= 0 then . else r($n - 1) end; [[1], [[2]]] | [.[] | r(1) as [[$a]] ?// [$b] | [$a, $b]]",
        &["[[null,1],[2,null]]"],
    ),
    (
        r#"def r($n): if $n <= 0 then . else r($n - 1) end; [{a: r(1), b: 2}, "\(r(1))", ([5, 6] | .[r(0) | 0]), ([5, 6, 7] | .[r(0) | 1:]), ("ab" | ltrimstr("\(r(0) | .[0:1])"))]"#,
        &[r#"[{"a":null,"b":2},"null",5,[6,7],"b"]"#],
    ),
    // The path register (#7977 step 8): a path expression that calls, through a subexpression
    // of each kind (a binding, a condition, an operator's operands, an index's key).
    (
        r#"def r($n): if $n <= 0 then . else r($n - 1) end; {"a":{"x":1},"b":[2],"c":3} | [path(r(1) | .a, (.b | r(0) | .[0]), (if r(0) | .a then .c else .d end), (r(0) as $v | .a), .b[1 + (r(0) | 0)])]"#,
        &[r#"[["a"],["b",0],["c"],["a"],["b",1]]"#],
    ),
    (
        "def r($n): if $n <= 0 then . else r($n - 1) end; [([5, 6] | .[r(0) | 1]?), ({} | .[r(0) | 0]?)]",
        &["[6]"],
    ),
    (
        // `MatchImpl` runs in a build without the `regex` feature too, where it raises.
        r#"def r($n): if $n <= 0 then . else r($n - 1) end; "abcab" | r(1) | try test("b"; null | debug) catch true"#,
        &["true"],
    ),
    // The prelude's sort helpers and `_strindices` (#8311), over keys a closure that calls
    // computes, and `indices` of a `$` argument that calls.
    (
        r#"def r($n): if $n <= 0 then . else r($n - 1) end; [3, 1, 2] | [sort_by(r(1)), group_by(r(0) % 2), min_by(r(1)), max_by(r(1)), ("abcb" | indices(r(0) | "b"))]"#,
        &["[[1,2,3],[[2],[3,1]],1,3,[1,3]]"],
    ),
    // The input builtins over a queue no CLI seeded, as jq's `-n` over empty input (`input`
    // raises `break` there, and under `no_std`, which has no queue, its own refusal).
    (
        r#"def r($n): if $n <= 0 then . else r($n - 1) end; [r(1) | input_line_number, (try input catch "e"), inputs]"#,
        &[r#"[0,"e"]"#],
    ),
];

/// Programs written to catch an unsound move by `LoadLast` or `Kill` (#7977): forks after the
/// binding, `try`, `label`/`break`, `reduce`, `foreach`, `limit`, `first`, `//`, a closure called
/// twice, nested defs, a fork inside a callee and `$` parameters, each writing a bound array with
/// `setpath` and then reading the binding again. With jq's outputs.
const LAST_USE_ROWS: &[(&str, &[&str])] = &[
    (
        "[[1,2] as $a | ($a | setpath([0]; 9)), $a]",
        &["[[9,2],[1,2]]"],
    ),
    (
        "[[1,2] as $a | (1,2) as $i | $a | setpath([0]; $i)]",
        &["[[1,2],[2,2]]"],
    ),
    (
        "[[1,2] as $a | ($a | setpath([0]; 9)), ($a | setpath([1]; 8))]",
        &["[[9,2],[1,8]]"],
    ),
    (
        "[[1,2] as $a | try ($a | setpath([0]; 9) | error) catch $a]",
        &["[[1,2]]"],
    ),
    (
        r#"[[1,2] as $a | try (($a | setpath([0]; 9)), error("x")) catch ($a | length)]"#,
        &["[[9,2],2]"],
    ),
    (
        "[[1,2] as $a | label $out | ($a | setpath([0]; 9)), break $out, $a]",
        &["[[9,2]]"],
    ),
    (
        "[label $out | [1,2] as $a | ($a | setpath([0]; 9)), ($a | if .[0] == 1 then break $out else . end)]",
        &["[[9,2]]"],
    ),
    (
        "[1,2] as $a | reduce (0, 1) as $i ($a; setpath([$i]; $a[$i] + 10))",
        &["[11,12]"],
    ),
    (
        "reduce ([1,2] as $a | ($a | setpath([0]; 9)), $a) as $x ([]; . + [$x])",
        &["[[9,2],[1,2]]"],
    ),
    (
        "[[1,2] as $a | foreach (0, 1) as $i (0; . + 1; $a | setpath([$i]; 9))]",
        &["[[9,2],[1,9]]"],
    ),
    (
        "[[1,2] as $a | limit(2; ($a | setpath([0]; 9)), $a, $a)]",
        &["[[9,2],[1,2]]"],
    ),
    (
        "[[1,2] as $a | first(($a | setpath([0]; 9)), $a), $a]",
        &["[[9,2],[1,2]]"],
    ),
    (
        "[[1,2] as $a | (($a | setpath([0]; 9)) | select(.[0] == 1)) // $a]",
        &["[[1,2]]"],
    ),
    (
        "[[1,2] as $a | ((null, ($a | setpath([0]; 9))) // $a), $a]",
        &["[[9,2],[1,2]]"],
    ),
    (
        "def twice(f): f, f; [[1,2] as $a | twice($a | setpath([0]; 9)), $a]",
        &["[[9,2],[9,2],[1,2]]"],
    ),
    (
        "def twice(f): [f, f]; [1,2] as $a | twice($a | setpath([0]; length))",
        &["[[2,2],[2,2]]"],
    ),
    (
        "[1,2] as $a | def g: $a | setpath([0]; 9); [g, g, $a]",
        &["[[9,2],[9,2],[1,2]]"],
    ),
    (
        "def f($x): def g: $x | setpath([0]; 9); [g, $x]; f([1,2])",
        &["[[9,2],[1,2]]"],
    ),
    (
        "def gen: 1, 2; [[1,2] as $a | gen as $i | $a | setpath([0]; $i)]",
        &["[[1,2],[2,2]]"],
    ),
    (
        "def each_set($a): (0, 1) as $i | $a | setpath([$i]; 9); [each_set([1,2])]",
        &["[[9,2],[1,9]]"],
    ),
    (
        "def f($a): ($a | setpath([0]; 9)), $a; [f([1,2])]",
        &["[[9,2],[1,2]]"],
    ),
    (
        "def r($a; $n): if $n == 0 then $a else r($a | setpath([$n]; $n); $n - 1) end; r([0,0,0,0]; 3)",
        &["[0,1,2,3]"],
    ),
    (
        "def r($a; $n): if $n == 0 then $a, $a else (r($a | setpath([$n]; $n); $n - 1), $a) end; [r([0,0,0]; 2)]",
        &["[[0,1,2],[0,1,2],[0,0,2],[0,0,0]]"],
    ),
    (
        "[[[1,2],3] as [$a, $b] | ($a | setpath([0]; $b)), $a]",
        &["[[3,2],[1,2]]"],
    ),
    (
        "[[1,2] as $a | if ($a | setpath([0]; 9) | .[0]) == 9 then $a else 0 end]",
        &["[[1,2]]"],
    ),
    (
        r#"[{a: [1]} as $o | ($o | setpath(["a", 0]; 9)), $o.a]"#,
        &[r#"[{"a":[9]},[1]]"#],
    ),
    (
        "[1,2] as $a | ([$a] | length), $a",
        &["1", "[1,2]"],
    ),
    (
        r#"[[1,2] as $a | try (($a | setpath([0]; 9)), error("x")) catch ., $a]"#,
        &[r#"[[9,2],"x",[1,2]]"#],
    ),
];

/// What a run printed: each output compactly, then the uncaught error's message, if any.
#[derive(Clone, Debug, PartialEq)]
struct Answer {
    outputs: Vec<String>,
    error: Option<String>,
}

/// Parse and resolve `filter` as the CLI hands it over.
fn program(filter: &str) -> Expr {
    super::super::compile(filter).unwrap_or_else(|e| panic!("{filter}: {e}"))
}

/// Run `filter` on `null` on the machine, as `run_program` does with the switch on.
fn machine(filter: &str) -> Answer {
    machine_within(SHIPPED, filter)
}

/// [`machine`] within `limits`.
fn machine_within(limits: Limits, filter: &str) -> Answer {
    machine_compiled(limits, filter, true).unwrap_or_else(|e| panic!("{filter}: {e}"))
}

/// [`machine_within`], with last-use moves (`moves`) or without them; `Err` when the machine
/// declines.
fn machine_compiled(limits: Limits, filter: &str, moves: bool) -> Result<Answer, String> {
    machine_built(
        limits,
        filter,
        Build {
            moves,
            ..Build::SHIPPED
        },
    )
}

/// What a test turns off of the compiler and the machine, to check that it changes no answer.
#[derive(Clone, Copy, Debug)]
struct Build {
    /// Last-use moves ([`compile::compile_built`]).
    moves: bool,
    /// Tail jumps ([`compile::compile_built`]).
    jumps: bool,
    /// Dropping dead fork points ([`Vm::drop_dead_forks`]).
    drops: bool,
    /// Leaves that collect the generators they hold ([`compile::compile_built`]); without them
    /// step 1's rule, under which the machine runs every `.[]` and `range` itself.
    leaves: bool,
    /// Growths let through on the last sample of the memory ([`Vm::fits_last_sample`]).
    skips: bool,
}

impl Build {
    const SHIPPED: Self = Self {
        moves: true,
        jumps: true,
        drops: true,
        leaves: true,
        skips: true,
    };

    /// Step 1's leaves: the machine's own code for every `[...]`, `reduce`, `.[]` and `range`,
    /// which the tests of moves and of instructions read.
    const NARROW: Self = Self {
        leaves: false,
        ..Self::SHIPPED
    };
}

/// [`machine_compiled`] of the machine `build` says.
fn machine_built(limits: Limits, filter: &str, build: Build) -> Result<Answer, String> {
    let program = program(filter);
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile_built(&it, &program, build.moves, build.jumps, build.leaves)?;
        let mut input = OwnedValue::Null;
        it.prepare(&program, &mut input);
        let mut outputs = Vec::new();
        let result = if code.extensions {
            let mut vm = Vm::<DocVal>::new(&it, &code, limits);
            vm.drops = build.drops;
            vm.skips = build.skips;
            vm.exec(DocVal::Owned(input), &mut |v| {
                outputs.push(v.owned_value().to_json_jq_preserve());
                true
            })
        } else {
            let mut vm = Vm::new(&it, &code, limits);
            vm.drops = build.drops;
            vm.skips = build.skips;
            vm.exec(input, &mut |v| {
                outputs.push(v.to_json_jq_preserve());
                true
            })
        };
        let error = match result {
            Ok(()) => None,
            Err(raise) => match Interp::outcome(raise) {
                Outcome::Done => None,
                Outcome::Error(error) => Some(match error.payload() {
                    OwnedValue::String(s) => s.as_str().to_string(),
                    other => other.to_json_jq_preserve(),
                }),
                other => panic!("{filter}: {other:?}"),
            },
        };
        Ok(Answer { outputs, error })
    })
}

/// The instructions `filter`'s own functions compile to, by name: the main program, its `def`s
/// and closure arguments, not the prelude bodies it calls.
fn own_instructions(filter: &str) -> BTreeSet<&'static str> {
    own_instructions_built(filter, Build::SHIPPED)
}

/// [`own_instructions`] of the build `build` says.
fn own_instructions_built(filter: &str, build: Build) -> BTreeSet<&'static str> {
    let program = program(filter);
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile_built(&it, &program, build.moves, build.jumps, build.leaves)
            .unwrap_or_else(|e| panic!("{filter}: {e}"));
        let mut entries: Vec<usize> = code.funcs.iter().map(|f| f.entry).collect();
        entries.sort_unstable();
        let mut own = BTreeSet::new();
        for (i, func) in code.funcs.iter().enumerate() {
            if code.prelude_funcs.contains(&(i as u32)) {
                continue;
            }
            let end = entries
                .iter()
                .copied()
                .find(|&e| e > func.entry)
                .unwrap_or(code.insns.len());
            own.extend(code.insns[func.entry..end].iter().map(compile::insn_name));
        }
        own
    })
}

/// Whether the machine declines `filter`.
fn declines(filter: &str) -> bool {
    let program = program(filter);
    with_prelude(|prelude| compile::compile(&Interp::new(prelude), &program).is_err())
}

fn ok(outputs: &[&str]) -> Answer {
    Answer {
        outputs: outputs.iter().map(|s| String::from(*s)).collect(),
        error: None,
    }
}

#[test]
fn every_instruction_runs_as_jq_7977() {
    EXECUTED.with(|seen| seen.borrow_mut().clear());
    for (filter, want) in INSTRUCTION_ROWS {
        assert_eq!(machine(filter), ok(want), "{filter}");
        assert_eq!(
            machine_built(SHIPPED, filter, Build::NARROW),
            Ok(ok(want)),
            "{filter}"
        );
    }
    // `INSTRUCTIONS` is every name `compile::insn_name` can return, read from its own source:
    // a variant named there and missing here fails, as one missing from both cannot compile.
    let source = include_str!("compile.rs");
    let body = &source[source.find("fn insn_name(").expect("insn_name")..];
    let body = &body[..body.find("\n}\n").expect("its end")];
    let named: BTreeSet<&str> = body
        .lines()
        .filter_map(|line| line.split("=> \"").nth(1))
        .filter_map(|rest| rest.split('"').next())
        .collect();
    assert_eq!(
        named,
        INSTRUCTIONS.iter().copied().collect::<BTreeSet<&str>>(),
        "INSTRUCTIONS and insn_name name the same instructions"
    );
    let ran = EXECUTED.with(|seen| seen.borrow().clone());
    let all: BTreeSet<&str> = INSTRUCTIONS.iter().copied().collect();
    assert_eq!(all.len(), INSTRUCTIONS.len(), "a name listed twice");
    assert_eq!(
        ran, all,
        "the rows run every instruction (`Vm::step` counts what it runs)"
    );
}

#[test]
fn an_error_after_an_output_ends_the_run_after_the_output_7977() {
    let want = Answer {
        outputs: vec!["1".to_string()],
        error: Some("boom".to_string()),
    };
    assert_eq!(
        machine(r#"def r($n): if $n <= 0 then . else r($n - 1) end; r(2) | 1, error("boom"), 3"#),
        want
    );
}

#[test]
fn a_consumer_that_stops_stops_the_producer_7977() {
    let program = decide(&program("def nat: ., (. + 1 | nat); 0 | nat")).expect("takes");
    let outputs = with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let mut seen = Vec::new();
        let result = run(&it, &program, OwnedValue::Null, &mut |v| {
            seen.push(v.to_json_jq_preserve());
            seen.len() < 3
        });
        assert!(matches!(result, Err(Raise::Stop)), "{result:?}");
        seen
    });
    assert_eq!(outputs, ["0", "1", "2"]);
}

#[test]
fn last_reads_move_only_where_no_fork_point_can_read_again_7977() {
    let mut moves = 0;
    for (filter, want) in LAST_USE_ROWS {
        assert_eq!(machine(filter), ok(want), "{filter}");
        assert_eq!(
            machine_built(SHIPPED, filter, Build::NARROW),
            Ok(ok(want)),
            "{filter}"
        );
        let insns = own_instructions_built(filter, Build::NARROW);
        if insns.contains("LoadLast") || insns.contains("Kill") {
            moves += 1;
        }
    }
    // The rows that read the binding inside a nested `def` are excluded from the analysis; the
    // others must reach a move, or they test nothing.
    assert_eq!(
        moves,
        LAST_USE_ROWS.len() - 2,
        "rows whose own code compiles to a LoadLast or a Kill"
    );
}

/// A name bound twice in one pattern is the first store that runs (#7977 review): the last
/// element of an array pattern, the first entry of an object pattern, as in jq and on the shipped
/// route.
#[test]
fn a_name_bound_twice_in_a_pattern_is_its_first_store_7977() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, want) in [
        ("[1,2] as [$a, $a] | $a", "2"),
        ("[1,2,3] as [$a, $a, $a] | $a", "3"),
        (r#"{"a":1,"b":2} as {a: $x, b: $x} | $x"#, "1"),
        ("[[1,2],3] as [[$a, $a], $a] | $a", "3"),
        ("[1,[2,3]] as [$a, [$a, $a]] | $a", "3"),
        (r#"{"a":1,"b":[2]} as {a: $x, b: [$x]} | $x"#, "1"),
        (r#"[{"a":1},2] as [{a: $x}, $x] | $x"#, "2"),
        (r#"{"a":1,"b":2} as {$a, b: $a} | $a"#, "1"),
        ("reduce ([1,2],[3,4]) as [$a, $a] (0; . + $a)", "6"),
        ("[foreach ([1,2],[3,4]) as [$a, $a] (0; . + $a)]", "[2,6]"),
        (
            r#"[foreach ({"a":1,"b":2}) as {a: $x, b: $x} (0; . + $x)]"#,
            "[1]",
        ),
    ] {
        assert_eq!(machine(&format!("{R}{filter}")), ok(&[want]), "{filter}");
    }
}

/// A key expression in an object pattern sees the scope outside the pattern, not the pattern's
/// own variables, as in jq (#7977 re-review); with no outer binding the machine declines the
/// program, and the shipped route reports jq's compile error.
#[test]
fn a_pattern_key_sees_only_the_scope_outside_the_pattern_7977() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, want) in [
        (
            r#""z" as $x | {"a":"b","b":"c","z":9} as {a: $x, ($x): $y} | [$x, $y]"#,
            r#"["b",9]"#,
        ),
        (
            r#""z" as $x | {"x":1,"z":9} as {$x, ($x): $y} | [$x,$y]"#,
            "[1,9]",
        ),
        (
            r#""z" as $x | reduce ({"a":"b","z":1},{"a":"c","z":2}) as {a: $x, ($x): $y} (0; . + $y)"#,
            "3",
        ),
        (
            r#""z" as $x | [foreach ({"a":"b","z":1}) as {a: $x, ($x): $y} (0; . + $y)]"#,
            "[1]",
        ),
        (
            r#""z" as $x | {"a":{"k":"b"},"z":5} as {a: {k: $x}, ($x): $y} | [$x,$y]"#,
            r#"["b",5]"#,
        ),
    ] {
        assert_eq!(machine(&format!("{R}{filter}")), ok(&[want]), "{filter}");
    }
    let unbound = r#"def r: if false then r else . end; {"a":"b"} as {a: $x, ($x): $y} | $y"#;
    let program = parse(unbound).expect("parses");
    assert!(
        with_prelude(|prelude| compile::compile(&Interp::new(prelude), &program).is_err()),
        "declines {unbound}"
    );
}

/// `?//` is jq's `DESTRUCTURE_ALT` (#7977 step 7): an error raised after an alternative binds,
/// in its pattern, the body or downstream of it, retries the next one; a `break`, the one
/// `first` and `limit` end with included, and one a `try` wrapped; the last alternative's error
/// propagates. Every variable of every alternative is one slot, `null` first and set back to
/// `null` as a backtrack passes an earlier alternative's store (`STOREVN`): a name stored twice
/// is its last store, a key sees the shared slot, and a fold's state written before
/// the error stays written. With jq 1.7.1's outputs, on every build of the machine.
#[test]
fn an_error_after_a_destructure_alternative_retries_the_next_7977() {
    const R: &str = "def r: if false then r else . end; ";
    fn err(outputs: &[&str], error: &str) -> Answer {
        Answer {
            error: Some(error.to_string()),
            ..ok(outputs)
        }
    }
    let rows: &[(&str, Answer)] = &[
        ("first([1] as [$a] ?// $a | $a)", ok(&["1", "[1]"])),
        ("limit(1; [1] as [$a] ?// $a | $a)", ok(&["1", "[1]"])),
        (
            "label $f | [1] as [$a] ?// $a | $a, break $f",
            ok(&["1", "[1]"]),
        ),
        (
            r#"(try ([1] as [$a] ?// $a | $a) catch "c") | if . == 1 then error("e") else . end"#,
            ok(&["[1]"]),
        ),
        (
            r#"def f: [1] as [$a] ?// $a | $a; [f | if . == 1 then error("e") else . end]"#,
            ok(&["[[1]]"]),
        ),
        (
            r#"[[3]] | .[] as [$a] ?// $b | if $a != null then error("err: \($a)") else {$a,$b} end"#,
            ok(&[r#"{"a":null,"b":[3]}"#]),
        ),
        (
            r#"[[1,2]] | .[] as [$a,$b] ?// [$c] | [$a,$b,$c] | if .[2]==null then error("x") else . end"#,
            ok(&["[null,null,1]"]),
        ),
        (
            "[[1,2],[3]] | .[] as [$a,$b] ?// [$c] | [$a,$b,$c]",
            ok(&["[1,2,null]", "[3,null,null]"]),
        ),
        (
            r#"[[1] as [$a] ?// [$b] ?// $c | [$a,$b,$c] | if .[0] != null or .[1] != null then error("r") else . end]"#,
            ok(&["[[null,null,[1]]]"]),
        ),
        (r#"[1] as [$a] ?// $a | $a | error("z")"#, err(&[], "z")),
        (
            "2 as [$a] ?// {$a} | $a",
            err(&[], r#"Cannot index number with string "a""#),
        ),
        ("[1] as [$a] ?// $a | ($a, $a)", ok(&["1", "1"])),
        (
            "[[1] as [$a] ?// $a | $a | if . == 1 then empty else . end]",
            ok(&["[]"]),
        ),
        (
            r#"[1] as [$a] ?// $a | try error("in") catch $a"#,
            ok(&["1"]),
        ),
        (
            r#"[1] as [$a] ?// $a | ([2] as [$b] ?// $b | [$a,$b]) | if .[1] == 2 then error("i") elif .[0] == 1 then error("o") else . end"#,
            ok(&["[[1],[2]]"]),
        ),
        // The shared slots, which a key reads rather than the outer binding of its name (the
        // front end refuses a key naming the pattern's own variable with no outer one, where jq
        // reads the slot).
        (
            r#""o" as $x | {"a":"b","b":2} as {a: $x, ($x): $y} ?// $x | [$x,$y]"#,
            ok(&[r#"["b",2]"#]),
        ),
        ("[1,2] as [$a,$a] ?// $a | $a", ok(&["1"])),
        (r#"{"a":1,"b":2} as {a: $x, b: $x} ?// $x | $x"#, ok(&["2"])),
        (
            r#""z" as $x | {"a":"b","b":2,"z":3} as {($x): $y, a: $x} ?// $x | [$x,$y]"#,
            ok(&[r#"[{"a":"b","b":2,"z":3},null]"#]),
        ),
        (
            r#"{"a":1} as {("a","b"): $x} ?// $x | [$x] | if .[0]==null then error("q") else . end"#,
            ok(&["[1]", r#"[{"a":1}]"#]),
        ),
        // An earlier alternative's stores are set back to `null` as a backtrack passes them, so a
        // key generator resumed reads `null`; the last alternative's are not.
        (
            r#""o" as $y | {"a":1,"b":2} as {(("a","b") | if $y == null then . else "zz" end): $x, b: $y} ?// $x | [$x,$y]"#,
            ok(&["[1,2]", "[2,2]"]),
        ),
        (
            r#""o" as $y | {"a":1,"b":2} as [$q] ?// {(("a","b") | if $y == null then . else "zz" end): $x, b: $y} | [$x,$y]"#,
            ok(&["[1,2]", "[null,2]"]),
        ),
        // A last read in the body copies while an alternative can still run it again.
        (
            "[[1,2] as [$a] ?// $a | ($a | setpath([0]; 9)), $a]",
            ok(&["[[9,2],[1,2]]"]),
        ),
        // `reduce` and `foreach`: the state is a slot, which `LOADVN` empties and the update's
        // `STOREV` writes, and a retry restores neither.
        (
            "reduce ([1],[[2]]) as [$a] ?// $a (0; . + ($a|if type==\"number\" then . else 100 end))",
            ok(&["101"]),
        ),
        (
            r#"reduce (1,[2]) as [$a] ?// $a (0; if $a == null then error("n") else . + 1 end)"#,
            ok(&["2"]),
        ),
        (
            r#"reduce ([1]) as [$a] ?// $a (0; if $a == 1 then error("x") else . end)"#,
            ok(&["null"]),
        ),
        (
            r#"reduce ([1],[3]) as [$a] ?// $a (5; .+1, .+10 | if $a == 1 and . > 10 then error("x") else . end)"#,
            ok(&["26"]),
        ),
        (
            "[foreach (1,[2]) as [$a] ?// $a (0; . + 1; [$a, .])]",
            ok(&["[[1,1],[2,2]]"]),
        ),
        (
            r#"[foreach ([1],[3]) as [$a] ?// $a (5; if $a == 1 then error("x") else [.,$a] end; .)]"#,
            ok(&["[[null,[1]],[[null,[1]],3]]"]),
        ),
        (
            r#"[foreach ([1],[3]) as [$a] ?// $a (5; .+1, .+10; if $a == 1 then error("x") else [.,$a] end)]"#,
            ok(&["[[7,[1]],[16,[1]],[17,3],[26,3]]"]),
        ),
    ];
    for (filter, want) in rows {
        let filter = format!("{R}{filter}");
        assert_eq!(&machine(&filter), want, "{filter}");
        for build in [
            Build::NARROW,
            Build {
                moves: false,
                ..Build::SHIPPED
            },
            Build {
                drops: false,
                ..Build::SHIPPED
            },
        ] {
            assert_eq!(
                machine_built(SHIPPED, &filter, build).as_ref(),
                Ok(want),
                "{filter} ({build:?})"
            );
        }
    }
}

/// The router takes a recursive program holding a `?//`, in a binding, a `reduce` or a
/// `foreach` (#7977 step 7), and a leaf never holds one: an error raised after the leaf's output
/// could not retry it there.
#[test]
fn the_router_takes_a_destructure_alternative_7977() {
    for filter in [
        "def f($n): if $n == 0 then [1] as [$x] ?// $x | $x else f($n - 1) end; f(2)",
        "def f($n): if $n == 0 then reduce ([1], 2) as [$x] ?// $x (0; . + $x) else f($n - 1) end; f(2)",
        "def f($n): if $n == 0 then [foreach ([1], 2) as [$x] ?// $x (0; . + $x)] else f($n - 1) end; f(2)",
        "def f: first([1] as [$a] ?// $a | $a); def g($n): if $n == 0 then f else g($n - 1) end; g(3)",
    ] {
        assert!(!declines(filter), "declines {filter}");
        assert!(decide(&program(filter)).is_some(), "takes {filter}");
        let insns = own_instructions(filter);
        assert!(
            insns.contains("DestructureAlt") && insns.contains("StoreN"),
            "{filter}: {insns:?}"
        );
    }
}

/// #8213: a jq-mode `?//` chain in one of whose patterns a computed key reads a variable the chain
/// binds sends the program to the machine, recursive `def` or not, since jq gives the chain's
/// variables one slot that the keys read and only the machine has it. A key that reads another
/// variable, a chain with no computed key and a lone pattern keep their route; so does yq mode,
/// whose lexer rejects `?//`.
#[test]
fn the_router_takes_a_key_reading_the_alternation_slot_8213() {
    let reads = [
        // #8213's rows: an outer binding of the name, a key generator, no outer binding.
        r#""z" as $x | {"a":"b","b":2,"z":3} as {($x): $y, a: $x} ?// $x | [$x,$y]"#,
        r#""o" as $y | {"a":1,"b":2} as [$q] ?// {(("a","b") | if $y == null then . else "zz" end): $x, b: $y} | [$x,$y]"#,
        r#"{"a":"b","b":2} as {($x): $y, a: $x} ?// $x | [$x,$y]"#,
        r#""o" as $x | {"a":"b","b":2} as {a: $x, ($x): $v} ?// $z | [$x,$v,$z]"#,
        // `reduce` and `foreach`, an interpolated key, a `{$name}` binding, a key deep in a
        // later alternative, a nested key and a third alternative.
        r#"reduce {"a":"b"} as {a: $x, ($x): $v} ?// $z (0; $v)"#,
        r#"foreach {"a":"b"} as [$z] ?// {a: $x, ($x): $v} (0; $v)"#,
        r#"{"a":"b"} as {a: $x, "\($x)": $v} ?// $z | $v"#,
        r#"{"a":"b"} as [$v] ?// {$a, ($a): $v} | $v"#,
        r#"{"a":"b"} as [$x] ?// {b: [{(($x | tostring)): $v}]} | $v"#,
        r#"{"a":"b"} as [$v] ?// [$w] ?// {c: {($v): $x}} | $x"#,
    ];
    for filter in reads {
        let expr = program(filter);
        assert!(reads_alternation_slot(&expr), "reads the slot: {filter}");
        assert!(wanted(&expr, EvalTag::Jq), "wanted: {filter}");
        assert!(decide(&expr).is_some(), "takes {filter}");
        assert!(!wanted(&expr, EvalTag::Yq), "yq mode: {filter}");
    }
    let keeps = [
        // A plain `?//`, and one whose key reads a variable the chain does not bind.
        "[[1], 2] | [.[] as [$x] ?// $x | $x]",
        r#""a" as $k | {a: 1} as {($k): $v} ?// [$v] | $v"#,
        // A key reading the chain's name is in the body, not in a pattern.
        r#"{"a":"b"} as {a: $x} ?// $x | {($x): 1}"#,
        // A lone pattern, whose keys read the enclosing scope.
        r#""a" as $k | {a: 1} as {($k): $v} | $v"#,
        r#"reduce {a: 1} as {("a"): $v} (0; $v)"#,
        // A `?//` chain inside a key of a lone pattern reads its own slot, not the lone pattern's.
        r#""a" as $k | {a: 1} as {(1 as [$k] ?// $j | "a"): $v} | $v"#,
    ];
    for filter in keeps {
        let expr = program(filter);
        assert!(!reads_alternation_slot(&expr), "keeps its route: {filter}");
        assert!(decide(&expr).is_none(), "declines {filter}");
    }
}

/// #8309: `gen_destructure_alt` rewrites every `STOREV` in the block of a pattern but the last of
/// a `?//` chain to `STOREVN`, a store a backtrack undoes by setting the variable back to `null`,
/// the `found` flag of a `//`, a `reduce`'s accumulator and a `foreach`'s state in a computed key
/// among them. Such a key answers as jq 1.7.1's fork handling makes of it (every output is of
/// `/usr/bin/jq -nc`), and one parsed as a closure (an operand, an interpolation part, a call's
/// argument) or in the last alternative does not.
#[test]
fn a_fork_in_a_key_before_the_last_alternative_stores_as_storevn_8309() {
    const O: &str = r#"{"a":1,"b":2} as "#;
    let rows: &[(&str, &[&str])] = &[
        (r#"{(("b" // "a")): $v} ?// [$v] | $v"#, &["2", "1"]),
        (
            r#"{(("b","a") // "z"): $v} ?// [$v] | $v"#,
            &["2", "1", "null"],
        ),
        (
            r#"{(foreach ("b","a") as $k (""; $k; .)): $v} ?// [$v] | $v"#,
            &["2", "1"],
        ),
        (
            r#"{(foreach ("a","b") as $k ("z"; $k; $k)): $v} ?// [$v] | $v"#,
            &["1", "2"],
        ),
        (
            r#"{(("b" // "a")): $v} ?// {(("a" // "b")): $v} ?// [$v] | $v"#,
            &["2", "1"],
        ),
        (
            r#"{(def f: 1; ("b" // "a")): $v} ?// [$v] | $v"#,
            &["2", "1"],
        ),
        (
            r#"{(({} | .k += ("b" // "a") | .k)): $v} ?// [$v] | $v"#,
            &["2", "1"],
        ),
        (
            r#"{((null | . //= ("b" // "a"))): $v} ?// [$v] | $v"#,
            &["2", "1"],
        ),
        (
            r#"{((["a","b"] | sort_by(.) | .[1] // "a")): $v} ?// [$v] | $v"#,
            &["2", "1"],
        ),
        (
            r#"{(({} | .k = ("b" // "a") | .k)): $v} ?// [$v] | $v"#,
            &["2"],
        ),
        (r#"{((null // "a")): $v} ?// [$v] | $v"#, &["1"]),
        (
            r#"{(({"x":1} as {x: $p} ?// [$p] | ("b" // "a"))): $v} ?// [$v] | $v"#,
            &["2", "1"],
        ),
        (r#"[$v] ?// {(("b" // "a")): $v} | $v"#, &["2"]),
        (r#"{(("b" // "a")): $v} | $v"#, &["2"]),
        (r#"{(first("b","a")): $v} ?// [$v] | $v"#, &["2"]),
        (r#"{((last("b" // "a"))): $v} ?// [$v] | $v"#, &["2"]),
        (r#"{(("b" // "a") + ""): $v} ?// [$v] | $v"#, &["2"]),
        (r#"{("\(("b" // "a"))"): $v} ?// [$v] | $v"#, &["2"]),
        (
            r#"{(if ("b" // "a") == "b" then "a" else "b" end): $v} ?// [$v] | $v"#,
            &["1"],
        ),
    ];
    let mut wrong = Vec::new();
    for (body, want) in rows {
        let filter = format!("{O}{body}");
        let got = machine(&filter);
        if got.error.is_some() || got.outputs != *want {
            wrong.push(format!("{filter}: want {want:?}, got {got:?}"));
        }
    }
    // A `reduce` ends in `null`, which the last alternative's `.[0]` cannot index with either.
    let filter = format!(r#"{O}{{(reduce ("a","b") as $k (""; $k)): $v}} ?// [$v] | $v"#);
    let got = machine(&filter);
    if got.error.as_deref() != Some("Cannot index object with number") || !got.outputs.is_empty() {
        wrong.push(format!(
            "{filter}: want the last alternative's error, got {got:?}"
        ));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// #8309: the router takes a chain with a `//`, `reduce` or `foreach` in a computed key of a
/// pattern but the last, in jq mode, and keeps the neighbours on their route.
#[test]
fn the_router_takes_a_fork_in_an_alternative_key_8309() {
    let takes = [
        r#"{"a":1,"b":2} as {(("b" // "a")): $v} ?// [$v] | $v"#,
        r#"{"a":1,"b":2} as {(reduce ("a","b") as $k (""; $k)): $v} ?// [$v] | $v"#,
        r#"{"a":1,"b":2} as {(foreach ("b","a") as $k (""; $k; .)): $v} ?// [$v] | $v"#,
        r#"{"a":1,"b":2} as {(("b" // "a")): $v} ?// {b: $v} ?// [$v] | $v"#,
        r#"reduce {"a":1} as {(("a" // "b")): $v} ?// [$v] (0; $v)"#,
    ];
    for filter in takes {
        let expr = program(filter);
        assert!(reads_alternation_slot(&expr), "takes: {filter}");
        assert!(wanted(&expr, EvalTag::Jq), "wanted: {filter}");
        assert!(decide(&expr).is_some(), "decides: {filter}");
        assert!(!wanted(&expr, EvalTag::Yq), "yq mode: {filter}");
    }
    let keeps = [
        // The last alternative, a lone pattern, and a `//` outside the keys.
        r#"{"a":1,"b":2} as [$v] ?// {(("b" // "a")): $v} | $v"#,
        r#"{"a":1,"b":2} as {(("b" // "a")): $v} | $v"#,
        r#"{"a":1,"b":2} as {b: $v} ?// [$v] | ($v // 0)"#,
        r#"({"a":1,"b":2} | .b // .a) as {a: $v} ?// [$v] | $v"#,
    ];
    for filter in keeps {
        let expr = program(filter);
        assert!(!reads_alternation_slot(&expr), "keeps its route: {filter}");
        assert!(decide(&expr).is_none(), "declines {filter}");
    }
}

/// The jq 1.7.1 builtins the machine's compiler declines, each called under a recursive `def`
/// with `.` for every argument, and again with a call of the `def` for every argument (#8213,
/// #8311): a program that reaches one keeps the shipped route, so a `?//` chain whose keys read
/// its own variables keeps the shipped answer there. The list is what the compiler answers for
/// every name of `resolve::JQ_BUILTIN_ROSTER`, not written by hand. Since #8311 it is empty, the
/// last nine (`sort_by`, `group_by`, `unique`, `unique_by`, `max_by`, `min_by`, `indices`,
/// `index`, `rindex`) taken as native leaves or through [`compile::Insn::Hook`]; a builtin that
/// joins it again needs `docs/compliance/jq/limitations.md` and ADR-0032 to name it.
#[test]
fn the_builtins_the_compiler_declines_8213() {
    const DECLINED: &[&str] = &[];
    let mut declined = Vec::new();
    for &(name, arity) in super::super::super::resolve::JQ_BUILTIN_ROSTER {
        if name.starts_with('_') {
            continue;
        }
        for arg in [".", "r"] {
            let call = if arity == 0 {
                name.to_string()
            } else {
                format!("{name}({})", vec![arg; arity].join("; "))
            };
            let filter = format!("def r: if false then r else . end; r | {call}");
            let Ok(expr) = super::super::compile(&filter) else {
                continue;
            };
            if decide(&expr).is_none() {
                declined.push(format!("{name}/{arity} ({arg})"));
            }
        }
    }
    assert_eq!(declined, DECLINED, "the builtins the compiler declines");
}

/// #8313: the compiler compiles a program's `def` only once a call reaches it, as jq compiles only
/// the definitions a binding references. The loader leaves a body nothing calls behind whose
/// calls name nothing: a forwarding stub to a linked module's def that the link run dropped,
/// because no body the program reaches names it (`def g: <NUL>link:<id>::g;`). Compiling it
/// declined the whole program (`no definition of <NUL>link:2::g/0`). A def reached only from an
/// uncalled one is not compiled either. (A reached call nothing defines never gets here: the
/// resolver rejects the program, as jq does.)
#[test]
fn a_def_no_call_reaches_is_not_compiled_8313() {
    for (filter, want) in [
        (
            "def unused: no_such_def; def r($n): if $n == 0 then 0 else r($n - 1) end; r(3)",
            "0",
        ),
        (
            "def a: no_such_def; def b: a; def c: 1; def f(g): g; \
             def r: if false then r else f(c) end; r",
            "1",
        ),
        (
            "def r: if false then r else def u: no_such_def; 2 end; r",
            "2",
        ),
    ] {
        assert!(!declines(filter), "{filter}");
        assert_eq!(machine(filter), ok(&[want]), "{filter}");
    }
}

/// #8311: a sort builtin, or `indices`, `index` or `rindex`, whose argument holds nothing only the
/// machine runs is one native leaf, as the shipped route runs it, but for `sort_by` and
/// `group_by`, which answer every element of their input: their keys (`map([f])`) are one leaf and
/// the helper one [`compile::Insn::Hook`], unless the stages after them answer at most once and
/// hold nothing only the machine runs, which join them in one native leaf (a sort chain). One
/// whose argument calls a `def` or has an effect runs
/// its prelude body, the helper there a `Hook` over the keys the machine computed, and a program
/// that can see jq's label numbers runs no native leaf (#8248). Each pair is whether the code holds
/// a native leaf, and whether it holds a `Hook`.
#[test]
fn the_sort_builtins_run_as_native_leaves_or_through_the_hook_8311() {
    const R: &str = "def r: if false then r else . end; r | ";
    let shape = |filter: &str| {
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(filter)).expect("compiles");
            (
                code.leaves.iter().any(|leaf| leaf.native),
                code.insns
                    .iter()
                    .any(|insn| matches!(insn, compile::Insn::Hook(_))),
            )
        })
    };
    for (filter, want) in [
        ("[3, 1] | sort_by(.)", (false, true)),
        ("[3, 1] | group_by(. % 2)", (false, true)),
        // A sort chain: the stages after the sort that answer at most once go into its leaf.
        ("[3, 1] | sort_by(.) | .[0]", (true, false)),
        ("[3, 1] | group_by(.) | length", (true, false)),
        ("[3, 1] | sort_by(.) | .[0] | r", (false, true)),
        ("[3, 1] | sort_by(.) | .[]", (false, true)),
        // Keys that are no leaf (`select` is the prelude's): the builtin is one native leaf.
        ("[3, 1] | sort_by(select(. > 1))", (true, false)),
        ("[3, 1] | unique", (true, false)),
        ("[3, 1] | unique_by(-.)", (true, false)),
        ("[3, 1] | [min_by(.), max_by(.)]", (true, false)),
        (
            r#""ab" | [indices("b"), index("b"), rindex("b")]"#,
            (true, false),
        ),
        (r#""ab" | [indices("a", "b")]"#, (true, false)),
        ("[3, 1] | sort_by(r)", (false, true)),
        ("[3, 1] | sort_by(debug)", (false, true)),
        ("[3, 1] | group_by(r)", (false, true)),
        ("[3, 1] | unique_by(r)", (false, true)),
        ("[3, 1] | min_by(r)", (false, true)),
        ("[3, 1] | max_by(stderr)", (false, true)),
        // The parser binds a `$` argument that can answer more than once (`G as $v | B($v)`,
        // #7474), so the call runs on the machine and `indices($v)` is a native leaf.
        (r#""ab" | indices(r | "b")"#, (true, false)),
        (r#""ab" | indices("a", "b")"#, (true, false)),
        (r#""ab" | indices("b" | debug)"#, (false, true)),
        // `rindex($i)` is `indices($i) | .[-1:][0]`: its argument runs on the machine, and the
        // prelude body's `indices($i)` is a native leaf.
        (r#""ab" | rindex("b" | debug)"#, (true, false)),
        ("label $f | [3, 1] | sort_by(.)", (false, true)),
        (r#"label $f | "ab" | rindex("b")"#, (false, true)),
    ] {
        let filter = format!("{R}{filter}");
        assert!(decide(&program(&filter)).is_some(), "takes {filter}");
        assert_eq!(shape(&filter), want, "{filter}");
    }
}

/// #8299: a sort or selection helper computes its keys over its input's value, not over the
/// document's node: the input is promoted ([`compile::Insn::Own`]) before the keys read it, as the
/// helper promotes it whole afterwards, where reading the keys through the index and then
/// promoting the same nodes cost 38% more instructions over a document. `indices` reads a string,
/// not a collection, and promotes nothing first.
#[test]
fn a_hook_promotes_its_input_before_its_keys_8299() {
    const R: &str = "def r: if false then r else . end; r | ";
    // A program over a value holds no `Own` of its own (`r` is the machine's, not an extension's).
    let owns = |filter: &str| {
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(filter)).expect("compiles");
            let hooks = code
                .insns
                .iter()
                .any(|insn| matches!(insn, compile::Insn::Hook(_)));
            let owns = code
                .insns
                .iter()
                .any(|insn| matches!(insn, compile::Insn::Own));
            (hooks, owns)
        })
    };
    for filter in [
        "[3, 1] | sort_by(r)",
        "[3, 1] | group_by(r)",
        "[3, 1] | unique_by(r)",
        "[3, 1] | min_by(r)",
        "[3, 1] | max_by(r)",
    ] {
        assert_eq!(owns(&format!("{R}{filter}")), (true, true), "{filter}");
    }
    assert_eq!(
        owns(&format!(r#"{R}"ab" | indices("b" | debug)"#)),
        (true, false),
        "indices"
    );
    assert_eq!(owns(&format!("{R}[3, 1] | r")), (false, false), "no hook");
}

/// Whether `filter`'s code holds a native leaf, and whether it compiles a regex builtin's prelude
/// body ([`the_router_takes_the_regex_builtins_7977`]).
fn regex_code(filter: &str) -> (bool, bool) {
    const REGEX_BODIES: [&str; 8] = [
        "_sp_test",
        "_sp_match",
        "_sp_capture",
        "_sp_scan",
        "_sp_splits",
        "_sp_split",
        "_sp_sub",
        "_sp_gsub",
    ];
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program(filter)).expect("compiles");
        (
            code.leaves.iter().any(|leaf| leaf.native),
            code.funcs.iter().any(|f| REGEX_BODIES.contains(&&*f.name)),
        )
    })
}

/// #7977 step 7: the regex builtins route, two ways. A builtin whose arguments a leaf may hold is
/// one native leaf, which the existing evaluator runs as the shipped route does
/// (`compile::native_regex`). One with an argument the machine must run runs its prelude body,
/// which reaches `_match_impl`, the C function the machine runs as [`compile::Insn::MatchImpl`],
/// and `sub/3` is `MACHINE_PRELUDE`'s spelling, without jq's assignments. Each row is written
/// with `{r}` empty, the native way, which compiles no regex body of the prelude, and as
/// ` | first(r)`, a call: the parser binds a pattern's or flags' call ahead of the builtin as a
/// variable (`bind_value_args`), where it is a native leaf again, and leaves `sub`'s replacement
/// in place, where it runs the prelude body. Both answer as jq does. Three more rows hold what
/// the parser leaves in place and the machine must run (a `debug` in the flags, which answers
/// once, and a call in a replacement), which compiles the body (and inside it a `match` over the
/// body's own values is a native leaf again). A program's own call of `_sp_hook_match_impl` is
/// jq's `not defined`, never the hook.
#[test]
fn the_router_takes_the_regex_builtins_7977() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, want) in [
        (
            r#""aAb" | [test("a"{r}), test("B"; "i"{r}), test(["x", "g"]{r})]"#,
            &["[true,true,false]"][..],
        ),
        (r#""a1b22" | [match("\\d+"{r}; "g") | .offset]"#, &["[1,3]"]),
        (
            r#""xyz" | capture("(?<a>x)(?<b>q)?"{r})"#,
            &[r#"{"a":"x","b":null}"#],
        ),
        (
            r#""foo bar" | [scan("\\w+"{r})], [splits(" "{r})], split("o+"; null{r})"#,
            &[r#"["foo","bar"]"#, r#"["foo","bar"]"#, r#"["f"," bar"]"#],
        ),
        (
            r#""abab" | [gsub("(?<x>b)"; "<\(.x)>", "-"{r})], sub("a"; "A"{r})"#,
            &[r#"["a<b>a<b>","a-a-"]"#, r#""Abab""#],
        ),
        (
            r#""ab" | [test(("a", "c"); ("", "x"){r})]"#,
            &["[true,false,true,false]"],
        ),
        (
            r#"[try ("x" | test("("{r})) catch ., try (1 | test("a"{r})) catch ., try ("a" | test("a"; "z"{r})) catch .]"#,
            &[
                r#"["Regex failure: end pattern with unmatched parenthesis","number (1) cannot be matched, as it is not a string","z is not a valid modifier string"]"#,
            ],
        ),
        (
            r#""a,b" | first(splits(","{r})), [limit(1; scan("[ab]"{r}))]"#,
            &[r#""a""#, r#"["a"]"#],
        ),
        (
            r#""abc" | sub("(?<x>b)"; .x + .x{r}), [sub("b"; "x", "y"; "g"{r})]"#,
            &[r#""abbc""#, r#"["axc","ayc"]"#],
        ),
    ] {
        for (call, native) in [("", true), (" | first(r)", false)] {
            let filter = format!("{R}{}", filter.replace("{r}", call));
            assert!(!declines(&filter), "declines {filter}");
            assert!(decide(&program(&filter)).is_some(), "takes {filter}");
            // Without the `regex` feature every regex builtin raises.
            if cfg!(feature = "regex") {
                assert_eq!(machine(&filter), ok(want), "{filter}");
            }
            if native {
                assert_eq!(regex_code(&filter), (true, false), "{filter}");
            }
        }
    }
    // An argument the machine runs: the builtin's prelude body, with `_match_impl` in it.
    for filter in [
        r#""aAb" | test("B"; "i" | debug)"#,
        r#""abab" | gsub("b"; "-" | first(r))"#,
        r#""abab" | [splits("b"; null | debug)]"#,
    ] {
        let filter = format!("{R}{filter}");
        assert!(decide(&program(&filter)).is_some(), "takes {filter}");
        assert!(regex_code(&filter).1, "{filter}");
    }
    // `[R]` of such a builtin is collected inside the one native leaf.
    let filter = format!(r#"{R}"a,b" | [splits(",")], [scan("[ab]")]"#);
    if cfg!(feature = "regex") {
        assert_eq!(machine(&filter), ok(&[r#"["a","b"]"#, r#"["a","b"]"#]));
    }
    let collected = with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program(&filter)).expect("compiles");
        code.leaves
            .iter()
            .filter(|leaf| leaf.native && matches!(leaf.expr, Expr::Array(_)))
            .count()
    });
    assert_eq!(collected, 2, "{filter}");
    // Rejected before any route is decided.
    assert!(super::super::compile(&format!(r#"{R}_sp_hook_match_impl("a"; null; true)"#)).is_err());
}

/// #8232: a call in `sub`'s replacement runs the machine's `_sp_sub`, whose per-match work is
/// native: one helper makes the capture objects, one checks each match's replacements, one
/// splices the answer, and no `setpath` runs per match (the fold it replaced ran several
/// instructions and two `SetPath`s over values it cloned, per match). The helpers answer
/// as jq's definition does over the values the prelude body hands them.
#[test]
fn sub_with_a_call_in_its_replacement_splices_natively_8232() {
    const R: &str = "def r: if false then r else . end; ";
    let filter = format!(r#"{R}"abab" | gsub("(?<x>b)"; .x | r)"#);
    let counts = with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program(&filter)).expect("compiles");
        let hooks = |want: Hook| {
            code.insns
                .iter()
                .filter(|insn| matches!(insn, Insn::Hook(hook) if *hook == want))
                .count()
        };
        (
            hooks(Hook::SubCaps),
            hooks(Hook::SubOk),
            hooks(Hook::SubGap),
            hooks(Hook::SubSplice),
            code.insns
                .iter()
                .filter(|insn| matches!(insn, Insn::SetPath))
                .count(),
        )
    });
    assert_eq!(counts, (1, 1, 1, 1, 0), "{filter}");
    if cfg!(feature = "regex") {
        assert_eq!(machine(&filter), ok(&[r#""abab""#]), "{filter}");
    }
}

/// `range`'s first output has the shipped route's representation, so `range(0; 1) | -.` is `-0`
/// as in jq (#7977 review).
#[test]
fn ranges_first_output_negates_as_jqs_7977() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, want) in [
        ("range(0;1) | -.", &["-0"][..]),
        ("[range(0;3;1) | -.]", &["[-0,-1,-2]"]),
        ("[range(0;2) | [., -.]]", &["[[0,-0],[1,-1]]"]),
        ("range(0.0;2)", &["0.0", "1"]),
        ("[range(1.0;3)]", &["[1.0,2]"]),
        // `range/3`'s `$from` when it is not a constant (#7977 re-review).
        ("0 as $x | [range($x; 2; 1) | -.]", &["[-0,-1]"]),
        ("[0 | range(.;3;1) | -.]", &["[-0,-1,-2]"]),
        ("[range((0,1);3;1) | -.]", &["[-0,-1,-2,-1,-2]"]),
        ("def g($n): [range($n; 2; 1) | -.]; g(0)", &["[-0,-1]"]),
    ] {
        assert_eq!(machine(&format!("{R}{filter}")), ok(want), "{filter}");
    }
}

/// A leaf runs to its end before its first output is used, so one that can answer more than once
/// may not hold `debug` or `stderr` (#7977 review): the effect of a later output would fire past
/// a consumer that stops, and before the consumer saw the earlier one. The machine declined an
/// object constructor, a string interpolation or an index holding such a subtree until step 7,
/// which runs them as jq's code, each operand on the machine one output at a time, so the effect
/// fires where jq's does (`tests/jq_cli/i7977_step7_call_args.rs` pins the order of the effects'
/// writes against jq); `debug` alone, which answers once, is still a leaf.
#[test]
fn a_side_effect_never_runs_inside_a_leaf_that_answers_twice_7977() {
    for (filter, want) in [
        (
            "def f($n): if $n == 0 then {a: ((1,2) | debug)} else f($n - 1) end; first(f(2))",
            &[r#"{"a":1}"#][..],
        ),
        (
            "def r: if false then r else . end; first({a: (1, (2|debug))})",
            &[r#"{"a":1}"#],
        ),
        (
            r#"def r: if false then r else . end; "\((1,2)|stderr)""#,
            &[r#""1""#, r#""2""#],
        ),
        (
            "def r: if false then r else . end; [5,6] | .[((0,1)|debug)]",
            &["5", "6"],
        ),
        // `halt_error/1` writes its message when it runs (#7977 re-review).
        (
            r#"def r: if false then r else . end; first({a: (1, ("bye\n" | halt_error(1)))})"#,
            &[r#"{"a":1}"#],
        ),
        (
            r#"def r: if false then r else . end; first("\(1, ("bye\n" | halt_error(1)))")"#,
            &[r#""1""#],
        ),
    ] {
        assert_eq!(machine(filter), ok(want), "{filter}");
        let own = own_instructions(filter);
        assert!(
            own.contains("Insert") || own.contains("Store") || own.contains("Index"),
            "{filter}: {own:?}"
        );
    }
    // `?` and unary `-` over such a subtree compile natively instead, outputs one at a time.
    for filter in [
        "def r: if false then r else . end; [((1,2)|debug)?]",
        "def r: if false then r else . end; -((1,2)|debug)",
        "def r: if false then r else . end; 1 | debug | . + 1",
        "def r: if false then r else . end; (1 | debug), (2 | stderr)",
        "def r: if false then r else . end; {a: (1, 2)}",
    ] {
        assert!(!declines(filter), "takes {filter}");
    }
}

/// #7803's memo: `$q4 | setpath([$n]; $ans)` writes the array `$q4` holds, which is its last read,
/// so the write is in place. jq itself copies there (it loads `$q4` with `LOADV`) and is quadratic
/// in N; the shipped evaluators copy at every level.
#[test]
fn the_7803_memo_copies_its_array_at_most_twice_7977() {
    let filter = "def Q: def Q(n): n as $n | (if . == null then [1, 1, 1] else . end) as $q | if $q[$n] != null then $q else $q | Q($n - 1) as $q1 | $q1 | Q($n - 2) as $q2 | $q2 | Q($n - $q2[$n - 1]) as $q3 | $q3 | Q($n - $q3[$n - 2]) as $q4 | ($q4[$n - $q4[$n - 1]] + $q4[$n - $q4[$n - 2]]) as $ans | $q4 | setpath([$n]; $ans) end; . as $n | null | Q($n) | .[$n]; 3200 | Q";
    let (answer, recorded) = crate::jq::share_stats::measure(|| machine(filter));
    assert_eq!(answer, ok(&["1500"]));
    let copies: u64 = recorded.iter().map(|(_, n)| n).sum();
    assert!(copies <= 2, "forced copies: {recorded:?}");
    // The count is not vacuous: a write while a fork point holds the binding does copy.
    let ((), recorded) = crate::jq::share_stats::measure(|| {
        machine("[[1,2] as $a | ($a | setpath([0]; 9)), $a]");
    });
    assert_eq!(
        recorded.iter().map(|(_, n)| n).sum::<u64>(),
        1,
        "{recorded:?}"
    );
}

/// The copy-on-write points `filter` forces on the machine, in all.
fn copies(filter: &str) -> (Answer, u64) {
    let (answer, recorded) = crate::jq::share_stats::measure(|| machine(filter));
    (answer, recorded.iter().map(|(_, n)| n).sum())
}

/// #8085: a fold over a generator the machine runs (here a recursive `def`) adds to its state in
/// place, as jq's `f_plus` does once `LOADVN` has left the state the only reference, and so does
/// a recursion that hands its state down. Before, the operator borrowed its left operand
/// (`combine`), so every step copied the whole state, 1,000 copies here and a quadratic run.
#[test]
fn a_fold_over_a_machine_generator_adds_to_its_state_in_place_8085() {
    let defs = "def f: if . < 1000 then ., (. + 1 | f) else empty end; def g: if false then g else . end; ";
    for (fold, want) in [
        ("reduce (0 | f) as $x ([]; . + [$x]) | length", "1000"),
        (
            "reduce (0 | f) as $x ([]; if $x % 2 == 0 then . + [$x] else . end) | length",
            "500",
        ),
        (
            "reduce (0 | f) as $x ({}; . + {($x | tostring): $x}) | length",
            "1000",
        ),
        (r#"reduce (0 | f) as $x (""; . + "ab") | length"#, "2000"),
        ("reduce (0 | f) as $x ([]; . + [$x | g]) | length", "1000"),
        (
            "reduce (0 | f) as $x ([]; . + [$x | g] + [$x]) | length",
            "2000",
        ),
        (
            "[foreach (0 | f) as $x ([]; . + [$x]; length)] | length",
            "1000",
        ),
        (
            "def b($n): if $n < 1000 then . + [$n] | b($n + 1) else . end; [] | b(0) | length",
            "1000",
        ),
    ] {
        let filter = format!("{defs}{fold}");
        let (answer, copies) = copies(&filter);
        assert_eq!(answer, ok(&[want]), "{fold}");
        assert!(copies <= 2, "{fold}: {copies} forced copies");
    }
    // Not vacuous: a state another value still holds is copied at every step, as in jq. Here `[...]`
    // collects every `foreach` output, each of which is the state.
    let filter = format!("{defs}[foreach (0 | f) as $x ([]; . + [$x])] | length");
    let (answer, copies) = copies(&filter);
    assert_eq!(answer, ok(&["1000"]));
    assert!(copies >= 999, "{copies} forced copies");
}

/// #8085: a `+` that adds to its left operand in place answers as `combine` does: every output of
/// a generator operand in order, the earlier ones copies (a fork point still reaches the left
/// operand), an operand of another kind raising `combine`'s error after the outputs before it,
/// and an error the operand raises after its outputs (jq 1.7.1's answers, captured from
/// `/usr/bin/jq` with `jq -nc`). Each input is one a call built, so that no other value shares it.
#[test]
fn an_in_place_add_answers_as_the_generic_add_8085() {
    fn err(error: &str) -> Answer {
        Answer {
            outputs: Vec::new(),
            error: Some(error.to_string()),
        }
    }
    let defs = "def r: if false then r else . end; def a: if false then a else [.] end; \
                def o: if false then o else {a: .} end; def s: if false then s else tostring end; ";
    for (filter, want) in [
        (
            "[1 | a | . + ([2], [3], null, [])]",
            ok(&["[[1,2],[1,3],[1],[1]]"]),
        ),
        (
            r#"[1 | a | try (. + ([2], [3], error("e")) | r) catch .]"#,
            ok(&[r#"[[1,2],[1,3],"e"]"#]),
        ),
        (
            "[1 | a | try (. + ([2], 3, [4]) | r) catch .]",
            ok(&[r#"[[1,2],"array ([1]) and number (3) cannot be added"]"#]),
        ),
        (
            "[1 | o | . + ({b: 2}, {a: 3}, {})]",
            ok(&[r#"[{"a":1,"b":2},{"a":3},{"a":1}]"#]),
        ),
        (
            r#"[1 | s | . + ("y", null, "z")]"#,
            ok(&[r#"["1y","1","1z"]"#]),
        ),
        (
            r#"[1 | a | if (true, false) then . + [2] else . + ["n"] end]"#,
            ok(&[r#"[[1,2],[1,"n"]]"#]),
        ),
        ("1 | a | [., (. + [2] | r)]", ok(&["[[1],[1,2]]"])),
        (
            "1 | o | . + [1]",
            err(r#"object ({"a":1}) and array ([1]) cannot be added"#),
        ),
        (
            "1 | s | . + {}",
            err(r#"string ("1") and object ({}) cannot be added"#),
        ),
        // A left operand a variable or a closure parameter still holds is left as it was.
        (
            "1 | a | . as $s | [. + [1], $s, . + [2], $s]",
            ok(&["[[1,1],[1],[1,2],[1]]"]),
        ),
        (
            "def p(f): [(f | . + [1]), f]; 1 | a | p(r)",
            ok(&["[[1,1],[1]]"]),
        ),
        (
            "def q($v): [$v + [1], $v]; 1 | a | q(.)",
            ok(&["[[1,1],[1]]"]),
        ),
        (
            "1 | o | . as $s | [. + {a: 9}, $s]",
            ok(&[r#"[{"a":9},{"a":1}]"#]),
        ),
        (
            r#""ab" | s | . as $s | [. + "c", $s]"#,
            ok(&[r#"["abc","ab"]"#]),
        ),
    ] {
        assert_eq!(machine(&format!("{defs}{filter}")), want, "{filter}");
    }
    // The last output is the input added to in place. The one before it is `combine`'s, which
    // copies its left operand and the right one it consumes: 2 copies, where both outputs were
    // `combine`'s before, 4.
    let (answer, forked) = copies(&format!("{defs}[1 | a | . + ([2], [3])]"));
    assert_eq!(answer, ok(&["[[1,2],[1,3]]"]));
    assert_eq!(forked, 2);
    // A left operand a slot still holds goes to `combine`, which copies it and the constant right
    // operand it consumes; the same `+` at the variable's last read, where no fork point can read
    // the slot again, moves it out and adds to it in place.
    let (answer, held) = copies(&format!("{defs}1 | a | . as $s | [$s + [1], $s]"));
    assert_eq!(answer, ok(&["[[1,1],[1]]"]));
    let (answer, last) = copies(&format!("{defs}1 | a | . as $s | $s + [1]"));
    assert_eq!(answer, ok(&["[1,1]"]));
    assert_eq!((held, last), (2, 0));
}

/// The router's first reason: a recursive `def` (#7977). The second, a `?//` chain whose key
/// reads the chain's slot, is [`the_router_takes_a_key_reading_the_alternation_slot_8213`]'s; none
/// of the programs this declines has one.
#[test]
fn the_router_takes_recursive_programs_and_declines_the_rest_7977() {
    for filter in [
        "def f($n): if $n == 0 then 0 else f($n - 1) + 1 end; f(10)",
        "def f: if . > 0 then (. - 1 | f), . else . end; [5 | f]",
        "def nat: ., (. + 1 | nat); first(0 | nat | select(. > 5))",
        // `last`, since #7977 step 7.
        "def f($n): if $n == 0 then 1, 2 else f($n - 1) end; last(f(3))",
        // A call in `sub`'s replacement, since #7977 step 7's regex builtins.
        r#"def f($n): if $n == 0 then "b" else f($n - 1) end; "a" | sub("a"; f(2))"#,
        // The input builtins, since #7977 step 7.
        "def f($n): if $n == 0 then input else f($n - 1) end; f(2)",
        "def r: (input | ., r)? // empty; [r]",
        "def f($n): if $n == 0 then [inputs, input_line_number] else f($n - 1) end; f(2)",
        // A path form and an assignment, since #7977 step 8.
        "def d($n): if $n == 0 then .a else d($n - 1) end; {a: 1} | path(d(3))",
        "def f($n): if $n == 0 then . else f($n - 1) end; {a: 1} | .a |= f(2)",
        // A prelude body reaching a C helper with a closure argument, since #8311.
        "def d($n): if $n == 0 then . else d($n - 1) end; [3, 1, 2] | sort_by(d(3))",
    ] {
        assert!(decide(&program(filter)).is_some(), "takes {filter}");
    }
    for filter in [
        // No recursive def.
        "def k(f): f * 2; [1, 2] | map(k(.))",
        "[range(10)] | add",
        // No recursive def, and no key of a `?//` chain reads the chain's variables (#8213).
        "[[1], 2] | [.[] as [$x] ?// $x | $x]",
        r#""a" as $k | {a: 1} as {($k): $v} ?// [$v] | $v"#,
    ] {
        assert!(decide(&program(filter)).is_none(), "declines {filter}");
    }
}

/// #7977 step 7: the machine runs `last(f)` itself, as jq 1.8.2's `gen_last_1`, which `succinctly
/// jq` follows (#7518): 1.7.1's `reduce f as $item (null; $item)`, except that an `f` with no
/// output answers nothing rather than the seed `null`. Each row was captured from jq 1.8.2
/// (`/opt/homebrew/bin/jq -nc`); 1.7.1 answers the same but where it marks the seed. A call-free
/// `last` is a leaf, which `Interp::eval` runs; step 1's narrow leaves compile it natively, and
/// both builds answer each row.
#[test]
fn last_runs_on_the_machine_as_jq_does_7977() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, want, error) in [
        ("[last(range(5))]", &["[4]"][..], None),
        // 1.7.1: `[null]`, `[null,0,1]`, `[null]` and `1`.
        ("[last(empty)]", &["[]"], None),
        ("[range(3) | last(range(.))]", &["[0,1]"], None),
        (
            "def f($n): if $n == 0 then empty else f($n - 1) end; [last(f(3))]",
            &["[]"],
            None,
        ),
        ("reduce last(empty) as $x (0; . + 1)", &["0"], None),
        // An error after an output still raises, and stops the fold.
        (r#"[last(1, error("x"))?]"#, &["[]"], None),
        (r#"try last(1, error("x")) catch ."#, &[r#""x""#], None),
        (r#"last(1, error("x"), 2)"#, &[], Some("x")),
        ("[label $o | last(1, break $o)]", &["[]"], None),
        (
            "def f($n): if $n == 0 then 1, 2 else f($n - 1) end; last(f(3))",
            &["2"],
            None,
        ),
        // A recursive call inside `last`, first and last of its operands.
        (
            "def f: if . < 3 then last(. + 1 | f, 10) else . end; 0 | f",
            &["10"],
            None,
        ),
        (
            "def f: if . < 3 then last(10, (. + 1 | f)) else . end; 0 | f",
            &["3"],
            None,
        ),
        (
            "def t($n): if $n <= 0 then 1 else last(t($n - 1) + t($n - 1)) end; t(10)",
            &["1024"],
            None,
        ),
        // One output, so a consumer around it sees one, and a binding inside it is still read
        // after it (the fork point keeps `$a`'s array, so `setpath` writes a copy).
        ("[limit(3; last(range(5)), 7)]", &["[4,7]"], None),
        ("[first(last(range(3)), 9)]", &["[2]"], None),
        ("last(last(1, 2), last(3, 4))", &["4"], None),
        (
            "[last(range(3)) as $x | $x, last(empty, $x)]",
            &["[2,2]"],
            None,
        ),
        (
            "[foreach (1, 2) as $x (0; last(. + $x, empty))]",
            &["[1,3]"],
            None,
        ),
        (
            "[[1,2] as $a | last($a | setpath([0]; 9)), $a]",
            &["[[9,2],[1,2]]"],
            None,
        ),
        (
            "[1,2] as $a | [last($a | setpath([0]; 9), $a)]",
            &["[[1,2]]"],
            None,
        ),
    ] {
        let filter = format!("{R}{filter}");
        assert!(!declines(&filter), "takes {filter}");
        let want = Answer {
            error: error.map(String::from),
            ..ok(want)
        };
        for build in [Build::SHIPPED, Build::NARROW] {
            assert_eq!(
                machine_built(SHIPPED, &filter, build),
                Ok(want.clone()),
                "{filter} ({build:?})"
            );
        }
    }
    // A call-free `last` is one leaf; one around a call is the machine's own code.
    let leaf = own_instructions(&format!("{R}[last(range(5))]"));
    assert!(!leaf.contains("JumpIfSet"), "{leaf:?}");
    let native = own_instructions_built(&format!("{R}[last(range(5))]"), Build::NARROW);
    assert!(native.contains("JumpIfSet"), "{native:?}");
    let around_a_call =
        own_instructions("def f($n): if $n == 0 then 1, 2 else f($n - 1) end; last(f(3))");
    assert!(around_a_call.contains("JumpIfSet"), "{around_a_call:?}");
}

/// #7977 step 7: the router takes a recursive call inside an object constructor (a value or a
/// computed key), a string interpolation (with a format or without), an index, a slice (and
/// their `?` forms) and a C builtin's argument, a constructed one included, which the parser
/// leaves in place (`contains([f])`).
#[test]
fn the_router_takes_calls_inside_constructors_interpolations_indexes_and_builtin_args_7977() {
    const F: &str = "def f($n): if $n == 0 then 1 else f($n - 1) end; ";
    for filter in [
        "{a: f(2)}",
        "{(f(2) | tostring): 1}",
        "{a: 1, b: {c: [f(2)]}}",
        r#""\(f(2))""#,
        r#"@base64 "x\(f(2))y""#,
        "[1, 2] | .[f(2)]",
        "[1, 2] | .[f(2)]?",
        "[1, 2, 3] | .[f(2):]",
        "[1, 2, 3] | .[:f(2)]?",
        "[1] | contains([f(2)])",
        r#""1a" | ltrimstr("\(f(2))")"#,
        "pow(f(2); 2)",
        "error({m: f(2)})",
    ] {
        let filter = format!("{F}{filter}");
        assert!(!declines(&filter), "declines {filter}");
        assert!(decide(&program(&filter)).is_some(), "takes {filter}");
    }
}

/// A row of [`the_input_builtins_run_on_the_machine_as_jq_reads_7977`]: the filter, how many
/// documents come before the parse error (`None`: no error), and jq's outputs and error.
#[cfg(feature = "std")]
type InputRow<'a> = (&'a str, Option<usize>, &'a [&'a str], Option<&'a str>);

/// Seed this thread's input queue, as the CLI does before a run: `docs`, each an integer document
/// and the 1-based line it ends on, and a parse error with `message` after the first `fault` of
/// them, if any.
#[cfg(feature = "std")]
fn seed_inputs(docs: &[(i64, u32)], fault: Option<(usize, &str)>) {
    let documents = docs
        .iter()
        .map(|&(v, line)| (OwnedValue::Int(v), 0, line))
        .collect();
    let errors = fault
        .into_iter()
        .map(|(at, message)| (at, EvalError::new(message), (0, 0)))
        .collect();
    super::super::super::eval::seed_remaining_inputs_with_errors(documents, None, errors);
}

/// #7977 step 7: `input`, `inputs` and `input_line_number` run on the machine, through the reads
/// the shipped evaluators make. `inputs` reads one document each time it is resumed, so a consumer
/// that stops leaves the rest to later reads, and a read is made where jq makes it: in a tree
/// recursion, `[a, b]` runs `a` first and `a + b` runs `b` first. Each row was captured from
/// `/usr/bin/jq` 1.7.1 with `-nc` over `1` to `5`, one per line, or over `1\n2\n[3`, whose parse
/// error jq reports after the two documents. Both the shipped and the narrow leaf builds answer
/// each row. `no_std` has no queue to seed.
#[cfg(feature = "std")]
#[test]
fn the_input_builtins_run_on_the_machine_as_jq_reads_7977() {
    const R: &str = "def r: if false then r else . end; ";
    const FAULT: &str = "Unfinished JSON term at EOF at line 3, column 2";
    let five: Vec<(i64, u32)> = (1..=5).map(|i| (i, i as u32)).collect();
    let rows: &[InputRow<'_>] = &[
        ("def r: (input | ., r)? // empty; [r]", None, &["[1,2,3,4,5]"], None),
        (
            "def loop: input as $x | if $x == 3 then [] else [$x] + loop end; loop, input",
            None,
            &["[1,2]", "4"],
            None,
        ),
        // A consumer that stops leaves the rest of the queue.
        ("first(inputs), input", None, &["1", "2"], None),
        ("[limit(2; inputs)], input", None, &["[1,2]", "3"], None),
        (
            "[label $o | inputs | if . == 2 then break $o else . end], input",
            None,
            &["[1]", "3"],
            None,
        ),
        (
            "first(inputs | select(. > 2)), [inputs]",
            None,
            &["3", "[4,5]"],
            None,
        ),
        (
            "def f($n): if $n == 0 then [inputs] else f($n - 1) end; f(3)",
            None,
            &["[1,2,3,4,5]"],
            None,
        ),
        (
            "def f: (input | [., input_line_number], f)?; [f]",
            None,
            &["[[1,1],[2,2],[3,3],[4,4],[5,5]]"],
            None,
        ),
        ("input_line_number, input, input_line_number", None, &["0", "1", "1"], None),
        // The end of the queue is jq's `break` error for `input`, the end of `inputs`.
        ("def f: input_line_number, (input | f); [f]", None, &[], Some("break")),
        ("[inputs], (try input catch .)", None, &["[1,2,3,4,5]", r#""break""#], None),
        // jq's order of evaluation decides which read comes first.
        (
            "def t($n): if $n <= 0 then input else [t($n-1), t($n-1)] end; t(2)",
            None,
            &["[[1,2],[3,4]]"],
            None,
        ),
        ("{(input | tostring): input}", None, &[r#"{"1":2}"#], None),
        // A parse error is raised where it is read, once, and `inputs` re-raises it.
        ("def f: (input | ., f); f", Some(2), &["1", "2"], Some(FAULT)),
        ("[inputs]", Some(2), &[], Some(FAULT)),
        ("first(inputs), [inputs]", Some(2), &["1"], Some(FAULT)),
        (
            "(try inputs catch \"c\"), input",
            Some(2),
            &["1", "2", r#""c""#],
            Some("break"),
        ),
        (
            "[., (try input catch .), (try input catch .), (try input catch .), (try input catch .)]",
            Some(2),
            &[r#"[null,1,2,"Unfinished JSON term at EOF at line 3, column 2","break"]"#],
            None,
        ),
    ];
    for &(filter, fault, want, error) in rows {
        let filter = format!("{R}{filter}");
        assert!(!declines(&filter), "takes {filter}");
        let want = Answer {
            error: error.map(String::from),
            ..ok(want)
        };
        for build in [Build::SHIPPED, Build::NARROW] {
            let docs = if fault.is_some() {
                &five[..2]
            } else {
                &five[..]
            };
            seed_inputs(docs, fault.map(|at| (at, FAULT)));
            assert_eq!(
                machine_built(SHIPPED, &filter, build),
                Ok(want.clone()),
                "{filter} ({build:?})"
            );
        }
    }
    seed_inputs(&[], None);
    // The builtins are the machine's own instructions, never a leaf's.
    let code = own_instructions(&format!("{R}[input, input_line_number], first(inputs)"));
    for insn in ["Input", "Inputs", "InputLineNumber"] {
        assert!(code.contains(insn), "{insn}: {code:?}");
    }
}

/// #8315: an unpinned call compiles the program once. [`route`] hands the code it decided to the
/// same call's [`machine_for`] (`path_mode::JUST_DECIDED`), which takes it out; nothing is kept
/// for a later call, so the next one compiles afresh, a program the router did not just decide is
/// compiled for itself, and a route that declines leaves nothing behind.
#[cfg(feature = "std")]
#[test]
fn an_unpinned_call_compiles_its_program_once_8315() {
    let left = || super::super::JUST_DECIDED.with(|slot| slot.borrow().is_some());
    let taken = program("def f($n): if $n == 0 then 0 else f($n - 1) end; f(1)");
    assert!(matches!(route(&taken), Route::Interpreter));
    assert!(left(), "the route leaves its code for the run");
    let code = machine_for(&taken).expect("taken");
    assert!(!left(), "the run takes it out");
    let again = machine_for(&taken).expect("taken");
    assert!(!Rc::ptr_eq(&code, &again), "a later call compiles afresh");
    // The code is only ever its own program's.
    let other = program("def g($n): if $n == 0 then 1 else g($n - 1) end; g(1)");
    assert!(matches!(route(&other), Route::Interpreter));
    assert!(machine_for(&taken).is_some());
    assert!(!left(), "another program's code is dropped, not handed on");
    // Declined: by the router's rule (a `def` that does not recurse), and with no `def` at all.
    assert!(matches!(route(&taken), Route::Interpreter));
    for declined in ["def inc: . + 1; [1, 2] | map(inc)", "[1, 2] | map(. + 1)"] {
        assert!(
            matches!(route(&program(declined)), Route::Shipped),
            "{declined}"
        );
        assert!(!left(), "{declined}: nothing left behind");
    }
}

/// #8315: code left in the slot by a call whose run never asked for it (an error between its
/// route and its run, say) is never handed to a later program, even one at the same address, and
/// even when the machine is switched on between that program's route and its run: every unpinned
/// route empties the slot first, whatever it decides.
#[cfg(feature = "std")]
#[test]
fn stale_handed_code_is_never_taken_by_a_later_program_8315() {
    let left = || super::super::JUST_DECIDED.with(|slot| slot.borrow().is_some());
    let taken = program("def f($n): if $n == 0 then 0 else f($n - 1) end; f(1)");
    let later = program(". as [$a] | $a");
    // What a call whose run never came would leave, keyed by the later program's address, as if
    // that program had been built where the earlier one was freed.
    let stale = machine_for(&taken).expect("taken");
    super::super::JUST_DECIDED.with(|slot| {
        *slot.borrow_mut() = Some((core::ptr::addr_of!(later) as usize, stale));
    });
    super::super::HANDED.with(|handed| handed.set(true));
    {
        let _off = machine_off_here();
        let _ = route(&later);
    }
    assert!(!left(), "the route emptied the slot, with the machine off");
    assert!(
        machine_for(&later).is_none(),
        "the later program is given no code of another's"
    );
}

/// #8315: an entry's scope empties the slot when the entry returns, so code a route left for a run
/// the entry never reached is not held after the call.
#[cfg(feature = "std")]
#[test]
fn an_entrys_scope_drops_code_its_run_never_took_8315() {
    let left = || super::super::JUST_DECIDED.with(|slot| slot.borrow().is_some());
    let taken = program("def f($n): if $n == 0 then 0 else f($n - 1) end; f(1)");
    {
        let _scope = super::super::handed_scope();
        assert!(matches!(route(&taken), Route::Interpreter));
        assert!(left(), "the route leaves its code for the run");
    }
    assert!(!left(), "the scope dropped it");
}

/// #7977 step 5: a pinned program is decided and compiled once, as its route is pinned, and every
/// document of the run runs that code; the pin frees it. A program that is not pinned is decided
/// per call, and a pinned program the machine declined is not decided again. `no_std` pins
/// nothing.
#[cfg(feature = "std")]
#[test]
fn a_pinned_program_keeps_its_code_for_the_run_7977() {
    let taken = program("def f($n): if $n == 0 then 0 else f($n - 1) + 1 end; f(10)");
    let pin = super::super::pin(&taken, &Route::Interpreter, decide(&taken).map(Rc::new));
    assert!(matches!(route(&taken), Route::Interpreter));
    let first = machine_for(&taken).expect("pinned with its code");
    for _ in 0..3 {
        let again = machine_for(&taken).expect("pinned with its code");
        assert!(Rc::ptr_eq(&first, &again), "one compilation for the run");
    }
    // Another program is decided afresh, per call, and leaves the pin as it is.
    let other = program("def g: if . > 0 then . - 1 | g else . end; 3 | g");
    let (a, b) = (machine_for(&other), machine_for(&other));
    assert!(a.is_some() && b.is_some() && !Rc::ptr_eq(&a.unwrap(), &b.unwrap()));
    assert!(Rc::ptr_eq(
        &first,
        &machine_for(&taken).expect("still pinned")
    ));
    drop(first);
    drop(pin);
    assert!(PINNED_MACHINE.with(|machine| machine.borrow().is_none()));

    // A pinned program the machine was not given finds no code, though it would take it.
    let _pin = super::super::pin(&taken, &Route::Interpreter, None);
    assert!(machine_for(&taken).is_none());
}

/// Run `machine`, compiled code a run keeps, on `input` (an integer) within `limits`, as `run_program` runs
/// a document: its stacks are those the last document left. `stop` stops the consumer after that
/// many outputs.
fn kept_run(limits: Limits, machine: &Compiled, input: &str, stop: Option<usize>) -> Answer {
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let mut input = OwnedValue::Int(input.parse().expect("an integer"));
        it.prepare_keys(machine.hands_out_keys(), &mut input);
        let mut outputs = Vec::new();
        let result = run_within(limits, &it, machine, input, &mut |v| {
            outputs.push(v.to_json_jq_preserve());
            stop.is_none_or(|n| outputs.len() < n)
        });
        let error = match result {
            Ok(()) | Err(Raise::Stop) => None,
            Err(raise) => match Interp::outcome(raise) {
                Outcome::Error(error) => Some(match error.payload() {
                    OwnedValue::String(s) => s.as_str().to_string(),
                    other => other.to_json_jq_preserve(),
                }),
                other => panic!("{other:?}"),
            },
        };
        Answer { outputs, error }
    })
}

/// The bytes of the vectors `machine` keeps for its next document, per vector.
fn kept_bytes(machine: &Compiled) -> [usize; 5] {
    let spare = machine.spare.take();
    let bytes = [
        spare.data.capacity() * core::mem::size_of::<Block<OwnedValue>>(),
        spare.frames.capacity() * core::mem::size_of::<Block<FrameRec>>(),
        spare.slots.capacity() * core::mem::size_of::<Slot>(),
        spare.forks.capacity() * core::mem::size_of::<Fork>(),
        spare.scratch.capacity() * core::mem::size_of::<Slot>(),
    ];
    assert!(
        spare.data.is_empty()
            && spare.frames.is_empty()
            && spare.slots.is_empty()
            && spare.forks.is_empty()
            && spare.scratch.is_empty(),
        "a kept vector holds nothing of the run before"
    );
    machine.spare.set(spare);
    bytes
}

/// #7977 step 5: the stacks a document leaves are reused by the next one, emptied, and nothing
/// else carries over. Whatever the document before left (a refusal at the byte budget or the
/// loop cap, an error with fork points live, a consumer that stopped), the next answers exactly
/// as on a fresh machine, and refuses at the same bounds: the budget charges a kept vector only
/// as the run grows into it.
#[test]
fn a_document_after_a_dirty_one_answers_as_on_a_fresh_machine_7977() {
    // One program, so one machine, whose input picks the shape: `f` grows the data and frame
    // stacks, `h` the fork points (a `,` live at every level, then an error), `t` a tail loop.
    let filter = r#"def f($n): if $n == 0 then 0 else f($n - 1) + 1 end;
        def h($n): if $n == 0 then error("boom") else $n, h($n - 1) end;
        def t: if . > 0 then . - 1 | t else . end;
        if . >= 0 then f(.) elif . > -1000000 then h(-.) else -. - 1000000 | t end"#;
    let limits = small(1 << 16, 50, 1 << 20);
    let fresh = |input: &str| {
        let machine = decide(&program(filter)).expect("takes");
        kept_run(limits, &machine, input, None)
    };
    // The deepest `f` and `h` the budget answers on a fresh machine.
    let deepest = |sign: i64| {
        (1..4000)
            .take_while(|n| {
                let a = fresh(&(sign * n).to_string());
                a.error.is_none() || a.error.as_deref() == Some("boom")
            })
            .last()
            .expect("some depth fits")
    };
    let (f_depth, h_depth) = (deepest(1), deepest(-1));
    let probes = [
        f_depth.to_string(),
        (f_depth + 1).to_string(),
        String::from("3"),
        (-h_depth).to_string(),
        (-h_depth - 1).to_string(),
        String::from("-2"),
        String::from("-1000049"),
        String::from("-1000051"),
    ];
    assert_eq!(
        fresh(&probes[1]).error.as_deref(),
        Some("f/1 exceeded maximum recursion depth")
    );
    assert_eq!(
        fresh(&probes[4]).error.as_deref(),
        Some("h/1 exceeded maximum recursion depth")
    );
    for (dirty, stop, ended) in [
        // Refused at the byte budget with its data and frame stacks at their largest.
        (
            probes[1].clone(),
            None,
            Some("f/1 exceeded maximum recursion depth"),
        ),
        // Refused at the byte budget with a fork point live at every level.
        (
            probes[4].clone(),
            None,
            Some("h/1 exceeded maximum recursion depth"),
        ),
        // An error raised with fork points live.
        (String::from("-40"), None, Some("boom")),
        // A consumer that stopped with every fork point live.
        (String::from("-40"), Some(3), None),
        // Refused at the loop cap.
        (
            String::from("-1001000"),
            None,
            Some("t/0 exceeded maximum recursion depth"),
        ),
    ] {
        let machine = decide(&program(filter)).expect("takes");
        let first = kept_run(limits, &machine, &dirty, stop);
        assert_eq!(first.error.as_deref(), ended, "{dirty}");
        assert_eq!(first.outputs.len(), stop.unwrap_or(first.outputs.len()));
        // The vectors are kept, emptied.
        assert!(kept_bytes(&machine).iter().any(|&b| b > 0), "{dirty}");
        // Every document after it, on the same machine, answers as on a fresh machine, at and
        // past each bound, and the dirty document again answers as it did.
        for input in probes.iter().chain([&dirty]) {
            assert_eq!(
                kept_run(limits, &machine, input, None),
                fresh(input),
                "{input} after {dirty}"
            );
        }
    }
}

/// A document that grew its stacks near the budget leaves at most `KEEP_BYTES` of each for the
/// next one: what a run holds on to between documents stays small, and uncharged memory with it.
#[test]
fn a_kept_vector_is_cut_back_after_a_large_document_7977() {
    let machine = decide(&program(
        "def f($n): if $n == 0 then 0 else f($n - 1) + 1 end; f(.)",
    ))
    .expect("takes");
    let answer = kept_run(SHIPPED, &machine, "100000", None);
    assert_eq!(answer.outputs, ["100000"]);
    for bytes in kept_bytes(&machine) {
        assert!(bytes <= KEEP_BYTES, "{bytes}");
    }
    // A small document after it keeps what it grew, and answers.
    assert_eq!(kept_run(SHIPPED, &machine, "3", None).outputs, ["3"]);
    assert!(kept_bytes(&machine).iter().any(|&b| b > 0));
}

/// The code a run keeps answers each document as a fresh compilation does: nothing in it changes
/// as it runs (#7977 step 5), and labels keep counting across documents in the interpreter.
#[test]
fn one_compilation_answers_every_document_7977() {
    let filter = "def f($n): if $n == 0 then [label $out | 1, break $out] else f($n - 1) end; \
                  [f(. % 3)], ([.] as $a | $a | setpath([0]; 9)), [label $l | try break $l catch .]";
    let program = program(filter);
    let machine = Rc::new(decide(&program).expect("takes"));
    // The count goes on across documents of a pinned run only (#8320).
    let _pin = pin_route(&program);
    let run_on = |code: &vm::Compiled, input: i64| {
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            it.next_label.set(LabelNumbers::resume(&program));
            let mut input = OwnedValue::Int(input);
            it.prepare(&program, &mut input);
            let mut outputs = Vec::new();
            vm::run(&it, code, input, &mut |v| {
                outputs.push(v.to_json_jq_preserve());
                true
            })
            .unwrap_or_else(|_| panic!("{filter}"));
            LabelNumbers::keep(&program, it.next_label.get());
            outputs
        })
    };
    let mut kept = Vec::new();
    for input in 0..6 {
        kept.push(run_on(&machine, input));
    }
    LabelNumbers::keep(&program, 0);
    let mut fresh = Vec::new();
    for input in 0..6 {
        fresh.push(run_on(&decide(&program).expect("takes"), input));
    }
    assert_eq!(kept, fresh);
    // jq 1.7.1 over `0 1 2 3 4 5`: the label value counts on from one document to the next.
    // `no_std` keeps no count across documents (`LabelNumbers`), so there each starts at 0.
    for (input, outputs) in kept.iter().enumerate() {
        let n = if cfg!(feature = "std") {
            2 * input + 1
        } else {
            1
        };
        let label = format!(r#"[{{"__jq":{n}}}]"#);
        assert_eq!(outputs, &["[[1]]", "[9]", label.as_str()], "{input}");
    }
}

#[test]
fn the_machine_is_on_unless_a_caller_turns_it_off_8315() {
    // The process-wide flag, read without changing it: no test turns it off, so another test
    // running at the same time cannot see it move.
    assert!(switched_on());
}

#[test]
fn past_the_budget_a_call_refuses_naming_its_definition_7977() {
    let Raise::Fatal(error) = refusal("_sp_limit", 2) else {
        panic!("a refusal is fatal");
    };
    assert_eq!(error.message, "limit/2 exceeded maximum recursion depth");
}

/// One step of [`Stack`]'s property test.
#[derive(Clone, Debug)]
enum Op {
    Push,
    Pop,
    Save,
    Restore,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => Just(Op::Push),
        3 => Just(Op::Pop),
        1 => Just(Op::Save),
        1 => Just(Op::Restore),
    ]
}

proptest! {
    /// gojq's protection rule: whatever is pushed and popped after a `save`, a `restore` finds
    /// exactly the stack that was saved, so no read through a restored fork point sees a value
    /// that was moved out (a moved value leaves `null`, which this never pushes). Fork points
    /// nest, so saves are restored last first.
    #[test]
    fn a_restored_stack_holds_every_value_it_saved_7977(ops in proptest::collection::vec(op(), 0..200)) {
        let mut stack: Stack<OwnedValue> = Stack::new();
        let mut model: Vec<i64> = Vec::new();
        let mut saved: Vec<((isize, isize), Vec<i64>)> = Vec::new();
        let mut next = 1;
        for op in ops {
            match op {
                Op::Push => {
                    // An array, so a moved value and a copied one differ in storage too.
                    stack.push(OwnedValue::Array(vec![OwnedValue::Int(next)].into()));
                    model.push(next);
                    next += 1;
                }
                Op::Pop if !model.is_empty() => {
                    let want = model.pop();
                    let got = match stack.pop() {
                        OwnedValue::Array(items) => match items.first() {
                            Some(OwnedValue::Int(n)) => Some(*n),
                            _ => None,
                        },
                        _ => None,
                    };
                    prop_assert_eq!(got, want);
                }
                Op::Save => saved.push((stack.save(), model.clone())),
                Op::Restore => {
                    if let Some((heights, values)) = saved.pop() {
                        stack.restore(heights);
                        model = values;
                    }
                }
                Op::Pop => {}
            }
            // The live stack, read down its `next` links without popping, is the model.
            let mut live = Vec::new();
            let mut at = stack.index;
            while at >= 0 {
                let block = &stack.data[at as usize];
                match &block.value {
                    OwnedValue::Array(items) => match items.first() {
                        Some(OwnedValue::Int(n)) => live.push(*n),
                        other => prop_assert!(false, "a moved value at {}: {:?}", at, other),
                    },
                    other => prop_assert!(false, "a moved value at {}: {:?}", at, other),
                }
                at = block.next as isize;
            }
            live.reverse();
            prop_assert_eq!(&live, &model);
        }
    }
}

/// `stack_popn` (`DUPN`): it moves the value out even from a protected block, leaving `null`
/// there, which is sound only because the fork point that protects it resumes by popping it
/// unread (`reduce` and `foreach` load their accumulator instead).
#[test]
fn pop_n_moves_even_a_protected_value_and_leaves_null_7977() {
    let mut stack: Stack<OwnedValue> = Stack::new();
    stack.push(OwnedValue::Int(1));
    let heights = stack.save();
    assert!(!stack.top_free());
    assert_eq!(stack.pop_n(), OwnedValue::Int(1));
    stack.restore(heights);
    assert_eq!(stack.pop(), OwnedValue::Null);
    // Above the watermark it frees the block as `pop` does.
    stack.push(OwnedValue::Int(2));
    assert!(stack.top_free());
    assert_eq!(stack.pop_n(), OwnedValue::Int(2));
    assert!(stack.data.is_empty());
}

/// Programs that bind an array to `$a`, write it with `setpath` and read it again, under the
/// control a move must survive: `,`, `//`, `try`, `label`/`break`, `first`, `reduce` and
/// `foreach` (which reach `pop_n` and the slots watermark), `if`, rebinding and destructuring.
fn moving_program() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![
        Just("$a".to_string()),
        Just("($a | setpath([0]; 9))".to_string()),
        Just("($a | setpath([1]; length))".to_string()),
        Just("1".to_string()),
        Just(".".to_string()),
        Just("empty".to_string()),
        Just(r#"error("e")"#.to_string()),
    ];
    let body = leaf.prop_recursive(4, 32, 3, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("({x}, {y})")),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("({x} // {y})")),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("(try {x} catch {y})")),
            inner.clone().prop_map(|x| format!("first({x})")),
            (inner.clone(), inner.clone())
                .prop_map(|(x, y)| format!("(label $l | {x}, break $l, {y})")),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("({x} | {y})")),
            inner.clone().prop_map(|x| format!("[{x}]")),
            (inner.clone(), inner.clone())
                .prop_map(|(x, y)| format!("(reduce (0, 1) as $i ({x}; {y}))")),
            (inner.clone(), inner.clone())
                .prop_map(|(x, y)| format!("(foreach (0, 1) as $i ({x}; {y}))")),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("({x} as $a | {y})")),
            (inner.clone(), inner.clone())
                .prop_map(|(x, y)| format!("([{x}, 0] as [$a, $b] | {y})")),
            (inner.clone(), inner.clone(), inner)
                .prop_map(|(c, x, y)| format!("(if {c} then {x} else {y} end)")),
        ]
    });
    (body, any::<bool>()).prop_map(|(e, in_def)| {
        if in_def {
            format!(
                "def f($a; $n): if $n == 0 then [{e}] else f($a | setpath([0]; $n); $n - 1), [$a] end; \
                 [f([1,2]; 2)]"
            )
        } else {
            format!("def r: if false then r else . end; [1,2] as $a | [{e}]")
        }
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// The last-use moves change no answer (#7977 review): every program answers the same with
    /// `LoadLast` and `Kill` as with plain `Load`s, which never move.
    #[test]
    fn the_last_use_moves_change_no_answer_7977(filter in moving_program()) {
        // Over step 1's leaves, where the machine's own code holds the moves.
        let moved = machine_built(SHIPPED, &filter, Build::NARROW);
        let copied = machine_built(SHIPPED, &filter, Build { moves: false, ..Build::NARROW });
        prop_assert_eq!(moved.is_ok(), copied.is_ok(), "{}", filter);
        if let (Ok(moved), Ok(copied)) = (&moved, copied) {
            prop_assert_eq!(moved, &copied, "{}", filter);
        }
        // And the shipped build, whose leaves take some of them, answers the same.
        if let (Ok(moved), Ok(leafed)) = (moved, machine_built(SHIPPED, &filter, Build::SHIPPED)) {
            prop_assert_eq!(moved, leafed, "{}", filter);
        }
    }
}

/// The generator above reaches moves at all: a sample of its programs compiles to them.
#[test]
fn the_move_programs_reach_loadlast_and_kill_7977() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let (mut last, mut kill) = (0, 0);
    for _ in 0..200 {
        let filter = moving_program()
            .new_tree(&mut runner)
            .expect("a program")
            .current();
        if declines(&filter) {
            continue;
        }
        let own = own_instructions_built(&filter, Build::NARROW);
        last += usize::from(own.contains("LoadLast"));
        kill += usize::from(own.contains("Kill"));
    }
    assert!(
        last > 20 && kill > 20,
        "LoadLast in {last}, Kill in {kill} of 200"
    );
}

/// Limits small enough for a unit test: `rounds` rounds, `outputs` outputs and `bytes` bytes, and
/// as many segments as rounds, as the shipped bounds have (#8060).
fn small(bytes: usize, rounds: u32, outputs: u32) -> Limits {
    Limits {
        bytes,
        rounds,
        segments: rounds,
        outputs,
        range: MAX_RANGE_TOTAL,
        collected: COLLECTED_ENTRIES,
        memory: None,
        lazy: None,
    }
}

/// The answer of a refusal: the outputs before it, then the error.
fn refused(outputs: usize, error: &str) -> Answer {
    Answer {
        outputs: (0..outputs).map(|n| n.to_string()).collect(),
        error: Some(error.to_string()),
    }
}

#[test]
fn the_machine_keeps_the_shipped_bounds_7977() {
    assert_eq!(SHIPPED.bytes, 1 << 30);
    assert_eq!(SHIPPED.rounds as usize, MAX_LOOP_ROUNDS);
    assert_eq!(SHIPPED.outputs as usize, MAX_LOOP_OUTPUTS);
    assert_eq!(SHIPPED.range, MAX_RANGE_TOTAL);
}

/// A loop that never deepens is refused after its rounds with the shipped wording (decision 3 of
/// #7977), whatever carries it: no argument, a `$` argument, a forwarded closure, an operator a
/// `def` replaces, and the prelude's `until`, `while` and `repeat`. jq spins on each; the shipped
/// evaluators refuse each with the same message (captured from `main`'s release binary).
#[test]
fn a_loop_that_never_deepens_is_refused_after_its_rounds_7977() {
    let limits = small(BUDGET, 1000, 1 << 20);
    for (filter, error) in [
        ("def f: f; f", "f/0 exceeded maximum recursion depth"),
        (
            "def f($n): f($n); f(0)",
            "f/1 exceeded maximum recursion depth",
        ),
        (
            "def f(g): f(g); f(.)",
            "f/1 exceeded maximum recursion depth",
        ),
        (
            "def f: select(true) | (. + 1 | f); 0 | f",
            "f/0 exceeded maximum recursion depth",
        ),
        (
            "def _negate: -.; 1 | -.",
            "_negate/0 exceeded maximum recursion depth",
        ),
        (
            "def _plus(a; b): a + b; 1 | . + 1",
            "_plus/2 exceeded maximum recursion depth",
        ),
        (
            "[0 | until(false; . + 1)]",
            "until: maximum iterations exceeded",
        ),
        (
            "[0 | while(true; . + 1)] | length",
            "while: maximum iterations exceeded",
        ),
        (
            "[0 | repeat(. + 1)] | length",
            "repeat: maximum iterations exceeded",
        ),
        // Uncatchable, as the shipped refusal is.
        (
            r#"[try (def f: f; f) catch "caught"]"#,
            "f/0 exceeded maximum recursion depth",
        ),
    ] {
        assert_eq!(
            machine_within(limits, filter),
            refused(0, error),
            "{filter}"
        );
    }
}

/// The rounds are a loop's, counted from the ordinary call that started it: a loop within them
/// answers, however many loops a run starts, and one past them is refused even if it would end.
#[test]
fn the_rounds_are_counted_per_loop_7977() {
    let limits = small(BUDGET, 1000, 1 << 20);
    let to = |n: usize| format!("def f($n): if $n < {n} then f($n + 1) else $n end; [f(0)]");
    // `[f(0)]`'s call is an ordinary one, so the loop's rounds are its 999 tail calls.
    assert_eq!(machine_within(limits, &to(1000)), ok(&["[1000]"]));
    assert_eq!(
        machine_within(limits, &to(1001)),
        refused(0, "f/1 exceeded maximum recursion depth")
    );
    assert_eq!(
        machine_within(
            limits,
            "def f($n): if $n < 900 then f($n + 1) else $n end; [range(5) | f(0)] | add"
        ),
        ok(&["4500"])
    );
    assert_eq!(
        machine_within(limits, "[0 | until(. >= 900; . + 1)]"),
        ok(&["[900]"])
    );
    // The tail call that enters a loop is not one of its rounds: exactly `limits.rounds` rounds
    // answer, as `def f: if . >= 16777216 then . else . + 1 | f end; 0 | f` answers on the
    // shipped routes.
    assert_eq!(
        machine_within(
            limits,
            "def f: if . >= 1000 then . else . + 1 | f end; 0 | f"
        ),
        ok(&["1000"])
    );
    assert_eq!(
        machine_within(
            limits,
            "def f: if . >= 1001 then . else . + 1 | f end; 0 | f"
        ),
        refused(0, "f/0 exceeded maximum recursion depth")
    );
}

/// A zero-argument `def`'s tail loop is refused after its outputs once it has run
/// `OUTPUT_BUDGET_AFTER_ROUNDS` rounds, as the shipped tail loop is (#5379), after the same number
/// of outputs: the shipped binary prints 2^20 + 1 lines of `def f: ., (. + 1 | f); 0 | f` before
/// `f/0: maximum outputs exceeded`. A consumer that stops is not charged for what it never asks
/// for, and a loop with arguments is bounded by its rounds alone.
#[test]
fn a_tail_generator_is_refused_after_its_outputs_7977() {
    let limits = small(BUDGET, 1 << 20, 100);
    assert_eq!(
        machine_within(limits, "def f: ., (. + 1 | f); 0 | f"),
        refused(101, "f/0: maximum outputs exceeded")
    );
    assert_eq!(
        machine_within(limits, "[def f: ., (. + 1 | f); 0 | f] | length"),
        refused(0, "f/0: maximum outputs exceeded")
    );
    assert_eq!(
        machine_within(
            limits,
            "first(def f: ., (. + 1 | f); 0 | f | select(. > 50))"
        ),
        ok(&["51"])
    );
    // A helper's outputs in front of the call are the loop's, as the shipped loop counts them,
    // and a loop of the helper's own is not one of the caller's rounds.
    assert_eq!(
        machine_within(limits, "def g: .; def f: g, (. + 1 | f); [0 | f] | length"),
        refused(0, "f/0: maximum outputs exceeded")
    );
    assert_eq!(
        machine_within(
            small(BUDGET, 1000, 1 << 20),
            "def g: if . < 900 then . + 1 | g else . end; def f($n): if $n < 900 then (0 | g) as $x | f($n + 1) else $n end; f(0)"
        ),
        ok(&["900"])
    );
    let limits = small(BUDGET, 1000, 100);
    assert_eq!(
        machine_within(limits, "def f($n): $n, f($n + 1); [f(0)] | length"),
        refused(0, "f/1 exceeded maximum recursion depth")
    );
    // The prelude's loops keep their own wording.
    assert_eq!(
        machine_within(limits, "[0 | repeat(. + 1)] | length"),
        refused(0, "repeat: maximum iterations exceeded")
    );
}

/// Past the byte budget a recursion that deepens is refused naming the innermost definition.
/// The budget counts the control state only: what `[...]` collects and what a leaf buffers are
/// values the program builds, which the shipped evaluators and jq hold as well.
#[test]
fn past_the_byte_budget_a_run_is_refused_7977() {
    let limits = small(1 << 20, 1 << 24, 1 << 20);
    assert_eq!(
        machine_within(limits, "def f: [f]; f"),
        refused(0, "f/0 exceeded maximum recursion depth")
    );
    assert_eq!(
        machine_within(limits, "def f: 1 + f; f"),
        refused(0, "f/0 exceeded maximum recursion depth")
    );
    // An accumulator of 100,000 values is past a MiB at any `OwnedValue` size the machine runs
    // on, and so are 160,000 buffered outputs of one leaf; neither is control state.
    assert!(core::mem::size_of::<OwnedValue>() * 100_000 > 1 << 20);
    assert_eq!(
        machine_within(limits, "def f: .; [range(100000)] | length"),
        ok(&["100000"])
    );
    let ints = (1..=400)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let leaf = format!("first({{a: ({ints}), b: ({ints})}}) | .a");
    assert_eq!(machine_within(limits, &leaf), ok(&["1"]));
}

/// The budget check of a call and of a fork point, each driven on its own: a call whose frame
/// does not fit is refused naming the definition called (the innermost named one when the callee
/// is a closure), and a fork point that does not fit names the innermost definition.
#[test]
fn a_call_or_a_fork_point_past_the_budget_is_refused_7977() {
    let program = program("def f: f; def g(h): h; f, g(. as $x | $x)");
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program).expect("compiles");
        let func = |name: &str| {
            code.funcs
                .iter()
                .position(|f| &*f.name == name)
                .expect("compiled") as u32
        };
        let (f, g) = (func("f"), func("g"));
        let lambda = code
            .insns
            .iter()
            .find_map(|insn| match insn {
                Insn::Call { args, .. } => args.iter().find_map(|a| match a {
                    ArgSpec::Lambda(l) => Some(*l),
                    _ => None,
                }),
                _ => None,
            })
            .expect("g's argument");
        assert_eq!(code.funcs[lambda as usize].nslots, 1, "`$x`");
        let message = |raise: Option<Raise>| match raise {
            Some(Raise::Fatal(error)) => error.message,
            other => panic!("not a refusal: {other:?}"),
        };
        // A budget that holds the main frame and its input, with no room for a slot.
        let mut vm = Vm::new(&it, &code, small(usize::MAX, 1 << 24, 1 << 20));
        vm.push_frame(code.main, -1, (NO_RET, -1), Counts::fresh(code.main))
            .expect("fits");
        vm.push(OwnedValue::Null).expect("fits");
        vm.limits.bytes = vm.bytes();
        let call = |vm: &mut Vm, callee, args: &[ArgSpec]| {
            let callee = Callee::Def {
                func: callee,
                level: NO_LEVEL,
            };
            // The call's input, which a refused call leaves popped.
            if vm.data.index < 0 {
                vm.push(OwnedValue::Null).expect("fits");
            }
            vm.call(0, callee, args, Tail::No, false).err()
        };
        // `f` has no slots, so its frame fits.
        assert!(call(&mut vm, f, &[]).is_none());
        vm.pop_frame();
        assert_eq!(
            message(call(&mut vm, g, &[ArgSpec::Lambda(lambda)])),
            "g/1 exceeded maximum recursion depth"
        );
        // A closure is named by the innermost definition, or by none.
        assert_eq!(
            message(call(&mut vm, lambda, &[])),
            "exceeded maximum recursion depth"
        );
        assert!(call(&mut vm, f, &[]).is_none());
        assert_eq!(
            message(call(&mut vm, lambda, &[])),
            "f/0 exceeded maximum recursion depth"
        );
        // A fork point: the fork stack is empty, so its first growth is past the budget.
        assert!(vm.forks.is_empty());
        assert_eq!(
            message(vm.fork(Kind::Branch(0)).err()),
            "f/0 exceeded maximum recursion depth"
        );
        assert!(vm.forks.is_empty());
    });
}

/// A growth past the budget is refused before it is made, and a failed allocation is refused
/// too, for the stacks and for an accumulator alike, which is what stops a run under a cap on the
/// address space (#5634, #7733) where an infallible one would abort.
#[test]
fn a_growth_past_the_budget_or_the_allocator_is_refused_7977() {
    let mut v: Vec<u64> = Vec::new();
    let mut cap = 0;
    assert_eq!(grow(&mut v, &mut cap, 0, 31), Err(()));
    assert_eq!(grow(&mut v, &mut cap, 0, 32), Ok(32));
    assert_eq!((v.capacity(), cap), (4, 4));
    // From 4 to 8: the old block (32 bytes, in `used`) and the new one (64) are held at once.
    assert_eq!(grow(&mut v, &mut cap, 32, 95), Err(()));
    assert_eq!(grow(&mut v, &mut cap, 32, 96), Ok(32));
    assert_eq!(
        grow(&mut v, &mut cap, 64 + 8, 64 + 128),
        Err(()),
        "the bytes held already count"
    );
    // A vector kept with room is charged as a fresh one grows, and allocates nothing until the
    // charge passes its capacity.
    let mut kept: Vec<u64> = Vec::with_capacity(64);
    let mut cap = 0;
    assert_eq!(grow(&mut kept, &mut cap, 0, 31), Err(()), "charged from 0");
    assert_eq!(grow(&mut kept, &mut cap, 0, 32), Ok(32));
    assert_eq!((kept.capacity(), cap), (64, 4));
    // One element of 2^47 bytes, and four: past any address space, so the allocator refuses.
    #[cfg(target_pointer_width = "64")]
    {
        let mut huge: Vec<[u64; 1 << 44]> = Vec::new();
        assert_eq!(grow(&mut huge, &mut 0, 0, usize::MAX), Err(()));
        assert_eq!(reserve(&mut huge), Err(()));
    }
    let mut items: Vec<OwnedValue> = Vec::new();
    assert_eq!(reserve(&mut items), Ok(()));
    assert!(items.capacity() >= 1);
}

/// `range` keeps the shipped cap (#5292), `range/2` on the machine's own `RANGE` and `range/3` on
/// the prelude's `while`, each with the shipped wording; a consumer that stops is not charged.
/// Under step 1's leaves, so that a test's cap reaches every `range`.
#[test]
fn a_range_past_its_cap_is_refused_as_the_shipped_range_is_7977() {
    let limits = Limits {
        range: 50,
        ..small(BUDGET, 1 << 24, 1 << 20)
    };
    let error = "range: maximum iterations exceeded";
    // The machine's own `RANGE` (a `[range(n)]` is a leaf, whose `range` is `Interp::eval`'s,
    // which keeps the same cap of its own).
    let narrow = |limits, filter| machine_built(limits, filter, Build::NARROW).expect(filter);
    assert_eq!(narrow(limits, "[range(50)] | length"), ok(&["50"]));
    assert_eq!(narrow(limits, "[range(51)]"), refused(0, error));
    assert_eq!(narrow(limits, "[range(0; 40; 1)] | length"), ok(&["40"]));
    assert_eq!(narrow(limits, "[range(0; 100; 1)]"), refused(0, error));
    assert_eq!(narrow(limits, "[limit(3; range(1e9))]"), ok(&["[0,1,2]"]));
    // `range/3`'s `while` is its own: a program's own `while` keeps `while`'s cap and wording.
    assert_eq!(
        narrow(limits, "[0 | while(. < 100; . + 1)] | length"),
        ok(&["100"])
    );
}

/// `repeat` keeps the shipped evaluators' two regimes (#2014): an eager one, whose consumer takes
/// every output (`[...]`, `reduce`, `last`), is refused after `MAX_REPEAT_ROUNDS` rounds; one a consumer
/// can stop (`limit`, `first`) runs unbounded, and its stream ends after
/// `MAX_EMPTY_REPEAT_ROUNDS` rounds in a row that output nothing (`[limit(3; repeat(empty))]` is
/// `[]` on the shipped routes; jq 1.7.1 never ends there).
#[test]
fn repeat_keeps_the_shipped_eager_and_demand_driven_bounds_7977() {
    let limits = small(BUDGET, 1000, 1 << 20);
    let error = "repeat: maximum iterations exceeded";
    for filter in [
        "[repeat(1)] | length",
        "reduce repeat(1) as $x (0; . + 1)",
        "last(repeat(1))",
        "limit(5; [repeat(1)])",
        "def f: f; [repeat(1, 2)] | length",
    ] {
        assert_eq!(
            machine_within(limits, filter),
            refused(0, error),
            "{filter}"
        );
    }
    // Past `limits.rounds` too: a demand-driven `repeat` is not charged rounds.
    assert_eq!(
        machine_within(limits, "[limit(5000; repeat(1))] | length"),
        ok(&["5000"])
    );
    assert_eq!(
        machine_within(limits, "[limit(3; repeat(empty))]"),
        ok(&["[]"])
    );
    assert_eq!(
        machine_within(limits, "first(repeat(empty), 1)"),
        ok(&["1"])
    );
    // A round whose closure calls a definition that returns, but outputs nothing, is empty.
    assert_eq!(
        machine_within(limits, "[limit(3; repeat(def g: .; g | empty))]"),
        ok(&["[]"])
    );
    // A loop inside a round is a loop of its own.
    assert_eq!(
        machine_within(
            limits,
            "[limit(3; repeat(def g: if . < 900 then . + 1 | g else . end; 0 | g))]"
        ),
        ok(&["[900,900,900]"])
    );
}

/// A closure chain is not bounded but by the byte budget: the machine follows jq, which answers
/// a finite chain however deep (#7870 is one of the issues the machine is for). The shipped
/// evaluators refuse these at their native-stack floor. Answers captured from jq 1.7.1.
#[test]
fn a_closure_chain_answers_as_jq_does_7977() {
    for (filter, want) in [
        (
            "def f(g; $n): if $n <= 0 then g else f(g + (1,3); $n - 1) end; \
             first(f((1,3); 128000)) | type",
            r#""number""#,
        ),
        // Two closures a level, through a nested helper.
        (
            "def f(g; $n): def h(q): f(q + 1; $n - 1); if $n == 0 then g else h(g + 1) end; \
             0 | f(.; 9000)",
            "18000",
        ),
        (
            "def f: if . > 0 then [. - 1] | map(f) | .[0] else . end; 100000 | f",
            "0",
        ),
    ] {
        assert_eq!(machine(filter), ok(&[want]), "{filter}");
    }
}

/// The prelude loops keep the shipped evaluators' caps exactly, counting the round that starts
/// the loop as they do: `0 | until(. >= 16777215; . + 1)` answers on the shipped routes and
/// `16777216` is refused (#5292), and `range/3` makes `MAX_RANGE_TOTAL` numbers and no more.
#[test]
fn the_prelude_loops_keep_the_shipped_caps_exactly_7977() {
    let limits = small(BUDGET, 1000, 1 << 20);
    assert_eq!(
        machine_within(limits, "0 | until(. >= 999; . + 1)"),
        ok(&["999"])
    );
    assert_eq!(
        machine_within(limits, "0 | until(. >= 1000; . + 1)"),
        refused(0, "until: maximum iterations exceeded")
    );
    assert_eq!(
        machine_within(limits, "[0 | while(. < 999; . + 1)] | length"),
        ok(&["999"])
    );
    assert_eq!(
        machine_within(limits, "[0 | while(. < 1000; . + 1)] | length"),
        refused(0, "while: maximum iterations exceeded")
    );
    let limits = Limits {
        range: 50,
        ..small(BUDGET, 1 << 24, 1 << 20)
    };
    assert_eq!(
        machine_within(limits, "[limit(50; range(0; 1e9; 1))] | length"),
        ok(&["50"])
    );
    // Exactly `MAX_RANGE_TOTAL` numbers answer: the failing comparison after the last is not
    // counted (`[range(0; 16777216; 1)] | length` answers on the shipped routes).
    assert_eq!(
        machine_within(limits, "[range(0; 50; 1)] | length"),
        ok(&["50"])
    );
    assert_eq!(
        machine_within(limits, "[range(50; 0; -1)] | last"),
        ok(&["1"])
    );
    assert_eq!(
        machine_within(limits, "[limit(51; range(0; 1e9; 1))] | length"),
        refused(0, "range: maximum iterations exceeded")
    );
    assert_eq!(
        machine_within(limits, "first(range(0; 1e9; 1) | select(. >= 49))"),
        ok(&["49"])
    );
    assert_eq!(
        machine_within(limits, "first(range(0; 1e9; 1) | select(. >= 50))"),
        refused(0, "range: maximum iterations exceeded")
    );
}

/// An eager `repeat` is told by its nearest consumer while the `repeat` runs inside it, as the
/// shipped evaluators tell it (answers captured from `main` with the switch unset; where `main`
/// never ends, the machine's refusal is noted). A label whose body has already output is no
/// longer the consumer, nor is a user's own label, which stops nothing by itself. An eager one
/// is bounded by `REPEAT_WIDTH_BUDGET` outputs as well as `MAX_REPEAT_ROUNDS` rounds.
#[test]
fn an_eager_repeat_is_told_by_the_consumer_it_runs_in_7977() {
    let error = "repeat: maximum iterations exceeded";
    for (filter, want) in [
        ("[first(repeat(1))]", ok(&["[1]"])),
        ("reduce limit(5; repeat(1)) as $x (0; . + $x)", ok(&["5"])),
        ("first([repeat(1)])", refused(0, error)),
        (
            "label $l | [repeat(1) | if . then break $l else . end]",
            ok(&[]),
        ),
        ("[repeat(1)] | first", refused(0, error)),
        ("[first(1) | repeat(1)] | length", refused(0, error)),
        (
            "[1 | . as $x | label $l | repeat(1)] | length",
            refused(0, error),
        ),
        // `main` never ends on these two; the machine refuses them as eager.
        ("[repeat(1) as $x | $x]", refused(0, error)),
        ("[def h: repeat(1); h]", refused(0, error)),
        // 10,000 outputs in the first round: `main` refuses at once.
        ("[repeat(range(1e6))] | length", refused(0, error)),
    ] {
        assert_eq!(machine(filter), want, "{filter}");
    }
}

/// A refusal names the user's definition, past the prelude's own frames, as the shipped
/// evaluators name it (captured from `main`): `first/1`, `limit/2` and `to_entries/0` are the
/// prelude's.
#[test]
fn a_refusal_names_the_users_definition_past_the_preludes_7977() {
    let limits = small(1 << 20, 1 << 24, 1 << 20);
    for (filter, error) in [
        ("def f: first(f); f", "f/0 exceeded maximum recursion depth"),
        (
            "def f: limit(1; f); f",
            "f/0 exceeded maximum recursion depth",
        ),
        (
            "def f: isempty(f); f",
            "f/0 exceeded maximum recursion depth",
        ),
        (
            "def f: any(f; .); f",
            "f/0 exceeded maximum recursion depth",
        ),
        (
            "def f: to_entries | map(f); {a: 1} | f",
            "f/0 exceeded maximum recursion depth",
        ),
        (
            "def f($n): if $n == 0 then 0 else first(f($n - 1) + 1) end; f(1000000)",
            "f/1 exceeded maximum recursion depth",
        ),
    ] {
        assert_eq!(
            machine_within(limits, filter),
            refused(0, error),
            "{filter}"
        );
    }
}

/// The instructions a run takes.
fn steps(filter: &str) -> u64 {
    let program = program(filter);
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program).unwrap_or_else(|e| panic!("{filter}: {e}"));
        let mut vm = Vm::new(&it, &code, SHIPPED);
        let result = vm.exec(OwnedValue::Null, &mut |_| true);
        assert!(result.is_ok(), "{filter}: {result:?}");
        vm.steps
    })
}

/// A loop through a nested `def` with a fork point pending returns each output at once
/// (`Tail::Keep`), not through every frame the loop has kept, so its work is linear in its
/// length: it was quadratic (24.9 s at 100,000), where the shipped evaluators answer at once.
#[test]
fn a_loop_through_a_nested_def_runs_in_linear_work_7977() {
    let at = |n: u32| {
        steps(&format!(
            "[def f: def g: if . < {n} then ., (. + 1 | f) else empty end; g; 0 | f] | length"
        ))
    };
    let (small, large) = (at(4000), at(16000));
    assert!(
        large < 5 * small,
        "4x the length took {large} steps against {small}"
    );
    // The loop's caps follow the shipped loop's: a nested definition is a round, and one that
    // declares a definition costs `BOUND_ROUND_WEIGHT` rounds.
    assert_eq!(
        machine(
            "[def f: def g: if . < 300000 then ., (. + 1 | f) else empty end; g; 0 | f] | length"
        ),
        ok(&["300000"])
    );
}

/// Where the machine and the shipped evaluators bound a program differently, a different bound
/// is met first: `h`'s loop is the machine's, whose outputs count against `f`'s, where the
/// shipped evaluators nest `h`'s calls and meet their native-stack floor (`h/1 exceeded`).
#[test]
fn a_different_bound_can_be_met_first_7977() {
    assert_eq!(
        machine(
            "def h($m): if $m < 16132 then $m, h($m + 1) else empty end; \
             def f: if . < 65 then h(0), (. + 1 | f) else empty end; [0 | f] | length"
        ),
        refused(0, "f/0: maximum outputs exceeded")
    );
}

/// The output bound starts after `OUTPUT_BUDGET_AFTER_ROUNDS` tail rounds counted one each,
/// whatever a round costs against the round cap (`BOUND_ROUND_WEIGHT` for a definition that
/// declares one): the shipped tail loop answers 64 rounds of `range(17000)` with or without a
/// nested `def`, and refuses 65.
#[test]
fn the_output_bound_starts_after_unweighted_rounds_7977() {
    let limits = small(BUDGET, 1 << 24, 100);
    for nested in ["", "def g: .; "] {
        let at = |n: u32| {
            format!(
                "def f: {nested}if . < {n} then range(2), (. + 1 | f) else empty end; [0 | f] | length"
            )
        };
        assert_eq!(machine_within(limits, &at(64)), ok(&["128"]), "{nested}");
        assert_eq!(
            machine_within(limits, &at(65)),
            refused(0, "f/0: maximum outputs exceeded"),
            "{nested}"
        );
    }
}

/// A prelude loop whose update leaves a fork point that can only answer nothing (`. + 1, empty`,
/// or `//` once its left side gave a truthy output) runs in constant control state: the dead fork
/// point is dropped at the next round's tail call. Within a 1 MiB budget, where a frame a round
/// would be refused long before; the shipped evaluators and jq answer these too.
#[test]
fn a_loop_whose_update_leaves_a_dead_fork_runs_in_constant_state_7977() {
    let limits = small(1 << 20, 1 << 24, 1 << 20);
    for (filter, want) in [
        ("0 | until(. >= 100000; (. + 1) // 0)", "100000"),
        ("0 | until(. >= 100000; . + 1, empty)", "100000"),
        ("[0 | while(. < 100000; . + 1, empty)] | length", "100000"),
        ("[0 | while(. < 100000; (. + 1) // 0)] | length", "100000"),
    ] {
        assert_eq!(machine_within(limits, filter), ok(&[want]), "{filter}");
    }
    // A fork point that can still answer is kept: `//`'s default runs when the left side gave
    // nothing truthy.
    assert_eq!(
        machine("[0 | until(. >= 3; (null // . + 1))]"),
        ok(&["[3]"])
    );
}

/// A tail call to a helper that takes a closure argument (a call that keeps the caller's frame)
/// is not one of the caller's rounds: the helper's loop counts its own, and its outputs are
/// charged to the caller's loop, as a helper's are.
#[test]
fn a_helper_given_a_closure_keeps_its_own_count_7977() {
    let limits = small(BUDGET, 1000, 100);
    assert_eq!(
        machine_within(
            limits,
            "def h(g): if . >= 100 then g else . + 1 | h(g) end; \
             def f: if . < 990 then . + 1 | f else 0 | h(.) end; 0 | f"
        ),
        ok(&["100"])
    );
    assert_eq!(
        machine_within(
            limits,
            "def g: range(15); \
             def f: if . < 100 then (g | select(true)), (. + 1 | f) else empty end; [0 | f] | length"
        ),
        refused(0, "f/0: maximum outputs exceeded")
    );
}

/// Whether `filter`'s own code holds a [`Insn::TailJump`].
fn jumps(filter: &str) -> bool {
    own_instructions(filter).contains("TailJump")
}

/// A self tail call of a zero-argument `def` compiles to a jump when nothing makes a closure over
/// the frame it reuses: not when the body passes a closure argument (which closes over it) or
/// declares a `def`, and not for a call that is not in tail position (under `try` or `label`,
/// or an operand). `$__loc__` is a constant, and a finished `reduce` or `foreach` leaves nothing
/// over the frame, so those jump; a fork point the round leaves protects the frame, and the jump
/// is then the ordinary tail call. Every answer is jq 1.7.1's.
#[test]
fn a_zero_argument_self_tail_call_compiles_to_a_jump_7977() {
    for (filter, jump, want) in [
        ("def f: if . < 3 then . + 1 | f else . end; 0 | f", true, "3"),
        (
            "def f: if . < 3 then . + 1 | f else $__loc__ end; 0 | f",
            true,
            r#"{"file":"<top-level>","line":1}"#,
        ),
        (
            "def f: if . < 10 then reduce (1, 2) as $x (.; . + $x) | f else . end; 0 | f",
            true,
            "12",
        ),
        (
            "[def f: foreach (1, 2) as $x (.; . + $x; if . < 10 then f else . end); 0 | f] | length",
            true,
            "60",
        ),
        (
            "[def f: if . < 3 then (. + 1, . + 10) | f else . end; 0 | f]",
            true,
            "[3,12,11,10]",
        ),
        (
            "[def f: if . < 3 then ., (. + 1 | f) else . end; 0 | f]",
            true,
            "[0,1,2,3]",
        ),
        (
            "def f: if . < 5 then (label $x | (. + 1, break $x)) | f else . end; 0 | f",
            true,
            "5",
        ),
        // A closure argument closes over the frame, and so does a `def` the body declares.
        (
            "def f: if . < 3 then (. + 1 | first(.)) | f else . end; 0 | f",
            false,
            "3",
        ),
        (
            "def f: def g: . + 1; if . < 3 then g | f else . end; 0 | f",
            false,
            "3",
        ),
        // Not a tail call.
        (
            "def f: try (if . < 3 then . + 1 | f else . end); 0 | f",
            false,
            "3",
        ),
        (
            "def f: label $x | if . < 3 then . + 1 | f else . end; 0 | f",
            false,
            "3",
        ),
        (
            "def f: if . < 3 then (. + 1 | f) + 0 else . end; 0 | f",
            false,
            "3",
        ),
        // Value-argument self tail calls also compile to `TailJump` (#8349); closure-argument
        // self tail calls do not.
        (
            "def f($n): if $n < 3 then f($n + 1) else $n end; f(0)",
            true,
            "3",
        ),
        (
            "def f(g): if . < 3 then g | f(g) else . end; 0 | f(. + 1)",
            false,
            "3",
        ),
    ] {
        assert_eq!(jumps(filter), jump, "{filter}");
        assert_eq!(machine(filter), ok(&[want]), "{filter}");
    }
    // The prelude's `until` and `while` loop through a zero-argument `def` of their own.
    let until = "def f: f; 0 | until(. >= 3; . + 1)";
    let program = program(until);
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program).expect("compiles");
        assert!(code
            .insns
            .iter()
            .any(|i| matches!(i, Insn::TailJump { .. })));
    });
}

/// The tail jump keeps every bound of the call it replaces: the loop cap refuses at the same
/// round with the same wording, the output bound starts after the same unweighted rounds, and
/// the dead fork points a round leaves are dropped as the call drops them. Each row answers the
/// same compiled with jumps and without, around each bound.
#[test]
fn a_tail_jump_meets_each_bound_where_the_call_does_7977() {
    let limits = small(1 << 20, 100, 70);
    let rows = [
        "def f: if . < {n} then . + 1 | f else . end; 0 | f",
        "def f: if . < {n} then (. + 1, empty) | f else . end; 0 | f",
        "def f: if . < {n} then ((. + 1) // 0) | f else . end; 0 | f",
        "def f: if . < {n} then (try (. + 1) catch 0) | f else . end; 0 | f",
        "def f: if . < {n} then range(2), (. + 1 | f) else empty end; [0 | f] | length",
        "def f: if . < {n} then . as $x | $x + 1 | f else . end; [0 | f] | length",
        "def f: f; 0 | until(. >= {n}; . + 1)",
        "def f: f; [0 | while(. < {n}; . + 1)] | length",
        "def g: def f: if . < {n} then . + 1 | f else . end; f; 0 | g",
    ];
    let mut refusals = BTreeSet::new();
    for row in rows {
        for n in [34, 35, 36, 64, 65, 66, 98, 99, 100, 101, 102] {
            let filter = row.replace("{n}", &n.to_string());
            let jumped = machine_built(limits, &filter, Build::SHIPPED);
            let called = machine_built(
                limits,
                &filter,
                Build {
                    jumps: false,
                    ..Build::SHIPPED
                },
            );
            assert_eq!(jumped, called, "{filter}");
            if let Ok(Answer {
                error: Some(error), ..
            }) = jumped
            {
                refusals.insert(error);
            }
        }
    }
    assert_eq!(
        refusals,
        [
            "f/0 exceeded maximum recursion depth",
            "f/0: maximum outputs exceeded",
            // The nested loop is named for the definition it started at, as the shipped loop
            // names it.
            "g/0 exceeded maximum recursion depth",
            "until: maximum iterations exceeded",
            "while: maximum iterations exceeded",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
        "the rows reach every bound"
    );
}

/// A loop whose update leaves a finished `try` or label behind (its `TRY_END` above it, nothing
/// between), or `first`'s label with the `break` that ends it, runs in constant control state:
/// the dead fork points are dropped at the next round. Within a 1 MiB budget, where a frame a
/// round is refused long before (as it was until these were dropped); the shipped evaluators
/// and jq answer these too.
#[test]
fn a_finished_try_or_label_is_dropped_at_the_next_round_7977() {
    let limits = small(1 << 20, 1 << 24, 1 << 20);
    for update in [
        "try (. + 1) catch 0",
        "try (. + 1)",
        "label $x | . + 1",
        "first(. + 1, 0)",
        "label $x | (. + 1, break $x)",
        "label $a | label $b | (. + 1, break $a)",
        "try (label $x | (. + 1, break $x)) catch 99",
        "try (try (. + 1) catch 0) catch 1",
    ] {
        for filter in [
            format!("0 | until(. >= 100000; {update})"),
            format!("[0 | while(. < 100000; {update})] | length"),
            format!("def f: if . < 100000 then ({update}) | f else . end; 0 | f"),
        ] {
            assert_eq!(machine_within(limits, &filter), ok(&["100000"]), "{filter}");
            let kept = machine_built(
                limits,
                &filter,
                Build {
                    drops: false,
                    ..Build::SHIPPED
                },
            );
            let refusal = kept.ok().and_then(|answer| answer.error);
            assert!(
                refusal
                    .as_deref()
                    .is_some_and(|e| e.ends_with("exceeded maximum recursion depth")),
                "{filter}: kept, the fork points meet the budget: {refusal:?}"
            );
        }
    }
}

/// A `try` or label that can still answer is kept: one whose body can still output, whose
/// `catch` can still fire, or whose label a `break` still pending can reach, and a `try` an
/// error raised later passes through. Every answer is jq 1.7.1's.
#[test]
fn a_try_or_label_that_can_still_answer_is_kept_7977() {
    for (filter, want) in [
        (
            "[0 | until(. >= 3; try (. + 1, . + 10) catch 0)]",
            "[3,12,11,10]",
        ),
        (
            r#"[0 | until(. >= 3; try (. + 1, error("x")) catch 100)]"#,
            "[3,100,100,100]",
        ),
        (r#"[0 | until(. >= 3; try (. + 1, error("x")))]"#, "[3]"),
        (
            "[label $out | 0 | until(. >= 3; (. + 1, break $out))]",
            "[3]",
        ),
        (
            "[label $out | 0 | until(. >= 3; label $x | . + 1) | ., break $out]",
            "[3]",
        ),
        (
            "[0 | until(. >= 3; label $x | try (. + 1, break $x) catch 99)]",
            "[3,99,99,99]",
        ),
        (
            r#"try (0 | until(. >= 3; try (. + 1) catch 0) | error("later")) catch "outer""#,
            r#""outer""#,
        ),
        (
            r#"try ([0 | until(. >= 3; label $x | (. + 1, error("e")))]) catch ."#,
            r#""e""#,
        ),
        ("[0 | until(. >= 3; first(. + 1, 0))]", "[3]"),
        (
            "[0 | until(. >= 3; label $a | label $b | (. + 1, break $a))]",
            "[3]",
        ),
    ] {
        assert_eq!(machine(filter), ok(&[want]), "{filter}");
    }
}

/// Zero-argument tail loops and `$` argument loops, plain and nested, whose rounds pass through
/// an update that leaves fork points of every kind behind: `,`, `//`, `try`, label, `first`,
/// and a pending `break` or error.
fn tail_loop_program() -> impl Strategy<Value = String> {
    let once = prop_oneof![
        Just(". + 1"),
        Just("(. + 1, empty)"),
        Just("((. + 1) // 0)"),
        Just("(null // . + 1)"),
        Just("(try (. + 1) catch 0)"),
        Just("(. + 1)?"),
        Just("(label $x | . + 1)"),
        Just("(label $x | (. + 1, break $x))"),
        Just("first(. + 1, 0)"),
        Just("(label $a | label $b | (. + 1, break $a))"),
        Just("(try (label $x | (. + 1, break $x)) catch 99)"),
        Just("(if . == 2 then error(\"two\") else . + 1 end)"),
    ];
    let many = prop_oneof![
        Just("(. + 1, . + 2)"),
        Just("(try (. + 1, error(\"x\")) catch 100)"),
        Just("(try (. + 1, . + 10) catch 0)"),
        Just("(label $x | try (. + 1, break $x) catch 99)"),
        Just("(label $x | (. + 1, error(\"e\")))"),
        Just("((. + 1) as $v | $v, $v + 5)"),
    ];
    let update = prop_oneof![
        (
            once,
            prop_oneof![Just(0u32), Just(1), Just(3), Just(40), Just(150)]
        ),
        (many, prop_oneof![Just(0u32), Just(1), Just(3)]),
    ];
    let shape = prop_oneof![
        Just("def f: if . < N then U | f else . end; [0 | f]"),
        Just("def f: if . >= N then . else U | f end; [0 | f]"),
        Just("def f: f; [0 | until(. >= N; U)]"),
        Just("def f: f; [0 | while(. < N; U)]"),
        Just("def g: def f: if . < N then U | f else . end; f; [0 | g]"),
        Just("def f($n): if $n < N then U | f($n + 1) else . end; [0 | f(0)]"),
        Just("def f: if . < N then U, (. + 3 | f) else . end; [0 | f]"),
        Just("def f: try (if . < N then U | f else . end) catch -1; [0 | f]"),
        Just("[label $out | 0 | def f: if . < N then U | f else ., break $out end; f]"),
        Just("try (0 | def f: if . < N then U | f else . end; f | error(\"later\")) catch ."),
    ];
    (shape, update).prop_map(|(shape, (u, n))| shape.replace('U', u).replace('N', &n.to_string()))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// The tail jumps and the dead fork points' drops change no answer and no bound (#7977 step
    /// 4): every tail loop answers the same with neither, with either and with both, its loop
    /// cap a hundred rounds, so the longest loops meet it.
    #[test]
    fn tail_jumps_and_dropped_forks_change_no_answer_7977(filter in tail_loop_program()) {
        let limits = small(BUDGET, 100, 1 << 20);
        let plain = machine_built(limits, &filter, Build { jumps: false, drops: false, ..Build::SHIPPED });
        for build in [
            Build::SHIPPED,
            Build { jumps: false, ..Build::SHIPPED },
            Build { drops: false, ..Build::SHIPPED },
        ] {
            prop_assert_eq!(&machine_built(limits, &filter, build), &plain, "{} {:?}", filter, build);
        }
    }
}

/// #7977 step 3: a call-free `[...]` or `reduce` is one leaf with the `.[]` and `range` it holds,
/// and so is a call-free node that holds them only under one (an object constructor, a string
/// interpolation), which the machine declined before: their every output is taken, so the leaf
/// does the work jq does. A generator a consumer can stop stays the machine's: under `first`,
/// `limit` or a label, or with no collector around it. So does one that runs a call or an
/// effect, a `range/2` (`Interp::eval` would start it at its bound as written, which negates to
/// `0`, not jq's `-0`), and a pattern `Interp::eval` binds otherwise than jq. Every answer is jq
/// 1.7.1's, with and without the wide leaves.
#[test]
fn a_collected_generator_is_one_leaf_and_a_stoppable_one_is_not_7977() {
    const R: &str = "def r: if false then r else . end; ";
    let leafed: &[(&str, &[&str])] = &[
        ("[range(5)]", &["[0,1,2,3,4]"]),
        ("[1,2,3] | [.[] | . * 2]", &["[2,4,6]"]),
        ("{a: [1, 2]} | {b: [.a[] | . + 1]}", &[r#"{"b":[2,3]}"#]),
        ("[1,2,3] | reduce .[] as $x (0; . + $x)", &["6"]),
        ("reduce range(5) as $i ([]; . + [$i])", &["[0,1,2,3,4]"]),
        ("[[1,2],[3]] | [.[] | [.[] | . * 10]]", &["[[10,20],[30]]"]),
        (r#"{"a":1,"b":2} | [.[]?] | length"#, &["2"]),
        (r#""\([range(3)])""#, &[r#""[0,1,2]""#]),
        (
            "[[1], 2] | try [.[] | .[]] catch .",
            &[r#""Cannot iterate over number (2)""#],
        ),
        ("[range(3) | -.]", &["[-0,-1,-2]"]),
    ];
    for (filter, want) in leafed {
        let filter = format!("{R}{filter}");
        assert_eq!(machine(&filter), ok(want), "{filter}");
        let own = own_instructions(&filter);
        assert!(
            own.contains("Leaf") && !own.contains("Each") && !own.contains("Range"),
            "{filter}: {own:?}"
        );
    }
    let native: &[(&str, &[&str])] = &[
        ("[1,2,3] | first(.[])", &["1"]),
        ("[1,2,3] | [limit(2; .[])]", &["[1,2]"]),
        ("[1,2,3] | [label $x | .[] | ., break $x]", &["[1]"]),
        ("[1,2,3] | [.[] | r]", &["[1,2,3]"]),
        // `select` is the prelude's: a call.
        ("[3,1,2] | [.[] | select(. > 1)]", &["[3,2]"]),
        ("[range(0; 3) | -.]", &["[-0,-1,-2]"]),
        ("[1,2] | [.[] | debug]", &["[1,2]"]),
        ("[[1,2],[3,4]] | reduce .[] as [$a, $a] (0; . + $a)", &["6"]),
        ("[1,2,3] | .[] | . + 1", &["2", "3", "4"]),
    ];
    for (filter, want) in native {
        let filter = format!("{R}{filter}");
        assert_eq!(machine(&filter), ok(want), "{filter}");
        let own = own_instructions(&filter);
        assert!(
            own.contains("Each") || own.contains("Range"),
            "{filter}: {own:?}"
        );
    }
    // An error inside a leaf ends it where jq's run ends, after nothing is output.
    assert_eq!(
        machine(&format!(
            r#"{R}[range(3) | if . == 1 then error("e") else . end]"#
        )),
        Answer {
            outputs: Vec::new(),
            error: Some(String::from("e")),
        }
    );
    // Step 1's leaves declined the constructor and the interpolation.
    for (filter, _) in [&leafed[2], &leafed[7]] {
        assert!(machine_built(SHIPPED, &format!("{R}{filter}"), Build::NARROW).is_err());
    }
}

/// #7977 step 7: an object constructor, a string interpolation, an index, a slice and a C
/// builtin that hold no call are still one leaf each, as step 3 made them; the same nodes holding
/// a call run as jq's code for them (`INSERT`, operands stored for the call's leaf). Both answer
/// as jq 1.7.1 does.
#[test]
fn a_call_free_constructor_is_still_one_leaf_7977() {
    const R: &str = "def r: if false then r else . end; ";
    const INPUT: &str = r#"{"a":1,"k":"a","x":[1,2]} | "#;
    let free = r#"[{a: 1, b: .x}, "\(.a)-\(.k)", .[.k], .x[.a:], ("ab" | ltrimstr("\(.[0:1])")), {(.k): [.x[]?]}]"#;
    let filter = format!("{R}{INPUT}{free}");
    assert_eq!(
        machine(&filter),
        ok(&[r#"[{"a":1,"b":[1,2]},"1-a",1,[2],"b",{"a":[1,2]}]"#]),
        "{filter}"
    );
    let own = own_instructions(&filter);
    assert!(
        own.contains("Leaf") && !own.contains("Insert") && !own.contains("Store"),
        "{filter}: {own:?}"
    );
    let called = r#"[{a: r, b: (.x | r)}, "\(r | .a)", .[r | .k], .x[r | .a:], ("ab" | ltrimstr("\(r | .[0:1])")), {(r | .k): [.x[] | r]}]"#;
    let filter = format!("{R}{INPUT}{called}");
    assert_eq!(
        machine(&filter),
        ok(&[r#"[{"a":{"a":1,"k":"a","x":[1,2]},"b":[1,2]},"1",1,[2],"b",{"a":[1,2]}]"#]),
        "{filter}"
    );
    let own = own_instructions(&filter);
    assert!(
        own.contains("Insert") && own.contains("Store") && own.contains("Kill"),
        "{filter}: {own:?}"
    );
}

/// A leaf reads its free variables from the slots where they are (#7977 step 3), at any level
/// out, under a name the leaf binds again itself, and from a definition's `$` parameter. Every
/// answer is jq 1.7.1's.
#[test]
fn a_leaf_reads_its_variables_from_the_slots_7977() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, want) in [
        ("2 as $n | [range($n) | . + $n]", "[2,3]"),
        ("1 as $x | [range(2) | (10 as $x | $x), $x]", "[10,1,10,1]"),
        (
            "5 as $k | def g($m): [range($m) | . * $k]; g(3)",
            "[0,5,10]",
        ),
        ("[1,2] as $a | [$a[] | . + ($a | length)]", "[3,4]"),
        (
            "def f($n): if $n == 0 then [range(3) | . + $n] else f($n - 1) end; f(2)",
            "[0,1,2]",
        ),
        (
            "3 as $a | 4 as $b | {s: [$a, $b], t: [range($a) | $b]}",
            r#"{"s":[3,4],"t":[4,4,4]}"#,
        ),
    ] {
        let filter = format!("{R}{filter}");
        assert_eq!(machine(&filter), ok(&[want]), "{filter}");
        // Step 1's leaves answer the same, where they take the program (not the constructor).
        if let Ok(narrow) = machine_built(SHIPPED, &filter, Build::NARROW) {
            assert_eq!(narrow, ok(&[want]), "{filter}");
        }
    }
}

/// Recursive programs whose bodies hold `[...]`, `reduce`, `length`, `.[]`, `range`, `first`,
/// `limit`, a label, `//`, `try` and an effect, in and around what can be a leaf.
fn leaf_program() -> impl Strategy<Value = String> {
    let gen = prop_oneof![
        Just(".[]"),
        Just(".[]?"),
        Just("range(3)"),
        Just("range(.[0]? // 2)"),
        Just("(.[] | . * 2)"),
        Just("(1, 2)"),
        Just("empty"),
    ];
    let wrap = prop_oneof![
        Just("[G]"),
        Just("([G] | length)"),
        Just("reduce G as $x (0; . + $x)"),
        Just("first(G)"),
        Just("[limit(2; G)]"),
        Just("(label $l | G | ., break $l)"),
        Just("(G // 7)"),
        Just("try (G | if . == 2 then error(\"e\") else . end) catch 9"),
        Just("[G | select(. > 0)]"),
        Just("{a: [G]}"),
        Just("[G | debug]"),
        Just("(G)"),
        Just("[G | f($n - 1)]"),
    ];
    (
        gen,
        wrap,
        prop_oneof![Just("[1,2,3]"), Just("[4]"), Just("[]"), Just("5")],
    )
        .prop_map(|(g, w, input)| {
            let body = w.replace('G', g);
            format!("def f($n): if $n <= 0 then . else [{input} | {body}] end; [{input} | f(2)]")
        })
}

std::thread_local! {
    /// What [`fake_memory`] answers on this thread, and how many times it was asked.
    static FAKE_MEMORY: core::cell::Cell<(usize, usize, u32)> = const { core::cell::Cell::new((0, 0, 0)) };
}

/// A memory probe for the tests (#8064): answers the bytes set for this thread, growing by the
/// step set with them at each sample, and counts how often it is asked.
fn fake_memory() -> Option<usize> {
    FAKE_MEMORY.with(|cell| {
        let (bytes, step, asked) = cell.get();
        cell.set((bytes + step, step, asked + 1));
        Some(bytes)
    })
}

/// `limits` with [`fake_memory`] as the probe against `limit`, starting at `bytes` and growing
/// by `step` a sample.
fn probed(limits: Limits, limit: usize, bytes: usize, step: usize) -> Limits {
    FAKE_MEMORY.with(|cell| cell.set((bytes, step, 0)));
    Limits {
        memory: Some(MemoryProbe {
            sample: fake_memory,
            limit,
        }),
        ..limits
    }
}

/// How many times [`fake_memory`] was asked since [`probed`].
fn samples() -> u32 {
    FAKE_MEMORY.with(|cell| cell.get().2)
}

/// A run whose process holds more than the limit is refused, uncatchably, whatever the program
/// does: a collector, a fold's state, a recursion that collects nothing (#8064). It is refused
/// with the memory bound's own wording at a check point or an accumulator's growth, and with the
/// recursion wording at a control stack's growth, which can come first: a run that cannot grow
/// its stacks is too deep for its memory. A run too short to reach a sample (fewer check points
/// than the first interval) holds too little to matter and is not sampled.
#[test]
fn past_the_memory_limit_a_run_is_refused_8064() {
    for filter in [
        "[def f: ., (. + 1 | f); 0 | f] | length",
        "reduce (def f: ., (. + 1 | f); 0 | f) as $x (null; [$x, .]) | length",
        "def f: [range(10)] as $a | f, ($a | length); f | empty",
        r#"[try (def f: ., (. + 1 | f); 0 | f) catch "caught"]"#,
    ] {
        let answer = machine_within(probed(SHIPPED, 1 << 20, 2 << 20, 0), filter);
        assert!(answer.outputs.is_empty(), "{filter}: {answer:?}");
        let error = answer.error.unwrap_or_default();
        assert!(
            [
                "memory limit exceeded",
                "f/0 exceeded maximum recursion depth",
                "exceeded maximum recursion depth",
            ]
            .contains(&error.as_str()),
            "{filter}: {error}"
        );
    }
    // A collector whose stacks need not grow is refused at a check point, with the memory
    // wording: one round's frames fit in the stacks a first call grows to.
    let answer = machine_within(
        probed(SHIPPED, 1 << 20, 2 << 20, 0),
        "def f($n): if $n < 100 then [range(20)] as $a | f($n + 1) else $n end; f(0)",
    );
    assert!(
        answer
            .error
            .as_deref()
            .is_some_and(|e| e.ends_with("memory limit exceeded")),
        "{answer:?}"
    );
}

/// [`COLLECTED_ENTRIES`] is what the shipped `recurse` can deliver: its node cap at a node per
/// [`FREE_ENTRIES`] units (#8241, #5378).
#[test]
fn the_collected_bound_is_the_shipped_recurse_cap_8241() {
    use crate::jq::eval::{RECURSE_MAX_ITEMS, RECURSE_SIZE_PER_NODE};
    assert_eq!(FREE_ENTRIES, RECURSE_SIZE_PER_NODE);
    assert_eq!(COLLECTED_ENTRIES, RECURSE_MAX_ITEMS * RECURSE_SIZE_PER_NODE);
    assert_eq!(SHIPPED.collected, COLLECTED_ENTRIES);
}

/// A 200-level chain of `{x: ...}` and the walk down it: 200 paths, of 0 to 199 keys.
const CHAIN: &str = "reduce range(200) as $i (null; {x: .})";
const WALK: &str = "path(recurse(.x; . != null))";

/// The entries a collector of the first `n` paths of [`WALK`] is charged: those past the 64th of
/// each path.
fn walk_charge(n: usize) -> usize {
    (0..n).map(|keys| keys.saturating_sub(FREE_ENTRIES)).sum()
}

/// A path walk with no end under a collector is refused once the collector holds more path keys
/// past the 64th of each path than [`Limits::collected`] allows (#8241), with the memory bound's
/// wording and uncatchably, whether the walk is the prelude's `recurse`, a slice or a `def` of
/// its own: each path is a key longer than the last, so the collector holds O(n²) keys after n
/// outputs while the control state grows by O(n). The shipped evaluators refuse the `recurse`
/// walks at their node cap (`recurse: maximum nodes exceeded`) and run the `def` until memory runs
/// out; jq 1.7.1 runs each until its allocation fails.
#[test]
fn a_collected_path_walk_with_no_end_is_refused_8241() {
    let limits = Limits {
        collected: 10_000,
        ..SHIPPED
    };
    for filter in [
        r#"[path(recurse(.["x"]))]"#,
        "[path(recurse(.[1:]))]",
        "def g(f): f; [path(g(recurse(.b)))]",
        "def r: ., (.x | r); [path(r)]",
        "def r: ., (.x | r); [path(r) | select(length > 0)]",
        r#"[try [path(recurse(.x))] catch "caught"]"#,
    ] {
        assert_eq!(
            machine_within(limits, filter),
            refused(0, "memory limit exceeded"),
            "{filter}"
        );
    }
}

/// The bound falls where the charge says: a collector of [`WALK`]'s 200 paths answers within a
/// bound of exactly their charge and is refused within one entry less. Paths of 64 keys or fewer
/// are charged nothing, so `[paths]` of a real document is never refused for its number of paths,
/// and a collector's charge is given back when it is handed on, so collecting again and again is
/// bounded by what one collector holds, not by what the run has collected in all (#8241).
#[test]
fn the_collected_bound_charges_the_entries_past_the_64th_8241() {
    let charge = walk_charge(200);
    assert_eq!(charge, 135 * 136 / 2);
    let at = |collected| Limits {
        collected,
        ..SHIPPED
    };
    let filter = format!("{CHAIN} | [{WALK}] | length");
    assert_eq!(machine_within(at(charge), &filter), ok(&["200"]));
    assert_eq!(
        machine_within(at(charge - 1), &filter),
        refused(0, "memory limit exceeded")
    );
    // A path of 64 keys is free, so the walk of a chain 65 levels deep is, and `[paths]` of a
    // chain 64 deep (its null leaf is 64 keys down); a key more is charged.
    let walk =
        |levels| format!("reduce range({levels}) as $i (null; {{x: .}}) | [{WALK}] | length");
    assert_eq!(machine_within(at(0), &walk(65)), ok(&["65"]));
    assert_eq!(
        machine_within(at(0), &walk(66)),
        refused(0, "memory limit exceeded")
    );
    let filter = "reduce range(64) as $i (null; {x: .}) | [paths] | length";
    assert_eq!(machine_within(at(0), filter), ok(&["64"]));
    // Ten collectors in a row, each within the bound: each gives its charge back.
    let filter = format!("{CHAIN} | [range(10) as $i | [{WALK}] | length] | add");
    assert_eq!(machine_within(at(charge), &filter), ok(&["2000"]));
    // Nested, the inner collector's charge is given back before the outer one is charged its
    // array of 200 paths, 136 entries past the 64th.
    let filter = format!("{CHAIN} | [[{WALK}]] | .[0] | length");
    assert_eq!(machine_within(at(charge), &filter), ok(&["200"]));
}

/// What the bound does not charge (#8241): an array another value shares, which holds nothing new
/// however often it is collected, and any array in code that tracks no path.
#[test]
fn the_collected_bound_charges_only_new_arrays_in_path_code_8241() {
    let limits = Limits {
        collected: 0,
        ..SHIPPED
    };
    // Step 1's leaves, so that the machine's own `APPEND` collects each of these.
    let narrow = |filter| machine_built(limits, filter, Build::NARROW).expect(filter);
    assert_eq!(
        narrow(
            "[range(100)] as $a | [path(recurse(.x; false))] as $p | [range(1000) | $a] | length"
        ),
        ok(&["1000"])
    );
    assert_eq!(
        narrow("def r: if false then r else . end; [range(1000) | [range(100)]] | length"),
        ok(&["1000"])
    );
    // A new array of 65 entries in code that tracks a path is charged, path or not.
    assert_eq!(
        narrow("[path(recurse(.x; false))] as $p | [range(1000) | [range(65)]] | length"),
        refused(0, "memory limit exceeded")
    );
}

/// The charge bookkeeping is O(1) per collector, however many are open at once (#8241): a
/// recursion D deep holds D open collectors, each charged one array, and the entries of
/// [`Vm::charges`] it reads grow with D, not D². The review of PR #8260 measured a search of the
/// open collectors at 2.64 s for D = 100,000 and 9.90 s for D = 200,000.
#[test]
fn the_charge_bookkeeping_reads_a_bounded_number_of_entries_per_collector_8241() {
    let reads = |depth: usize| {
        let filter = format!(
            "def r: if false then r else . end; [path(recurse(.x; false))] as $p | \
             def w: if . == 0 then 0 else [([range(65)] | r), (. - 1 | w)] | length end; {depth} | w"
        );
        let program = program(&filter);
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program).unwrap_or_else(|e| panic!("{e}"));
            let mut vm = Vm::new(&it, &code, SHIPPED);
            let mut out = Vec::new();
            let result = vm.exec(OwnedValue::Null, &mut |v| {
                out.push(v);
                true
            });
            assert!(result.is_ok(), "{depth}: {result:?}");
            assert_eq!(out, [OwnedValue::Int(2)], "{depth}");
            assert!(vm.charges.is_empty() && vm.collected == 0, "{depth}");
            vm.charge_reads
        })
    };
    let (small, large) = (reads(1000), reads(4000));
    assert!(small >= 1000, "{small}");
    assert!(large <= 4 * small + 16, "{small} then {large}");
}

/// A `?`, a `try` or a label around the walk inside the collector leaves a copy of each path in
/// a block its fork point protects, so `APPEND` copies the path out: the path is still charged,
/// as no other value shares it and the copy goes with the fork point (#8241, found in review
/// of PR #8260). An array a variable holds is still not charged, nor is one array the fork point
/// keeps and the collector takes again and again.
#[test]
fn a_walk_under_a_try_or_a_label_is_charged_8241() {
    let limits = Limits {
        collected: 10_000,
        ..SHIPPED
    };
    for filter in [
        "[path(recurse(.x))?]",
        "[try path(recurse(.x)) catch 0]",
        "[label $f | path(recurse(.x))]",
        "def w: ., (.x | w); [label $g | path(w)]",
    ] {
        let filter = format!("def r: if false then r else . end; {filter}");
        assert_eq!(
            machine_within(limits, &filter),
            refused(0, "memory limit exceeded"),
            "{filter}"
        );
    }
    let limits = Limits {
        collected: 0,
        ..SHIPPED
    };
    assert_eq!(
        machine_within(
            limits,
            "def r: if false then r else . end; [path(recurse(.x; false))] as $p | \
             [([range(100)] | r) | range(1000) as $i | .] | length"
        ),
        refused(0, "memory limit exceeded")
    );
    assert_eq!(
        machine_within(
            Limits {
                collected: 36,
                ..SHIPPED
            },
            "def r: if false then r else . end; [path(recurse(.x; false))] as $p | \
             [([range(100)] | r) | range(1000) as $i | .] | length"
        ),
        ok(&["1000"])
    );
}

/// A collector's charge leaves with it, however it ends (#8241): one an error, a `?` or a
/// `break` leaves is dropped as the backtrack passes the fork point that would resume its
/// `LOAD_ACC`, so a loop of collectors that each end that way holds one collection's charge, not
/// the sum. Each array of 100 entries is charged 36 against a bound of 50, so two charges held at
/// once would be refused. The shipped route and jq 1.7.1 answer each row as the machine does.
#[test]
fn a_collector_left_by_an_error_or_a_break_gives_its_charge_back_8241() {
    let limits = Limits {
        collected: 50,
        ..SHIPPED
    };
    const D: &str = "def r: if false then r else . end; [path(recurse(.x; false))] as $p | ";
    for (filter, want) in [
        (
            r#"[range(50) | try ([([range(100)] | r), error("x")]) catch 0] | length"#,
            "50",
        ),
        (
            r#"[range(50) | [range(4) as $i | [range(100)] | if $i == 1 then error("x") else r end]?] | length"#,
            "0",
        ),
        (
            "[range(50) | label $f | [([range(100)] | r), break $f]] | length",
            "0",
        ),
        (
            r#"[range(2) | [range(50) | try ([([range(100)] | r), error("x")]) catch 0] | length] | add"#,
            "100",
        ),
        (
            r#"def f: [([range(100)] | r), error("x")]; [range(50) | try f catch 0] | length"#,
            "50",
        ),
        // Two loops whose collectors sit in different slots: the first loop's last collector,
        // left by an error, has given its charge back before the second loop's starts.
        (
            r#"([range(50) | try ([([range(100)] | r), error("x")]) catch 0] | length), ([range(50) | try ([([range(100)] | r), error("x")]) catch 0] | length)"#,
            "50\n50",
        ),
        // Two definitions whose collectors sit in different slots of the same frame base: the
        // one an error left gives its charge back as the error unwinds its frame.
        (
            r#"def g: [([range(100)] | r), error("x")]; def h: 1 as $a | 2 as $b | [([range(100)] | r), error("y")]; [range(50) | try (if . % 2 == 0 then g else h end) catch 0] | length"#,
            "50",
        ),
        (
            "[range(50) | first([([range(100)] | r)]) | length] | add",
            "50",
        ),
    ] {
        let filter = format!("{D}{filter}");
        let want: Vec<&str> = want.split('\n').collect();
        assert_eq!(machine_within(limits, &filter), ok(&want), "{filter}");
    }
    // A collector that holds both arrays at once is refused, and so is a collector open around
    // another that holds one each: the charge is what the live collectors hold together.
    let filter = format!("{D}[([range(100)] | r), ([range(100)] | r)] | length");
    assert_eq!(
        machine_within(limits, &filter),
        refused(0, "memory limit exceeded")
    );
    let filter = format!("{D}[([range(100)] | r), ([([range(100)] | r)] | length)] | length");
    assert_eq!(
        machine_within(limits, &filter),
        refused(0, "memory limit exceeded")
    );
}

/// The forms of holding a path walk's outputs that #8241's collector charge does not see, each
/// with `def r: if false then r else . end;`: a fork point inside the collector's body, a path
/// wrapped, a variable, `limit` and a `reduce` state.
const HELD_WALKS: [&str; 10] = [
    r#"[path(recurse(.["x"])) | first(.)]"#,
    r#"[path(recurse(.["x"])) | (r, 1)]"#,
    r#"[path(recurse(.["x"])) | first(r)]"#,
    r#"[path(recurse(.["x"])) | limit(1; r)]"#,
    r#"[path(recurse(.["x"])) | label $l | (r, break $l)]"#,
    r#"[path(recurse(.["x"])) | try (r, error("e")) catch empty]"#,
    r#"[path(recurse(.["x"])) | [.]]"#,
    "def w: ., (.x | w); [path(w) as $p | $p]",
    "def w: ., (.x | w); [limit(100000; path(w))]",
    "def w: ., (.x | w); reduce path(w) as $p ([]; . + [$p])",
];

/// `filter`'s answer within `limits`, and whether [`Vm::charge_walk`] refused it.
fn walk_answer(limits: Limits, filter: &str) -> (Result<(), String>, bool) {
    let program = program(filter);
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program).unwrap_or_else(|e| panic!("{filter}: {e}"));
        let mut vm = Vm::new(&it, &code, limits);
        let result = vm.exec(OwnedValue::Null, &mut |_| true);
        (
            result.map_err(|raise| format!("{raise:?}")),
            vm.walk_refused,
        )
    })
}

/// A path walk with no end is refused however it holds its outputs (#8269): the keys of the paths
/// it has output that the program still holds are charged, past the 64th key of each path, read
/// from samples `PATH_END` takes, uncatchably, with the memory bound's wording. A fake probe that
/// reads 1 MiB more at each sample, against a limit of 512 MiB, ends a regression with the memory
/// limit's refusal, of the same wording, rather than filling the machine, and the test tells the
/// two apart.
#[test]
fn a_path_walk_with_no_end_is_refused_however_it_is_held_8269() {
    let limits = Limits {
        collected: 10_000,
        ..SHIPPED
    };
    for walk in HELD_WALKS {
        for filter in [
            format!("def r: if false then r else . end; {walk} | length"),
            format!(r#"def r: if false then r else . end; try ({walk} | length) catch "caught""#),
        ] {
            let capped = probed(limits, 512 << 20, 0, 1 << 20);
            let (result, by_walk) = walk_answer(capped, &filter);
            assert!(
                result
                    .as_ref()
                    .is_err_and(|e| e.contains("memory limit exceeded")),
                "{filter}: {result:?}"
            );
            assert!(
                by_walk,
                "{filter}: refused by the memory limit, not the walk"
            );
        }
    }
}

/// A walking `paths` leaf (#8357) charges its paths past the 64th key as a `path(f)` does (#8269):
/// a program that holds them is refused by the walk's charge, as the prelude's `path(..)` was,
/// and one that holds only what it builds from each (its length) answers as jq 1.7.1 does
/// (`/usr/bin/jq -nc`: 45150 at 300 levels).
#[test]
fn a_walking_paths_leaf_charges_the_paths_it_outputs_8357() {
    let limits = Limits {
        collected: 10_000,
        ..SHIPPED
    };
    const DEEP: &str = "def r: if false then r else . end; reduce range(300) as $i (0; [.])";
    for held in [
        "[paths | select(length > 0)] | length",
        "[paths | [.]] | length",
        "[paths as $p | $p] | length",
    ] {
        let filter = format!("{DEEP} | {held}");
        let capped = probed(limits, 512 << 20, 0, 1 << 20);
        let (result, by_walk) = walk_answer(capped, &filter);
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.contains("memory limit exceeded")),
            "{filter}: {result:?}"
        );
        assert!(
            by_walk,
            "{filter}: refused by the memory limit, not the walk"
        );
    }
    let filter = format!("{DEEP} | [paths | length] | add");
    assert_eq!(machine_within(limits, &filter), ok(&["45150"]), "{filter}");
}

/// The walk's charge falls where its keys say: [`WALK`]'s 200 paths wrapped answer within a bound
/// of exactly their keys past the 64th and are refused within one less (the charge is checked when
/// the keys pass the bound), and ten walks in a row that each drop their result still answer within
/// it, since only one walk's paths are held at once (#8269, #8382). Each form answers as jq 1.7.1
/// does within the bound (`/usr/bin/jq -nc`). What a program builds from each path, a string or its
/// keys one by one, is not the path, and is not charged at all.
#[test]
fn the_walk_charge_falls_where_its_keys_say_8269() {
    let charge = walk_charge(200);
    let at = |collected| Limits {
        collected,
        ..SHIPPED
    };
    let filter = format!("{CHAIN} | [{WALK} | [.]] | length");
    assert_eq!(machine_within(at(charge), &filter), ok(&["200"]));
    assert_eq!(
        machine_within(at(charge - 1), &filter),
        refused(0, "memory limit exceeded")
    );
    let filter = format!("{CHAIN} | [range(10) as $i | [{WALK} | [.]] | length] | add");
    assert_eq!(machine_within(at(charge), &filter), ok(&["2000"]));
    for (body, want) in [
        ("first(.)", "200"),
        ("(r, 1)", "400"),
        ("first(r)", "200"),
        ("limit(1; r)", "200"),
        ("label $l | (r, break $l)", "200"),
        (r#"try (r, error("e")) catch empty"#, "200"),
        ("[.]", "200"),
    ] {
        let filter =
            format!("def r: if false then r else . end; {CHAIN} | [{WALK} | {body}] | length");
        assert_eq!(machine_within(at(charge), &filter), ok(&[want]), "{filter}");
        assert_eq!(
            machine_within(at(charge - 1), &filter),
            refused(0, "memory limit exceeded"),
            "{filter}"
        );
    }
    for (filter, want) in [
        (
            format!(
                "def w: if . == null then empty else ., (.x | w) end; \
                 {CHAIN} | [path(w) as $p | $p] | length"
            ),
            "200",
        ),
        (
            "def w: ., (.x | w); [limit(200; path(w))] | map(length) | add".to_string(),
            "19900",
        ),
        (
            "def w: ., (.x | w); reduce limit(200; path(w)) as $p ([]; . + [$p]) | \
             map(length) | add"
                .to_string(),
            "19900",
        ),
    ] {
        assert_eq!(machine_within(at(charge), &filter), ok(&[want]), "{filter}");
        assert_eq!(
            machine_within(at(charge - 1), &filter),
            refused(0, "memory limit exceeded"),
            "{filter}"
        );
    }
    for (filter, want) in [
        (
            format!("{CHAIN} | [{WALK} | tostring] | map(length) | add"),
            "79801",
        ),
        (format!("{CHAIN} | [{WALK}[]] | length"), "19900"),
    ] {
        assert_eq!(machine_within(at(0), &filter), ok(&[want]), "{filter}");
    }
}

/// A walk past the bound that holds none of its paths answers as jq 1.7.1 does, whatever else
/// the program holds (#8269): its 2000 paths come to 1935 * 1936 / 2 keys past the 64th, about
/// 187 times the bound, and it holds their lengths, a string built from each (600 strings of 5 KB
/// and up, which made the process grow by the 80 KB a gate on growth allowed, found in review of
/// PR #8290), or only the last path. Holding every path, or every other one, it is refused.
#[test]
fn a_walk_that_holds_none_of_its_paths_is_not_refused_8269() {
    let limits = Limits {
        collected: 10_000,
        ..SHIPPED
    };
    const W: &str = "def w: ., (.x | w); ";
    for (filter, want) in [
        ("[limit(2000; path(w)) | length] | add", "1999000"),
        (
            r#"[limit(600; path(w)) | "y" * (5000 + length)] | length"#,
            "600",
        ),
        (
            "reduce limit(2000; path(w)) as $p (null; $p) | length",
            "1999",
        ),
        (
            "[limit(2000; path(w)) as $p | $p | length] | add",
            "1999000",
        ),
    ] {
        let filter = format!("{W}{filter}");
        assert_eq!(machine_within(limits, &filter), ok(&[want]), "{filter}");
    }
    for filter in [
        "[limit(2000; path(w)) | [.]] | length",
        "[limit(2000; path(w)) | select(length % 2 == 0) | [.]] | length",
    ] {
        let filter = format!("{W}{filter}");
        assert_eq!(
            machine_within(limits, &filter),
            refused(0, "memory limit exceeded"),
            "{filter}"
        );
    }
}

/// #8382: a run counts all its path walks (`path(f)` and walking `paths` leaves) together on one
/// run-wide `WalkCharge`, so a walk with no end made of many `path(f)` calls, or several walks
/// held at once, is refused by the walk charge uncatchably with the memory bound's wording.
#[test]
fn many_path_calls_holding_paths_are_charged_together_8382() {
    let limits = Limits {
        collected: 10_000,
        ..SHIPPED
    };
    const G_CLOSURE: &str = "def g(p): path(p), g(p|.x); ";
    const G_INDEX: &str =
        "def r: if false then r else . end; def g($n): path(r | getpath([range($n)|\"x\"])), g($n+1); ";
    for walk in [
        format!("{G_CLOSURE}[g(.) | [.]] | length"),
        format!("{G_CLOSURE}[g(.) as $p | $p] | length"),
        format!("{G_INDEX}[g(0) | [.]] | length"),
        format!("{G_INDEX}[g(0) as $p | $p] | length"),
    ] {
        for filter in [walk.clone(), format!(r#"try ({walk}) catch "caught""#)] {
            // Under `no_std`, `LeafMeter` has no clock and samples on every growth of
            // `[range($n)|"x"]`, so use 32 KiB/sample (16,384 samples before the 512 MiB safety
            // backstop trips) rather than 1 MiB/sample.
            let capped = probed(limits, 512 << 20, 0, 1 << 15);
            let (result, by_walk) = walk_answer(capped, &filter);
            assert!(
                result
                    .as_ref()
                    .is_err_and(|e| e.contains("memory limit exceeded")),
                "{filter}: {result:?}"
            );
            assert!(
                by_walk,
                "{filter}: refused by the memory limit, not the walk"
            );
        }
    }
    // Two separate walks held at once are charged together: each has walk_charge(150) = 3655 keys
    // past the 64th (7310 together), so they answer at 7310 and are refused by the walk at 5000.
    let pair = format!(
        "{G_INDEX}[limit(150; g(0)) | [.]] as $a | [limit(150; g(0)) | [.]] as $b | \
         ($a | length) + ($b | length)"
    );
    let each = walk_charge(150);
    assert_eq!(
        machine_within(
            Limits {
                collected: 2 * each,
                ..SHIPPED
            },
            &pair
        ),
        ok(&["300"])
    );
    let (result, by_walk) = walk_answer(
        probed(
            Limits {
                collected: 5_000,
                ..SHIPPED
            },
            512 << 20,
            0,
            1 << 15,
        ),
        &pair,
    );
    assert!(
        result
            .as_ref()
            .is_err_and(|e| e.contains("memory limit exceeded")),
        "{pair}: {result:?}"
    );
    assert!(by_walk, "{pair}: refused by the memory limit, not the walk");

    // Multiple walking `paths` leaves held at once are charged together as well: five walks of a
    // 150-level chain come to 5 * 3655 = 18275 keys past the 64th.
    let multi_paths = "def r: if false then r else . end; \
         reduce range(150) as $i (0; [.]) | [range(5) as $i | paths | [.]] | length";
    let (result, by_walk) = walk_answer(probed(limits, 512 << 20, 0, 1 << 20), multi_paths);
    assert!(
        result
            .as_ref()
            .is_err_and(|e| e.contains("memory limit exceeded")),
        "{multi_paths}: {result:?}"
    );
    assert!(
        by_walk,
        "{multi_paths}: refused by the memory limit, not the walk"
    );
}

/// #8382: many `path(f)` or `paths` calls past the bound that hold none of their path arrays
/// still answer as jq 1.7.1 does (`/usr/bin/jq -nc`), and `[g(0) | tostring]` stays out of the
/// walk charge (bounded by the memory limit alone).
#[test]
fn many_path_calls_holding_nothing_are_not_refused_8382() {
    let limits = Limits {
        collected: 10_000,
        ..SHIPPED
    };
    const G_CLOSURE: &str = "def g(p): path(p), g(p|.x); ";
    const G_INDEX: &str =
        "def r: if false then r else . end; def g($n): path(r | getpath([range($n)|\"x\"])), g($n+1); ";
    for (filter, want) in [
        (
            format!("{G_CLOSURE}[limit(500; g(.)) | length] | add"),
            "124750",
        ),
        (
            format!("{G_INDEX}[limit(600; g(0)) | length] | add"),
            "179700",
        ),
        (
            format!("{G_INDEX}[limit(600; g(0)) | tostring] | map(length) | add"),
            "719401",
        ),
        (
            format!("{G_INDEX}reduce limit(600; g(0)) as $p (null; $p) | length"),
            "599",
        ),
        (
            format!(r#"{G_INDEX}[limit(600; g(0)) | "y" * (5000 + length)] | length"#),
            "600",
        ),
        (
            "def r: if false then r else . end; \
             reduce range(150) as $i (0; [.]) | [range(20) as $i | paths | length] | add"
                .to_string(),
            "226500",
        ),
    ] {
        assert_eq!(machine_within(limits, &filter), ok(&[want]), "{filter}");
    }
}

/// #8382: nested `path(...)` keeps each `PATH_BEGIN`'s register independent and charges inner and
/// outer outputs once each without double-counting; `Vm::walk` retains at most `2 * WALK_SAMPLES`
/// (64) samples, drops them on `into_spare`, starts fresh on a new/restarted `Vm`, and allocates
/// nothing when a run reads a document through its index without deep path walks.
#[test]
fn nested_paths_and_vm_walk_lifecycle_8382() {
    let limits = Limits {
        collected: 10_000,
        ..SHIPPED
    };
    const NEST: &str =
        "def r: if false then r else . end; def nest($n): path((path(r | getpath([range($n)|\"x\"])) as $inner | \
         r | getpath([range($n)|\"x\"]))), nest($n+1); ";
    // Unbounded nested paths holding outer arrays are refused by the walk charge.
    let (result, by_walk) = walk_answer(
        probed(limits, 512 << 20, 0, 1 << 15),
        &format!("{NEST}[nest(0) | [.]] | length"),
    );
    assert!(
        result
            .as_ref()
            .is_err_and(|e| e.contains("memory limit exceeded")),
        "nested unbounded: {result:?}"
    );
    assert!(by_walk, "nested unbounded: refused by memory, not walk");
    // Bounded nested paths holding only the outer 200 paths (9180 keys <= 10_000) answer as jq
    // 1.7.1 does, since the dropped inner paths are discarded by sampling.
    assert_eq!(
        machine_within(
            limits,
            &format!("{NEST}[limit(200; nest(0)) | [.]] | length")
        ),
        ok(&["200"])
    );
    // Bounded nested paths holding neither inner nor outer answer well past the bound.
    assert_eq!(
        machine_within(
            limits,
            &format!("{NEST}[limit(500; nest(0)) | length] | add")
        ),
        ok(&["124750"])
    );
    // An outer `path(...)` whose subexpression holds an inner walk refuses when unbounded and
    // keeps its outer register intact when bounded.
    let (result, by_walk) = walk_answer(
        probed(limits, 512 << 20, 0, 1 << 20),
        "def w: ., (.x | w); path([path(w) | [.]] as $held | .x)",
    );
    assert!(
        result
            .as_ref()
            .is_err_and(|e| e.contains("memory limit exceeded")),
        "outer path holding inner walk: {result:?}"
    );
    assert!(by_walk, "outer path holding inner walk: refused by memory");
    assert_eq!(
        machine_within(
            limits,
            "def w: ., (.x | w); path([limit(200; path(w)) | [.]] as $held | .x)"
        ),
        ok(&[r#"["x"]"#])
    );

    // Sample retention is capped at 2 * WALK_SAMPLES (64) and reset across `into_spare` /
    // `with_spare` (restarted or next-document run).
    let filter =
        "def r: if false then r else . end; def g($n): path(r | getpath([range($n)|\"x\"])), g($n+1); \
         [limit(600; g(0)) | length] | add";
    let prog = program(filter);
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &prog).expect("compiles");
        let mut vm = Vm::new(&it, &code, limits);
        assert!(vm.exec(OwnedValue::Null, &mut |_| true).is_ok());
        assert!(vm.walk.keys > limits.collected);
        assert!(vm.walk.samples.len() <= 2 * WALK_SAMPLES);
        let spare = vm.into_spare();
        let vm2 = Vm::with_spare(&it, &code, limits, spare, None);
        assert_eq!(vm2.walk.keys, 0);
        assert_eq!(vm2.walk.step, 0);
        assert_eq!(vm2.walk.samples.len(), 0);
        assert_eq!(vm2.walk.samples.capacity(), 0);
    });

    // A program that reads documents through their index (`Compiled::reads_documents`) and runs no
    // deep walk leaves `Vm::walk` untouched with zero heap allocation.
    let doc_prog = decide(&program(
        "def r($n): if $n == 0 then . else r($n - 1) end; r(1)",
    ))
    .expect("takes");
    assert!(doc_prog.reads_documents());
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let mut vm = Vm::new(&it, &doc_prog.code, limits);
        assert!(vm.exec(OwnedValue::Int(42), &mut |_| true).is_ok());
        assert_eq!(vm.walk.keys, 0);
        assert_eq!(vm.walk.step, 0);
        assert_eq!(vm.walk.samples.capacity(), 0);
    });
}

/// With a probe no loop is refused for its outputs: past the shipped output bound a loop answers
/// as jq 1.7.1 answers it, and one that never ends meets its rounds; without one (a library
/// caller that installs none), the shipped bound stands, so no run is unbounded (#8064).
#[test]
fn a_probe_lifts_the_output_bound_8064() {
    let limits = small(BUDGET, 1000, 100);
    let filter = "[def f: if . < 900 then ., (. + 1 | f) else empty end; 0 | f] | length";
    assert_eq!(
        machine_within(probed(limits, usize::MAX, 1 << 20, 0), filter),
        ok(&["900"])
    );
    assert_eq!(
        machine_within(limits, filter),
        refused(0, "f/0: maximum outputs exceeded")
    );
    assert_eq!(
        machine_within(
            probed(limits, usize::MAX, 1 << 20, 0),
            "def f: ., (. + 1 | f); 0 | f"
        ),
        refused(1001, "f/0 exceeded maximum recursion depth")
    );
    assert_eq!(
        machine_within(
            probed(small(BUDGET, 1 << 24, 1 << 20), usize::MAX, 1 << 20, 0),
            "def h($m): if $m < 16132 then $m, h($m + 1) else empty end; \
             def f: if . < 65 then h(0), (. + 1 | f) else empty end; [0 | f] | length"
        ),
        ok(&["1048580"])
    );
}

/// The probe is asked rarely while memory stands still: at most once a millisecond, so a run
/// far from the limit pays for a few system calls a millisecond at most; and a run is refused at
/// the first sample that reads past the limit.
#[test]
fn the_memory_is_sampled_at_most_once_a_millisecond_while_it_stands_still_8064() {
    let filter = "def f: if . < 200000 then . + 1 | f else . end; 0 | f";
    let started = std::time::Instant::now();
    assert_eq!(
        machine_within(probed(SHIPPED, 1 << 30, 1 << 20, 0), filter),
        ok(&["200000"])
    );
    let millis = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
    assert!(
        samples() <= millis.saturating_add(2),
        "{} samples in {millis} ms",
        samples()
    );
    // From 1 MiB, 16 MiB more at each sample (the clock's or a growth's), towards 64 MiB: the
    // fifth reads 65 MiB, or a growth's sample before it finds no room for the old block.
    let answer = machine_within(
        probed(SHIPPED, 64 << 20, 1 << 20, 16 << 20),
        "[def f: ., (. + 1 | f); 0 | f] | length",
    );
    assert!(
        answer
            .error
            .as_deref()
            .is_some_and(|e| e.ends_with("memory limit exceeded")),
        "{answer:?}"
    );
    assert!(samples() <= 5, "{} samples", samples());
}

/// A growth of a stack or an accumulator goes by the last sample of the memory while it is under a
/// millisecond old and the growth fits in half the room it left, so a run of small growths reads
/// the memory about once a period of the CPU's counter ([`ticks::per_millisecond`]: a millisecond
/// on ARM64, a million ticks on x86_64, a quarter of one at 4 GHz), as a run of check points reads
/// it about once a millisecond, instead of at every growth (#8282: three reads a record on NDJSON,
/// one per container on a walk, each a system call). Without it the same run reads at nearly every
/// growth.
#[cfg(feature = "std")]
#[test]
fn a_run_of_growths_samples_the_memory_at_most_once_a_millisecond_8282() {
    // 20,000 collectors of five values each, the machine's own (`NARROW`): two growths each.
    let filter = "[range(20000) | [., . + 1, . + 2, . + 3, . + 4]] | length";
    let started = std::time::Instant::now();
    let counted = ticks::now();
    assert_eq!(
        machine_built(probed(SHIPPED, 1 << 30, 1 << 20, 0), filter, Build::NARROW),
        Ok(ok(&["20000"]))
    );
    let periods = ticks::now().wrapping_sub(counted) / ticks::per_millisecond().max(1);
    let periods = u32::try_from(periods).unwrap_or(u32::MAX);
    let millis = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
    // At most one a period of the counter for the growths, one a millisecond for the check
    // points' clock, which keeps its own period, and one a [`GROWTH_BACKSTOP`] growths.
    let backstops = 40_000 / u32::from(GROWTH_BACKSTOP);
    assert!(
        samples()
            <= periods
                .saturating_add(millis)
                .saturating_add(backstops)
                .saturating_add(4),
        "{} samples in {millis} ms, {periods} periods of the counter",
        samples()
    );
    let every = Build {
        skips: false,
        ..Build::NARROW
    };
    assert_eq!(
        machine_built(probed(SHIPPED, 1 << 30, 1 << 20, 0), filter, every),
        Ok(ok(&["20000"]))
    );
    assert!(samples() >= 40_000, "{} samples", samples());
}

/// Going by the last sample changes no answer and no refusal while the memory read stands still
/// (#8282): a growth is let through on it only when it would have been on a reading, since the
/// reading is the last sample. Collectors and recursions with and without frames to keep, against
/// limits from 16 KiB to 1 MiB above what the process holds, on the machine's own collectors. (A
/// fold's state is refused only as the memory read grows, which a probe that stands still never
/// shows.)
#[test]
fn going_by_the_last_sample_changes_no_answer_8282() {
    let filters = [
        "[def f: ., (. + 1 | f); 0 | f] | length",
        "[def f: [range(10)], (. + 1 | f); 0 | f] | length",
        "def f($n): if $n == 0 then 0 else f($n - 1) + 1 end; f(300000)",
        "def f: [range(100)] as $a | f, ($a | length); f | empty",
        "def f: if . > 0 then (. - 1 | f), . else . end; [64000 | f] | length",
        "[range(200000) | [., . + 1]] | length",
        "def f: if . < 100000 then . + 1 | f else . end; 0 | f",
    ];
    for room in [16 << 10, 256 << 10, 1 << 20] {
        for filter in filters {
            let probe = || probed(SHIPPED, (1 << 20) + room, 1 << 20, 0);
            let every = Build {
                skips: false,
                ..Build::NARROW
            };
            assert_eq!(
                machine_built(probe(), filter, Build::NARROW),
                machine_built(probe(), filter, every),
                "{filter} with {room} bytes of room"
            );
        }
    }
}

/// Memory the process takes between samples, which no estimate sees, cannot carry the machine
/// past the limit for longer than one window of the last sample (#8282): with the memory read
/// moved to just under the limit behind the sample's back, a small growth the sample would let
/// through is refused, with the memory wording, within [`GROWTH_BACKSTOP`] growths at the latest
/// (sooner when the counter's period ends first), where reading at every growth refuses the first.
/// A growth of half the room the sample left or more reads whatever the sample's age, and is
/// refused at once.
#[cfg(feature = "std")]
#[test]
fn growth_unseen_by_the_last_sample_is_refused_within_one_window_8282() {
    const LIMIT: usize = 64 << 20;
    const START: usize = 16 << 20;
    const SMALL: usize = 4096;
    let program = program(".");
    let set_memory = |bytes: usize| FAKE_MEMORY.with(|cell| cell.set((bytes, 0, cell.get().2)));
    // The growths a machine lets through before refusing one of `held` bytes, once the memory
    // read has moved to `LIMIT - SMALL` after its first sample at `START`; `None` if it never
    // refuses within twice the backstop.
    let refused_after = |skips: bool, held: usize| -> (Option<usize>, u32, bool) {
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile_built(&it, &program, true, true, true).expect("compiles");
            let mut vm: Vm<OwnedValue> = Vm::new(&it, &code, probed(SHIPPED, LIMIT, START, 0));
            vm.skips = skips;
            // The first growth has no sample to go by and reads.
            assert!(vm.growth_fits(SMALL, true));
            assert_eq!(samples(), 1);
            set_memory(LIMIT - SMALL);
            let before = samples();
            let at = (0..2 * usize::from(GROWTH_BACKSTOP)).find(|_| !vm.growth_fits(held, true));
            (at, samples() - before, vm.memory_over)
        })
    };
    // Reading at every growth refuses the first growth past the limit.
    assert_eq!(refused_after(false, 2 * SMALL), (Some(0), 1, true));
    // Going by the last sample refuses it within one window.
    let (at, reads, over) = refused_after(true, 2 * SMALL);
    let at = at.expect("refused");
    assert!(
        at <= usize::from(GROWTH_BACKSTOP),
        "refused after {at} growths"
    );
    assert_eq!((reads, over), (1, true), "one read, the refusing one");
    // A growth of half the room the sample left (`LIMIT - START`) or more always reads, and is
    // refused at once.
    let half = (LIMIT - START) / 2;
    assert_eq!(refused_after(true, half), (Some(0), 1, true));
    assert_eq!(refused_after(true, half + 1), (Some(0), 1, true));
}

/// A value built counts towards the next sample by its size, estimated in O(1) (a string's
/// bytes, a container's entries at a slot each): a string that doubles is sampled as soon as what
/// it built could have spent half the room, and is refused at a doubling past the limit, never
/// reaching its 1 GiB answer (#8064).
#[test]
fn what_a_run_builds_brings_the_next_sample_forward_8064() {
    assert_eq!(estimate(&OwnedValue::Int(1)), 0);
    assert_eq!(estimate(&OwnedValue::String("abcd".into())), 4);
    let filter =
        "def g($s): if ($s | length) >= 1073741824 then ($s | length) else g($s + $s) end; \
                  g(\"x\")";
    // The fake reads a constant 2 MiB; the estimate alone has to bring the sample forward before
    // the strings pass the 1 MiB limit by much. A sample past the limit refuses.
    let answer = machine_within(probed(SHIPPED, 1 << 20, 2 << 20, 0), filter);
    assert_eq!(answer.error.as_deref(), Some("memory limit exceeded"));
}

/// A document refused at the limit leaves the sampler ready for the next one: the next document
/// answers, sampled as usual, and nothing underflows (a debug build panicked here, #8064's
/// review).
#[test]
fn a_document_refused_at_the_limit_leaves_the_next_one_sampled_8064() {
    let machine = decide(&program(
        "def h($a; $n): if $n == 0 then ($a | length) else h($a + [[range(1000)]]; $n - 1) end; \
         h([]; .)",
    ))
    .expect("takes");
    let over = probed(SHIPPED, 1 << 20, 2 << 20, 0);
    let answer = kept_run(over, &machine, "200", None);
    assert_eq!(answer.error.as_deref(), Some("memory limit exceeded"));
    // Room again for the next document, as when an earlier document's memory was given back.
    let under = probed(SHIPPED, 1 << 30, 1 << 20, 0);
    assert_eq!(kept_run(under, &machine, "300", None), ok(&["300"]));
    assert!(samples() >= 1, "the next document was sampled");
    // And one past the limit again is refused again.
    let over = probed(SHIPPED, 1 << 20, 2 << 20, 0);
    assert_eq!(
        kept_run(over, &machine, "200", None).error.as_deref(),
        Some("memory limit exceeded")
    );
}

/// A run of leaves asks the clock every [`LEAF_BACKSTOP`] leaves even when the CPU's counter
/// never advances far enough to ask it (#8064's fifth review): a stalled counter, stood in for by
/// a period no counter reaches, cannot leave a leaf chain unsampled.
#[test]
#[cfg(feature = "std")]
fn a_stalled_counter_still_asks_the_clock_every_64_leaves_8064() {
    let filter = "def h($a; $n): if $n == 0 then ($a | length) else \
                  h([$a, [range(3)], 0]; $n - 1) end; h(null; .)";
    let machine = decide(&program(filter)).expect("takes");
    let clocks = |per_ms: u64, leaves: &str| {
        let mut spare = machine.spare.take();
        spare.sampler = Sampler {
            per_ms,
            ..Sampler::default()
        };
        machine.spare.set(spare);
        let limits = probed(SHIPPED, 1 << 40, 1 << 20, 0);
        assert_eq!(kept_run(limits, &machine, leaves, None), ok(&["3"]));
        let spare = machine.spare.take();
        let clocks = spare.sampler.leaf_clocks;
        machine.spare.set(spare);
        clocks
    };
    let stalled = u64::MAX - 1;
    // The first leaf asks, then every 64th: about 6,400 / 64.
    let asked = clocks(stalled, "6400");
    assert!(
        (100..=102).contains(&asked),
        "{asked} clock reads over 6,400 leaves"
    );
    // And it scales with the leaves, not with time.
    let asked_more = clocks(stalled, "12800");
    assert!(
        (200..=202).contains(&asked_more),
        "{asked_more} over 12,800"
    );
}

std::thread_local! {
    /// How many times [`lazy_over`] or [`lazy_none`] made a probe on this thread.
    static MADE: core::cell::Cell<u32> = const { core::cell::Cell::new(0) };
}

/// A lazily made probe whose process is past its 1 MiB limit (2 MiB, [`fake_memory`]).
fn lazy_over() -> Option<MemoryProbe> {
    MADE.with(|made| made.set(made.get() + 1));
    FAKE_MEMORY.with(|cell| cell.set((2 << 20, 0, 0)));
    Some(MemoryProbe {
        sample: fake_memory,
        limit: 1 << 20,
    })
}

/// A lazy source that can make no probe (a process whose memory cannot be read).
fn lazy_none() -> Option<MemoryProbe> {
    MADE.with(|made| made.set(made.get() + 1));
    None
}

/// The probe of `succinctly jq` is made only when a run first needs a sample (the box timing of
/// PR #8083: reading the limit's files at every start cost a short run 0.2 ms under WSL2). A run
/// too short to sample never makes it; a long one makes it once and is bounded by it; and until
/// it is made the output bound stands, so a source that can make none leaves the run as without
/// a probe.
#[test]
#[cfg(feature = "std")]
fn the_probe_is_made_only_when_a_run_first_samples_8064() {
    let lazily = |make: fn() -> Option<MemoryProbe>| {
        MADE.with(|made| made.set(0));
        Limits {
            lazy: Some(make),
            ..small(BUDGET, 1 << 24, 1000)
        }
    };
    let made = || MADE.with(core::cell::Cell::get);
    // Short: answered without the probe ever being made.
    assert_eq!(
        machine_within(lazily(lazy_over), "def f: .; 1 | f"),
        ok(&["1"])
    );
    assert_eq!(made(), 0);
    // Long: made once, at the first sample, and the run is refused at it.
    let answer = machine_within(lazily(lazy_over), "[def f: ., (. + 1 | f); 0 | f] | length");
    assert_eq!(answer.error.as_deref(), Some("memory limit exceeded"));
    assert_eq!(made(), 1);
    // No probe can be made: the output bound applies, as without one.
    assert_eq!(
        machine_within(
            lazily(lazy_none),
            "[def f: if . < 5000 then ., (. + 1 | f) else empty end; 0 | f] | length"
        ),
        refused(0, "f/0: maximum outputs exceeded")
    );
    assert_eq!(made(), 1);
}

/// A probe whose reads start failing is given up after a few in a row, and the shipped output
/// bound applies again, rather than the run going on unbounded (#8064).
#[test]
fn a_probe_that_stops_reading_gives_the_output_bound_back_8064() {
    fn failing() -> Option<usize> {
        None
    }
    let limits = Limits {
        memory: Some(MemoryProbe {
            sample: failing,
            limit: 1 << 30,
        }),
        ..small(BUDGET, 1000, 100)
    };
    assert_eq!(
        machine_within(
            limits,
            "[def f: if . < 900 then ., (. + 1 | f) else empty end; 0 | f] | length"
        ),
        refused(0, "f/0: maximum outputs exceeded")
    );
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// The wide leaves change no answer (#7977 step 3): every program answers the same as with
    /// step 1's leaves, which run every `.[]` and `range` on the machine.
    #[test]
    fn the_wide_leaves_change_no_answer_7977(filter in leaf_program()) {
        let narrow = machine_built(SHIPPED, &filter, Build::NARROW);
        let wide = machine_built(SHIPPED, &filter, Build::SHIPPED);
        if let (Ok(narrow), Ok(wide)) = (&narrow, &wide) {
            prop_assert_eq!(narrow, wide, "{}", filter);
        }
        // The wide rule declines nothing step 1's took.
        prop_assert!(narrow.is_err() || wide.is_ok(), "{}", filter);
    }
}

/// Programs with recursive calls (answering once, twice, an error or nothing) inside object
/// constructors (values and computed keys), string interpolations, indexes, slices and C builtin
/// arguments, under the consumers that stop or catch them (#7977 step 7).
fn call_node_program() -> impl Strategy<Value = String> {
    const DEFS: &str = r#"def f: if . > 0 then . - 1 | f else "s" end; def g: if . > 0 then (. - 1 | g), . else (0, 1) end; def e: if . > 0 then . - 1 | e else error("boom") end; def z: if . > 0 then . - 1 | z else empty end; "#;
    let term = || {
        prop_oneof![
            Just("(2 | f)"),
            Just("(1 | g)"),
            Just("(1 | e)"),
            Just("(1 | z)"),
            Just("first(1 | g)"),
            Just("((1 | e)?)"),
            Just(r#"("a", 1)"#),
            Just(r#""s""#),
            Just("0"),
            Just("null"),
        ]
    };
    let node = prop_oneof![
        Just("{a: X, b: Y}"),
        Just("{(X | tostring): Y}"),
        Just("{(X): 1}"),
        Just(r#""<\(X)|\(Y)>""#),
        Just(r#"@json "\(X)\(Y)""#),
        Just("[10, 20, 30] | .[X]"),
        Just(r#"{"s": 1, "a": 2} | .[X]?"#),
        Just("[10, 20, 30, 40] | .[X:Y]"),
        Just("[10, 20, 30] | .[X:]?"),
        Just(r#""sab" | ltrimstr("\(X)")"#),
        Just(r#"["s", 1] | contains([X])"#),
        Just(r#"{"s": 1} | has([X][0])"#),
    ];
    let wrap = prop_oneof![
        Just("[N]"),
        Just("first(N)"),
        Just("[limit(2; N)]"),
        Just("[(N)?]"),
        Just("try (N) catch ."),
        Just("[N] | length"),
    ];
    (node, wrap, term(), term()).prop_map(|(n, w, x, y)| {
        let body = n.replace('X', x).replace('Y', y);
        format!("{DEFS}{}", w.replace('N', &body))
    })
}

/// What the path-mode interpreter, the machine's leaf evaluator, answers for `filter` on `null`:
/// an independent evaluator of the same program, calls included (`None`: one it does not run).
fn interpreted(filter: &str) -> Option<Answer> {
    let run = super::super::run(filter, OwnedValue::Null).ok()?;
    let error = match run.outcome {
        Outcome::Done => None,
        Outcome::Error(error) => Some(match error.payload() {
            OwnedValue::String(s) => s.as_str().to_string(),
            other => other.to_json_jq_preserve(),
        }),
        Outcome::Halt(_) | Outcome::Unsupported(_) => return None,
    };
    Some(Answer {
        outputs: run
            .outputs
            .iter()
            .map(OwnedValue::to_json_jq_preserve)
            .collect(),
        error,
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// A call inside an object constructor, an interpolation, an index, a slice or a C builtin's
    /// argument (#7977 step 7) answers as the interpreter does: jq's order of the operands'
    /// product, its errors, `empty`, `?`, `first` and `limit` (the CLI corpus checks the same
    /// shapes against jq 1.7.1 itself).
    #[test]
    fn calls_inside_constructors_answer_as_the_interpreter_7977(filter in call_node_program()) {
        // A constant key that is not a string is a compile error (`{(0): 1}`), in jq too.
        prop_assume!(super::super::compile(&filter).is_ok());
        let machine = machine_compiled(SHIPPED, &filter, true);
        prop_assert!(machine.is_ok(), "declines {}", filter);
        if let (Ok(machine), Some(interpreted)) = (machine, interpreted(&filter)) {
            prop_assert_eq!(machine, interpreted, "{}", filter);
        }
    }
}

/// The crossing flag of every tail call in the functions named `name`: a [`Insn::TailJump`], or a
/// [`Insn::Call`] in tail position (#8060).
fn tail_crossings(filter: &str, name: &str) -> Vec<bool> {
    let program = program(filter);
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program).unwrap_or_else(|e| panic!("{filter}: {e}"));
        let mut entries: Vec<usize> = code.funcs.iter().map(|f| f.entry).collect();
        entries.sort_unstable();
        let mut flags = Vec::new();
        for func in code.funcs.iter().filter(|f| &*f.name == name) {
            let end = entries
                .iter()
                .copied()
                .find(|&e| e > func.entry)
                .unwrap_or(code.insns.len());
            for insn in &code.insns[func.entry..end] {
                match insn {
                    Insn::TailJump { crossing, .. } => flags.push(*crossing),
                    Insn::Call { tail, crossing, .. } if *tail != Tail::No => flags.push(*crossing),
                    _ => {}
                }
            }
        }
        flags
    })
}

#[test]
fn the_machine_keeps_the_round_cap_as_its_segment_cap_8060() {
    assert_eq!(SHIPPED.segments as usize, MAX_LOOP_SEGMENTS);
    assert_eq!(MAX_LOOP_SEGMENTS, MAX_LOOP_ROUNDS);
}

/// #8060: a round whose call crosses a stage on its way from the function's entry starts the
/// loop's round count again, as the shipped tail loop nests there and its nested call starts a
/// count of its own. The stages: `try`, `?`, a label, `reduce`, `foreach`, `//`, a collector, a
/// leaf, another call, a binding of any of them, a comma's branch before its last, and the
/// call's own arguments. What the shipped loop follows (an `if`, a pipe stage and a binding over
/// operators, variables and literals, a comma's last branch, a `def`) does not cross.
#[test]
fn a_round_that_crosses_a_stage_starts_a_segment_8060() {
    let crossing = [
        "(.?) as $x | $x + 1",
        ". as [$x] | $x + 1",
        "(. + 1)?",
        "try (. + 1) catch 0",
        "(label $l | . + 1)",
        "reduce empty as $i (. + 1; .)",
        "first(foreach 1 as $i (.; . + 1))",
        "((. + 1) // 0)",
        "[. + 1] | .[0]",
        ". + 1 | tostring | tonumber",
        "first(. + 1)",
        "(def g: . + 1; g)",
        "(1, empty) as $one | . + $one",
        "(. + 1, empty)",
    ];
    for stage in crossing {
        let filter = format!("def f: if . >= 10 then . else {stage} | f end; 0 | f");
        assert_eq!(tail_crossings(&filter, "f"), [true], "{filter}");
    }
    for filter in [
        "def f($n): if $n >= 10 then $n else f($n + 1) end; f(0)",
        "def f(g): if . >= 10 then . else . + 1 | f(g) end; 0 | f(.)",
        // A branch of a comma before its last runs with the comma's fork point live.
        "def f: if . >= 10 then . else (. + 1 | f), 2 end; 0 | f",
    ] {
        assert!(tail_crossings(filter, "f").iter().all(|&c| c), "{filter}");
    }
    for filter in [
        "def f: if . >= 10 then . else . + 1 | f end; 0 | f",
        "def f: if . >= 10 then . else . * 2 + 1 | f end; 1 | f",
        "def f: if . >= 10 and . != 11 then . elif . < 0 then . + 2 | f else . + 1 | f end; 0 | f",
        "def f: if . >= 10 then . else ., (. + 1 | f) end; [0 | f]",
        "def f: if . >= 10 then . else (def g: 1; . + 1) | f end; 0 | f",
        "3 as $k | def f: if . >= 10 then . else . + $k | f end; 0 | f",
        "def f: if . >= 10 then . else (. - 1) as $n | $n + 2 | f end; 0 | f",
        "def f: if . >= 10 then . else . as $x | $x + 1 | f end; 0 | f",
        "def f: if (. >= 10 | not) then . + 1 | f else . end; 0 | f",
    ] {
        assert!(
            tail_crossings(filter, "f").iter().all(|&c| !c),
            "{filter}: {:?}",
            tail_crossings(filter, "f")
        );
    }
    // The prelude's loops keep their caps whole: nothing in a prelude body crosses.
    assert!(
        tail_crossings("def f: f; [0 | until(. >= 3; (. + 1)?)]", "_sp_until")
            .iter()
            .all(|&c| !c)
    );
}

/// #8060's repro, scaled to a cap of 1,000 rounds: the shipped route nests at `(.?) as $x` and
/// runs the rest of the loop with a count of its own, so 1,399 rounds in all answer, and so does
/// the machine now, which refused them. Each segment keeps the whole cap, and a loop of more
/// segments than the cap is refused with the round cap's own wording, whether it ends or not.
#[test]
fn a_loop_runs_its_round_cap_per_segment_and_its_segment_cap_8060() {
    let limits = Limits {
        segments: 50,
        ..small(BUDGET, 1000, 1 << 20)
    };
    let refusal = refused(0, "f/0 exceeded maximum recursion depth");
    let repro = |end: u32, at: u32| {
        format!(
            "def f: if . >= {end} then . elif . == {at} then (.?) as $x | ($x + 1 | f) \
             else . + 1 | f end; 0 | f"
        )
    };
    assert_eq!(machine_within(limits, &repro(1400, 500)), ok(&["1400"]));
    assert_eq!(
        machine_within(small(BUDGET, 1000, 1 << 20), &repro(1400, 500)),
        ok(&["1400"])
    );
    // Each segment is a loop of the cap's rounds: the first, and the one the crossing starts.
    assert_eq!(machine_within(limits, &repro(1600, 1000)), ok(&["1600"]));
    assert_eq!(machine_within(limits, &repro(1600, 1001)), refusal);
    assert_eq!(machine_within(limits, &repro(2001, 1000)), ok(&["2001"]));
    assert_eq!(machine_within(limits, &repro(2002, 1000)), refusal);
    // A loop that crosses no stage keeps the round cap, whatever the segment cap.
    for (n, want) in [(1000, ok(&["1000"])), (1001, refusal.clone())] {
        assert_eq!(
            machine_within(
                limits,
                &format!("def f: if . >= {n} then . else . + 1 | f end; 0 | f")
            ),
            want
        );
    }
    // One that crosses at every round meets the segment cap; with as many segments as rounds,
    // as the shipped bounds have, at the round it met before #8060.
    let every =
        |n: u32| format!("def f: if . >= {n} then . else (.?) as $x | $x + 1 | f end; 0 | f");
    assert_eq!(machine_within(limits, &every(50)), ok(&["50"]));
    assert_eq!(machine_within(limits, &every(51)), refusal);
    let shipped = small(BUDGET, 1000, 1 << 20);
    assert_eq!(machine_within(shipped, &every(1000)), ok(&["1000"]));
    assert_eq!(machine_within(shipped, &every(1001)), refusal);
    for n in [999, 1000, 1001] {
        let args = format!("def f($n): if $n >= {n} then $n else f($n + 1) end; f(0)");
        let want = if n <= 1000 {
            ok(&[&n.to_string()])
        } else {
            refused(0, "f/1 exceeded maximum recursion depth")
        };
        assert_eq!(machine_within(shipped, &args), want, "{args}");
    }
    // A loop that never ends, through a stage, is refused at the segment cap; a tail jump and a
    // call count it alike.
    for filter in [
        "def f: (.?) as $x | f; f",
        "def f: try . catch . | f; f",
        "def f: (label $l | .) | f; f",
        "def f: reduce empty as $i (.; .) | f; f",
        "def f: first(.) | f; f",
        "def f: [.] | .[0] | f; f",
    ] {
        assert_eq!(machine_within(limits, filter), refusal, "{filter}");
        assert_eq!(
            machine_built(
                limits,
                filter,
                Build {
                    jumps: false,
                    ..Build::SHIPPED
                }
            ),
            Ok(refusal.clone()),
            "{filter}"
        );
    }
    // A loop through a definition that declares one is charged `BOUND_ROUND_WEIGHT` a segment,
    // as it is a round.
    let bound = |n: u32| {
        format!("def f: def g: .; if . >= {n} then . else (.?) as $x | $x + 1 | f end; 0 | f")
    };
    let most = 50 / BOUND_ROUND_WEIGHT as u32;
    assert_eq!(
        machine_within(limits, &bound(most)),
        ok(&[&most.to_string()])
    );
    assert_eq!(machine_within(limits, &bound(most + 1)), refusal);
}

/// What the machine compiles without a crossing is what the shipped tail loop follows (#8060):
/// for a round `if C then (S | f) else . end` or `if C then ((S) as $v | $v | f) else . end`, a
/// tail call the compiler marks as crossing no stage has a condition, and a pipe stage or a bound
/// source, that the shipped loop settles, so it runs in the loop the shipped route keeps
/// counting, and the machine never counts a round on where the shipped route nests. (The other
/// way, a crossing where the shipped loop goes on, is allowed.)
fn spine_part() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![
        Just(String::from(".")),
        Just(String::from("1")),
        Just(String::from("\"s\"")),
        Just(String::from("null")),
        Just(String::from("$k")),
        Just(String::from("[1, 2]")),
        Just(String::from("{\"a\": 1}")),
        Just(String::from("$__loc__")),
        Just(String::from("not")),
        Just(String::from(".a")),
        Just(String::from("length")),
        Just(String::from(".[]")),
        Just(String::from("empty")),
        Just(String::from("(1, 2)")),
        Just(String::from("(. as $y | $y)")),
        Just(String::from("(.?)")),
        Just(String::from("g")),
    ];
    leaf.prop_recursive(3, 24, 3, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("({a} + {b})")),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("({a} < {b})")),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("({a} and {b})")),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("({a} or {b})")),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("({a} | {b})")),
            inner.clone().prop_map(|a| format!("(-({a}))")),
            (inner.clone(), inner.clone(), inner.clone())
                .prop_map(|(c, a, b)| format!("(if {c} then {a} else {b} end)")),
            inner.clone().prop_map(|a| format!("(def h: 1; {a})")),
            (inner.clone(), inner).prop_map(|(a, b)| format!("({a} // {b})")),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_round_the_machine_counts_on_is_one_the_shipped_loop_follows_8060(
        cond in spine_part(),
        stage in spine_part(),
        bind in any::<bool>(),
    ) {
        let def = if bind {
            format!("def f: if {cond} then (({stage}) as $v | $v | f) else . end")
        } else {
            format!("def f: if {cond} then ({stage} | f) else . end")
        };
        let filter = format!("def g: 1; 3 as $k | {def}; 0 | f");
        let flags = tail_crossings(&filter, "f");
        prop_assert_eq!(flags.len(), 1, "{}", filter);
        if !flags[0] {
            let parsed = crate::jq::parse(&format!("{def}; f")).expect("parses");
            let Expr::FuncDef { body, .. } = parsed else {
                panic!("{def}: not a def");
            };
            let Expr::If { cond, then_branch, .. } = *body else {
                panic!("{def}: not an if");
            };
            prop_assert!(stage_settles(&cond, true), "{}: the condition", def);
            let mut then_branch = &*then_branch;
            while let Expr::Paren(inner) = then_branch {
                then_branch = inner;
            }
            if let Expr::As { expr: source, .. } = then_branch {
                prop_assert!(stage_settles(source, true), "{}: the bound source", def);
            } else if let Expr::Pipe(stages) = then_branch {
                prop_assert!(
                    crate::jq::tail_call::pipe_settles_before_last(stages, true),
                    "{}: the stage",
                    def
                );
            }
        }
    }
}

/// The shipped loop's question gives up past `tail_call::SETTLE_BUDGET` visits and nests at a
/// stage it cannot read whole, however simple (#8060 review): a condition, a pipe stage or a
/// bound source larger than [`compile`]'s bound crosses, so the machine starts a segment there
/// too, and one the compiler keeps on the spine is still one the shipped loop settles.
#[test]
fn a_stage_past_the_settle_budget_crosses_8060() {
    // A balanced sum of `2^k` reads of `.`: about `3 * 2^k` nodes, nested only `2k` deep, so it
    // parses under the library's nesting limit.
    fn sum(k: u32) -> String {
        if k == 0 {
            String::from(".")
        } else {
            let half = sum(k - 1);
            format!("({half} + {half})")
        }
    }
    let mut kept = 0;
    for k in 0..=10 {
        let stage = sum(k);
        for (def, question) in [
            (
                format!("def f: if . >= 10 then . else {stage} | . + 1 | f end"),
                stage.clone(),
            ),
            (
                format!("def f: if . >= 10 then . else {stage} as $x | $x + 1 | f end"),
                stage.clone(),
            ),
            (
                format!("def f: if {stage} >= 10 then . else . + 1 | f end"),
                format!("{stage} >= 10"),
            ),
        ] {
            let flags = tail_crossings(&format!("{def}; 0 | f"), "f");
            assert_eq!(flags.len(), 1, "{k}");
            let read = stage_settles(&crate::jq::parse(&question).expect("parses"), true);
            if !flags[0] {
                kept += 1;
                assert!(
                    read,
                    "{k}: kept on the spine, but the shipped loop nests: {def}"
                );
            }
            if k >= 9 {
                assert!(flags[0], "{k}: past the budget: {def}");
                assert!(!read, "{k}: the shipped loop should give up: {def}");
            }
        }
    }
    assert!(kept >= 15, "{kept}");
    // The review's repro, scaled to a cap of 1,000 rounds: with a stage past the budget the
    // shipped route nests at the crossing, so the loop answers on the machine too.
    let filter = format!(
        "def f: if . >= 1400 then . elif . == 500 then {} | . + 1 | f else . + 1 | f end; 0 | f",
        sum(9).replace('.', "(. / 512)")
    );
    assert_eq!(
        machine_within(small(BUDGET, 1000, 1 << 20), &filter),
        ok(&["1400"])
    );
}

/// The prelude bodies of the path builtins and of `|=` (#8248).
const PATH_BODIES: [&str; 10] = [
    "_sp_walk",
    "_sp_map_values",
    "_sp_to_entries",
    "_sp_from_entries",
    "_sp_with_entries",
    "_sp_pick",
    "_sp_del",
    "_sp_paths",
    "_sp_tostream",
    "_sp_modify",
];

/// What `filter` compiles to, for #8248's tests: whether its code holds a native leaf, the
/// prelude bodies of [`PATH_BODIES`] it compiles, and whether a run can ask a value's identity
/// ([`compile::Code::identities`]).
fn path_code(filter: &str) -> (bool, Vec<&'static str>, bool) {
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program(filter)).expect("compiles");
        let bodies = PATH_BODIES
            .into_iter()
            .filter(|name| code.funcs.iter().any(|f| &*f.name == *name))
            .collect();
        (
            code.leaves.iter().any(|leaf| leaf.native),
            bodies,
            code.identities,
        )
    })
}

/// #8248: a path builtin whose arguments a leaf may hold is one native leaf, which the existing
/// evaluator runs as the shipped route does (`compile::native_path`), instead of its
/// prelude body: a fold of interpreted steps per element, 2-6x slower than the shipped route on
/// `walk`, `[tostream]`, `[paths]` and `map_values`. One with an argument that calls a `def`
/// (`{r}` as ` | r`) runs the prelude body, as before. Both answer as jq 1.7.1 does. A program
/// whose path targets are all static never asks the identity of a value a leaf built, so these
/// leaves are native in a program that writes too (`del`, `pick`, the `+=` in `with_entries`).
#[test]
fn the_path_builtins_run_as_native_leaves_8248() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, want) in [
        (
            r#"{"a":[1,{"b":2}],"c":"x"} | walk(if type == "number" then . + 1{r} else . end)"#,
            &[r#"{"a":[2,{"b":3}],"c":"x"}"#][..],
        ),
        (
            r#"{"a":[1,{"b":2}],"c":"x"} | [paths(type == "number"{r})], [tostream]"#,
            &[
                r#"[["a",0],["a",1,"b"]]"#,
                r#"[[["a",0],1],[["a",1,"b"],2],[["a",1,"b"]],[["a",1]],[["c"],"x"],[["c"]]]"#,
            ],
        ),
        (
            r#"{"a":[1,{"b":2}],"c":"x"} | reduce paths(type == "number"{r}) as $p (.; setpath($p; 0))"#,
            &[r#"{"a":[0,{"b":0}],"c":"x"}"#],
        ),
        (
            r#"{"a":1,"b":2} | map_values(. * 10{r}), map_values(empty{r}), to_entries, with_entries(.value += 1{r})"#,
            &[
                r#"{"a":10,"b":20}"#,
                "{}",
                r#"[{"key":"a","value":1},{"key":"b","value":2}]"#,
                r#"{"a":2,"b":3}"#,
            ],
        ),
        (
            r#"[{"key":"a","value":1},{"name":"b","value":2}] | from_entries, ([[1]] | [paths(true{r})])"#,
            &[r#"{"a":1,"b":2}"#, "[[0],[0,0]]"],
        ),
        (
            r#"{"a":[1,{"b":2}],"c":"x"} | pick(.a[1].b), del(.a[0], .c{r})"#,
            &[r#"{"a":[null,{"b":2}]}"#, r#"{"a":[{"b":2}]}"#],
        ),
    ] {
        for (call, native) in [("", true), (" | r", false)] {
            let filter = format!("{R}{}", filter.replace("{r}", call));
            assert!(decide(&program(&filter)).is_some(), "takes {filter}");
            assert_eq!(machine(&filter), ok(want), "{filter}");
            let (leaf, bodies, _) = path_code(&filter);
            if native {
                assert!(leaf && bodies.is_empty(), "{filter}: {bodies:?}");
            } else {
                assert!(!bodies.is_empty(), "{filter}");
            }
        }
    }
}

/// A path generator is one native leaf only where every output is taken, under a `[...]` or as a
/// `reduce`'s source (#8248): a leaf runs to its end before its first output is used, so
/// `first(paths)` would build every path where jq builds one. `paths` taken one output at a time
/// is a walking leaf since #8357, which builds each path when it is asked for (`walks`), so
/// `first(paths)` stops after one; `tostream` so taken still runs its prelude body.
#[test]
fn a_path_generator_is_a_native_leaf_only_where_collected_8248() {
    const R: &str = "def r: if false then r else . end; ";
    // (filter, outputs, a leaf runs it, a leaf walks, no path body is compiled)
    for (filter, want, native, walks, no_body) in [
        (
            "[[1,2],[3]] | [first(paths)], [paths | length]",
            &["[[0]]", "[1,2,2,1,2]"][..],
            true,
            true,
            true,
        ),
        (
            "[1,[2]] | reduce paths as $p (0; . + 1)",
            &["3"],
            true,
            false,
            true,
        ),
        (
            r#"{"a":[1,{"b":2}],"c":"x"} | first(paths), [limit(2; tostream)]"#,
            &[r#"["a"]"#, r#"[[["a",0],1],[["a",1,"b"],2]]"#],
            true,
            true,
            false,
        ),
        (
            r#"{"a":[1,{"b":2}]} | [limit(2; tostream)]"#,
            &[r#"[[["a",0],1],[["a",1,"b"],2]]"#],
            false,
            false,
            false,
        ),
    ] {
        let filter = format!("{R}{filter}");
        assert_eq!(machine(&filter), ok(want), "{filter}");
        let (leaf, bodies, _) = path_code(&filter);
        assert_eq!(leaf, native, "{filter}");
        assert_eq!(bodies.is_empty(), no_body, "{filter}: {bodies:?}");
        let walking = with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(&filter)).expect("compiles");
            code.leaves.iter().any(|leaf| leaf.walks.is_some())
        });
        assert_eq!(walking, walks, "{filter}");
        // And the run walks: no leaf buffered the uncollected `paths`.
        let before = paths_walked();
        machine(&filter);
        assert_eq!(paths_walked() > before, walks, "{filter}");
    }
}

/// A program with a path target that is not static can ask the identity of a value it did not
/// navigate to (`path(1)` raises for a `1` jq never navigated to), so it runs no native leaf,
/// and its `|=` is the prelude's `_modify` (#8248).
#[test]
fn a_dynamic_path_target_runs_no_native_leaf_8248() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, want) in [
        (
            r#"{"a":1} | [paths], (try path(1) catch .)"#,
            &[r#"[["a"]]"#, r#""Invalid path expression with result 1""#][..],
        ),
        (
            r#"{"a":[1,2]} | (if .a then .a[] else .b end) |= . + 1 | .a[] |= r"#,
            &[r#"{"a":[2,3]}"#],
        ),
    ] {
        let filter = format!("{R}{filter}");
        assert_eq!(machine(&filter), ok(want), "{filter}");
        let (leaf, bodies, _) = path_code(&filter);
        assert!(!leaf && !bodies.is_empty(), "{filter}: {bodies:?}");
    }
}

/// `p |= f` in a program whose path targets are all static is compiled in place (#8248): the
/// fold of `_sp_modify` over two slots, with `f` inline, rather than the prelude body. Every
/// row answers as jq 1.7.1 does: a deletion (`empty`), an update that answers twice, nested and
/// chained updates, an error out of `f`, and `getpath`'s error. A program with a `?//` keeps the
/// prelude body, whose `$__lvn_` moves an alternative's rerun reads, and so does one with a
/// `label` of its own, which can see the labels the body enters.
#[test]
fn an_update_compiles_in_place_8248() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, want, in_place) in [
        (
            "[1,2,3,4] | .[] |= (if . % 2 == 0 then empty else . * 10 end | r)",
            &["[10,30]"][..],
            true,
        ),
        (
            r#"{"a":1,"b":2,"c":3} | .[] |= ((., 100) | r)"#,
            &[r#"{"a":1,"b":2,"c":3}"#],
            true,
        ),
        ("[[1],[2]] | .[][] |= (. + 1 | r)", &["[[2],[3]]"], true),
        (
            r#"{"a":[1,2]} | .a |= (.[] |= (. + 1 | r)) | .a[0] |= (tostring | r)"#,
            &[r#"{"a":["2",3]}"#],
            true,
        ),
        (
            r#"{"a":{"b":1}} | try (.a.b |= (r | error("no"))) catch ."#,
            &[r#""no""#],
            true,
        ),
        (
            "1 | try (.a |= r) catch .",
            &[r#""Cannot index number with string \"a\"""#],
            true,
        ),
        (
            // A user `label` can see jq's label numbering: the prelude's `_modify` (#8248).
            "[1,2] | [label $out | .[] |= ((., break $out) | r)]",
            &["[[1,2]]"],
            false,
        ),
        (
            r#"{"a":{"b":"x"}} | .a.b |= (sub("x"; "y") | r)"#,
            &[r#"{"a":{"b":"y"}}"#],
            true,
        ),
        (
            r#"{"a":[1,2]} | .a as [$x] ?// $x | .a |= ($x | tostring | r)"#,
            &[r#"{"a":"1"}"#],
            false,
        ),
    ] {
        let filter = format!("{R}{filter}");
        // Without the `regex` feature every regex builtin raises.
        if cfg!(feature = "regex") || !filter.contains("sub(") {
            assert_eq!(machine(&filter), ok(want), "{filter}");
        }
        let (_, bodies, _) = path_code(&filter);
        assert_eq!(
            !bodies.contains(&"_sp_modify"),
            in_place,
            "{filter}: {bodies:?}"
        );
    }
    // In place, a path costs about a dozen instructions besides `f`'s, where the body cost about
    // fifty-five.
    let per_element = |filter: &str| {
        let at = |n: u32| steps(&format!("{R}[range({n})] | {filter} | length"));
        (at(200) - at(100)) / 100
    };
    let (update, map) = (per_element(".[] |= r"), per_element("map(r)"));
    assert!(update <= map + 16, "{update} steps against map's {map}");
}

/// A run asks a value's identity only where its code tracks a path, or one of its leaves runs a
/// path form on `Interp::eval` (#8248): elsewhere the document is not promoted, and a native
/// leaf's outputs are not either. Where it does, a native leaf's outputs are, so a static path
/// target over them finds each value it navigated to.
#[test]
fn a_run_asks_identities_only_where_a_path_is_tracked_8248() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, want, identities) in [
        (
            r#"{"a":[1,2]} | [paths] | r"#,
            &[r#"[["a"],["a",0],["a",1]]"#][..],
            false,
        ),
        (
            r#"{"a":"x"} | walk(.) | .a |= . + "y" | r"#,
            &[r#"{"a":"xy"}"#],
            true,
        ),
        (
            "[3,1,2] | to_entries | .[] |= .value | .[0] |= . * 2 | r",
            &["[6,1,2]"],
            true,
        ),
        (
            // A static chain's `|=`, in place: its paths come from `ChainWalk`, which asks no
            // identity.
            r#"{"a":"x"} | walk(.) | .a |= r + "y""#,
            &[r#"{"a":"xy"}"#],
            false,
        ),
        // The existing evaluator answers each path of `paths((., .))` twice, as one array: its
        // strings are promoted all the same, so `paths(f)`'s `path(..)` finds them.
        (
            r#"{"a":{"b":1}} | [paths((., .))] | [paths(r | true)]"#,
            &["[[0],[0,0],[1],[1,0],[2],[2,0],[2,1],[3],[3,0],[3,1]]"],
            true,
        ),
    ] {
        let filter = format!("{R}{filter}");
        assert_eq!(machine(&filter), ok(want), "{filter}");
        assert_eq!(path_code(&filter).2, identities, "{filter}");
    }
}

/// The review of #8248. A native leaf runs its closure to its end before its first output is
/// used: a closure with a side effect, the prelude's `debug(msg)` and `halt_error/0` among them
/// ([`compile::needs_the_machine`]), runs the prelude body; so does `walk(f)` with an `f` that
/// can answer more than once ([`compile::at_most_once`]) where the consumer can stop, and is one
/// native leaf where every output is taken. A native leaf enters no label, where jq's definitions
/// enter theirs from the one counter a `try (break $f) catch .` reads, so a program that can see
/// the numbering runs none, and runs the prelude's own `sub`, whose `+=` enters one per edit.
#[test]
fn effects_generators_and_labels_keep_jqs_order_8248() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, want, native) in [
        (r#"1 | first(walk(., debug("m")))"#, &["1"][..], false),
        (
            r#"1 | first(walk(., ("bye\n" | halt_error)))"#,
            &["1"],
            false,
        ),
        ("[[1]] | first(walk(., 2))", &["[[1,2],2]"], false),
        ("[[1]] | [walk(., 2)]", &["[[[1,2],2],2]"], true),
        (
            "[[1]] | walk(if type == \"number\" then . + 1 else . end)",
            &["[[2]]"],
            true,
        ),
        (
            r#"{"a":1,"b":2} | [walk(.), with_entries(.)] | label $f | try (break $f) catch ."#,
            &[r#"{"__jq":3}"#],
            false,
        ),
        (
            r#"{"a":[1,2]} | [paths(first(., 1))] | label $f | try (break $f) catch ."#,
            &[r#"{"__jq":4}"#],
            false,
        ),
    ] {
        let filter = format!("{R}{filter}");
        assert_eq!(machine(&filter), ok(want), "{filter}");
        assert_eq!(path_code(&filter).0, native, "{filter}");
    }
    let filter =
        format!(r#"{R}"aa" | [sub("a"; "b"), gsub("a"; "b")] | label $f | try (break $f) catch ."#);
    if cfg!(feature = "regex") {
        assert_eq!(machine(&filter), ok(&[r#"{"__jq":3}"#]), "{filter}");
    }
    assert_eq!(regex_code(&filter), (false, true), "{filter}");
}

/// The in-place `|=` (#8248) collects the paths it deletes with `APPEND`, as a `[...]` collects,
/// in code that tracks paths, where #8241 charges what a collector takes. Each path it appends is
/// the one its own slot holds, a shared array the charge passes (a path of 70 keys here), and its
/// fork point resumes at the `LOAD_ACC` itself, as a `[...]`'s does, so an error that leaves the
/// fold leaves no charge behind either way.
#[test]
fn an_in_place_update_drops_its_deletions_charge_on_an_error_8248() {
    let filter = "def r: if false then r else . end; reduce range(69) as $i ([1,2]; [.]) | \
                  try ((.. | numbers) |= (if . == 1 then empty else error(\"x\") end)) catch .";
    let program = program(filter);
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program).unwrap_or_else(|e| panic!("{e}"));
        assert!(
            !code.funcs.iter().any(|f| &*f.name == "_sp_modify"),
            "the update is compiled in place"
        );
        let mut vm = Vm::new(&it, &code, SHIPPED);
        let mut out = Vec::new();
        let result = vm.exec(OwnedValue::Null, &mut |v| {
            out.push(v);
            true
        });
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, [OwnedValue::String("x".into())]);
        assert!(vm.charges.is_empty() && vm.collected == 0);
    });
}

/// A document the differential tests below read through its index: nested objects and arrays,
/// number spellings a materialized copy keeps (`1.0`, `1e2`), a repeated key, `null`, booleans
/// and strings.
const DOCUMENT: &str = r#"{"a":[1,{"b":2,"c":[3,"x"]},"y",null],"b":{"c":null,"d":[true,false],"e":{"f":1.0}},"n":1e2,"s":"str","a":[4,{"b":5}]}"#;

/// `filter` over `text`, run by the machine over the document read through its index (#7977
/// step 9): its root a node, a leaf over a node run by the shipped evaluator. `None` when the
/// program reaches a path form, which a run over a document materializes instead.
fn over_document(filter: &str, text: &str) -> Option<Answer> {
    let program = program(filter);
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program).unwrap_or_else(|e| panic!("{filter}: {e}"));
        if code.paths {
            return None;
        }
        it.key_ids.set(hands_out_keys(&program));
        Some(super::super::super::eval_generic::with_json_document(
            text,
            |doc| {
                doc.begin(false);
                let mut outputs = Vec::new();
                let mut vm: Vm<'_, '_, DocVal> =
                    Vm::with_spare(&it, &code, SHIPPED, Spare::default(), Some(doc));
                let result = vm.exec(DocVal::Node(doc.root()), &mut |v| {
                    let v = match v {
                        DocVal::Owned(v) => v,
                        DocVal::Pos(p) => p.value.clone(),
                        DocVal::Node(n) => doc.owned(n).expect("a node of the document decodes"),
                    };
                    outputs.push(v.to_json_jq_preserve());
                    true
                });
                if vm.restart.get() {
                    // As `run_program_over`: run again over the root the run materialized.
                    assert!(outputs.is_empty(), "{filter}: restarted after an output");
                    let mut input = doc.take_root().expect("the root materialized");
                    it.prepare(&program, &mut input);
                    let mut owned = Vm::new(&it, &code, SHIPPED);
                    let result = owned.exec(input, &mut |v| {
                        outputs.push(v.to_json_jq_preserve());
                        true
                    });
                    return Answer {
                        outputs,
                        error: answer_error(filter, result),
                    };
                }
                Answer {
                    outputs,
                    error: answer_error(filter, result),
                }
            },
        ))
    })
}

/// `filter` over `text` materialized, as the machine ran it before step 9.
fn over_owned(filter: &str, text: &str) -> Answer {
    let program = program(filter);
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program).unwrap_or_else(|e| panic!("{filter}: {e}"));
        let mut input = super::super::super::eval_generic::with_json_document(text, |doc| {
            doc.owned(doc.root()).expect("the document decodes")
        });
        it.prepare(&program, &mut input);
        let mut outputs = Vec::new();
        let mut vm = Vm::new(&it, &code, SHIPPED);
        let result = vm.exec(input, &mut |v| {
            outputs.push(v.to_json_jq_preserve());
            true
        });
        Answer {
            outputs,
            error: answer_error(filter, result),
        }
    })
}

/// The message of the error a run ended with, as [`machine_built`] reads it.
fn answer_error(filter: &str, result: R) -> Option<String> {
    match result {
        Ok(()) => None,
        Err(raise) => match Interp::outcome(raise) {
            Outcome::Done => None,
            Outcome::Error(error) => Some(match error.payload() {
                OwnedValue::String(s) => s.as_str().to_string(),
                other => other.to_json_jq_preserve(),
            }),
            other => panic!("{filter}: {other:?}"),
        },
    }
}

/// A node reaches every instruction that reads a value: a jump, `EACH` and `EACH_OPT`, `INDEX`,
/// `INDEX_OPT` and a destructuring `INDEX`, an operator and a comparison, an object constructor,
/// an accumulator, `setpath`'s input, an error's payload, a leaf over a node (with and without
/// variables, and one that never reads its input), a regex leaf, a variable a leaf reads, and an
/// output. Each answers as the run over the materialized document does (#7977 step 9).
#[test]
fn a_run_over_a_document_answers_as_over_its_materialized_copy_7977() {
    let r = "def r: if false then r else . end; ";
    for body in [
        "r",
        ".a | r",
        "[.[] | r]",
        "[.a[]? | r | .[]?]",
        "[.b | r | .[]] | length",
        "[.a[] | r | select(.)]",
        ".a | r | .[1].c",
        ". as {a: [$x, {b: $y}]} | r | [$x, $y]",
        "[.a[] | r] as [$p, $q] | [$q, $p]",
        "(.n | r) + 1",
        "(.a | r) == [4, {b: 5}]",
        "{k: (.s | r), m: .b.e}",
        "[.a | r | .[] | numbers]",
        r#".b | r | setpath(["z"]; 1)"#,
        "try error(.b | r) catch .d",
        ".a as $v | r | .[\"a\"] == $v",
        "r | .a[1].b + 1",
        r#".s | r | test("t")"#,
        "r | 1 + 2",
        r#"r | .[("a", "b", "q") | r]"#,
        r#"[r | .[("a", 0, "s")]?]"#,
        "[.b[] | r | .[]?]",
        "first(.a[] | r | objects)",
        "[limit(2; .[] | r)]",
        "reduce (.a[] | r) as $e (0; . + 1)",
        "[.b.d[] | r | if . then 1 else 0 end]",
        "[.[] | r | type]",
        "r | keys",
        "r | tojson | length",
        "[paths] | length",
    ] {
        let filter = format!("{r}{body}");
        let owned = over_owned(&filter, DOCUMENT);
        match over_document(&filter, DOCUMENT) {
            Some(read) => assert_eq!(read, owned, "{filter}"),
            None => assert!(body.contains("paths"), "{filter} reads no document"),
        }
    }
}

/// `EACH` over an array node hands its elements out one per resumption (#8251's review), and
/// every consumer around it answers as over the materialized document: one that stops early
/// (`first`, `limit`, `label`/`break`, `isempty`), a `try` and a `?//` around it, a nested `EACH`,
/// and folds. Over the 2,000-element array the run passes its read share partway through an
/// iteration and goes on over the array's value from the element it had reached.
#[test]
fn each_over_an_array_node_answers_as_over_its_materialized_copy_8251() {
    let r = "def r: if false then r else . end; ";
    let wide = format!(
        "{{\"xs\":[{}],\"ys\":[[1,2],[3,[4,5]],{{\"a\":[6]}}]}}",
        (0..2000)
            .map(|i| format!("{{\"i\":{i},\"t\":[{i},\"s{i}\"]}}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    for body in [
        "[.xs[] | r | .i] | add",
        "first(.xs[] | r | .t[1])",
        "[limit(5; .xs[] | r | .i)]",
        "[limit(1500; .xs[] | r | .i)] | length",
        "label $out | .xs[] | r | .i | if . == 1200 then ., break $out else empty end",
        "[.xs[] | r | .t[]] | length",
        "try (.xs[] | r | if .i == 7 then error(.t) else empty end) catch .[1]",
        "[.ys[] | r | .[]? ] | length",
        "[.ys[] as [$a, $b] ?// $a | $a | r] | length",
        "isempty(.xs[] | r | select(.i < 0))",
        "reduce (.xs[] | r | .i) as $x (0; . + $x)",
        "[foreach (.xs[] | r | .i) as $x (0; . + $x)] | last",
        "[.xs[] | r | select(.i % 500 == 0) | .t] | length",
        "nth(1999; .xs[] | r | .i)",
        "[.xs[1990:][] | r | .i]",
        "def w: if type == \"array\" then .[] | w elif type == \"object\" then .[] | w else . end; [w] | length",
    ] {
        let filter = format!("{r}{body}");
        for text in [DOCUMENT, wide.as_str()] {
            let owned = over_owned(&filter, text);
            let read = over_document(&filter, text).unwrap_or_else(|| panic!("{filter}"));
            assert_eq!(read, owned, "{filter}");
        }
    }
}

/// `EACH` over an object node checks its members whole, then hands them out one per resumption
/// (#8288), and a field, an index, `type` and `length` over a node are read in one step, as is a
/// jump's test of a scalar node: every consumer answers as over the materialized document, a
/// repeated key collapsed to its first position with its last value, as the shipped `.[]` and
/// jq's object have it. Over the 2,000-member object the run passes its read share partway
/// through an iteration and goes on over nodes it reads as their values.
#[test]
fn each_over_an_object_node_answers_as_over_its_materialized_copy_8288() {
    let r = "def r: if false then r else . end; ";
    let wide = format!(
        "{{\"m\":{{{}}},\"o\":{{\"a\":1,\"b\":{{\"c\":[2]}},\"a\":3,\"z\":null,\"f\":false}},\"e\":{{}}}}",
        (0..2000)
            .map(|i| match i % 4 {
                0 => format!("\"k{i}\":{{\"i\":{i},\"t\":[{i},\"s{i}\"]}}"),
                1 => format!("\"k{i}\":\"s{i}\""),
                2 => format!("\"k{i}\":[{i},null,false]"),
                _ => format!("\"k{i}\":{}", ["null", "false", "true", "0"][(i / 4) % 4]),
            })
            .collect::<Vec<_>>()
            .join(",")
    );
    for body in [
        "[.m[] | r | type | select(. == \"string\" or . == \"null\")] | length",
        "[.m[] | r | length] | add",
        "first(.m[] | r | objects | .t[1])",
        "[limit(7; .m[] | r)]",
        "[limit(1500; .m[] | r)] | length",
        "label $out | .m[] | r | if type == \"object\" and .i == 1200 then ., break $out else empty end",
        "[.m[] | r | .t?[]] | length",
        "try (.m[] | r | if type == \"object\" and .i == 8 then error(.t) else empty end) catch .[1]",
        "[.o[] | r]",
        "[.o | r | .[]] ",
        "[.e[] | r]",
        "[.e[]? | r]",
        "[.[] | r | type]",
        "isempty(.m[] | r | select(. == \"none\"))",
        "reduce (.m[] | r) as $x (0; . + 1)",
        "[foreach (.o[] | r) as $x (0; . + 1)] | last",
        "nth(1999; .m[] | r)",
        "[.m[] | r | select(.)] | length",
        "[.m[] | r | (. // \"no\")] | map(select(. == \"no\")) | length",
        "[.m[] | r | if . then 1 else 0 end] | add",
        "[.o[] | r | not]",
        ".m | r | .k77",
        ".m | r | .k4.t[1]",
        ".m | r | .absent",
        "[.m | r | .k8, .k9, .k10 | length]",
        "(.m | r | .k8.t | .[1]), (.m | r | .k8.t | .[-1]), (.m | r | .k8.t | .[9])",
        "[.m | r | .[]] | length",
        "[.o | r | type, length]",
        "def w: if type == \"array\" then .[] | w elif type == \"object\" then .[] | w else . end; [w] | length",
        "def c: if type == \"object\" or type == \"array\" then 1 + ([.[] | c] | add // 0) else 1 end; c",
        "try (.m | r | .k1 | .x) catch .",
        "try (.m | r | .k0 | .[0]) catch .",
        "try (.m | r | .k3 | length) catch .",
    ] {
        let filter = format!("{r}{body}");
        for text in [DOCUMENT, wide.as_str()] {
            let owned = over_owned(&filter, text);
            let read = over_document(&filter, text).unwrap_or_else(|| panic!("{filter}"));
            assert_eq!(read, owned, "{filter}");
        }
    }
}

/// Programs over [`DOCUMENT`] that reach the machine's own value instructions with a node:
/// navigation, iteration, destructuring, constructors, operators, jumps and folds around a call.
fn document_program() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![
        Just(".".to_string()),
        Just(".a".to_string()),
        Just(".b".to_string()),
        Just(".n".to_string()),
        Just(".[]?".to_string()),
        Just(".a[1]".to_string()),
        Just("r".to_string()),
        Just("(.[]? | r)".to_string()),
        Just("1".to_string()),
        Just("null".to_string()),
        Just(r#""s""#.to_string()),
        Just("$x".to_string()),
    ];
    let body = leaf.prop_recursive(4, 24, 3, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("({x}, {y})")),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("({x} | {y})")),
            inner.clone().prop_map(|x| format!("[{x}]")),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("{{k: ({x}), m: ({y})}}")),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("({x} // {y})")),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("(try {x} catch {y})")),
            inner.clone().prop_map(|x| format!("first({x})")),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("(({x}) as $x | {y})")),
            inner
                .clone()
                .prop_map(|x| format!("(({x}) as [$x, $y] ?// {{a: $x}} | [$x, $y])")),
            (inner.clone(), inner.clone(), inner.clone())
                .prop_map(|(c, x, y)| format!("(if {c} then {x} else {y} end)")),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("(({x}) + ({y}))?")),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("(({x}) == ({y}))")),
            inner.clone().prop_map(|x| format!("(error({x}))?")),
            inner
                .clone()
                .prop_map(|x| format!(r#"(setpath(["q"]; {x}))?"#)),
            (inner.clone(), inner.clone()).prop_map(|(x, y)| format!("({x} | .[{y} | r])?")),
            inner.clone().prop_map(|x| format!("({x} | .[]?)")),
            inner
                .clone()
                .prop_map(|x| format!("reduce ({x}) as $e (0; . + 1)")),
            inner.clone().prop_map(|x| format!("select({x})")),
            inner.prop_map(|x| format!("({x} | tojson)")),
        ]
    });
    body.prop_map(|e| format!("def r: if false then r else . end; . as $x | [{e}]"))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// A run over a document read through its index answers every generated program as the run
    /// over its materialized copy does (#7977 step 9).
    #[test]
    fn reading_a_document_through_its_index_changes_no_answer_7977(filter in document_program()) {
        // The generator's spellings are not all programs jq compiles (`x? catch y`).
        if super::super::compile(&filter).is_err() || declines(&filter) {
            return Ok(());
        }
        let owned = over_owned(&filter, DOCUMENT);
        if let Some(read) = over_document(&filter, DOCUMENT) {
            prop_assert_eq!(read, owned, "{}", filter);
        }
    }
}

/// The generator above reaches runs over the document: most of a sample of its programs compile
/// and run over it, with a node on the machine's stack.
#[test]
fn the_document_programs_run_over_the_document_7977() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let mut read = 0;
    for _ in 0..200 {
        let filter = document_program()
            .new_tree(&mut runner)
            .expect("a program")
            .current();
        if super::super::compile(&filter).is_ok()
            && !declines(&filter)
            && over_document(&filter, DOCUMENT).is_some()
        {
            read += 1;
        }
    }
    assert!(read >= 120, "{read} of 200");
}

/// A node promoted twice in one run is one value, and so is a node inside one promoted before or
/// after it (#8251's review): the second promotion shares the first's storage, and a child
/// promoted before or after its parent is the very value the parent holds, where each promotion
/// copied the node again, so a program that collects nodes of one document many times
/// (`[.users[] as $u | .settings | d(0)]`, or every level of a chain) holds at most one
/// materialization of it, as the run that materialized it did.
// The run's memo lives in a thread-local, which `no_std` has not: there each promotion copies.
#[cfg(feature = "std")]
#[test]
fn a_node_promoted_twice_is_shared_7977() {
    let program = program("def r: if false then r else . end; r");
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program).expect("compiles");
        let text = r#"{"a":[1,2],"b":{"c":[3,4],"d":"x"},"e":[5]}"#;
        super::super::super::eval_generic::with_json_document(text, |doc| {
            doc.begin(false);
            let vm: Vm<'_, '_, DocVal> =
                Vm::with_spare(&it, &code, SHIPPED, Spare::default(), Some(doc));
            let root = doc.root();
            let mut found = Vec::new();
            assert!(doc
                .eval(&Expr::Field("b".into()), root, &mut found)
                .is_none());
            let [DocVal::Node(b)] = found[..] else {
                panic!("`.b` is a node: {found:?}")
            };
            let child_before = vm.node_owned(b).expect("promotes");
            let parent = vm.node_owned(root).expect("promotes");
            let child_after = vm.node_owned(b).expect("promotes");
            let again = vm.node_owned(root).expect("promotes");
            assert!(jv_identical(&parent, &again), "the root was copied twice");
            let OwnedValue::Object(map) = &parent else {
                panic!("the root is an object")
            };
            let inside = map.get("b").expect("a member b");
            assert!(
                jv_identical(&child_before, inside),
                "the parent copied a child promoted before it"
            );
            assert!(
                jv_identical(&child_after, inside),
                "a child promoted after its parent was copied"
            );
        });
    });
}

/// Parse `filter` as `succinctly yq --jq-extensions` hands it over (#7977 step 10).
fn yq_program(filter: &str) -> Expr {
    let mut program = super::super::super::parser::parse_program_with_mode_and_extensions(
        filter,
        super::super::super::parser::ParserMode::Yq,
        true,
    )
    .unwrap_or_else(|e| panic!("{filter}: {e:?}"))
    .expr;
    super::super::super::resolve::resolve_func_calls(&mut program)
        .unwrap_or_else(|e| panic!("{filter}: {e}"));
    program
}

/// Compile `program` in `mode`, or say why the machine declines it.
fn compile_in(program: &Expr, mode: EvalTag) -> Result<Code, String> {
    with_prelude(|prelude| compile::compile(&Interp::in_mode(prelude, mode), program))
}

#[test]
fn the_code_carries_the_mode_it_was_compiled_in_7977() {
    let filter = "def f($d): if $d > 2 then . else f($d + 1) end; f(0)";
    let jq = compile_in(&program(filter), EvalTag::Jq).expect("jq takes it");
    assert_eq!(jq.mode, EvalTag::Jq);
    assert!(!jq.keeps_nodes);
    assert!(jq.leaves.iter().all(|leaf| !leaf.shipped));
    let yq = compile_in(&yq_program(filter), EvalTag::Yq).expect("yq takes it");
    assert_eq!(yq.mode, EvalTag::Yq);
    assert!(yq.keeps_nodes);
    // In yq mode every leaf is the shipped evaluator's, and no operator is the machine's.
    assert!(!yq.leaves.is_empty() && yq.leaves.iter().all(|leaf| leaf.shipped && !leaf.native));
    assert!(!yq.insns.iter().any(|insn| matches!(
        insn,
        Insn::Bin(_) | Insn::BinK(..) | Insn::Cmp(_) | Insn::CmpK(..) | Insn::Each(_) | Insn::Index
    )));
    assert!(decide_in(&yq_program(filter), EvalTag::Yq).is_some());
}

#[test]
fn yq_mode_declines_each_form_whose_rule_the_machine_does_not_follow_7977() {
    // Each holds a call where yq's rule differs from the machine's code for the form: the
    // operators (left-major fan-out, the empty-operand table, read-only operands), `//`,
    // `select`, `error`, the consumers that stop early, a builtin over a call (yq's builtins are
    // the shipped evaluator's), a binding of a source that may be empty, a pipe whose later stage
    // re-emits over an empty context or whose earlier stage may raise after an output, and an
    // effect anywhere.
    let declined = [
        "f(0) + 1",
        "f(0) == 1",
        "f(0) and true",
        "f(0) // 1",
        "select(f(0))",
        "error(f(0))",
        "first(f(0))",
        "[limit(1; f(0))]",
        "try f(0) catch .",
        "f(0)?",
        "reduce f(0) as $x (0; . + 1)",
        "{a: f(0)}",
        "[1] | map(f(0))",
        "f(0) as $x | $x",
        ".a as $x | f(0)",
        "f(0) | 1",
        // A pipe stage before the last that may raise after an output (#8293's reviews): yq's
        // routes collect or stream it, which order two errors differently.
        "f(0) | .a",
        "f(0) | f(0)",
        "(1, error(\"a\")) | f(0)",
        ".[] | f(0)",
        "(.[] | . * 2) | f(0)",
        "f(.a)",
        "f(0) | debug",
        "label $out | f(0)",
    ];
    for main in declined {
        let filter = format!("def f($d): if $d > 2 then . else f($d + 1) end; {main}");
        assert!(
            compile_in(&yq_program(&filter), EvalTag::Yq).is_err(),
            "yq mode takes {filter}"
        );
    }
    // The forms whose code is every mode's, around leaves the shipped evaluator runs.
    let taken = [
        "f(0)",
        ".a | f(0)",
        "[f(0), 1] | length",
        "[f(0)] | f(0)",
        "f(0), 1",
        "[f(0)]",
        "if f(0) then 1 else 2 end",
        "1 as $x | f($x)",
        "def g(h): h; g(f(0))",
        "$nope, f(0)",
    ];
    for main in taken {
        let filter = format!("def f($d): if $d > 2 then . else f($d + 1) end; {main}");
        if let Err(why) = compile_in(&yq_program(&filter), EvalTag::Yq) {
            panic!("yq mode declines {filter}: {why}");
        }
    }
    // The same programs in jq mode are the machine's, operators and all.
    for main in [
        "f(0) + 1",
        "f(0) // 1",
        "select(f(0))",
        "first(f(0))",
        "f(0) as $x | $x",
    ] {
        let filter = format!("def f($d): if $d > 2 then . else f($d + 1) end; {main}");
        assert!(
            compile_in(&program(&filter), EvalTag::Jq).is_ok(),
            "jq mode declines {filter}"
        );
    }
}

#[test]
fn an_unbound_variable_is_a_backtrack_in_yq_mode_7977() {
    // UNBOUND_VARIABLE_YIELDS_NOTHING: jq rejects the program before it runs, yq answers nothing.
    let filter = "def f($d): if $d > 2 then . else ($nope, f($d + 1)) end; f(0)";
    let code = compile_in(&yq_program(filter), EvalTag::Yq).expect("yq takes it");
    assert!(code
        .insns
        .iter()
        .any(|insn| matches!(insn, Insn::Backtrack)));
}

/// What `filter` compiles to, for #8296's tests: whether the program reaches a path form the
/// machine runs ([`compile::Code::paths`], which materializes its document), and how many of its
/// native leaves run over a node ([`compile::LeafCode::path`]).
fn doc_code(filter: &str) -> (bool, usize) {
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program(filter)).expect("compiles");
        (
            code.paths,
            code.leaves
                .iter()
                .filter(|leaf| leaf.path || leaf.walks.is_some())
                .count(),
        )
    })
}

/// #8296: a path form a native leaf runs over a node is the shipped evaluator's
/// (`compile::over_node`), so a program whose every path form is one reads its document through
/// the index, as the shipped route reads it, and the leaf runs on the shipped evaluator
/// over the node: promoted first, the leaf's input was written out and indexed again
/// (`eval_owned_input_bridge`), 12-35% of `walk`'s and `[tostream]`'s run. Each row answers over
/// the document as over its materialized copy. A path form the machine runs itself (an `|=`, a
/// call in the closure, which runs the prelude body), a path generator alone and `del` (whose
/// bridge beat the shipped route) still materialize the document.
#[test]
fn a_program_whose_path_forms_are_native_leaves_reads_its_document_8296() {
    const R: &str = "def r: if false then r else . end; ";
    for (body, reads) in [
        (
            "walk(if type == \"number\" then . + 1 else . end) | r",
            true,
        ),
        ("[tostream] | r", true),
        ("pick(.a[1].b) | r", true),
        (".b | map_values(type) | r", true),
        (".b | to_entries | r", true),
        (".b | with_entries(.value |= tostring) | r", true),
        ("[.a[] | walk(.)?] | r", true),
        (".b | [tostream] | length | r", true),
        (
            ". as $v | reduce paths(type == \"number\") as $p (.; setpath($p; 0)) | r",
            true,
        ),
        ("reduce leaf_paths as $p ([]; . + [$p | length]) | r", true),
        ("walk(.) | .a, .n | r", true),
        // #8363 / #8358: bare `paths` streams via `DocPathWalk` and `[paths]`/`[leaf_paths]` run
        // `collect_paths_generic` over the node without materializing the document root.
        ("reduce paths as $p (.; setpath($p; r))", true),
        ("[paths] | r", true),
        ("[leaf_paths] | r", true),
        ("walk(.) | [paths] | r", true),
        // A path form the machine runs: the document is materialized, as before.
        ("walk(.) | .n |= r", false),
        ("walk(r)", false),
        ("[paths(r | true)]", false),
        ("[path(.a[0])] | r", false),
        ("[paths(type == \"number\")] | r", false),
        ("del(.a[0], .s) | r", false),
        // `fromstream`'s prelude body runs `getpath` and `setpath` on the machine.
        ("[.b | tostream] as $s | fromstream($s[]) | r", false),
    ] {
        let filter = format!("{R}{body}");
        let (paths, over) = doc_code(&filter);
        assert_eq!(!paths, reads, "{filter}");
        assert!(!reads || over > 0, "{filter}: no leaf over a node");
        let owned = over_owned(&filter, DOCUMENT);
        match over_document(&filter, DOCUMENT) {
            Some(read) => assert_eq!(read, owned, "{filter}"),
            None => assert!(!reads, "{filter}: not read through the index"),
        }
    }
}

/// A `reduce` over a native path generator whose patterns, init and update hold nothing only the
/// machine runs is one native leaf (#8296): the shipped evaluator folds each path as `paths(f)`
/// produces it (#987), where the machine took every path collected first, which the 7950X paid
/// for at 10 MB. One whose update calls a `def` folds on the machine over the generator's native
/// leaf, as before. Both answer as jq 1.7.1 does.
#[test]
fn a_fold_over_a_path_generator_is_one_native_leaf_8296() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, want, whole) in [
        (
            r#"{"a":[1,{"b":2}],"c":"x"} | reduce paths(type == "number") as $p (.; setpath($p; 0))"#,
            &[r#"{"a":[0,{"b":0}],"c":"x"}"#][..],
            true,
        ),
        (
            r#"{"a":[1,{"b":2}],"c":"x"} | reduce paths(type == "number") as $p (.; setpath($p; r))"#,
            &[
                r#"{"a":[{"a":[1,{"b":2}],"c":"x"},{"b":{"a":[{"a":[1,{"b":2}],"c":"x"},{"b":2}],"c":"x"}}],"c":"x"}"#,
            ][..],
            false,
        ),
        ("[1,[2]] | reduce paths as [$h] (0; . + $h)", &["2"], true),
        (
            r#"[1,[2]] | try reduce paths as $p (0; if . > 1 then error("e") else . + 1 end) catch ."#,
            &[r#""e""#],
            true,
        ),
        // #8296's review: what no leaf may hold keeps the fold on the machine. A generator in the
        // init that `first` stops, which a leaf would run to its end:
        (
            "[1,[2]] | first(reduce paths as $p (range(3); . + 1))",
            &["3"],
            false,
        ),
        // and a `?//` in the init, whose alternatives the error after the fold retries.
        (
            r#"[1,[2]] | (reduce paths as $p ((.[1] as [$a] ?// $a | $a); .)) | if type == "number" then error("x") else . end"#,
            &["[2]"],
            false,
        ),
    ] {
        let filter = format!("{R}{filter}");
        assert_eq!(machine(&filter), ok(want), "{filter}");
        let program = program(&filter);
        let folds_on_machine = with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program).expect("compiles");
            code.leaves
                .iter()
                .all(|leaf| !matches!(leaf.expr, Expr::Reduce { .. }))
        });
        assert_eq!(folds_on_machine, !whole, "{filter}");
    }
}

/// The fast answers on this thread so far ([`FAST_ANSWERS`]).
fn fast_answers() -> usize {
    FAST_ANSWERS.with(core::cell::Cell::get)
}

fn paths_walked() -> usize {
    PATHS_WALKED.with(core::cell::Cell::get)
}

/// `filter` on the machine with the leaves of a cheap shape answering ([`compile::FastLeaf`]) or
/// all left to the interpreter, and how many leaves answered fast.
fn machine_fast(filter: &str, fast: bool) -> (Answer, usize) {
    NO_FAST_LEAVES.with(|off| off.set(!fast));
    let before = fast_answers();
    let answer = machine(filter);
    NO_FAST_LEAVES.with(|off| off.set(false));
    (answer, fast_answers() - before)
}

/// A recursive call in a builtin's argument or an interpolation runs a leaf for the node and
/// one for each operand, and what such a leaf costs is its body on the interpreter (#8221): the
/// shapes `ltrimstr($v)`, `rtrimstr($v)`, `"a\($v)b"` and `.[a:b]` answer from their operands
/// directly, and give the interpreter what they do not answer (an error, an input handed back).
/// Every expected output was captured from `/usr/bin/jq` 1.7.1.
#[test]
fn a_leaf_of_a_cheap_shape_answers_as_the_interpreter_does_8221() {
    const F: &str = "def r($n): if $n <= 0 then . else r($n - 1) end; ";
    let err = |m: &str| Answer {
        outputs: Vec::new(),
        error: Some(String::from(m)),
    };
    // (filter, the answer, whether a leaf answered fast)
    let rows: Vec<(&str, Answer, bool)> = vec![
        // The #8221 ladder: a recursive call in an interpolation in `ltrimstr`'s argument.
        (
            r#"def t($n): if $n <= 0 then "a" else "aa" | ltrimstr("\(t($n-1))") + ltrimstr("\(t($n-1))") | .[0:1] end; 0 | t(6)"#,
            ok(&[r#""a""#]),
            true,
        ),
        (
            r#"1.5 as $a | null as $b | [1,2] as $c | {"k":"v"} as $d | "é" as $e | r(1) | "<\($a)|\($b)|\($c)|\($d)|\($e)>""#,
            ok(&[r#""<1.5|null|[1,2]|{\"k\":\"v\"}|é>""#]),
            true,
        ),
        (
            r#""ab" as $a | r(1) | @json "<\($a)>", @base64 "<\($a)>""#,
            ok(&[r#""<\"ab\">""#, r#""<YWI=>""#]),
            false,
        ),
        (
            r#""abc" as $a | "ab" as $p | "bc" as $s | r(1) | ($a | ltrimstr($p)), ($a | rtrimstr($s)), ($a | ltrimstr($s)), ($a | rtrimstr($p)), ($a | ltrimstr($a)), ($a | ltrimstr(""))"#,
            ok(&[
                r#""c""#, r#""a""#, r#""abc""#, r#""abc""#, r#""""#, r#""abc""#,
            ]),
            true,
        ),
        (
            r#"1 as $n | "abc" as $a | r(1) | ($a | ltrimstr($n)), ($n | ltrimstr($a)), ($n | rtrimstr($n)), (null | ltrimstr($a))"#,
            ok(&[r#""abc""#, "1", "1", "null"]),
            false,
        ),
        (
            r#""héllo日本語" as $a | [1,2,3,4,5] as $b | null as $c | r(1) | ($a | .[1:3], .[:2], .[-2:], .[2:1], .[0:100], .[-100:2], .[3:]), ($b | .[1:3], .[:2], .[-2:], .[2:1], .[-100:100]), ($c | .[1:2])"#,
            ok(&[
                r#""él""#,
                r#""hé""#,
                r#""本語""#,
                r#""""#,
                r#""héllo日本語""#,
                r#""hé""#,
                r#""lo日本語""#,
                "[2,3]",
                "[1,2]",
                "[4,5]",
                "[]",
                "[1,2,3,4,5]",
                "null",
            ]),
            true,
        ),
        // A bound that is no integer keeps its spelling, so it is no fast shape.
        (r#""a" as $a | r(1) | $a | .[1.5:2]"#, ok(&[r#""""#]), false),
        // What the shape does not answer is the interpreter's: its errors.
        (
            "1 as $a | r(1) | $a | .[1:2]",
            err("Cannot index number with object"),
            false,
        ),
        (
            r#"{"a":1} as $a | r(1) | $a | .[1:2]"#,
            err("Cannot index object with object"),
            false,
        ),
    ];
    for (filter, want, fast) in rows {
        let filter = format!("{F}{filter}");
        let (answer, answered) = machine_fast(&filter, true);
        assert_eq!(answer, want, "{filter}");
        assert_eq!(answered > 0, fast, "{filter}");
        let (generic, answered) = machine_fast(&filter, false);
        assert_eq!(generic, want, "{filter} without the fast leaves");
        assert_eq!(answered, 0, "{filter}");
    }
}

/// The fast leaves answer what the interpreter answers, over every pair of values of every kind:
/// `ltrimstr`, `rtrimstr`, interpolation and slices, in a program the machine runs (#8221).
#[test]
fn the_fast_leaves_agree_with_the_interpreter_over_every_kind_of_value_8221() {
    const F: &str = "def r($n): if $n <= 0 then . else r($n - 1) end; ";
    let values = [
        "null",
        "true",
        "0",
        "1.5",
        "-2",
        "100000000000000000000",
        "1e1000",
        r#""""#,
        r#""a""#,
        r#""aa""#,
        r#""ab""#,
        r#""héllo""#,
        r#""日本語""#,
        r#""日""#,
        r#""a\u0000b""#,
        r#""😀x""#,
        "[1,2,3]",
        "[]",
        r#"{"a":1}"#,
        "{}",
    ];
    let bodies = [
        "$a | r(1) | ltrimstr($b)",
        "$a | r(1) | rtrimstr($b)",
        r#"$a | ltrimstr("\(r(1) | $b)")"#,
        r"[$a | r(1) | rtrimstr($b, $a)]",
        r#"r(1) | "<\($a)|\($b)>""#,
        r#"r(1) | "x\(r(1) | $a)y\($b)""#,
        r#"[r(1) | "\($a, $b)"]"#,
        "$a | r(1) | .[1:3], .[:2], .[-2:], .[2:1], .[0:100], .[-100:2], .[1:]",
        "$a | r(1) | (.[1:3] | length)",
    ];
    let mut answered = 0;
    for a in values {
        for b in values {
            for body in bodies {
                let filter = format!("{F}{a} as $a | {b} as $b | {body}");
                let (fast, n) = machine_fast(&filter, true);
                let (generic, none) = machine_fast(&filter, false);
                assert_eq!(fast, generic, "{filter}");
                assert_eq!(none, 0, "{filter}");
                answered += n;
            }
        }
    }
    assert!(answered > 1000, "only {answered} leaves answered fast");
}

/// #8336: `add`, `join`, `flatten` and `reverse` run as one native leaf, on the existing evaluator
/// as the shipped route runs them, instead of the prelude body the machine compiled: a `reduce`
/// that cost 5x the native `add`, and made `join` quadratic (it copied its growing string at each
/// element). An argument that answers more than once is bound to a `$` variable first, each output
/// being one run of the leaf, and so is one that calls a `def`, which only the machine runs. Every
/// row answers as jq 1.7.1 does.
#[test]
fn add_join_flatten_and_reverse_run_as_native_leaves_8336() {
    // Each input array ends in `range(0)`, which adds nothing but keeps the compiler from folding
    // the whole program to a constant.
    const R: &str = "def r: if false then r else . end; ";
    for (filter, want, native) in [
        ("[1,null,2.5,range(0)] | add", &["3.5"][..], true),
        (r#"["a",null,"b",range(0)] | add"#, &[r#""ab""#], true),
        ("[[1],[2],range(0)] | add", &["[1,2]"], true),
        (
            r#"[1,null,"a",true,2.5,range(0)] | join("-")"#,
            &[r#""1--a-true-2.5""#],
            true,
        ),
        (
            r#""-" as $s | [1,2,range(0)] | join($s)"#,
            &[r#""1-2""#],
            true,
        ),
        ("[[1,[2]],[[3]],range(0)] | flatten", &["[1,2,3]"], true),
        ("[1,[2,[3]],range(0)] | flatten(1)", &["[1,2,[3]]"], true),
        (
            "[1,[2,3],\"x\",range(0)] | reverse",
            &[r#"["x",[2,3],1]"#],
            true,
        ),
        (
            r#"[1,2,range(0)] | join(",", ";")"#,
            &[r#""1,2""#, r#""1;2""#],
            true,
        ),
        (r#"[1,2,range(0)] | join("," | r)"#, &[r#""1,2""#], true),
        (
            "[1,[2,[3]],range(0)] | flatten(0, 1)",
            &["[1,[2,[3]]]", "[1,2,[3]]"],
            true,
        ),
    ] {
        let filter = format!("{R}{filter}");
        assert_eq!(machine(&filter), ok(want), "{filter}");
        let bodies = with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(&filter)).expect("compiles");
            [
                "_sp_add",
                "_sp_join",
                "_sp_flatten",
                "_sp__flatten",
                "_sp_reverse",
            ]
            .into_iter()
            .filter(|name| code.funcs.iter().any(|f| &*f.name == *name))
            .collect::<Vec<_>>()
        });
        assert_eq!(bodies.is_empty(), native, "{filter}: {bodies:?}");
        // `add` and `reverse` alone run over a document node on the shipped evaluator, which folds
        // the array's elements from its cursor as it reads them: no vector of them, and no owned copy
        // of the array first (31 MB of peak memory for `add`, where the copy took 336 MB for
        // 3,000,000 numbers).
        let over_node = with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(&filter)).expect("compiles");
            code.leaves.iter().any(|leaf| leaf.path)
        });
        assert_eq!(
            over_node,
            native && (filter.ends_with("| add") || filter.ends_with("| reverse")),
            "{filter}"
        );
    }
}

/// `add`, `flatten` and `reverse` of a small array the run holds as a value answer from the value
/// ([`compile::FastLeaf::Fold`], #8336), where a native leaf would write the array out and index
/// it again for the shipped evaluator: the bridge cost about 8,000 instructions a call. Every
/// expected output was captured from `/usr/bin/jq` 1.7.1. What the shape does not answer (a
/// non-array, an error, an array past [`compile::FOLD_FAST_ELEMENTS`] for `add`) is the general
/// path's, which raises the errors.
#[test]
fn add_and_reverse_of_a_small_value_answer_without_the_bridge_8336() {
    const F: &str = "def r($n): if $n <= 0 then . else r($n - 1) end; ";
    let err = |m: &str| Answer {
        outputs: Vec::new(),
        error: Some(String::from(m)),
    };
    let rows: Vec<(String, Answer, bool)> = vec![
        ("[1,2] as $a | r(1) | $a | add".into(), ok(&["3"]), true),
        (
            "[1,2] as $a | r(1) | $a | reverse".into(),
            ok(&["[2,1]"]),
            true,
        ),
        (
            r#"["a","b"] as $a | r(1) | $a | add"#.into(),
            ok(&[r#""ab""#]),
            true,
        ),
        (
            "[[1],[2]] as $a | r(1) | $a | add".into(),
            ok(&["[1,2]"]),
            true,
        ),
        (
            r#"[{"a":1},{"b":2}] as $a | r(1) | $a | add"#.into(),
            ok(&[r#"{"a":1,"b":2}"#]),
            true,
        ),
        ("[] as $a | r(1) | $a | add".into(), ok(&["null"]), true),
        ("[] as $a | r(1) | $a | reverse".into(), ok(&["[]"]), true),
        ("[null,1] as $a | r(1) | $a | add".into(), ok(&["1"]), true),
        (
            "[1.5,2.25] as $a | r(1) | $a | add".into(),
            ok(&["3.75"]),
            true,
        ),
        (
            r#"[3,[1],"x"] as $a | r(1) | $a | reverse"#.into(),
            ok(&[r#"["x",[1],3]"#]),
            true,
        ),
        (
            "[1,[2,[3]]] as $a | r(1) | $a | flatten".into(),
            ok(&["[1,2,3]"]),
            true,
        ),
        (
            "[[],[[]]] as $a | r(1) | $a | flatten".into(),
            ok(&["[]"]),
            true,
        ),
        ("[] as $a | r(1) | $a | flatten".into(), ok(&["[]"]), true),
        (
            r#"[{"a":[1]},[2],[[null,"x"]]] as $a | r(1) | $a | flatten"#.into(),
            ok(&[r#"[{"a":[1]},2,null,"x"]"#]),
            true,
        ),
        // The interpreter's: errors, and an input that is no array.
        (
            r#"[1,"a"] as $a | r(1) | $a | add"#.into(),
            err(r#"number (1) and string ("a") cannot be added"#),
            false,
        ),
        (
            "{\"a\":1,\"b\":2} as $a | r(1) | $a | add".into(),
            ok(&["3"]),
            false,
        ),
        (
            "null as $a | r(1) | $a | reverse".into(),
            ok(&["[]"]),
            false,
        ),
        // Past the bound `add` is the shipped fold's.
        (
            "[range(40)] as $a | r(1) | $a | add".into(),
            ok(&["780"]),
            false,
        ),
    ];
    for (filter, want, fast) in rows {
        let filter = format!("{F}{filter}");
        let (answer, answered) = machine_fast(&filter, true);
        assert_eq!(answer, want, "{filter}");
        assert_eq!(answered > 0, fast, "{filter}");
        let (generic, answered) = machine_fast(&filter, false);
        assert_eq!(generic, want, "{filter} without the fast leaves");
        assert_eq!(answered, 0, "{filter}");
    }
}

/// #8355, #8356, #8357: `transpose` runs as one native leaf instead of the prelude's
/// `[range(0; map(length) | max // 0) as $i | [.[][$i]]]` (8x the shipped route's instructions),
/// and `paths` whose outputs are not collected is walked by the machine itself
/// ([`PathWalk`]) instead of the prelude's `path(..) | select(length > 0)` (2.3x). Collected,
/// `[paths]` stays the native leaf it was. Every answer was captured from `/usr/bin/jq` 1.7.1.
#[test]
fn transpose_and_paths_run_natively_8355() {
    // Each input array ends in `range(0)`, which adds nothing but keeps the compiler from folding
    // the whole program to a constant.
    const R: &str = "def r: if false then r else . end; ";
    // (filter, answer, whether `paths` is walked)
    for (filter, want, walks) in [
        (
            "[[1,2],[3],range(0)] | transpose",
            &["[[1,3],[2,null]]"][..],
            false,
        ),
        (
            r#"{"a":[1],"b":[2,3]} | transpose"#,
            &["[[1,2],[null,3]]"],
            false,
        ),
        (
            r#"[1,[2,{"a":null}],range(0)] | paths"#,
            &["[0]", "[1]", "[1,0]", "[1,1]", r#"[1,1,"a"]"#],
            true,
        ),
        (
            r#"[[1,[2]],{"a":[3]},range(0)] | [paths | length]"#,
            &["[1,2,2,3,1,2,3]"],
            true,
        ),
        ("[[1,[2]],[3],range(0)] | first(paths)", &["[0]"], true),
        ("[[[]],range(0)] | [paths]", &["[[0],[0,0]]"], false),
    ] {
        let filter = format!("{R}{filter}");
        assert_eq!(machine(&filter), ok(want), "{filter}");
        let (bodies, walked) = with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(&filter)).expect("compiles");
            let bodies = ["_sp_transpose", "_sp_paths"]
                .into_iter()
                .filter(|name| code.funcs.iter().any(|f| &*f.name == *name))
                .collect::<Vec<_>>();
            (bodies, code.leaves.iter().any(|leaf| leaf.walks.is_some()))
        });
        assert!(bodies.is_empty(), "{filter}: {bodies:?}");
        assert_eq!(walked, walks, "{filter}");
    }
}

/// `transpose` and `contains(N)` over a value the run holds answer from the value
/// ([`compile::FastLeaf::Transpose`], [`compile::FastLeaf::Contains`]), errors included for
/// `transpose`, where the bridge wrote the value out and indexed it again. Every expected output
/// was captured from `/usr/bin/jq` 1.7.1; the general path answers the same.
#[test]
fn transpose_and_contains_of_a_value_answer_without_the_bridge_8356() {
    const F: &str = "def r($n): if $n <= 0 then . else r($n - 1) end; ";
    let err = |m: &str| Answer {
        outputs: Vec::new(),
        error: Some(String::from(m)),
    };
    let deep_needle = String::from(
        "(reduce range(70) as $i (0; [.])) as $n | [0] as $a | r(1) | $a | contains($n)",
    );
    let rows: Vec<(String, Answer, bool)> = vec![
        (
            "[[1,2],[3]] as $a | r(1) | $a | transpose".into(),
            ok(&["[[1,3],[2,null]]"]),
            true,
        ),
        ("[] as $a | r(1) | $a | transpose".into(), ok(&["[]"]), true),
        (
            "[0] as $a | r(1) | $a | transpose".into(),
            ok(&["[]"]),
            true,
        ),
        (
            "[1] as $a | r(1) | $a | transpose".into(),
            err("Cannot index number with number"),
            true,
        ),
        (
            "[[1],true] as $a | r(1) | $a | transpose".into(),
            err("boolean (true) has no length"),
            true,
        ),
        (
            "null as $a | r(1) | $a | transpose".into(),
            err("Cannot iterate over null (null)"),
            true,
        ),
        (
            "[1] as $a | r(1) | $a | try transpose catch .".into(),
            ok(&[r#""Cannot index number with number""#]),
            true,
        ),
        (
            "[1,5,[1]] as $a | r(1) | $a | contains([5])".into(),
            ok(&["true"]),
            true,
        ),
        (
            r#""abc" as $a | r(1) | $a | contains("bd")"#.into(),
            ok(&["false"]),
            true,
        ),
        (
            r#"{"a":[1,2],"b":1} as $a | r(1) | $a | contains({"a":[2]})"#.into(),
            ok(&["true"]),
            true,
        ),
        (
            "[5] as $n | [1,5] as $a | r(1) | $a | contains($n)".into(),
            ok(&["true"]),
            true,
        ),
        // The containment error is the general path's.
        (
            r#"[1] as $a | r(1) | $a | contains("a")"#.into(),
            err(r#"array ([1]) and string ("a") cannot have their containment checked"#),
            false,
        ),
        // So is a needle nested past `CONTAINS_FAST_DEPTH`.
        (deep_needle, ok(&["false"]), false),
    ];
    for (filter, want, fast) in rows {
        let filter = format!("{F}{filter}");
        let (answer, answered) = machine_fast(&filter, true);
        assert_eq!(answer, want, "{filter}");
        assert_eq!(answered > 0, fast, "{filter}");
        let (generic, answered) = machine_fast(&filter, false);
        assert_eq!(generic, want, "{filter} without the fast leaves");
        assert_eq!(answered, 0, "{filter}");
    }
}

/// The walk builds a path only when its consumer asks for one (#8357): `first(paths)` builds one,
/// `limit(3; paths)` three, and a walk over a value nested a million levels deep answers its first
/// path, where a leaf that buffers every path (the bridge's `collect_paths`) refuses past 384
/// levels. The first three outputs were captured from `/usr/bin/jq` 1.7.1; on the deep value jq
/// 1.7.1 segfaults (exit 139), as `limitations.md` records.
#[test]
fn the_path_walk_builds_only_the_paths_taken_8357() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, want, built) in [
        ("[range(1000)] | first(paths)", &["[0]"][..], 1),
        ("[range(1000)] | [limit(3; paths)]", &["[[0],[1],[2]]"], 3),
        (
            r#"{"a":[{"b":1}],"c":2} | first(paths | select(length == 3))"#,
            &[r#"["a",0,"b"]"#],
            3,
        ),
        (
            "reduce range(1000000) as $i (0; [.]) | first(paths)",
            &["[0]"],
            1,
        ),
    ] {
        let filter = format!("{R}{filter}");
        let before = paths_walked();
        assert_eq!(machine(&filter), ok(want), "{filter}");
        assert_eq!(paths_walked() - before, built, "{filter}");
    }
}

/// In a program with an extension every native leaf runs on the shipped evaluator over the node
/// (#8314), which builds every path before the first is used, so an uncollected `paths` there is
/// no leaf at all: it runs the prelude's body (#8357's review).
#[test]
fn paths_with_an_extension_is_no_buffering_leaf_8357() {
    let filter = "def r: if false then r else . end; [1,[2]] | first(paths), (.[0] | line)";
    let leaves = with_prelude(|prelude| {
        let it = Interp::new(prelude);
        compile::compile(&it, &program(filter)).map(|code| {
            code.leaves
                .iter()
                .filter(|leaf| matches!(leaf.expr, Expr::Builtin(Builtin::Paths)))
                .count()
        })
    });
    // The machine declines such a program today; were it to take it, `paths` is no leaf.
    if let Ok(paths_leaves) = leaves {
        assert_eq!(paths_leaves, 0, "{filter}");
    }
}

/// [`PathWalk`] lists what the shipped `paths` lists, in its order, over values of every shape, and
/// stops where its consumer stops.
#[test]
fn the_path_walk_lists_the_shipped_paths_8357() {
    for text in [
        "null",
        "1",
        r#""s""#,
        "[]",
        "{}",
        "[[[]]]",
        r#"[1,[2,[3,[]]],{"a":{"b":null},"":{}}]"#,
        r#"{"b":2,"a":1,"c":[{"x":1}],"d":{}}"#,
    ] {
        let value = constant_value(EvalTag::Jq, &program(text)).expect("a constant");
        let mut walk = PathWalk::new(value.clone());
        let mut walked = Vec::new();
        while walk.more() {
            walked.push(walk.next().expect("a path while more"));
        }
        assert!(walk.next().is_none(), "{text}");
        let (shipped, end) = delegate_bound(EvalTag::Jq, &program("paths"), Vec::new(), &value);
        assert!(end.is_none(), "{text}");
        assert_eq!(walked, shipped, "{text}");
    }
}

/// `map(f)` whose `[.[] | f]` is one leaf runs as that leaf (#8352), not as the prelude's
/// `_sp_map`, whose fork point, backtrack and call of `f` per element cost the machine 1.33x the
/// shipped route's instructions, when its input is a value the code built; an `f` that calls a
/// `def`, or an input that may be a node of the document, keeps the prelude's body. Both answer
/// as jq 1.7.1 does (every expected output captured from `/usr/bin/jq`).
#[test]
fn map_of_a_leaf_body_is_one_leaf_8352() {
    const F: &str = "def r($n): if $n <= 0 then . else r($n - 1) end; ";
    let err = |m: &str| Answer {
        outputs: Vec::new(),
        error: Some(String::from(m)),
    };
    // (filter, the answer, whether `map` is one leaf)
    let rows: Vec<(&str, Answer, bool)> = vec![
        ("[1,2.5] | map(. + 1)", ok(&["[2,3.5]"]), true),
        ("[1,2] | map(10 / .)", ok(&["[10,5]"]), true),
        ("[7,-7] | map(. % 3)", ok(&["[1,-1]"]), true),
        ("[9223372036854775807] | map(. * 2)", ok(&["[18446744073709552000]"]), true),
        ("[1.0,100000000000000000000] | map(. + 0)", ok(&["[1,1e+20]"]), true),
        ("[null] | map(. + 1)", ok(&["[1]"]), true),
        (r#"["ab"] | map(. * 2)"#, ok(&[r#"["abab"]"#]), true),
        (
            r#"["a"] | map(. + 1)"#,
            err(r#"string ("a") and number (1) cannot be added"#),
            true,
        ),
        (
            "[1] | map(. / 0)",
            err("number (1) and number (0) cannot be divided because the divisor is zero"),
            true,
        ),
        (
            "[5] | map(. % 0.4)",
            err("number (5) and number (0.4) cannot be divided (remainder) because the divisor is zero"),
            true,
        ),
        // A computed number and a constant one: `+`, `-` and `*` read a literal as its plain
        // number and turn to doubles past `i64`. (A program's `-0` is the #7453 divergence.)
        ("[range(3)] | map(7 - .)", ok(&["[7,6,5]"]), true),
        ("[range(2)] | map(. - 1.50)", ok(&["[-1.5,-0.5]"]), true),
        (
            "[range(2)] | map(1e1000 - .)",
            ok(&["[1.7976931348623157e+308,1.7976931348623157e+308]"]),
            true,
        ),
        (
            "[range(2)] | map(100000000000000000000 * .)",
            ok(&["[0,1e+20]"]),
            true,
        ),
        (
            "[pow(2;53), 9223372036854775807 + 0] | map(. + 1)",
            ok(&["[9007199254740992,9223372036854776000]"]),
            true,
        ),
        (
            "[range(1;3)] | map(. * 9223372036854775807)",
            ok(&["[9223372036854776000,18446744073709552000]"]),
            true,
        ),
        ("[range(2)] | map(. / 2)", ok(&["[0,0.5]"]), true),
        ("3 | map(. + 1)", err("Cannot iterate over number (3)"), true),
        ("[1,2,3] | map(select(. != 2) | . * 10)", ok(&["[10,30]"]), false),
        ("[1,2] | map(empty)", ok(&["[]"]), true),
        ("[[1],[2,3]] | map(.[])", ok(&["[1,2,3]"]), true),
        ("[1,2] | map(r(1) + 1)", ok(&["[2,3]"]), false),
        ("[1,2] | map(first(., 9))", ok(&["[1,2]"]), false),
        // The program's input may be a node of the document, where the body reads each element
        // in place: the leaf is taken only over a value the code built.
        ("map(. + 1)", err("Cannot iterate over null (null)"), false),
        (". as $x | [1] | $x | map(. + 1)", err("Cannot iterate over null (null)"), false),
    ];
    for (filter, want, leaf) in rows {
        let filter = format!("{F}{filter}");
        assert_eq!(machine(&filter), want, "{filter}");
        let body = with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(&filter)).expect("compiles");
            code.funcs.iter().any(|f| &*f.name == "_sp_map")
        });
        assert_eq!(!body, leaf, "{filter}");
    }
}

/// `map(f) | length`, `| first` / `.[0]` and `| last` / `.[-1]` over an input that may be a node
/// of the document fold `.[] | f` without building the array (#8377, #8582): no `_sp_map` body
/// and no accumulator, `f` run on every element in order, so a later element's error is raised as
/// jq raises it. Over a value the code built `map` stays one leaf (#8352), and any other stage
/// after it reads the array; an inert `f` under `first`/`.[0]` is the lazy chain's (#8408). Every
/// expected answer captured from `/usr/bin/jq` 1.7.1.
#[test]
fn map_then_length_first_or_last_is_a_fold_8582() {
    const F: &str = "def r($n): if $n <= 0 then . else r($n - 1) end; ";
    let err = |m: &str| Answer {
        outputs: Vec::new(),
        error: Some(String::from(m)),
    };
    // (filter, the answer, whether it folds)
    let rows: Vec<(&str, Answer, bool)> = vec![
        ("[1,2,3] as $a | $a | map(. + 1) | length", ok(&["3"]), true),
        ("[1,2,3] as $a | $a | map(. + 1) | .[0]", ok(&["2"]), true),
        ("[1,2,3] as $a | $a | map(. + 1) | first", ok(&["2"]), true),
        ("[1,2,3] as $a | $a | map(. + 1) | last", ok(&["4"]), true),
        ("[1,2,3] as $a | $a | map(. + 1) | .[-1]", ok(&["4"]), true),
        ("[1,2,3] as $a | $a | map(., .) | length", ok(&["6"]), true),
        // `empty` is inert: under `.[0]` the lazy chain reads it (below), under `last` it folds.
        (
            "[1,2,3] as $a | $a | map(empty) | .[0]",
            ok(&["null"]),
            false,
        ),
        (
            "[1,2,3] as $a | $a | map(empty) | last",
            ok(&["null"]),
            true,
        ),
        ("[1,2,3] as $a | $a | map(r(1)) | .[0]", ok(&["1"]), true),
        (
            r#"[1,"x",3] as $a | $a | map(. + 1) | .[0]"#,
            err(r#"string ("x") and number (1) cannot be added"#),
            true,
        ),
        (
            "map(. + 1) | length",
            err("Cannot iterate over null (null)"),
            true,
        ),
        (
            r#"{"a":1,"b":2} as $a | $a | map(. + 1) | length"#,
            ok(&["2"]),
            true,
        ),
        // `.[k]` (`k > 0`) and owned-value inputs also fold (#8571); standalone `map` still does not.
        ("[1,2,3] as $a | $a | map(. + 1) | .[1]", ok(&["3"]), true),
        ("[1,2,3] | map(. + 1) | length", ok(&["3"]), true),
        ("[1,2,3] as $a | $a | map(. + 1)", ok(&["[2,3,4]"]), false),
        // An inert `f` under `first`/`.[0]`: nothing skipped is observable, so the lazy chain
        // reads one element; under `length` or `last` the fold still runs.
        ("[1,2,3] as $a | $a | map(.) | .[0]", ok(&["1"]), false),
        ("[1,2,3] as $a | $a | map(.) | first", ok(&["1"]), false),
        ("[1,2,3] as $a | $a | map(.) | length", ok(&["3"]), true),
        ("[1,2,3] as $a | $a | map(.) | last", ok(&["3"]), true),
        // A program's own `length`, `first`, `last` or `map` is not the builtin: no fold, and
        // the answer is the definition's.
        (
            "def length: 5; [1,2,3] as $a | $a | map(. + 1) | length",
            ok(&["5"]),
            false,
        ),
        (
            r#"def first: "F"; [1,2,3] as $a | $a | map(. + 1) | first"#,
            ok(&[r#""F""#]),
            false,
        ),
        (
            r#"def last: "L"; [1,2,3] as $a | $a | map(. + 1) | last"#,
            ok(&[r#""L""#]),
            false,
        ),
        (
            "def map(f): [.[] | f, 0]; [1,2,3] as $a | $a | map(. + 1) | length",
            ok(&["6"]),
            false,
        ),
        (
            "def map(f): [.[] | f, 0]; [1,2,3] as $a | $a | map(. + 1) | .[-1]",
            ok(&["0"]),
            false,
        ),
    ];
    for (filter, want, folds) in rows {
        let filter = format!("{F}{filter}");
        assert_eq!(machine(&filter), want, "{filter}");
        // A fold is the machine's own `Each` with no `_sp_map` body and no accumulator; a `map`
        // that is one leaf has no `Each` of its own.
        let (body, acc, each) = with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(&filter)).expect("compiles");
            (
                code.funcs.iter().any(|f| &*f.name == "_sp_map"),
                code.insns.iter().any(|i| matches!(i, Insn::NewAcc(_))),
                code.insns.iter().any(|i| matches!(i, Insn::Each(_))),
            )
        });
        assert_eq!(!body && !acc && each, folds, "{filter}");
    }
    // A variable whose last read is in `f` dies after the fold, as it does after the `map` the
    // fold replaces (`. | length` keeps the array): the `Kill` [`LastUse`] puts on the `map`
    // node is emitted though the node never goes through `expr_here`. Without it `$x` was held
    // to the end of its scope.
    let kills = |filter: &str| {
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(filter)).expect("compiles");
            code.insns
                .iter()
                .filter(|i| matches!(i, Insn::Kill(_)))
                .count()
        })
    };
    for (stage, want) in [("length", "4"), ("first", "7"), ("last", "9")] {
        let fold = format!("{F}[1,2,3] as $a | [5] as $x | $a | map(. + $x[0]) | {stage} | . + 1");
        let control =
            format!("{F}[1,2,3] as $a | [5] as $x | $a | map(. + $x[0]) | . | {stage} | . + 1");
        assert_eq!(machine(&fold), ok(&[want]), "{fold}");
        assert_eq!(machine(&control), ok(&[want]), "{control}");
        assert!(kills(&control) > 0, "{control}");
        assert_eq!(kills(&fold), kills(&control), "{fold}");
    }
    // The same for the other nodes compiled as one leaf without `expr_here` (#8580): a native sort
    // chain, whose `sort_by(f)` and later stages are one leaf, and an `Optional` that is one leaf,
    // whose operand holds the read. Each control is the same read where nothing fuses.
    for (fused, control, want) in [
        (
            "sort_by(. + $x[0]) | .[0] | . + 1",
            "sort_by(. + $x[0]) | (.[0], empty) | . + 1",
            "2",
        ),
        ("(.[$x[0] - 5])? | . + 1", "try (.[$x[0] - 5]) | . + 1", "2"),
    ] {
        let fused = format!("{F}[1,2,3] as $a | [5] as $x | $a | {fused}");
        let control = format!("{F}[1,2,3] as $a | [5] as $x | $a | {control}");
        assert_eq!(machine(&fused), ok(&[want]), "{fused}");
        assert_eq!(machine(&control), ok(&[want]), "{control}");
        assert!(kills(&control) > 0, "{control}");
        assert_eq!(kills(&fused), kills(&control), "{fused}");
    }
    // The sort chain above is one leaf (so the pin reads the branch it names).
    let sort_chain = with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let filter =
            format!("{F}[1,2,3] as $a | [5] as $x | $a | sort_by(. + $x[0]) | .[0] | . + 1");
        let code = compile::compile(&it, &program(&filter)).expect("compiles");
        code.leaves.iter().any(|leaf| {
            matches!(&leaf.expr, Expr::Pipe(stages)
                if matches!(stages.first(), Some(Expr::Builtin(Builtin::SortBy(_)))))
        })
    });
    assert!(sort_chain, "sort_by(f) | .[0] | . + 1 is one leaf");
    // Since #8570 made the shipped evaluator drain non-inert `map` stages atomically before
    // `first`/`.[0]`, `sort_by` tails and `map` chains can join whole (#8650) while still raising
    // every later element's error as jq 1.7.1 does.
    let sort_joined = |filter: &str| {
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(&format!("{F}{filter}"))).expect("compiles");
            code.leaves.iter().any(|leaf| {
                matches!(&leaf.expr, Expr::Pipe(stages)
                    if matches!(stages.first(),
                        Some(Expr::Builtin(Builtin::SortBy(_) | Builtin::GroupBy(_)))))
            })
        })
    };
    for (filter, joined, want) in [
        (r#"[2,1,"x"] | sort_by(.) | map(. + 1) | first"#, true, None),
        (r#"[2,1,"x"] | sort_by(.) | map(. + 1) | .[0]"#, true, None),
        (
            r#"[2,1,"x"] | sort_by(.) | map(. + 1) | map(.) | first"#,
            true,
            None,
        ),
        (
            r#"[2,1,"x"] | sort_by(.) | (map(. + 1) | first)"#,
            true,
            None,
        ),
        (
            r#"[2,1,"x"] | sort_by(.) | map(.) | first"#,
            true,
            Some("1"),
        ),
        (
            r#"[2,1,"x"] | sort_by(.) | map(. + 1) | .[:1] | first"#,
            true,
            None,
        ),
        (
            "[2,1,3] | sort_by(.) | map(. + 1) | length",
            true,
            Some("3"),
        ),
        ("[2,1,3] | sort_by(.) | .[0]", true, Some("1")),
        (
            "[2,1,3] | group_by(.) | map(length) | first",
            true,
            Some("1"),
        ),
    ] {
        let full = format!("{F}{filter}");
        let answer = machine(&full);
        match want {
            Some(out) => assert_eq!(answer, ok(&[out]), "{filter}"),
            None => assert_eq!(
                answer,
                err(r#"string ("x") and number (1) cannot be added"#),
                "{filter}"
            ),
        }
        assert_eq!(sort_joined(filter), joined, "{filter}");
    }
    // Fused `map` chains join across `first`/`.[0]` now that `LazySeq` drains non-inert stages
    // atomically (#8570, #8650), and `map(select(.k == v)) | first` over a potential document node
    // also takes the lazy chain so the semi-index object-or-null check can stop early.
    let chained = |filter: &str| {
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(&format!("{F}{filter}"))).expect("compiles");
            code.leaves
                .iter()
                .find(|leaf| leaf.lazy_chain)
                .map(|leaf| match &leaf.expr {
                    Expr::Pipe(stages) => stages.len(),
                    _ => 1,
                })
        })
    };
    for (filter, want) in [
        ("map(.) | .[0]", Some(2)),
        ("map(.) | map(.) | first", Some(3)),
        ("map(select(.k == 1)) | first", Some(2)),
        ("map(select(.k == 1)) | .[0]", Some(2)),
        ("map(.k) | first", Some(2)),
        ("map(. + 1) | map(. * 2) | .[0]", Some(3)),
        ("map(.) | map(. + 1) | first", Some(3)),
        ("map(. + 1) | map(.) | .[0]", Some(3)),
        ("map(. + 1) | .[:2] | .[0]", Some(3)),
        ("map(. + 1) | map(. * 2) | length", Some(3)),
        ("[.[]] | .[0]", Some(2)),
        ("[.[]] | map(. + 1) | first", Some(3)),
        ("[.[]] | map(.) | first", Some(3)),
    ] {
        assert_eq!(chained(filter), want, "{filter}");
    }
}

/// A memory probe that holds nothing until a leaf's meter has sampled and more than any limit
/// from then on ([`METER_TICKS`] counts a meter's sample before it asks). The machine's own reads
/// are spaced by the clock, so on a slow runner several can come before the leaf's: with a probe
/// that grows at every read, one of theirs refused the run first (#9251).
#[cfg(feature = "std")]
fn over_at_a_meter_sample() -> Option<usize> {
    let (_, samples, _) = METER_TICKS.with(core::cell::Cell::get);
    Some(if samples > 0 { 2 << 30 } else { 0 })
}

/// A run of the machine's whose leaf is a collector, a `reduce` or a `foreach` (`R` below makes the
/// machine take each program, whose body it runs as one leaf on `Interp::eval`) used to build to
/// its end before the memory limit was read at the leaf's end, so a long one grew past the limit
/// until the system stopped it (#8381). The leaf's meter samples within it: each is refused
/// with the memory bound's wording, before its leaf ends, and a `try` or `?` inside the
/// program does not catch it. The fake probe ([`over_at_a_meter_sample`]) is over the limit from
/// the first sample a meter takes, so the machine's own reads before the leaf (a stack's first
/// growth reads the memory) pass however many there are; without the meter each program here
/// builds at most about 200 MB in a test build, and the test fails on its answer, not on the
/// machine's memory.
#[test]
#[cfg(feature = "std")]
fn a_leaf_that_builds_past_the_memory_limit_is_refused_within_it_8381() {
    const R: &str = "def r: if false then r else . end; ";
    for body in [
        "[range(1e6) | [range(4)]] | length",
        "[range(2000) as $n | [range($n)]] | length",
        "[range(1e6) | {a: .}] | length",
        "[foreach range(1e6) as $i (0; .+1; [.])] | length",
        "reduce range(1e6) as $i ([]; . + [[$i]]) | length",
        r#"[range(3000) as $n | path(getpath([range($n)|"x"]))] | length"#,
        r#"try [range(1e6) | [range(4)]] catch "x""#,
        "[range(1e6) | [range(4)]]? | length",
        r#"[try (range(1e6) | [range(4)]) catch "x"] | length"#,
    ] {
        let filter = format!("{R}{body}");
        METER_TICKS.with(|n| n.set((0, 0, 0)));
        let limits = Limits {
            memory: Some(MemoryProbe {
                sample: over_at_a_meter_sample,
                limit: 3 << 29,
            }),
            ..SHIPPED
        };
        let answer = machine_within(limits, &filter);
        assert_eq!(
            answer,
            refused(0, "memory limit exceeded"),
            "{filter}: {:?}",
            METER_TICKS.with(std::cell::Cell::get)
        );
        let refusals = METER_TICKS.with(std::cell::Cell::get).2;
        assert_eq!(refusals, 1, "{filter}: the leaf's meter refused it");
    }
}

/// The same leaves under the limit answer as jq 1.7.1 does (captured with `-nc`), sampled by the
/// meter as they build, and a leaf shorter than the meter's millisecond counts without sampling,
/// as the machine's own first read of the clock does (#8381, #8499).
#[test]
#[cfg(feature = "std")]
fn a_leaf_under_the_memory_limit_answers_as_jq_8381() {
    const R: &str = "def r: if false then r else . end; ";
    for (body, expected) in [
        ("[range(100000) | [range(4)]] | length", "100000"),
        ("[range(400) as $n | [range($n)]] | length", "400"),
        ("[range(100000) | {a: .}] | length", "100000"),
        (
            "[foreach range(100000) as $i (0; .+1; [.])] | length",
            "100000",
        ),
        (
            "reduce range(100000) as $i ([]; . + [[$i]]) | length",
            "100000",
        ),
        (
            r#"[range(300) as $n | path(getpath([range($n)|"x"]))] | length"#,
            "300",
        ),
        (
            r#"try [range(100000) | [range(4)]] catch "x" | length"#,
            "100000",
        ),
    ] {
        let filter = format!("{R}{body}");
        METER_TICKS.with(|n| n.set((0, 0, 0)));
        let answer = machine_within(probed(SHIPPED, usize::MAX, 0, 0), &filter);
        assert_eq!(answer, ok(&[expected]), "{filter}");
        let (ticks, _, refusals) = METER_TICKS.with(std::cell::Cell::get);
        assert!(ticks > 0, "{filter}: the leaf's meter counted");
        assert_eq!(refusals, 0, "{filter}");
    }
    // Shorter than the meter's millisecond: counted at the first check point, never sampled; past
    // it: counted and sampled at every growth from 8 values (driven via `METER_PER_MS` rather than
    // wall-clock time, #8499).
    let short = format!("{R}[range(300)] | length");
    let far = u64::MAX / 2;
    assert_eq!(leaf_samples(&short, "300", far), 0);
    assert_eq!(METER_TICKS.with(std::cell::Cell::get), (1, 0, 0));
    assert_eq!(leaf_samples(&short, "300", 0), 6);
    assert_eq!(METER_TICKS.with(std::cell::Cell::get), (6, 6, 0));
}

/// The meter is on only while a run of the machine with a probe or its source runs (#8381): a run
/// without either, and the interpreter's own route, have a deadline that is never reached, and
/// a check point that finds it passed sets it back and does nothing else, so they never read the
/// clock, never sample and never refuse. A run puts back the meter it found, so the interpreter
/// has none after it.
#[test]
fn the_leaf_meter_is_off_outside_a_run_with_a_probe_8381() {
    const FILTER: &str = "def r: if false then r else . end; [range(100000) | [range(4)]] | length";
    let program = program(FILTER);
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        assert!(it.meter.get().is_none());
        assert_eq!(it.meter_due.get(), u64::MAX);
        // The interpreter's route, its deadline made due at once: it sets the deadline back.
        it.meter_due.set(0);
        METER_TICKS.with(|n| n.set((0, 0, 0)));
        let run = it.run(&program, OwnedValue::Null);
        assert!(matches!(run.outcome, Outcome::Done), "{:?}", run.outcome);
        assert_eq!(METER_TICKS.with(std::cell::Cell::get), (0, 0, 0));
        assert!(it.meter.get().is_none());
        assert_eq!(it.meter_due.get(), u64::MAX);
        // A run of the machine without a probe.
        let code = compile::compile(&it, &program).unwrap();
        let mut vm = Vm::new(&it, &code, SHIPPED);
        let mut outputs = Vec::new();
        vm.exec(OwnedValue::Null, &mut |v| {
            outputs.push(v.to_json_jq_preserve());
            true
        })
        .unwrap();
        assert_eq!(outputs, ["100000"]);
        assert_eq!(METER_TICKS.with(std::cell::Cell::get), (0, 0, 0));
        // A run with one, which puts back what it found.
        FAKE_MEMORY.with(|cell| cell.set((0, 0, 0)));
        let mut vm = Vm::new(&it, &code, probed(SHIPPED, usize::MAX, 0, 0));
        vm.exec(OwnedValue::Null, &mut |_| true).unwrap();
        assert!(METER_TICKS.with(std::cell::Cell::get).0 > 0);
        assert!(it.meter.get().is_none());
        assert_eq!(it.meter_due.get(), u64::MAX);
    });
}

/// Run `filter` on the machine with the leaf meter's millisecond set to `per_ms` ticks and a fake
/// probe that never refuses, check it answers `want`, and say how many times the leaf meter
/// sampled the process (#8381).
#[cfg(feature = "std")]
fn leaf_samples(filter: &str, want: &str, per_ms: u64) -> u32 {
    METER_PER_MS.with(|cell| cell.set(Some(per_ms)));
    METER_TICKS.with(|n| n.set((0, 0, 0)));
    let answer = machine_within(probed(SHIPPED, usize::MAX, 0, 0), filter);
    METER_PER_MS.with(|cell| cell.set(None));
    assert_eq!(answer, ok(&[want]), "{filter}");
    METER_TICKS.with(std::cell::Cell::get).1
}

/// A fold in a leaf reads the meter every 8th step once its deadline has passed (#8381), so a
/// fold whose every step allocates much passes the limit by at most what 8 steps or a millisecond
/// allocate. With every deadline passed, a fold of 4,096 steps that grows nothing samples at
/// 512 of them; a read every 512th step, the backstop alone, would sample 8 times, and one every
/// 256th, the meter's first form, 16.
#[test]
#[cfg(feature = "std")]
fn a_fold_in_a_leaf_reads_the_meter_every_8th_step_8381() {
    const R: &str = "def r: if false then r else . end; ";
    for (body, want) in [
        ("reduce range(4096) as $i (0; . + $i)", "8386560"),
        (
            "[foreach range(4096) as $i (0; . + 1; empty)] | length",
            "0",
        ),
    ] {
        let filter = format!("{R}{body}");
        let samples = leaf_samples(&filter, want, 0);
        assert!(
            (512..=520).contains(&samples),
            "{filter}: {samples} samples"
        );
    }
}

/// Every growth of a collector of 8 values or more reads the meter once its deadline has passed,
/// whatever its slots weigh, so the strings or containers its values hold are seen by the
/// process's sample (#8381): with every deadline passed, `[range(1000)]` samples at its growths
/// from 8, 16, 32, 64, 128, 256 and 512 values, `[range(60)]` at those from 8, 16 and 32, and
/// `[range(8)]` never. Before, a growth of less than 1 MiB of slots only counted down, so a
/// collector of large values (`[range(1e5) | tostring * 100000]`) took tens of thousands of
/// values before its first sample; and until #8395's review a growth was a check point only from
/// 64 values, so a collector of 60 large values was never sampled.
#[test]
#[cfg(feature = "std")]
fn every_growth_of_a_collector_from_8_values_reads_the_meter_8381() {
    const R: &str = "def r: if false then r else . end; ";
    for (n, samples) in [(1000, 7), (60, 3), (8, 0)] {
        let filter = format!("{R}[range({n})] | length");
        assert_eq!(
            leaf_samples(&filter, &n.to_string(), 0),
            samples,
            "{filter}"
        );
    }
}

/// A growth that adds 1 MiB of slots or more samples the process before it whatever the clock
/// says (#8381), and is refused if the process and the new slots pass the limit. With no deadline
/// ever passed, `[range(100000)]` (32 bytes a slot) samples only before its growths from 32,768
/// and 65,536 values; and with the process at 1 MiB under a limit of just under 2, the growth from 32,768
/// values, which would add 1 MiB of slots, is refused, while one of 16,384 values answers.
#[test]
#[cfg(feature = "std")]
fn a_growth_of_a_mebibyte_of_slots_or_more_samples_first_8381() {
    const R: &str = "def r: if false then r else . end; ";
    let far = u64::MAX / 2;
    assert_eq!(
        leaf_samples(&format!("{R}[range(100000)] | length"), "100000", far),
        2
    );
    assert_eq!(
        leaf_samples(&format!("{R}[range(30000)] | length"), "30000", far),
        0
    );
    METER_PER_MS.with(|cell| cell.set(Some(far)));
    let refused_at = machine_within(
        probed(SHIPPED, (2 << 20) - 1, 1 << 20, 0),
        &format!("{R}[range(40000)] | length"),
    );
    let under = machine_within(
        probed(SHIPPED, (2 << 20) - 1, 1 << 20, 0),
        &format!("{R}[range(30000)] | length"),
    );
    METER_PER_MS.with(|cell| cell.set(None));
    assert_eq!(refused_at, refused(0, "memory limit exceeded"));
    assert_eq!(under, ok(&["30000"]));
}

/// #8364: `reverse` joins the longest chainable prefix of following pipe stages into one native
/// leaf over a document node (`over_node`), so the shipped evaluator keeps `reverse`'s lazy cursor
/// sequence across `| length`, `| .[0]`, `| .[:5]`, and `| .[0] | r` instead of materializing
/// every element at the leaf boundary. Over an owned array, `reverse | length` answers from the
/// array's length (`Fold::ReverseLength`) and other leaf tails (`reverse | .[0]`, `reverse | .[:2]`)
/// reverse and evaluate the tail without the bridge (`SortKind::Reverse`).
#[test]
fn reverse_chains_stay_one_native_leaf_and_match_jq_8364() {
    const R: &str = "def r: if false then r else . end; ";
    let shape = |filter: &str| {
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(filter)).expect("compiles");
            let leaf = code
                .leaves
                .iter()
                .find(|leaf| leaf.native)
                .expect("native leaf");
            (
                matches!(leaf.expr, Expr::Pipe(_)),
                leaf.path,
                leaf.sorts.is_some(),
                matches!(
                    leaf.fast,
                    Some(compile::FastLeaf::Fold(compile::Fold::ReverseLength))
                ),
            )
        })
    };
    for (filter, want) in [
        // `reverse | length` fuses with `path = true`, `sorts = Some`, and `Fold::ReverseLength`.
        ("reverse | length", (true, true, true, true)),
        // `reverse | .[0]` and `reverse | .[:2]` fuse with `path = true`, `sorts = Some`.
        ("reverse | .[0]", (true, true, true, false)),
        ("reverse | .[:2]", (true, true, true, false)),
        // Prefix chaining stops before a machine call (`r`), generator (`.[]`), or non-leaf stage
        // (`map`, `select`, `reverse`) so fused `reverse` chains always stay off the bridge over
        // owned values.
        ("reverse | length | r", (true, true, true, true)),
        ("reverse | .[0] | r", (true, true, true, false)),
        ("reverse | .[0] | .[]", (true, true, true, false)),
        ("reverse | map(. + 1) | .[0]", (false, true, false, false)),
        (
            "reverse | select(length > 0) | length",
            (false, true, false, false),
        ),
        ("reverse | reverse | length", (false, true, false, false)),
        // `sort_by` with a non-leaf tail still fuses and hits `sort_leaf -> None`.
        ("sort_by(.) | map(. + 1)", (true, true, false, false)),
    ] {
        let full = format!("{R}{filter}");
        assert_eq!(shape(&full), want, "{filter}");
    }

    // Over a document node vs over a materialized copy: every shape agrees on arrays, nested
    // containers, empty arrays, free variables in fused tails, empty/error tails, and non-array
    // inputs (including jq's error messages).
    let docs = [
        "[10,20,30,40]",
        "[]",
        r#"[{"a":1},{"a":2}]"#,
        "[[1,2],[3],[4,5,6]]",
        "null",
        r#""""#,
        "0",
        "{}",
        r#""abc""#,
        "1",
        r#"{"a":1}"#,
        "true",
    ];
    for doc in docs {
        for body in [
            "reverse | length",
            "reverse | .[0]",
            "reverse | .[-1]",
            "reverse | .[:2]",
            "reverse | length | r",
            "reverse | .[0] | r",
            "reverse | reverse | length",
            "reverse | empty",
            "reverse | .a",
            "reverse | .a?",
            ". as $x | reverse | . + $x",
        ] {
            let filter = format!("{R}{body}");
            let owned = over_owned(&filter, doc);
            let read = over_document(&filter, doc).expect("reads document");
            assert_eq!(read, owned, "{doc} | {body}");
        }
    }

    // Over owned values: `reverse | length` answers via `Fold::ReverseLength` with `fast = true`,
    // and via `SortKind::Reverse` with `fast = false`; `reverse | .[0]` and other leaf tails
    // answer via `SortKind::Reverse` on arrays and fall back to the shipped evaluator on
    // non-arrays.
    let err = |m: &str| Answer {
        outputs: Vec::new(),
        error: Some(String::from(m)),
    };
    for (filter, want, fast) in [
        (
            "[1,2,3] as $a | r | $a | reverse | length",
            ok(&["3"]),
            true,
        ),
        ("[] as $a | r | $a | reverse | length", ok(&["0"]), true),
        ("null as $a | r | $a | reverse | length", ok(&["0"]), false),
        (
            r#""abc" as $a | r | $a | reverse | length"#,
            err("Cannot index string with number"),
            false,
        ),
        (
            "true as $a | r | $a | reverse | length",
            err("boolean (true) has no length"),
            false,
        ),
        (
            "[10,20,30] as $a | r | $a | reverse | .[0]",
            ok(&["30"]),
            false,
        ),
        (
            "[10,20,30] as $a | r | $a | reverse | .[:2]",
            ok(&["[30,20]"]),
            false,
        ),
        ("null as $a | r | $a | reverse | .[0]", ok(&["null"]), false),
        (
            r#"{"a":1} as $a | r | $a | reverse | .[0]"#,
            err("Cannot index object with number"),
            false,
        ),
        ("[1,2,3] as $a | r | $a | reverse | empty", ok(&[]), false),
        (
            r#""abc" as $a | r | $a | reverse | empty"#,
            err("Cannot index string with number"),
            false,
        ),
        (
            "[1,2,3] as $a | r | $a | reverse | .a",
            err(r#"Cannot index array with string "a""#),
            false,
        ),
        ("[1,2,3] as $a | r | $a | reverse | .a?", ok(&[]), false),
        (
            "[1,2,3] as $x | r | $x | reverse | . + $x",
            ok(&["[3,2,1,1,2,3]"]),
            false,
        ),
    ] {
        let full = format!("{R}{filter}");
        let (answer, answered) = machine_fast(&full, true);
        assert_eq!(answer, want, "{filter}");
        assert_eq!(answered > 0, fast, "{filter}");
        let (generic, answered) = machine_fast(&full, false);
        assert_eq!(generic, want, "{filter} without fast leaves");
        assert_eq!(answered, 0, "{filter}");
    }

    // With `code.identities == true` (a static `path(.a)` elsewhere in the program), `FastLeaf`
    // skips `Fold::ReverseLength` and `SortKind::Reverse` handles both `reverse | length` and
    // `reverse | .[0]` with `promote_native`.
    for (body, want) in [
        (
            "(if false then path(.a) else empty end), ([1,2,3] as $a | r | $a | reverse | length)",
            "3",
        ),
        (
            "(if false then path(.a) else empty end), ([10,20,30] as $a | r | $a | reverse | .[0])",
            "30",
        ),
    ] {
        let full = format!("{R}{body}");
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(&full)).expect("compiles");
            assert!(code.identities, "expected code.identities for {body}");
            assert!(
                code.leaves
                    .iter()
                    .any(|leaf| leaf.native && leaf.sorts.is_some()),
                "expected native SortLeaf for {body}"
            );
        });
        assert_eq!(machine(&full), ok(&[want]), "{body}");
    }

    // Deeply nested owned arrays (>384 levels) and shared DAGs (2^30 leaves if serialized) never
    // fall through to the JSON re-index bridge across any `reverse` pipeline.
    for (prefix, want) in [
        ("reduce range(500) as $i (0; [.])", "1"),
        ("[1] | reduce range(30) as $_ (.; [., .])", "2"),
    ] {
        for tail in [
            "reverse | length",
            "reverse | .[0] | length",
            "reverse | reverse | length",
            "reverse | select(length > 0) | length",
            "reverse | map(.) | length",
        ] {
            let full = format!("{R}{prefix} | {tail}");
            assert_eq!(machine(&full), ok(&[want]), "{prefix} | {tail}");
        }
    }
}

/// Build a depth-`n` shared array DAG (`reduce range(n) as $i ({}; [., $i, .])`) directly.
fn shared_array_dag_8391(depth: usize) -> OwnedValue {
    let mut v = OwnedValue::Object(ObjectMap::new());
    for i in 0..depth {
        v = OwnedValue::array_from(alloc::vec![v.clone(), OwnedValue::Int(i as i64), v]);
    }
    v
}

/// Build a depth-`n` shared object DAG (`reduce range(n) as $i (1.5; {a: ., b: [., $i]})`) directly.
fn shared_object_dag_8391(depth: usize) -> OwnedValue {
    let mut v = OwnedValue::Float(1.5);
    for i in 0..depth {
        let mut map = FieldMap::new();
        map.insert(String::from("a"), v.clone());
        map.insert(
            String::from("b"),
            OwnedValue::array_from(alloc::vec![v, OwnedValue::Int(i as i64)]),
        );
        v = OwnedValue::Object(map.into());
    }
    v
}

/// #8391: `compile_for_value` never emits a native-delegating leaf (except `paths`'s walking leaf)
/// and keeps `code.identities == false` for every builtin that used to delegate back to the
/// re-index bridge over a shared DAG.
#[test]
fn compile_for_value_runs_delegated_builtins_without_native_leaves_8391() {
    for filter in [
        "indices(1)",
        "index(1)",
        "rindex(1)",
        "to_entries | .[0].key",
        "from_entries",
        "with_entries(.) | length",
        r#"with_entries(.key |= "x_" + .) | keys"#,
        r#"with_entries(.key += "_y") | keys"#,
        "with_entries(.value //= 0) | keys",
        "with_entries(.value = 1) | .a",
        "map_values(type)",
        "del(.a) | keys",
        "del(.a, .b) | keys",
        "pick(.a) | keys",
        "pick(.a, .b) | keys",
        "first(paths(numbers))",
        "first(leaf_paths)",
        "[paths] | length",
        "sort_by(type) | map(type)",
        "group_by(type) | map(length)",
        "unique_by(type) | map(type)",
        "min_by(type) | type",
        "max_by(type) | type",
        "reverse | length",
        "flatten(1) | length",
        "bsearch(1)",
        "inside([1])",
    ] {
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let expr = program(filter);
            let code = compile::compile_for_value(&it, &expr, &[])
                .unwrap_or_else(|e| panic!("{filter}: {e}"));
            assert!(
                !code.identities,
                "{filter}: compile_for_value must keep identities == false"
            );
            assert!(
                code.leaves
                    .iter()
                    .all(|leaf| !leaf.native || leaf.walks.is_some()),
                "{filter}: compile_for_value must not emit native-delegating leaves"
            );
        });
    }
}

/// #8391: `nests_at_most` memoizes shared containers so a depth-30 DAG is checked in O(depth)
/// visits instead of 2^30, and agrees with exact nesting depth at every boundary.
#[test]
fn nests_at_most_memoizes_shared_dags_8391() {
    assert!(nests_at_most(&OwnedValue::Int(1), 0));
    assert!(!nests_at_most(&OwnedValue::array_from(Vec::new()), 0));
    assert!(nests_at_most(&OwnedValue::array_from(Vec::new()), 1));

    // Depth-30 array DAG has height 31 (30 arrays + 1 leaf `{}`).
    let arr_dag = shared_array_dag_8391(30);
    assert!(!nests_at_most(&arr_dag, 30));
    assert!(nests_at_most(&arr_dag, 31));
    assert!(nests_at_most(&arr_dag, compile::CONTAINS_FAST_DEPTH));

    // Depth-30 object DAG adds 2 nesting levels per step (`{a: prev, b: [prev, i]}` -> array +
    // object), so its height is 60 (still within `CONTAINS_FAST_DEPTH = 64`).
    let obj_dag = shared_object_dag_8391(30);
    assert!(!nests_at_most(&obj_dag, 59));
    assert!(nests_at_most(&obj_dag, 60));
    assert!(nests_at_most(&obj_dag, compile::CONTAINS_FAST_DEPTH));

    // Asymmetric shared DAG (`let s = [1]; [s, [s]]`): `s` is met first at depth 1 (height 1,
    // fits within limit 2) and then again at depth 2 (1 + 2 = 3 > 2, must reject at limit 2 and
    // accept at limit 3).
    let s = OwnedValue::array_from(alloc::vec![OwnedValue::Int(1)]);
    let asym = OwnedValue::array_from(alloc::vec![
        s.clone(),
        OwnedValue::array_from(alloc::vec![s]),
    ]);
    assert!(!nests_at_most(&asym, 2));
    assert!(nests_at_most(&asym, 3));
}

/// #8391: `compile_for_value` compiles `Expr::TrackedVar` as `Insn::Const` directly without
/// promoting identities, so a depth-30 shared DAG bound in a `TrackedVar` runs in O(1).
#[test]
fn compile_for_value_runs_tracked_var_without_copying_shared_dag_8391() {
    let dag = shared_array_dag_8391(30);
    let expr = Expr::As {
        expr: Box::new(Expr::tracked_value(dag.clone())),
        var: String::from("x"),
        body: Box::new(
            super::super::super::parser::parse("[indices($x[0]), indices([$x[0]])]")
                .expect("parses"),
        ),
    };
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile_for_value(&it, &expr, &[]).expect("compiles");
        assert!(!code.identities);
        let mut out = Vec::new();
        let mut vm = Vm::new(&it, &code, SHIPPED);
        vm.exec(dag, &mut |v| {
            out.push(v);
            true
        })
        .expect("runs");
        assert_eq!(
            out,
            alloc::vec![OwnedValue::array_from(alloc::vec![
                OwnedValue::array_from(Vec::new()),
                OwnedValue::array_from(alloc::vec![OwnedValue::Int(0), OwnedValue::Int(2)]),
            ])]
        );
    });
}

/// #8391: C builtins in `emit_c_builtin` and `Interp::jv_get` answer directly over a depth-30
/// shared DAG without delegating the DAG to `eval_owned_input_bridge`.
#[test]
fn delegated_c_builtins_and_jv_get_answer_directly_over_shared_dags_8391() {
    let arr_dag = shared_array_dag_8391(30);
    let obj_dag = shared_object_dag_8391(30);

    let run_on = |filter: &str, input: &OwnedValue| -> Answer {
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let expr = program(filter);
            let code = compile::compile_for_value(&it, &expr, &[]).expect("compiles");
            let mut out = Vec::new();
            let mut vm = Vm::new(&it, &code, SHIPPED);
            let res = vm.exec(input.clone(), &mut |v| {
                out.push(v.to_json());
                true
            });
            Answer {
                outputs: out,
                error: res.err().map(|r| match r {
                    Raise::Error(e) | Raise::Fatal(e) => e.to_string(),
                    other => alloc::format!("{other:?}"),
                }),
            }
        })
    };

    // Array DAG queries.
    for (filter, want) in [
        ("indices(1)", &["[]"][..]),
        ("indices(29)", &["[1]"]),
        ("index(29)", &["1"]),
        ("rindex(29)", &["1"]),
        (".[[29]]", &["[1]"]),
        ("keys", &["[0,1,2]"]),
        ("keys_unsorted", &["[0,1,2]"]),
        ("has(1)", &["true"]),
        ("has(9)", &["false"]),
        ("has(-1)", &["false"]),
        ("has(1.9)", &["true"]),
        ("contains([29])", &["true"]),
        ("inside([1])", &["false"]),
        (
            "[isnull, isboolean, isnumber, isstring, isarray, isobject]",
            &["[false,false,false,false,true,false]"],
        ),
        (
            "[isinfinite, isnan, isnormal, isfinite]",
            &["[false,false,false,false]"],
        ),
        ("pow(2; 3)", &["8"]),
        ("atan2(0; 1)", &["0"]),
        ("fma(2; 3; 4)", &["10"]),
        ("env | type", &[r#""object""#]),
        ("infinite | isinfinite", &["true"]),
        ("nan | isnan", &["true"]),
        ("null", &["null"]),
        ("now | type", &[r#""number""#]),
        ("[2024,0,1,0,0,0,0,0,.] | mktime", &["1704067200"]),
        (
            r#"[2024,0,1,0,0,0,0,0,.] | strftime("%Y-%m-%d")"#,
            &[r#""2024-01-01""#],
        ),
        (
            r#"[2024,0,1,0,0,0,0,0,.] | strflocaltime("%Y") | type"#,
            &[r#""string""#],
        ),
        (
            r#"try has("a") catch ."#,
            &[r#""Cannot check whether array has a string key""#],
        ),
        (
            "try contains({}) catch . | startswith(\"array (\")",
            &["true"],
        ),
        (
            "try inside({}) catch . | startswith(\"object ({}) and array (\")",
            &["true"],
        ),
        (
            r#"try startswith("a") catch ."#,
            &[r#""startswith() requires string inputs""#],
        ),
        (
            r#"try endswith("a") catch ."#,
            &[r#""endswith() requires string inputs""#],
        ),
        (
            r#"try split(",") catch ."#,
            &[r#""split input and separator must be strings""#],
        ),
        ("try trim catch .", &[r#""trim input must be a string""#]),
        ("try ltrim catch .", &[r#""trim input must be a string""#]),
        ("try rtrim catch .", &[r#""trim input must be a string""#]),
        (
            "try toboolean catch . | endswith(\"cannot be parsed as a boolean\")",
            &["true"],
        ),
        (
            "try setpath(1; 2) catch .",
            &[r#""Path must be specified as an array""#],
        ),
        (
            "try gmtime catch .",
            &[r#""gmtime() requires numeric inputs""#],
        ),
        (
            "try localtime catch .",
            &[r#""localtime() requires numeric inputs""#],
        ),
        (
            "try mktime catch .",
            &[r#""mktime requires parsed datetime inputs""#],
        ),
        (
            r#"try strftime("%Y") catch ."#,
            &[r#""strftime/1 requires parsed datetime inputs""#],
        ),
        (
            "try strftime(1) catch .",
            &[r#""strftime/1 requires a string format""#],
        ),
        (
            "try strflocaltime(1) catch .",
            &[r#""strflocaltime/1 requires a string format""#],
        ),
        (
            r#"try strptime("%Y") catch ."#,
            &[r#""strptime/1 requires string inputs and arguments""#],
        ),
        (
            "try modulemeta catch .",
            &[r#""modulemeta input module name must be a string""#],
        ),
        (
            r#"try format("bad") catch ."#,
            &[r#""bad is not a valid format""#],
        ),
        (
            r#"try format("csv") catch . | endswith("is not valid in a csv row")"#,
            &["true"],
        ),
        (
            r#"try format("tsv") catch . | endswith("is not valid in a csv row")"#,
            &["true"],
        ),
        (
            r#"try format("sh") catch . | endswith("can not be escaped for shell")"#,
            &["true"],
        ),
        (
            r#"try format("base64d") catch . | endswith("is not valid base64 data")"#,
            &["true"],
        ),
        (
            r#"try @csv catch . | endswith("is not valid in a csv row")"#,
            &["true"],
        ),
        (
            r#"try @tsv catch . | endswith("is not valid in a csv row")"#,
            &["true"],
        ),
        (
            r#"try @sh catch . | endswith("can not be escaped for shell")"#,
            &["true"],
        ),
        (
            r#"try @base64d catch . | endswith("is not valid base64 data")"#,
            &["true"],
        ),
        (
            r#"try halt_error("x") catch . | endswith("halt_error/1: number required")"#,
            &["true"],
        ),
        (
            "try pow(.; 2) catch . | endswith(\"number required\")",
            &["true"],
        ),
        (
            r#"try .[{"start":"x"}] catch ."#,
            &[r#""Array/string slice indices must be integers""#],
        ),
        (
            ". as $k | try {}[$k] catch .",
            &[r#""Cannot index object with array""#],
        ),
    ] {
        assert_eq!(run_on(filter, &arr_dag), ok(want), "arr: {filter}");
    }

    // Object DAG queries.
    for (filter, want) in [
        ("to_entries | .[0].key", &[r#""a""#]),
        ("with_entries(.) | length", &["2"]),
        (
            r#"with_entries(.key |= "x_" + .) | keys"#,
            &[r#"["x_a","x_b"]"#],
        ),
        (
            r#"with_entries(.key += "_y") | keys"#,
            &[r#"["a_y","b_y"]"#],
        ),
        ("with_entries(.value //= 0) | keys", &[r#"["a","b"]"#]),
        ("with_entries(.value = 1) | .a", &["1"]),
        ("del(.a) | keys", &[r#"["b"]"#]),
        ("del(.a, .b) | keys", &["[]"]),
        ("del((.a, .b)) | keys", &["[]"]),
        ("pick(.a) | keys", &[r#"["a"]"#]),
        ("pick(.a, .b) | keys", &[r#"["a","b"]"#]),
        ("pick((.a, .b)) | keys", &[r#"["a","b"]"#]),
        ("map_values(type)", &[r#"{"a":"object","b":"array"}"#]),
        ("has(\"a\")", &["true"]),
        ("has(\"z\")", &["false"]),
        (
            "try has(1) catch .",
            &[r#""Cannot check whether object has a number key""#],
        ),
        (
            "try sort catch . | endswith(\"cannot be sorted, as it is not an array\")",
            &["true"],
        ),
        (
            "try min catch . | endswith(\"cannot be iterated over\")",
            &["true"],
        ),
        (
            "try max catch . | endswith(\"cannot be iterated over\")",
            &["true"],
        ),
        ("try mktime catch .", &[r#""mktime requires array inputs""#]),
        (
            r#"try strftime("%Y") catch ."#,
            &[r#""strftime/1 requires parsed datetime inputs""#],
        ),
        (
            "try strftime(1) catch .",
            &[r#""strftime/1 requires parsed datetime inputs""#],
        ),
        (
            r#"try format("csv") catch . | endswith("cannot be csv-formatted, only array")"#,
            &["true"],
        ),
        (
            r#"try @csv catch . | endswith("cannot be csv-formatted, only array")"#,
            &["true"],
        ),
        (
            r#"try @base64d catch . | endswith("is not valid base64 data")"#,
            &["true"],
        ),
        (
            r#"try format("base64d") catch . | endswith("is not valid base64 data")"#,
            &["true"],
        ),
        (
            ". as $k | try {}[$k] catch .",
            &[r#""Cannot index object with object""#],
        ),
    ] {
        assert_eq!(run_on(filter, &obj_dag), ok(want), "obj: {filter}");
    }

    // Compound assignments (-=, *=, /=, %=), alternative assignment (//= on falsy null/false),
    // non-static del/pick fallback in `static_chains`, and format(...) success + fallthrough arms.
    for (filter, want) in [
        (
            "{a: 10, b: null, c: false} | (.a -= 3 | .a *= 4 | .a /= 2 | .a %= 5 | .b //= 7 | .c //= 9)",
            &[r#"{"a":4,"b":7,"c":9}"#][..],
        ),
        (
            r#"[1, 2] | [@csv, @tsv, @sh, format("csv"), format("tsv"), format("sh")]"#,
            &[r#"["1,2","1\t2","1 2","1,2","1\t2","1 2"]"#],
        ),
        (
            r#""aGVsbG8=" | [@base64d, format("base64d")]"#,
            &[r#"["hello","hello"]"#],
        ),
        (
            r#""a b" | [format("text"), format("json"), format("uri"), format("html"), format("base64")]"#,
            &[r#"["a b","\"a b\"","a%20b","a b","YSBi"]"#],
        ),
        (r#"{"a":1,"b":2} | del(.a?)"#, &[r#"{"b":2}"#]),
        (
            r#"[{"a":1,"b":2}] | pick(.[] | .a)"#,
            &[r#"[{"a":1}]"#],
        ),
    ] {
        assert_eq!(run_on(filter, &OwnedValue::Null), ok(want), "misc: {filter}");
    }
}

/// [`PathWalk::leaves`] lists what the shipped `leaf_paths` lists, in its order, over scalars,
/// empty containers and nested mixed values, and `first(leaf_paths)` walks only one leaf (#8533).
#[test]
fn the_leaf_path_walk_lists_the_shipped_leaf_paths_8533() {
    for (doc, want) in [
        ("null", &["[]"][..]),
        ("1", &["[]"]),
        ("true", &["[]"]),
        (r#""x""#, &["[]"]),
        ("[]", &["[]"]),
        ("{}", &["[]"]),
        ("[1,[2,3]]", &["[0]", "[1,0]", "[1,1]"]),
        (r#"{"a":null,"b":1}"#, &[r#"["a"]"#, r#"["b"]"#]),
        (r#"{"a":[],"b":{}}"#, &[r#"["a"]"#, r#"["b"]"#]),
        ("[[[]]]", &["[0,0]"]),
        ("[1,[[],{\"a\":2}]]", &["[0]", "[1,0]", r#"[1,1,"a"]"#]),
        (
            r#"{"a":[{"b":1},{"c":[2,3]}],"d":null}"#,
            &[
                r#"["a",0,"b"]"#,
                r#"["a",1,"c",0]"#,
                r#"["a",1,"c",1]"#,
                r#"["d"]"#,
            ],
        ),
    ] {
        let value = constant_value(EvalTag::Jq, &program(doc)).expect("a constant");
        let mut walk = PathWalk::leaves(value.clone());
        let mut got = Vec::new();
        while walk.more() {
            got.push(walk.next().expect("a path while more"));
        }
        assert!(walk.next().is_none(), "{doc}");
        let got_json: Vec<String> = got.iter().map(OwnedValue::to_json).collect();
        assert_eq!(got_json, want, "{doc}");
        let (shipped, end) =
            delegate_bound(EvalTag::Jq, &program("leaf_paths"), Vec::new(), &value);
        assert!(end.is_none(), "{doc}");
        assert_eq!(got, shipped, "{doc}");
    }

    // Streaming `first(leaf_paths)` walks only the first leaf and compiles to a walking leaf
    // without setting `identities` (#8533).
    const R: &str = "def r: if false then r else . end; ";
    let filter = format!(r#"{R}{{"a":[{{"b":1}},{{"c":[2,3]}}],"d":null}} | first(leaf_paths)"#);
    let before = paths_walked();
    let run = machine(&filter);
    assert_eq!(run, ok(&[r#"["a",0,"b"]"#]));
    assert_eq!(paths_walked() - before, 1);
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program(&filter)).expect("compiles");
        assert!(!code.identities);
        assert!(code
            .leaves
            .iter()
            .any(|leaf| leaf.walks == Some(compile::WalkPaths::Leaves)));
    });
}

/// [`shared_value_code`] accepts `label`/`break` (both inner and outer labels), `input`/`inputs`,
/// and `leaf_paths` while still declining label-value observers, same-name shadowing, computed
/// errors under outer labels, identity-asking path forms, extensions and unresolved names (#8533).
#[test]
#[cfg(feature = "std")]
fn shared_value_code_handles_labels_inputs_and_leaf_paths_8533() {
    use super::super::super::eval::Control;

    let parse_stage = |filter: &str| {
        super::super::super::parser::parse(filter).unwrap_or_else(|e| panic!("{filter}: {e:?}"))
    };
    let run = |filter: &str, input: OwnedValue| -> (Vec<String>, Option<Control>) {
        let expr = parse_stage(filter);
        let code = super::super::shared_value_code(&expr)
            .unwrap_or_else(|| panic!("expected shared_value_code to accept: {filter}"));
        let mut out = Vec::new();
        let ctrl = super::super::run_shared_value(&code, input, &mut |v| {
            out.push(v.to_json());
            true
        });
        (out, ctrl)
    };

    // Inner label/break runs cleanly.
    let (out, ctrl) = run(
        "label $out | (. as $x | 1), break $out, 2",
        OwnedValue::Int(0),
    );
    assert_eq!(out, vec!["1"]);
    assert!(ctrl.is_none());

    // Outer label break unwinds out of the shared-value run as `Control::Break(name)`.
    let (out, ctrl) = run("(. as $x | 1), break $out, 2", OwnedValue::Int(0));
    assert_eq!(out, vec!["1"]);
    assert!(matches!(ctrl, Some(Control::Break(ref n)) if n == "out"));

    // Multiple outer labels preserve which outer label was broken to.
    let (out, ctrl) = run(
        "(. as $x | 1), (if . == 0 then break $b else break $a end)",
        OwnedValue::Int(0),
    );
    assert_eq!(out, vec!["1"]);
    assert!(matches!(ctrl, Some(Control::Break(ref n)) if n == "b"));
    let (out, ctrl) = run(
        "(. as $x | 1), (if . == 0 then break $b else break $a end)",
        OwnedValue::Int(1),
    );
    assert_eq!(out, vec!["1"]);
    assert!(matches!(ctrl, Some(Control::Break(ref n)) if n == "a"));

    // Inner label does not collide with outer label ids: `break $in` stops locally while
    // `break $out` escapes to the caller.
    let (out, ctrl) = run(
        "(label $in | (. as $x | 1), break $in, 2), 3, break $out, 4",
        OwnedValue::Int(0),
    );
    assert_eq!(out, vec!["1", "3"]);
    assert!(matches!(ctrl, Some(Control::Break(ref n)) if n == "out"));

    let (out, ctrl) = run(
        "label $in | (. as $x | 1), break $out, 2",
        OwnedValue::Int(0),
    );
    assert_eq!(out, vec!["1"]);
    assert!(matches!(ctrl, Some(Control::Break(ref n)) if n == "out"));

    // `break $out` closed over by a local `def` still escapes cleanly.
    let (out, ctrl) = run("def f: break $out; (. as $x | 1), f, 2", OwnedValue::Int(0));
    assert_eq!(out, vec!["1"]);
    assert!(matches!(ctrl, Some(Control::Break(ref n)) if n == "out"));

    // Outer break inside a local `def` alongside another outer break in `main` (`resolve_all`
    // must surface both instead of `resolve_all_jq` hiding the `def`'s break, #8533).
    let (out, ctrl) = run("def f: break $a; f, break $b", OwnedValue::Int(0));
    assert_eq!(out, Vec::<String>::new());
    assert!(matches!(ctrl, Some(Control::Break(ref n)) if n == "a"));

    // Duplicate breaks to the same outer label deduplicate into one slot (#8533).
    let (out, ctrl) = run(
        "if . == 0 then break $out else 1, break $out end",
        OwnedValue::Int(0),
    );
    assert_eq!(out, Vec::<String>::new());
    assert!(matches!(ctrl, Some(Control::Break(ref n)) if n == "out"));
    let (out, ctrl) = run(
        "if . == 0 then break $out else 1, break $out end",
        OwnedValue::Int(1),
    );
    assert_eq!(out, vec!["1"]);
    assert!(matches!(ctrl, Some(Control::Break(ref n)) if n == "out"));

    // `try ... catch "caught"` with a handler that ignores `.` catches an outer break.
    let (out, ctrl) = run(
        r#"try ((. as $x | 1), break $out) catch "caught""#,
        OwnedValue::Int(0),
    );
    assert_eq!(out, vec!["1", r#""caught""#]);
    assert!(ctrl.is_none());

    // `input` at EOF raises jq's `"break"` error; `inputs` yields nothing when queue is empty.
    let (out, ctrl) = run(". as $x | [1, input]", OwnedValue::Int(0));
    assert_eq!(out, Vec::<String>::new());
    assert!(matches!(ctrl, Some(Control::Error(ref e)) if e.message == "break"));
    let (out, ctrl) = run(". as $x | [1, inputs]", OwnedValue::Int(0));
    assert_eq!(out, vec!["[1]"]);
    assert!(ctrl.is_none());

    // `leaf_paths` walks natively without promoting identities.
    let (out, ctrl) = run(". as $x | [1] | leaf_paths", OwnedValue::Int(0));
    assert_eq!(out, vec!["[0]"]);
    assert!(ctrl.is_none());

    // Label + `leaf_paths` together also stays identity-free because label counting is off.
    let (out, ctrl) = run(
        "label $out | (. as $x | [1] | leaf_paths), break $out",
        OwnedValue::Int(0),
    );
    assert_eq!(out, vec!["[0]"]);
    assert!(ctrl.is_none());

    // `reduce` over `paths` / `leaf_paths` with an early `break` (in update or pattern) streams
    // via `PathWalk` rather than collecting all paths eagerly (#8533).
    for filter in [
        "label $out | reduce leaf_paths as $p (0; break $out)",
        "label $out | reduce paths as $p (0; break $out)",
        "label $out | reduce leaf_paths as [$i] (0; break $out)",
        "label $out | reduce leaf_paths as [{(break $out): $v}] (0; .)",
    ] {
        let (out, ctrl) = run(filter, OwnedValue::array_from(vec![OwnedValue::Int(1)]));
        assert_eq!(out, Vec::<String>::new(), "{filter}");
        assert!(ctrl.is_none(), "{filter}");
    }

    // `reduce` over a native path/regex generator (`paths(f)`, `match`) whose update or pattern
    // can exit early must stream rather than running the generator eagerly (#8533), while a
    // non-exiting fold still answers identically.
    const R: &str = "def r: if false then r else . end; ";
    for filter in [
        r#"[1, 2] | label $out | reduce paths(if . == 2 then error("boom") else true end) as $p (0; break $out)"#,
        r#"[1, 2] | label $out | reduce paths(if . == 2 then error("boom") else true end) as [{(break $out): $v}] (0; .)"#,
        r#"[1, 2] | label $out | reduce paths(if . == 2 then error("boom") else true end) as [$i] (0; break $out)"#,
    ] {
        assert_eq!(machine(&format!("{R}{filter}")), ok(&[]), "{filter}");
    }
    if cfg!(feature = "regex") {
        let (out, ctrl) = run(
            r#"label $out | reduce match("a"; "g") as {offset: $o} (0; break $out)"#,
            OwnedValue::String("aaa".into()),
        );
        assert_eq!(out, Vec::<String>::new());
        assert!(ctrl.is_none());
        let (out, ctrl) = run(
            r#"label $out | reduce match("a"; "g") as {(break $out): $o} (0; .)"#,
            OwnedValue::String("aaa".into()),
        );
        assert_eq!(out, Vec::<String>::new());
        assert!(ctrl.is_none());
        let (out, ctrl) = run(
            r#"label $out | reduce match("a"; "g") as {offset: $o} (0; . + 1)"#,
            OwnedValue::String("aaa".into()),
        );
        assert_eq!(out, vec!["3"]);
        assert!(ctrl.is_none());
        let (out, ctrl) = run(
            r#"label $out | reduce match("a"; "g") as [$x] ?// {offset: $o} (0; . + 1)"#,
            OwnedValue::String("aaa".into()),
        );
        assert_eq!(out, vec!["3"]);
        assert!(ctrl.is_none());
        // Routed (non-shared, `self.shared == false`, `self.paths == false`) `reduce` over
        // `match` exercises `pattern_exits_early` (`Pattern::Array`, `Pattern::Object`) and
        // `exits_early` directly (#8533).
        assert_eq!(
            machine(&format!(
                r#"{R}"aaa" | reduce match("a"; "g") as [$x] ?// {{offset: $o}} (0; . + 1) | r"#
            )),
            ok(&["3"])
        );
        assert_eq!(
            machine(&format!(
                r#"{R}"aaa" | try (reduce match("a"; "g") as {{(error("stop")): $o}} (0; .)) catch . | r"#
            )),
            ok(&[r#""stop""#])
        );
        assert_eq!(
            machine(&format!(
                r#"{R}"aaa" | try (reduce match("a"; "g") as {{offset: $o}} (0; error("stop"))) catch . | r"#
            )),
            ok(&[r#""stop""#])
        );
    }

    // Cases that must remain declined.
    for declined in [
        // Observes label values via `catch .` (both inner and outer labels).
        "label $out | try break $out catch .",
        "try ((. as $x | 1), break $out) catch .",
        // Same-name inner label shadows an enclosing outer label.
        "(label $out | 1), break $out",
        // Computed `error(.)` inside an outer label's extent could forge a label sentinel.
        "(. as $x | error(.)), break $out",
        // Unresolved variable or function call (including inside a `def` when `main` also breaks).
        ". as $x | $outer_var",
        ". as $x | outer_fn",
        "def f: outer_fn; f, break $b",
        // Asks a value's identity (`path(...)`) or reads a cursor extension (`key`).
        ". as $x | [1] | path(.[0])",
        ". as $x | key",
    ] {
        let expr = parse_stage(declined);
        assert!(
            super::super::shared_value_code(&expr).is_none(),
            "expected shared_value_code to decline: {declined}"
        );
    }
}

/// #8408, #8377: `[...]` collectors and `map(f)` over a potential document node fuse with their
/// longest chainable prefix of following pipe stages into one over-node leaf (`lazy_chain = true`,
/// `path = false`, `native = false`, `owned_expr` lowered for `map`/`select`/`first`/`last`). Over
/// a document node, `doc.eval` keeps the `LazySeq` lazy across `length`, `.[0]`, `.[:k]`, `first`,
/// `last`, and chained `map(g)` while keeping `doc_memo` active. Over an owned value, `Interp::eval`
/// runs the lowered expression directly without the re-index bridge or `_sp_map`.
#[test]
fn array_and_map_chains_fuse_over_document_nodes_and_match_jq_8408_8377() {
    const R: &str = "def r: if false then r else . end; ";
    let shape = |filter: &str| {
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(filter)).expect("compiles");
            let fused = code.leaves.iter().find(|leaf| {
                leaf.lazy_chain && !leaf.path && !leaf.native && matches!(leaf.expr, Expr::Pipe(_))
            });
            (
                fused.is_some(),
                fused.is_some_and(|leaf| leaf.owned_expr.is_some()),
                code.funcs.iter().any(|f| &*f.name == "_sp_map"),
            )
        })
    };
    for (filter, want) in [
        // `[.[]]` chains: pure `Interp::eval` (no lowering needed) except when `first`/`last`/`map`/`select` appear.
        ("[.[]] | length", (true, false, false)),
        ("[.[]] | (length)", (true, false, false)),
        ("[.[]] | .[0]", (true, false, false)),
        ("[.[]] | .[:2]", (true, false, false)),
        ("[.[]] | first", (true, true, false)),
        ("[.[]] | last", (true, true, false)),
        ("[.[]] | map(. + 1) | length", (true, true, false)),
        ("[.[] | select(. > 0)] | length", (true, true, false)),
        ("[.[]] | length | r", (true, false, false)),
        ("[.[]] | .[0] | r", (true, false, false)),
        // `map(f)` chains: fused into one over-node leaf with `owned_expr` lowered and no `_sp_map`.
        ("map(. + 1) | .[:2]", (true, true, false)),
        ("map(.) | .[0]", (true, true, false)),
        ("map(.) | first", (true, true, false)),
        ("map(. + 1) | map(. * 2) | length", (true, true, false)),
        // `map(f)` then `length`, `first`/`.[0]` or `last`/`.[-1]` is the machine's own fold
        // (#8582): no leaf, no `_sp_map`. An inert `f` under `first`/`.[0]` stays lazy (above).
        ("map(. + 1) | length", (false, false, false)),
        ("map(. + 1) | .[0]", (false, false, false)),
        ("map(. + 1) | first", (false, false, false)),
        ("map(. + 1) | last", (false, false, false)),
        ("map(.) | length", (false, false, false)),
        ("map((. + 1)) | length", (false, false, false)),
        ("map(select(. > 0)) | length", (false, false, false)),
        ("map(. + 1) | length | r", (false, false, false)),
        // Standalone `map(. + 1)` over a potential document node stays `_sp_map` (#8352).
        ("map(. + 1)", (false, false, true)),
        // Non-chainable heads stay out of the lazy chain, and before `length` they fold (#8582):
        // - `break` inside `map` (#8367)
        (
            "label $out | map(if . == 2 then break $out else . end) | length",
            (false, false, false),
        ),
        // - call inside `map`
        ("map(r) | length", (false, false, false)),
        // - `.[1]` also folds (#8571), while a non-fold consumer (`.[:2]`) runs the prelude's `map`
        (
            "label $out | map(if . == 2 then break $out else . end) | .[1]",
            (false, false, false),
        ),
        ("map(r) | .[1]", (false, false, false)),
        (
            "label $out | map(if . == 2 then break $out else . end) | .[:2]",
            (false, false, true),
        ),
        ("map(r) | .[:2]", (false, false, true)),
        // - generator after `[.[]]`
        ("[.[]] | .[]", (false, false, false)),
        // - `as` binding does not fuse (keeps `#8251` memo sharing on `[.[]] as $x | .[7]`)
        ("[.[]] as $x | .[7]", (false, false, false)),
        // - input-free array constructor does not fuse as a document lazy chain
        (". as $x | [1, 2, $x] | length", (false, false, false)),
        // - `?//` pattern before the last holding `//` inside the head (`self.undo` -> `STOREVN`)
        (
            ". as {([.[] // 1] | length): $a} ?// $b | $b",
            (false, false, false),
        ),
    ] {
        let full = format!("{R}{filter}");
        assert_eq!(shape(&full), want, "{filter}");
    }

    // Over a document node vs over a materialized copy: every shape agrees on arrays, nested
    // containers, objects, empty containers, free variables, empty/error tails, and non-iterable
    // inputs (including jq's error messages).
    let docs = [
        "[10,20,30,40]",
        "[]",
        r#"[{"a":1},{"a":2}]"#,
        "[[1,2],[3],[4,5,6]]",
        r#"{"a":1,"b":2}"#,
        "{}",
        "null",
        "1",
        r#""abc""#,
        "true",
    ];
    for doc in docs {
        for body in [
            "[.[]] | length",
            "[.[]] | .[0]",
            "[.[]] | .[-1]",
            "[.[]] | .[:2]",
            "[.[]] | first",
            "[.[]] | last",
            "[.[]] | length | r",
            "[.[]] | .[0] | r",
            "[.[]] | empty",
            "[.[]] | .a",
            "[.[]] | .a?",
            "[.[] | select(. != null)] | length",
            "[.[]] | map(.) | length",
            ". as $x | [.[]] | . + [$x]",
            "map(.) | length",
            "label $out | map(if . == 20 then break $out else . end) | length",
            "label $out | map(if . == 20 then break $out else . end) | first",
            "map(r) | length",
            "map(r) | last",
            "map((. + 1)?) | length",
            "map(.) | .[0]",
            "map(.) | .[-1]",
            "map(.) | .[:2]",
            "map(.) | first",
            "map(.) | last",
            "map(.) | map(.) | length",
            "map(select(. != null)) | length",
            "map(.) | length | r",
            "map(.) | empty",
            "map(.) | .a",
            "map(.) | .a?",
            ". as $x | map(.) | . + [$x]",
        ] {
            let filter = format!("{R}{body}");
            let owned = over_owned(&filter, doc);
            let read = over_document(&filter, doc).expect("reads document");
            assert_eq!(read, owned, "{doc} | {body}");
        }
    }

    // Deeply nested owned arrays (>384 levels) and shared DAGs (2^30 leaves if serialized) never
    // fall through to the JSON re-index bridge across fused `[...]` and `map(...)` chains.
    for (prefix, want) in [
        ("reduce range(500) as $i (0; [.])", "1"),
        ("[1] | reduce range(30) as $_ (.; [., .])", "2"),
    ] {
        for tail in [
            "[.[]] | length",
            "[.[]] | .[0] | length",
            "map(.) | length",
            "map(.) | map(.) | length",
            "map(.) | first | length",
            "map(.) | last | length",
        ] {
            // Route through `def f` so `owned_top == false` inside `f`, exercising the fused
            // `lazy_chain_leaf` owned-value path directly on deep and shared inputs.
            let full = format!("{R}def f: {tail}; {prefix} | f");
            assert_eq!(machine(&full), ok(&[want]), "{prefix} | {tail}");
        }
    }
}

/// #8408: after a mid-loop memo switch materializes the root array during `[.[]] as $x | ...`,
/// `to_owned_all_cursors`'s post-switch sequential fast path still hands out the exact same shared
/// `Rc` containers as `root` (#8251), including mixed arrays containing strings.
#[cfg(feature = "std")]
#[test]
fn post_switch_to_owned_all_cursors_preserves_sharing_8408() {
    // 700 elements (~2,100 nodes) so at the 65-subtree switch (`held * 8 = 1,560 < 2,100`),
    // `doc_memo::state` chooses `reset = true`, leaving the materialized root as the sole
    // `embed_table` entry so `sole_descending_array` latches `to_owned_all_cursors`'s fast path.
    let mut text = String::from("[");
    for i in 0..700usize {
        if i > 0 {
            text.push(',');
        }
        use core::fmt::Write;
        if i == 100 {
            let _ = write!(text, r#""mid""#);
        } else if i == 101 {
            let _ = write!(text, "{i}");
        } else {
            let _ = write!(text, "[{i},{}]", i + 1);
        }
    }
    text.push(']');

    let filter = "def r: if false then r else . end; [.[]] as $x | r | [$x[0], .[0], $x[150], .[150], $x[100], .[100], $x[101], .[101]]";
    let read = over_document(filter, &text).expect("reads document");
    let owned = over_owned(filter, &text);
    assert_eq!(read, owned);

    // Verify pointer identity (`jv_identical`) between a post-switch element (index 150) produced
    // by `to_owned_all_cursors`'s sequential fast path and the materialized root's own element.
    super::super::super::eval_generic::with_json_document(&text, |doc| {
        doc.begin(false);
        let mut out = Vec::new();
        assert!(doc
            .eval(&Expr::array(Expr::Iterate), doc.root(), &mut out)
            .is_none());
        assert!(doc.whole(), "expected mid-loop switch to materialize root");
        let [DocVal::Owned(OwnedValue::Array(elems))] = &out[..] else {
            panic!("expected owned array from [.[]]: {out:?}");
        };
        let OwnedValue::Array(root_elems) = doc.owned(doc.root()).expect("root") else {
            panic!("expected root array");
        };
        assert_eq!(elems.len(), 700);
        assert!(
            jv_identical(&elems[150], &root_elems[150]),
            "post-switch element 150 must share storage with root.[150]"
        );
        assert_eq!(elems[100], root_elems[100]);
        assert_eq!(elems[101], root_elems[101]);

        // #8408: materializing the same string cursor 3 times (with the 3rd after `m.root == true`)
        // hits `doc_memo::string_for` inside the `is_whole_doc` fast path and shares storage.
        let mut s_nodes = Vec::new();
        assert!(doc
            .eval(
                &Expr::Index {
                    idx: 100,
                    key: None,
                },
                doc.root(),
                &mut s_nodes
            )
            .is_none());
        let [DocVal::Node(s_node)] = s_nodes[..] else {
            panic!("expected string node: {s_nodes:?}");
        };
        let s1 = doc.owned(s_node).expect("string 1");
        let s2 = doc.owned(s_node).expect("string 2");
        let s3 = doc.owned(s_node).expect("string 3");
        assert!(jv_identical(&s2, &s3), "string read 3 shares with read 2");
        assert_eq!(s1, s3);
    });

    // Non-adjacent post-switch cursor run (`select` skipping element 100) latches at index 65,
    // runs sequentially through 99, then breaks the run cache cleanly at 101 (`run = None`).
    super::super::super::eval_generic::with_json_document(&text, |doc| {
        doc.begin(false);
        let expr = program("[.[] | select(type != \"string\")]");
        let mut out = Vec::new();
        assert!(doc.eval(&expr, doc.root(), &mut out).is_none());
        assert!(doc.whole());
        let [DocVal::Owned(OwnedValue::Array(elems))] = &out[..] else {
            panic!("expected owned array: {out:?}");
        };
        assert_eq!(elems.len(), 699);
        let OwnedValue::Array(root_elems) = doc.owned(doc.root()).expect("root") else {
            panic!("expected root array");
        };
        assert!(jv_identical(&elems[149], &root_elems[150]));
    });

    // Object root (`sole_descending_array` hits `_ => None`): 700 object entries so `reset = true`
    // leaves the object root as the sole table entry, and `[.[]]` still answers identically.
    let mut obj_text = String::from("{");
    for i in 0..700usize {
        if i > 0 {
            obj_text.push(',');
        }
        use core::fmt::Write;
        let _ = write!(obj_text, r#""k{i}":[{i},{}]"#, i + 1);
    }
    obj_text.push('}');
    super::super::super::eval_generic::with_json_document(&obj_text, |doc| {
        doc.begin(false);
        let mut out = Vec::new();
        assert!(doc
            .eval(&Expr::array(Expr::Iterate), doc.root(), &mut out)
            .is_none());
        assert!(doc.whole());
        let [DocVal::Owned(OwnedValue::Array(elems))] = &out[..] else {
            panic!("expected owned array from object [.[]]: {out:?}");
        };
        assert_eq!(elems.len(), 700);
    });

    // Multiple table entries (`t.len() != 1`: 200 elements -> `held * 8 >= budget` -> `reset =
    // false`, keeping 66 entries in `embed_table`) and active deferred bind (`LAZY` non-empty)
    // both make `sole_descending_array` decline cleanly while keeping exact results.
    let mut small_text = String::from("[");
    for i in 0..200usize {
        if i > 0 {
            small_text.push(',');
        }
        use core::fmt::Write;
        let _ = write!(small_text, "[{i},{}]", i + 1);
    }
    small_text.push(']');
    super::super::super::eval_generic::with_json_document(&small_text, |doc| {
        doc.begin(false);
        let mut out = Vec::new();
        assert!(doc
            .eval(&Expr::array(Expr::Iterate), doc.root(), &mut out)
            .is_none());
        assert!(doc.whole());
        let [DocVal::Owned(OwnedValue::Array(elems))] = &out[..] else {
            panic!("expected owned array: {out:?}");
        };
        assert_eq!(elems.len(), 200);
    });
    super::super::super::eval_generic::with_json_document(&text, |doc| {
        doc.begin(false);
        // Deferred `as` binding (`$whole` referenced only after `[.[]]`) keeps a `LAZY` entry live
        // while `[.[]]` switches and drains `to_owned_all_cursors`.
        let expr = program(". as $whole | [.[]], ($whole | .[0])");
        let mut out = Vec::new();
        assert!(doc.eval(&expr, doc.root(), &mut out).is_none());
        assert!(doc.whole());
        assert_eq!(out.len(), 2);
    });
}

/// #8408, #8377: fused lazy chains keep `doc_memo` active (`doc.eval`, NOT `doc.eval_alone`), so
/// any containers materialized inside a fused chain (`([.[]] | .[:1])`, `([.settings] | .[:1])`,
/// `(map(.) | first)`) preserve #8251 pointer-sharing (`jv_identical`) with later reads of the same
/// document nodes, and repeated reads in a loop share one copy instead of allocating per round.
#[cfg(feature = "std")]
#[test]
fn lazy_chains_keep_doc_memo_sharing_and_memory_bound_8408_8377() {
    const R: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    let run_pair = |text: &str, body: &str| -> (OwnedValue, OwnedValue) {
        let prog = program(&format!("{R}{body}"));
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &prog).expect("compiles");
            assert!(
                code.leaves.iter().any(|l| l.lazy_chain && !l.path),
                "expected lazy_chain leaf for {body}"
            );
            let mut outs = Vec::new();
            super::super::super::eval_generic::with_json_document(text, |doc| {
                doc.begin(false);
                let mut vm: Vm<'_, '_, DocVal> =
                    Vm::with_spare(&it, &code, SHIPPED, Spare::default(), Some(doc));
                let res = vm.exec(DocVal::Node(doc.root()), &mut |v| {
                    let owned = match v {
                        DocVal::Owned(v) => v,
                        DocVal::Pos(p) => p.value.clone(),
                        DocVal::Node(n) => doc.owned(n).expect("owned"),
                    };
                    outs.push(owned);
                    true
                });
                assert!(res.is_ok(), "{body}: {res:?}");
            });
            assert_eq!(outs.len(), 2, "{body}: {outs:?}");
            (outs.remove(0), outs.remove(0))
        })
    };

    let (a, b) = run_pair("[[1,2],[3,4]]", "([.[]] | .[:1]) as $a | ($a[0], .[0])");
    assert!(
        jv_identical(&a, &b),
        "([.[]] | .[:1]) as $a | ($a[0], .[0]) must share element 0"
    );

    let (a, b) = run_pair(
        r#"{"settings":{"x":[1,2,3],"y":[4,5,6]}}"#,
        "([.settings] | .[:1]) as $a | ($a[0], .settings)",
    );
    assert!(
        jv_identical(&a, &b),
        "([.settings] | .[:1]) as $a | ($a[0], .settings) must share .settings"
    );

    // `map(.) | first`, not `| last`: `last` is the machine's fold since #8582, and an inert `f`
    // under `first` is what keeps a `map` in the lazy chain.
    let (a, b) = run_pair("[[1,2],[3,4]]", "(map(.) | first) as $a | ($a, .[0])");
    assert!(
        jv_identical(&a, &b),
        "(map(.) | first) as $a | ($a, .[0]) must share the first element"
    );

    // 3,000 iterations collecting `([.settings] | .[:1])` over a 2,000-member `.settings` must
    // share the single materialized `.settings` container rather than allocating 3,000 copies.
    let mut settings = String::from(r#"{"settings":{"#);
    for i in 0..2000usize {
        if i > 0 {
            settings.push(',');
        }
        use core::fmt::Write;
        let _ = write!(settings, r#""k{i}":{i}"#);
    }
    settings.push_str("}}");
    let loop_prog = program(&format!(
        "{R}[range(3000) as $i | ([.settings] | .[:1]) | d(0)]"
    ));
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &loop_prog).expect("compiles");
        assert!(code.leaves.iter().any(|l| l.lazy_chain && !l.path));
        let mut outs = Vec::new();
        super::super::super::eval_generic::with_json_document(&settings, |doc| {
            doc.begin(false);
            let mut vm: Vm<'_, '_, DocVal> =
                Vm::with_spare(&it, &code, SHIPPED, Spare::default(), Some(doc));
            let res = vm.exec(DocVal::Node(doc.root()), &mut |v| {
                let owned = match v {
                    DocVal::Owned(v) => v,
                    DocVal::Pos(p) => p.value.clone(),
                    DocVal::Node(n) => doc.owned(n).expect("owned"),
                };
                outs.push(owned);
                true
            });
            if vm.restart.get() {
                let mut input = doc.take_root().expect("root");
                it.prepare(&loop_prog, &mut input);
                let mut owned = Vm::new(&it, &code, SHIPPED);
                let res = owned.exec(input, &mut |v| {
                    outs.push(v);
                    true
                });
                assert!(res.is_ok(), "{res:?}");
            } else {
                assert!(res.is_ok(), "{res:?}");
            }
        });
        assert_eq!(outs.len(), 1);
        let OwnedValue::Array(items) = &outs[0] else {
            panic!("expected outer array");
        };
        assert_eq!(items.len(), 3000);
        let OwnedValue::Array(first) = &items[0] else {
            panic!("expected inner array 0");
        };
        let OwnedValue::Array(last) = &items[2999] else {
            panic!("expected inner array 2999");
        };
        assert!(
            jv_identical(&first[0], &last[0]),
            "3,000 rounds of ([.settings] | .[:1]) must share one .settings copy"
        );
    });
}

/// Value-argument self tail calls compile to [`Insn::TailJump`] and match `jumps: false`
/// (`Vm::call`) across 1-arg, multi-arg, extra-local, outer-env, live-fork backtracking, and
/// segment-limit refusal shapes (#8349). Closure-argument self tail calls stay `Insn::Call`.
#[test]
fn value_arg_tail_jump_with_and_without_live_forks_8349() {
    for (filter, want_jump, want) in [
        // 1-arg value self tail call (the #8349 tail ladder).
        (
            "def t($n): if $n <= 0 then 0 else t($n - 1) end; 0 | t(100)",
            true,
            "0",
        ),
        // 1-arg with an extra local slot that must be reset per round.
        (
            "def t($n): ($n * 2) as $tmp | if $n <= 0 then $tmp else t($n - 1) end; 0 | t(10)",
            true,
            "0",
        ),
        // Multi-arg (2, 3, and 5 value args) exercising the N-arg TailJump loop.
        (
            "def t($n; $acc): if $n <= 0 then $acc else t($n - 1; $acc + $n) end; 0 | t(10; 0)",
            true,
            "55",
        ),
        (
            "def t($a; $b; $c): if $a <= 0 then $b + $c else t($a - 1; $b + 1; $c + 2) end; 0 | t(5; 0; 0)",
            true,
            "15",
        ),
        (
            "def t($a; $b; $c; $d; $e): if $a <= 0 then [$b,$c,$d,$e] else t($a - 1; $b + 1; $c + 2; $d + 3; $e + 4) end; 0 | t(3; 0; 0; 0; 0)",
            true,
            "[3,6,9,12]",
        ),
        // Outer lexical environment preserved across value-arg TailJump.
        (
            "def outer($k): def t($n): if $n <= 0 then $k else t($n - 1) end; t(5); 0 | outer(42)",
            true,
            "42",
        ),
        // Live fork in the argument expression: backtracking must preserve the caller's `$n`.
        (
            "def f($n): if $n <= 0 then $n else f($n - 1, $n - 2) end; [0 | f(4)]",
            true,
            "[0,-1,0,0,-1,0,-1,0]",
        ),
        // Live fork across 2-arg value TailJump.
        (
            "def f($a; $b): if $b <= 0 then $a else f(($a + 1, $a + 10); $b - 1) end; [0 | f(0; 3)]",
            true,
            "[3,12,12,21,12,21,21,30]",
        ),
        // Streaming output before value-arg self tail call (fork above tail jump).
        (
            "def f($n): if $n <= 0 then $n else $n, f($n - 1) end; [0 | f(4)]",
            true,
            "[4,3,2,1,0]",
        ),
        // Dead fork in the argument expression: `drop_dead_forks` leaves `data.len()` / gaps
        // so `try_pop_one_value_arg()` returns `None` and the fallback path + truncation run.
        (
            "def f($n): if $n <= 0 then 0 else f(($n - 1, empty)) end; 0 | f(3)",
            true,
            "0",
        ),
        // Dead fork with extra local slot reset on `n == 1` fallback path.
        (
            "def f($n): ($n + 1) as $tmp | if $n <= 0 then $tmp else f(($n - 1, empty)) end; 0 | f(3)",
            true,
            "1",
        ),
        // 9-arg value self tail call with dead and live forks: exercises `tail_jump_fallback`
        // `n > 8` (`alloc::vec![ArgSpec::Value; n]`) and `Vm::call` `args.len() > 4` (`self.scratch`).
        (
            "def f($a;$b;$c;$d;$e;$f;$g;$h;$i): if $a <= 0 then $b+$c+$d+$e+$f+$g+$h+$i \
             else f(($a - 1, empty);$b+1;$c+1;$d+1;$e+1;$f+1;$g+1;$h+1;$i+1) end; \
             [0 | f(2;0;0;0;0;0;0;0;0)]",
            true,
            "[16]",
        ),
        (
            "def f($a;$b;$c;$d;$e;$f;$g;$h;$i): if $a <= 0 then $b+$c+$d+$e+$f+$g+$h+$i \
             else f(($a - 1, $a - 2);$b+1;$c+1;$d+1;$e+1;$f+1;$g+1;$h+1;$i+1) end; \
             [0 | f(2;0;0;0;0;0;0;0;0)]",
            true,
            "[16,16,8]",
        ),
        // Closure-arg and mixed value+closure self tail calls must NOT compile to TailJump.
        (
            "def f($n; g): if $n <= 0 then . else g | f($n - 1; g) end; 0 | f(3; . + 1)",
            false,
            "3",
        ),
        (
            "def f($n): if $n <= 0 then 0 else n | f($n - 1) end; 0 | f(3)",
            false,
            "0",
        ),
    ] {
        assert_eq!(jumps(filter), want_jump, "{filter}");
        let jumped = machine(filter);
        let called = machine_built(
            SHIPPED,
            filter,
            Build {
                jumps: false,
                ..Build::SHIPPED
            },
        );
        assert_eq!(jumped, ok(&[want]), "{filter}");
        assert_eq!(jumped, called.expect("compiles"), "jump vs call mismatch: {filter}");
    }

    // Segment limit refusal on a value-arg TailJump must match `jumps: false` identically.
    let limits = small(1 << 20, 40, 40);
    for n in [39, 40, 41, 42] {
        let filter = format!("def t($n): if $n <= 0 then 0 else t($n - 1) end; 0 | t({n})");
        let jumped = machine_built(limits, &filter, Build::SHIPPED);
        let called = machine_built(
            limits,
            &filter,
            Build {
                jumps: false,
                ..Build::SHIPPED
            },
        );
        assert_eq!(jumped, called, "{filter}");
    }
}

/// Inline jq-mode `(Int, Int)` fast paths for `Bin`/`BinK`/`Cmp`/`CmpK`, string concatenation
/// without path tracking, and multi-arity `Vm::call` fast paths match jq 1.7.1 on boundary,
/// overflow, `-0`, `NumberLiteral`, mixed-type, and binary-tree shapes (#8349).
#[test]
fn fast_int_bin_cmp_and_call_arities_8349() {
    // Prefix with a recursive def so every expression runs through the call machine.
    let wrap =
        |body: &str| format!("def _r($n): if $n <= 0 then . else _r($n - 1) end; _r(1) | {body}");

    // Integer overflow and 2^53 boundary fallback in BinK and Bin (verified against /usr/bin/jq 1.7.1).
    let arith = wrap(
        "[9223372036854775807 + 1, -9223372036854775808 - 1, \
         9007199254740992 + 1, -9007199254740992 - 1, \
         9007199254740995 - 9007199254740994, \
         1000000000 * 1000000000]",
    );
    assert_eq!(
        machine(&arith),
        ok(&[
            "[9223372036854776000,-9223372036854776000,9007199254740992,-9007199254740992,2,1e+18]"
        ])
    );
    // `-0` NumberLiteral from JSON input preserves `-0` under `. + .` (falls back from fast_jq_bin).
    let neg_zero = run_forced(
        &program(&wrap(". + .")),
        OwnedValue::NumberLiteral(NumberRepr::Int(0), "-0".into()),
        true,
    )
    .expect("compiles");
    assert_eq!(
        neg_zero
            .outputs
            .iter()
            .map(OwnedValue::to_json)
            .collect::<Vec<_>>(),
        vec!["-0"]
    );

    // `0 * negative` and `negative * 0` must preserve `-0` (both BinK and Bin, #3440/#8349).
    let mul_neg_zero = wrap(
        "[0 * -1, (-1) * 0, (0 as $z | -1 as $m | $z * $m, $m * $z), \
         (try (1 / (0 * -1)) catch .)]",
    );
    assert_eq!(
        machine(&mul_neg_zero),
        ok(&[
            r#"[-0,-0,-0,-0,"number (1) and number (-0) cannot be divided because the divisor is zero"]"#
        ])
    );

    // Same boundary cases via dynamic (non-constant) Bin operands (`$a + $b`, `$a - $b`, `$a * $b`).
    let dyn_arith = wrap(
        "(9007199254740992 as $hi | 1 as $one | 1000000000 as $g | \
         [$hi + $one, (-$hi) - $one, $g * $g, (10 as $x | 3 as $y | $x + $y, $x - $y, $x * $y)])",
    );
    assert_eq!(
        machine(&dyn_arith),
        ok(&["[9007199254740992,-9007199254740992,1e+18,13,7,30]"])
    );

    // Cmp and CmpK across Int, Float, NumberLiteral (> 2^53), String, Null, and -0.
    let cmps = wrap(
        "[1 == 1.0, 1 != 1.0, 1 < 1.5, 1 <= 1.0, 1 > \"a\", 1 < \"a\", 0 > null, -0 == 0, \
         869389897822472001 < 869389897822472004.9, 9007199254740995 == 9007199254740994]",
    );
    assert_eq!(
        machine(&cmps),
        ok(&["[true,false,true,true,false,true,true,true,true,false]"])
    );
    let dyn_cmps = wrap(
        "(1 as $a | 2 as $b | 1.0 as $f | \"x\" as $s | \
         [$a == $a, $a != $b, $a < $b, $a <= $b, $b > $a, $b >= $a, $a == $f, $a < $s])",
    );
    assert_eq!(
        machine(&dyn_cmps),
        ok(&["[true,true,true,true,true,true,true,true]"])
    );

    // Binary tree ladder (non-tail 1-arg call + string Bin(Add)), repeated reads of a built
    // string, and aliased promoted string concatenation (`len > 32`, `lhs.is_aliased() == true`).
    assert_eq!(
        machine(
            "def t($n): if $n <= 0 then \"a\" else t($n - 1) + t($n - 1) end; 0 | t(8) | length"
        ),
        ok(&["256"])
    );
    assert_eq!(
        machine("def t($n): if $n <= 0 then \"a\" else t($n - 1) + t($n - 1) end; 0 | t(7) as $s | [$s, $s, $s] | map(length)"),
        ok(&["[128,128,128]"])
    );
    assert_eq!(
        machine("def t($n): if $n <= 0 then \"a\" else t($n - 1) + t($n - 1) end; 0 | t(7) as $s | [$s, $s + $s] | map(length)"),
        ok(&["[128,256]"])
    );

    // Non-tail calls across 0, 1, 2, 3, 4, and 5 arguments (all `Vm::call` arity branches),
    // including with live forks protecting the data stack.
    assert_eq!(
        machine("def f: if . <= 0 then 1 else (. - 1 | f) + 1 end; 4 | f"),
        ok(&["5"])
    );
    assert_eq!(
        machine("def f($a; $b): if $a <= 0 then $b else f($a - 1; $b + 1) + 0 end; 0 | f(3; 10)"),
        ok(&["13"])
    );
    assert_eq!(
        machine("def f($a; $b; $c; $d): if $a <= 0 then $b+$c+$d else f($a - 1; $b+1; $c+2; $d+3) + 0 end; 0 | f(2; 0; 0; 0)"),
        ok(&["12"])
    );
    assert_eq!(
        machine("def f($a; $b; $c; $d; $e): if $a <= 0 then $b+$c+$d+$e else f($a - 1; $b+1; $c+2; $d+3; $e+4) + 0 end; 0 | f(2; 0; 0; 0; 0)"),
        ok(&["20"])
    );
    // Live fork protecting the data stack during 1-arg non-tail call (fallback path of try_pop_one_value_arg).
    assert_eq!(
        machine("def f($n): if $n <= 0 then . else f($n - 1) + 1 end; [(10, 20) | f(2)]"),
        ok(&["[12,22]"])
    );
}

/// #8363: `paths` and `leaf_paths` over a document stream through [`DocPathWalk`] without
/// materializing the document root (`doc.whole() == false`), stop early for `first`/`limit`, and
/// match the materialized `PathWalk` on nested arrays, objects, empty containers, and duplicate keys.
#[test]
fn doc_path_walk_streams_over_document_without_materializing_8363() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, text, expected_walked) in [
        ("paths", DOCUMENT, None),
        ("leaf_paths", DOCUMENT, None),
        ("paths | length", DOCUMENT, None),
        ("leaf_paths | length", DOCUMENT, None),
        ("first(paths)", DOCUMENT, Some(1)),
        ("[limit(3; paths)]", DOCUMENT, Some(3)),
        ("first(leaf_paths)", DOCUMENT, Some(1)),
        ("[limit(3; leaf_paths)]", DOCUMENT, Some(3)),
        ("paths", "null", Some(0)),
        ("leaf_paths", "null", Some(1)),
        ("paths", "[]", Some(0)),
        ("leaf_paths", "[]", Some(1)),
        ("paths", "{}", Some(0)),
        ("leaf_paths", "{}", Some(1)),
        ("paths", r#"{"a":[1,2],"a":3,"b":4,"b":[5]}"#, None),
        ("leaf_paths", r#"{"a":[1,2],"a":3,"b":4,"b":[5]}"#, None),
        ("paths", "[[], [1, []], {}]", None),
        ("leaf_paths", "[[], [1, []], {}]", None),
    ] {
        let full = format!("{R}{filter}");
        let owned = over_owned(&full, text);
        let before = paths_walked();
        let prog = program(&full);
        let doc_answer = with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &prog).expect("compiles");
            assert!(!code.paths, "{full} must read documents through the index");
            super::super::super::eval_generic::with_json_document(text, |doc| {
                doc.begin(false);
                let mut outputs = Vec::new();
                let mut vm: Vm<'_, '_, DocVal> =
                    Vm::with_spare(&it, &code, SHIPPED, Spare::default(), Some(doc));
                let result = vm.exec(DocVal::Node(doc.root()), &mut |v| {
                    let v = match v {
                        DocVal::Owned(v) => v,
                        DocVal::Pos(p) => p.value.clone(),
                        DocVal::Node(n) => doc.owned(n).expect("node decodes"),
                    };
                    outputs.push(v.to_json_jq_preserve());
                    true
                });
                assert!(!doc.whole(), "{full} on {text} materialized root");
                assert!(!vm.restart.get(), "{full} on {text} restarted");
                Answer {
                    outputs,
                    error: answer_error(&full, result),
                }
            })
        });
        assert_eq!(doc_answer, owned, "{full} on {text}");
        if let Some(want_walked) = expected_walked {
            assert_eq!(
                paths_walked() - before,
                want_walked,
                "{full} walked unexpected count"
            );
        }
    }
}

/// #8363: [`DocPathWalk`] rejects malformed container delimiters and undecodable/malformed object
/// keys just as `collect_paths_generic` does.
#[test]
fn doc_path_walk_rejects_malformed_containers_8363() {
    const R: &str = "def r: if false then r else . end; ";
    for (filter, bad) in [
        ("paths", "[,]"),
        ("leaf_paths", "[,]"),
        ("paths", "{,}"),
        ("leaf_paths", "{,}"),
        ("paths", "[,1]"),
        ("paths", "[1,,2]"),
        ("leaf_paths", "[1,,2]"),
        ("paths", "[1,2,]"),
        ("paths", r#"{"a":1,"b"}"#),
        ("leaf_paths", r#"{"a":1,"b"}"#),
        ("paths", r#"{"a":1,,}"#),
        ("paths", r#"{"a":{,}}"#),
        ("leaf_paths", r#"{"a":[[,]]}"#),
    ] {
        let full = format!("{R}{filter}");
        let ans = over_document(&full, bad).expect("runs over document");
        assert!(
            ans.error.is_some(),
            "{full} on {bad} should error, got {ans:?}"
        );
    }
}

/// #8363: [`compile::FastLeaf::Length`] answers directly on every `OwnedValue` kind (matching the
/// interpreter on null, strings, containers, exact/large ints, floats, `-0.0`, NaN, Inf,
/// `NumberLiteral` spelling preservation #8366, and boolean errors).
#[test]
fn fast_leaf_length_agrees_with_interpreter_8363() {
    const R: &str = "def r: if false then r else . end; ";
    for filter in [
        "null | length",
        r#""" | length"#,
        r#""hello" | length"#,
        r#""é🎉" | length"#,
        "[] | length",
        "[1,2,3] | length",
        "{} | length",
        r#"{"a":1,"b":2} | length"#,
        "0 | length",
        "-42 | length",
        "9007199254740993 | length",
        "-9007199254740993 | length",
        "(-9223372036854775807 - 1) | length",
        "-1.50 | length",
        "1.0 | length",
        "1e3 | length",
        "-100000000000000000001 | length",
        "-0.0 | length",
        "nan | length",
        "infinite | length",
        "(infinite | -.) | length",
        "true | length",
        "false | length",
        "try (true | length) catch .",
        "[range(10)] | paths | length",
    ] {
        let full = format!("{R}{filter}");
        let (got, used) = machine_fast(&full, true);
        let (slow, _) = machine_fast(&full, false);
        assert_eq!(got, slow, "{full}");
        assert!(used > 0, "{full} did not take FastLeaf::Length");
    }
}

/// #8358: `[paths] | length` and `[leaf_paths] | length` run over documents via `over_node`
/// without materializing the root, and over owned values (e.g. after `walk(.)`) via
/// `eval_owned_direct_builtin` without writing through the reindex bridge.
#[test]
fn collected_paths_over_document_and_owned_8358() {
    const R: &str = "def r: if false then r else . end; ";
    for filter in [
        "[paths] | length",
        "[leaf_paths] | length",
        "walk(.) | [paths] | length",
        "walk(.) | [leaf_paths] | length",
    ] {
        let full = format!("{R}{filter}");
        let owned = over_owned(&full, DOCUMENT);
        let read = over_document(&full, DOCUMENT).expect("reads document");
        assert_eq!(read, owned, "{full}");
    }
}

/// #8358: `static_chain` and lazy [`Insn::ChainWalk`] handle mid-chain `.[]`/`.[]?`, nested
/// fan-outs, per-step optionals, and negative indices without emitting `PathBegin`, setting
/// `Code::identities`, or pinning iterated containers.
#[test]
fn static_chain_walk_skips_identities_and_matches_jq_8358() {
    const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    // Programs whose `|=` target is a static linear chain must not track paths or promote
    // document identities (`code.identities == false`).
    for (filter, identities) in [
        (
            "{users:[{score:1},{score:2}]} | .users[].score |= d(1) + 1 | .users | length",
            false,
        ),
        ("{a:[{b:[{c:1}]}]} | .a[].b[].c |= d(1) + 1", false),
        ("[{score:1},42,{score:3}] | .[].score? |= d(1) + 1", false),
        ("{a:42} | .a[]?.b? |= d(1) + 1", false),
        ("[[{s:1}],[{s:10}]] | .[-1][].s |= d(1) + 1", false),
        ("[[1,2],[3,4]] | .[][-1] |= d(1) + 1", false),
        ("41 | . |= d(1) + 1", false),
        ("41 | .? |= d(1) + 1", false),
        ("{a:1} | .a?? |= d(1) + 1", false),
        // `(.a.b)?` is `try (.a.b)`, NOT `.a? | .b?`: it must decline `static_chain` so an error
        // stops an enclosing iteration instead of skipping one element.
        ("[{score:1},42,{score:3}] | (.[].score)? |= d(1) + 1", true),
        // Non-static target keeps tracking and identities.
        (
            "{users:[{score:1}]} | (.users[] | select(.score > 0) | .score) |= d(1) + 1",
            true,
        ),
    ] {
        let full = format!("{D}{filter}");
        assert_eq!(path_code(&full).2, identities, "{filter}");
    }
    #[cfg(feature = "regex")]
    {
        let email = format!(
            r#"{D}{{users:[{{email:"a@example.com"}}]}} | .users[].email |= (sub("@example"; "@d") | d(0)) | .users | length"#
        );
        assert!(!path_code(&email).2, "email_sub must not ask identities");
    }

    // Functional equivalence across arrays, objects, nested fan-outs, empty containers,
    // deletions, multi-output RHS, negative indices, optionals, and lazy error ordering.
    for (filter, want) in [
        (
            "{users:[{score:1},{score:2}]} | .users[].score |= d(1) + 1",
            ok(&[r#"{"users":[{"score":2},{"score":3}]}"#]),
        ),
        (
            "{a:[{b:[{c:1},{c:2}]},{b:[]},{b:[{c:3}]}]} | .a[].b[].c |= d(1) + 1",
            ok(&[r#"{"a":[{"b":[{"c":2},{"c":3}]},{"b":[]},{"b":[{"c":4}]}]}"#]),
        ),
        (
            "{x:{s:1},y:{s:2}} | .[].s |= d(1) + 1",
            ok(&[r#"{"x":{"s":2},"y":{"s":3}}"#]),
        ),
        (
            "{x:{a:1},y:{},z:{b:2}} | .[].a |= d(1)",
            ok(&[r#"{"x":{"a":1},"y":{"a":null},"z":{"b":2,"a":null}}"#]),
        ),
        (
            "{x:{},y:{}} | .[][] |= d(1) + 1",
            ok(&[r#"{"x":{},"y":{}}"#]),
        ),
        (
            "[{score:1},{score:2}] | .[].score |= if . == 1 then empty else d(1) + 1 end",
            ok(&[r#"[{},{"score":3}]"#]),
        ),
        (
            "[{score:1},{score:2}] | .[].score |= (d(1) + 1, d(1) + 2)",
            ok(&[r#"[{"score":2},{"score":3}]"#]),
        ),
        (
            "[[{s:1}],[{s:10},{s:20}]] | .[-1][].s |= d(1) + 1",
            ok(&[r#"[[{"s":1}],[{"s":11},{"s":21}]]"#]),
        ),
        (
            "[[1,2],[3,4]] | .[][-1] |= d(1) + 1",
            ok(&["[[1,3],[3,5]]"]),
        ),
        ("[[1,2],[3,4]] | .[][-1] |= empty", ok(&["[[1],[3]]"])),
        (
            "[{score:1},42,{score:3}] | .[].score? |= d(1) + 1",
            ok(&[r#"[{"score":2},42,{"score":4}]"#]),
        ),
        (
            "[{score:1},42] | .[].score? |= d(1) + 1",
            ok(&[r#"[{"score":2},42]"#]),
        ),
        (
            "[{b:[1]},{b:[]}] | .[].b[] |= d(1) + 1",
            ok(&[r#"[{"b":[2]},{"b":[]}]"#]),
        ),
        ("[42,[1,2]] | .[][]? |= d(1) + 1", ok(&["[42,[2,3]]"])),
        (
            "[{score:1},42,{score:3}] | (.[].score)? |= d(1) + 1",
            ok(&[r#"[{"score":2},42,{"score":3}]"#]),
        ),
        ("{a:42} | .a[]?.b? |= d(1) + 1", ok(&[r#"{"a":42}"#])),
        ("{a:1} | .[0]? |= d(1) + 1", ok(&[r#"{"a":1}"#])),
        ("null | .a.b |= d(1) + 1", ok(&[r#"{"a":{"b":1}}"#])),
        ("41 | . |= d(1) + 1", ok(&["42"])),
        ("41 | . |= empty", ok(&["null"])),
        // Lazy error ordering: RHS error on element 0 fires before element 1 (`42`) is indexed.
        (
            r#"[{score:1},42] | .[].score |= error("boom")"#,
            Answer {
                outputs: Vec::new(),
                error: Some(String::from("boom")),
            },
        ),
        // Non-optional error on element 1 is raised and catchable by an enclosing `try`.
        (
            "[{score:1},42] | .[].score |= d(1) + 1",
            Answer {
                outputs: Vec::new(),
                error: Some(String::from(r#"Cannot index number with string "score""#)),
            },
        ),
        (
            "[{score:1},42] | try (.[].score |= d(1) + 1) catch .",
            ok(&[r#""Cannot index number with string \"score\"""#]),
        ),
        (
            "42 | .[] |= d(1)",
            Answer {
                outputs: Vec::new(),
                error: Some(String::from("Cannot iterate over number (42)")),
            },
        ),
        // `ChainWalk` over `shared_value_code` (`del`, `pick`, `=`) with mid-chain `.[]`.
        (
            "[{a:1,b:2},{a:3,b:4}] | del(.[].a) | d(0)",
            ok(&[r#"[{"b":2},{"b":4}]"#]),
        ),
        (
            "[{a:1,b:2},{a:3,b:4}] | pick(.[].a) | d(0)",
            ok(&[r#"[{"a":1},{"a":3}]"#]),
        ),
    ] {
        let full = format!("{D}{filter}");
        assert_eq!(machine(&full), want, "{filter}");
    }

    // Exercise `Del`, `Pick`, and `Assign` over multi-step chains in `shared_value_code` directly.
    #[cfg(feature = "std")]
    for (stage, input, expected) in [
        (
            "del(.[].a)",
            r#"[{"a":1,"b":2},{"a":3,"b":4}]"#,
            r#"[{"b":2},{"b":4}]"#,
        ),
        (
            "del(.[].a, .[].c)",
            r#"[{"a":1,"b":2,"c":3},{"a":4,"b":5,"c":6}]"#,
            r#"[{"b":2},{"b":5}]"#,
        ),
        (
            "pick(.[].a)",
            r#"[{"a":1,"b":2},{"a":3,"b":4}]"#,
            r#"[{"a":1},{"a":3}]"#,
        ),
        (
            ".users[].score = 99",
            r#"{"users":[{"score":1},{"score":2}]}"#,
            r#"{"users":[{"score":99},{"score":99}]}"#,
        ),
    ] {
        let expr = crate::jq::parse(stage).expect("parses");
        let code = super::super::shared_value_code(&expr).expect("accepted as shared value code");
        let index = crate::json::JsonIndex::build(input.as_bytes());
        let val = crate::jq::eval::to_owned::<crate::jq::eval::JqSemantics, _>(
            &index.root(input.as_bytes()).value(),
        )
        .expect("doc");
        let mut out = Vec::new();
        let ctrl = super::super::run_shared_value(&code, val, &mut |v| {
            out.push(v.to_json_jq_preserve());
            true
        });
        assert!(ctrl.is_none(), "{stage}");
        assert_eq!(out, vec![expected], "{stage}");
    }
}

/// #8572: compound arithmetic (`+=`, `-=`, `*=`, `/=`, `%=`) and alternative (`//=`) updates over
/// static linear chains compile via [`Insn::ChainWalk`] without emitting `PathBegin` or setting
/// `Code::identities`, whether the RHS is a constant, outer field, multi-output generator, or
/// call, and inside collectors (`[...]`) and `shared_value_code`.
#[test]
fn static_chain_compound_assign_skips_identities_and_matches_jq_8572() {
    const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    for (filter, identities) in [
        (
            "{users:[{score:1},{score:2}]} | .users[].score += 1 | .users | length",
            false,
        ),
        ("{users:[{score:1}]} | .users[].score += (1 | d(1))", false),
        ("{users:[{score:1}]} | .users[].score -= 1", false),
        ("{users:[{score:1}]} | .users[].score -= (1 | d(1))", false),
        ("{users:[{score:2}]} | .users[].score *= 3", false),
        ("{users:[{score:2}]} | .users[].score *= (3 | d(1))", false),
        ("{users:[{score:6}]} | .users[].score /= 2", false),
        ("{users:[{score:6}]} | .users[].score /= (2 | d(1))", false),
        ("{users:[{score:7}]} | .users[].score %= 3", false),
        ("{users:[{score:7}]} | .users[].score %= (3 | d(1))", false),
        ("{users:[{score:null}]} | .users[].score //= 9", false),
        (
            "{users:[{score:null}]} | .users[].score //= (9 | d(1))",
            false,
        ),
        ("{users:[{score:1}]} | [.users[].score += 1]", false),
        ("{users:[{score:null}]} | [.users[].score //= 9]", false),
        ("[{b:1},42,{b:3}] | .[].b? -= 1", false),
        ("41 | . += 1", false),
        ("null | . //= 9", false),
        // `(.a[].b)?` is `try (.a[].b)`, NOT `.a[]? | .b?`: declines `static_chain`.
        ("[{b:1},42,{b:3}] | (.[].b)? -= 1", true),
        // Non-static target keeps tracking and identities.
        (
            "{users:[{score:1}]} | (.users[] | select(.score > 0) | .score) += 1",
            true,
        ),
        // `?//` program keeps prelude `_sp_upd_*` semantics.
        ("[1] as [$x] ?// [$y] | {a:[{b:1}]} | .a[].b += $x", true),
    ] {
        let full = format!("{D}{filter}");
        assert_eq!(path_code(&full).2, identities, "{filter}");
    }

    for (filter, want) in [
        (
            "{a:[{b:10},{b:20}]} | .a[].b += (1, 2)",
            ok(&[
                r#"{"a":[{"b":11},{"b":21}]}"#,
                r#"{"a":[{"b":12},{"b":22}]}"#,
            ]),
        ),
        (
            "{x:10,a:[{b:1},{b:2}]} | .a[].b += .x",
            ok(&[r#"{"x":10,"a":[{"b":11},{"b":12}]}"#]),
        ),
        (
            "{a:[{b:10},{b:20}]} | .a[].b -= (1, 2)",
            ok(&[r#"{"a":[{"b":9},{"b":19}]}"#, r#"{"a":[{"b":8},{"b":18}]}"#]),
        ),
        (
            "{a:[{b:10},{b:20}]} | .a[].b *= (2, 3)",
            ok(&[
                r#"{"a":[{"b":20},{"b":40}]}"#,
                r#"{"a":[{"b":30},{"b":60}]}"#,
            ]),
        ),
        (
            "{a:[{b:10},{b:20}]} | .a[].b /= (2, 5)",
            ok(&[r#"{"a":[{"b":5},{"b":10}]}"#, r#"{"a":[{"b":2},{"b":4}]}"#]),
        ),
        (
            "{a:[{b:10},{b:20}]} | .a[].b %= (3, 4)",
            ok(&[r#"{"a":[{"b":1},{"b":2}]}"#, r#"{"a":[{"b":2},{"b":0}]}"#]),
        ),
        (
            r#"{a:[{b:null},{b:false},{b:0},{b:""},{b:5}]} | .a[].b //= (1, 2)"#,
            ok(&[
                r#"{"a":[{"b":1},{"b":1},{"b":0},{"b":""},{"b":5}]}"#,
                r#"{"a":[{"b":2},{"b":2},{"b":0},{"b":""},{"b":5}]}"#,
            ]),
        ),
        (
            "{a:[{b:10},{b:20}]} | .a[].b //= (1, 2)",
            ok(&[
                r#"{"a":[{"b":10},{"b":20}]}"#,
                r#"{"a":[{"b":10},{"b":20}]}"#,
            ]),
        ),
        ("{a:[]} | .a[].b += empty", ok(&[])),
        ("{a:[5]} | .a[].b += empty", ok(&[])),
        ("{a:[5]} | .a[].b //= empty", ok(&[])),
        (
            r#"{a:[5]} | .a[].b += error("rhs")"#,
            Answer {
                outputs: Vec::new(),
                error: Some(String::from("rhs")),
            },
        ),
        (
            r#"{a:[{b:1},5]} | .a[].b += (1, error("rhs2"))"#,
            Answer {
                outputs: Vec::new(),
                error: Some(String::from(r#"Cannot index number with string "b""#)),
            },
        ),
        (
            "{a:[{b:1},5,{b:3}]} | .a[].b? -= 1",
            ok(&[r#"{"a":[{"b":0},5,{"b":2}]}"#]),
        ),
        (
            "{a:[{b:1},5,{b:3}]} | (.a[].b)? -= 1",
            ok(&[r#"{"a":[{"b":0},5,{"b":3}]}"#]),
        ),
        ("{a:[0,1,-1]} | .a[] *= -1", ok(&[r#"{"a":[-0,-1,1]}"#])),
        (
            "{a:[{b:1},{b:2}]} | (.a[].b += 1) | [., path(.a[].b)]",
            ok(&[r#"[{"a":[{"b":2},{"b":3}]},["a",0,"b"],["a",1,"b"]]"#]),
        ),
    ] {
        let full = format!("{D}{filter}");
        assert_eq!(machine(&full), want, "{filter}");
    }

    // Exercise all 6 compound/alternative operators (constant and non-constant RHS) in
    // `shared_value_code` directly.
    #[cfg(feature = "std")]
    for (stage, input, expected) in [
        (
            ".users[].score += 1",
            r#"{"users":[{"score":1},{"score":2}]}"#,
            r#"{"users":[{"score":2},{"score":3}]}"#,
        ),
        (
            ".users[].score += .dx",
            r#"{"dx":5,"users":[{"score":1},{"score":2}]}"#,
            r#"{"dx":5,"users":[{"score":6},{"score":7}]}"#,
        ),
        (
            ".users[].score -= 1",
            r#"{"users":[{"score":10},{"score":20}]}"#,
            r#"{"users":[{"score":9},{"score":19}]}"#,
        ),
        (
            ".users[].score *= 3",
            r#"{"users":[{"score":2},{"score":4}]}"#,
            r#"{"users":[{"score":6},{"score":12}]}"#,
        ),
        (
            ".users[].score /= 2",
            r#"{"users":[{"score":10},{"score":20}]}"#,
            r#"{"users":[{"score":5},{"score":10}]}"#,
        ),
        (
            ".users[].score %= 3",
            r#"{"users":[{"score":10},{"score":20}]}"#,
            r#"{"users":[{"score":1},{"score":2}]}"#,
        ),
        (
            ".users[].score //= 9",
            r#"{"users":[{"score":null},{"score":false},{"score":0}]}"#,
            r#"{"users":[{"score":9},{"score":9},{"score":0}]}"#,
        ),
        (
            ".users[].score //= .fallback",
            r#"{"fallback":7,"users":[{"score":null},{"score":0}]}"#,
            r#"{"fallback":7,"users":[{"score":7},{"score":0}]}"#,
        ),
    ] {
        let expr = crate::jq::parse(stage).expect("parses");
        let code = super::super::shared_value_code(&expr).expect("accepted as shared value code");
        let index = crate::json::JsonIndex::build(input.as_bytes());
        let val = crate::jq::eval::to_owned::<crate::jq::eval::JqSemantics, _>(
            &index.root(input.as_bytes()).value(),
        )
        .expect("doc");
        let mut out = Vec::new();
        let ctrl = super::super::run_shared_value(&code, val, &mut |v| {
            out.push(v.to_json_jq_preserve());
            true
        });
        assert!(ctrl.is_none(), "{stage}");
        assert_eq!(out, vec![expected], "{stage}");
    }
}

/// [`touch_pages`] touches one byte per page across the slice, including the trailing byte when
/// `bytes - 1` does not land on a page stride, skips sub-page / empty / ZST slices, and is sound
/// on enums with padding or inactive variant bytes such as [`OwnedValue`] (#8567).
#[test]
fn touch_pages_covers_every_page_boundary_8567() {
    assert_eq!(touch_pages::<u8>(&[], 64), 0);
    assert_eq!(touch_pages::<()>(&[(); 1024], 64), 0);
    assert_eq!(touch_pages(&[0u8; 63], 64), 0);

    // Exact page size (64 bytes): offset 0 and last byte 63 (covers an unaligned slice straddling
    // two pages).
    assert_eq!(touch_pages(&[1u8; 64], 64), 2);
    // `bytes - 1 == 64`, a multiple of `page_size`: loop hits 0 and 64, trailing check skipped.
    assert_eq!(touch_pages(&[1u8; 65], 64), 2);
    // Multiple pages with and without trailing remainder.
    assert_eq!(touch_pages(&[2u8; 128], 64), 3);
    assert_eq!(touch_pages(&[2u8; 129], 64), 3);
    assert_eq!(touch_pages(&[2u8; 199], 64), 5);

    // Sound on padded / enum values (`OwnedValue::Null` has inactive payload bytes) at the real
    // Apple page size.
    let per_page = APPLE_PAGE_SIZE / core::mem::size_of::<OwnedValue>() + 1;
    let vals: Vec<OwnedValue> = (0..per_page * 3)
        .map(|i| {
            if i % 2 == 0 {
                OwnedValue::Null
            } else {
                OwnedValue::Int(i as i64)
            }
        })
        .collect();
    assert!(touch_pages(&vals, APPLE_PAGE_SIZE) >= 3);
}

/// [`move_to_capacity`] grows vectors across multiple Apple-page boundaries while preserving all
/// elements, both when extending in place and when sibling allocations force relocation (#8567).
#[test]
fn move_to_capacity_preserves_elements_across_large_growths_8567() {
    let mut a: Vec<OwnedValue> = Vec::new();
    let mut b: Vec<OwnedValue> = Vec::new();
    let target = (APPLE_PAGE_SIZE / core::mem::size_of::<OwnedValue>()) * 16 + 7;
    for i in 0..target {
        if a.len() == a.capacity() {
            let want = a.capacity().saturating_mul(2).max(4);
            assert_eq!(move_to_capacity(&mut a, want), Ok(()));
            assert!(a.capacity() >= want);
        }
        a.push(OwnedValue::Int(i as i64));
        if b.len() == b.capacity() {
            let want = b.capacity().saturating_mul(2).max(4);
            assert_eq!(move_to_capacity(&mut b, want), Ok(()));
            assert!(b.capacity() >= want);
        }
        b.push(OwnedValue::Int(-(i as i64)));
    }
    assert_eq!(a.len(), target);
    assert_eq!(b.len(), target);
    for i in 0..target {
        assert_eq!(a[i], OwnedValue::Int(i as i64));
        assert_eq!(b[i], OwnedValue::Int(-(i as i64)));
    }
}

#[test]
fn last_use_kills_survive_fused_and_staged_leaves_8580() {
    const D: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    let main_kills = |code: &Code| {
        let entry = code.funcs[code.main as usize].entry;
        let end = code
            .funcs
            .iter()
            .map(|f| f.entry)
            .filter(|&e| e > entry)
            .min()
            .unwrap_or(code.insns.len());
        code.insns[entry..end]
            .iter()
            .filter(|i| matches!(i, Insn::Kill(_)))
            .count()
    };
    let jq_kills = |filter: &str| {
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(filter)).expect("compiles");
            main_kills(&code)
        })
    };
    let yq_kills_and_run = |filter: &str| {
        let expr = yq_program(filter);
        with_prelude(|prelude| {
            let it = Interp::in_mode(prelude, EvalTag::Yq);
            let code = compile::compile(&it, &expr)
                .unwrap_or_else(|e| panic!("yq compiles `{filter}`: {e}"));
            let kills = main_kills(&code);
            let mut outputs = Vec::new();
            let mut vm = Vm::new(&it, &code, SHIPPED);
            vm.exec(OwnedValue::Null, &mut |v| {
                outputs.push(v.to_json_jq_preserve());
                true
            })
            .expect("yq runs");
            (kills, outputs)
        })
    };

    // 1. Staged leaves in yq mode (`self.staged && self.staged_leaf(e)?`):
    //    `LastUse` walks into pipes, operators and control forms inside a call-free subtree, so
    //    `kills_within` emits every death (`kills`) and last bare read (`last`) once the leaf has
    //    run, deduplicating slots across branches.
    const YD: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";
    for (body, want, expected_kills) in [
        // Multi-stage pipe inside a staged leaf (`kills` on `map` + `last` on `$x` inside `$x[0]`).
        (
            "[1 | d(0)] | . as $x | (.[:1] | map(. + $x[0]) | length) | d(0)",
            vec!["1"],
            1,
        ),
        // Arithmetic staged leaf with `$x[0]` (`Pipe([Var("x"), Index(0)])` -> `self.last`).
        ("[1 | d(0)] | . as $x | ($x[0] + 1) | d(0)", vec!["2"], 1),
        // Bare `$x` inside a staged leaf (`self.last`).
        (
            "[1 | d(0)] | . as $x | (. | ($x | length)) | d(0)",
            vec!["1"],
            1,
        ),
        // Duplicate `self.kills` across `if` branches in one staged leaf: emit one `Kill`, not two.
        (
            "[1 | d(0)] | . as $x | (if . then map(. + $x[0]) else map(. + $x[0]) end) | d(0)",
            vec!["[2]"],
            1,
        ),
        // Duplicate `self.last` across `if` branches in one staged leaf: emit one `Kill`, not two.
        (
            "[1 | d(0)] | . as $x | (if . then $x else $x end) | d(0)",
            vec!["[1]"],
            1,
        ),
        // Variable still live after the staged leaf: not killed until the later read.
        (
            "[1 | d(0)] | . as $x | ($x[0] + 1) | (. + $x[0]) | d(0)",
            vec!["3"],
            1,
        ),
        // Sibling comma branch after a staged leaf: watermark protects `$x` while fork is live.
        (
            "[1 | d(0)] | . as $x | (($x[0] + 1), ($x[0] | d(0)))",
            vec!["2", "1"],
            2,
        ),
    ] {
        let filter = format!("{YD}{body}");
        let (kills, outputs) = yq_kills_and_run(&filter);
        assert_eq!(outputs, want, "{filter}");
        assert_eq!(kills, expected_kills, "{filter}");
    }

    // 2. Bare `$x` / `$x[0]` (`self.last`) inside jq `Optional` leaves and `chain_len` stages.
    for (body, want, expected_kills) in [
        ("($x[0])? | . + 1", ok(&["6"]), 1),
        ("($x)? | length", ok(&["2"]), 1),
        ("($x + [7])? | length", ok(&["3"]), 1),
        // Duplicate `self.last` across `if` branches in an `Optional` leaf: emit one `Kill`.
        ("(if . then $x else $x end)? | length", ok(&["2"]), 1),
        // Duplicate `self.kills` across `if` branches in an `Optional` leaf: emit one `Kill`.
        (
            "(if . then (.[$x[0] - 5]) else (.[$x[0] - 5]) end)? | . + 1",
            ok(&["2"]),
            1,
        ),
        // `chain_len` stages (`reverse`, `sort_by`, `group_by`, `map` and `[...]` lazy chains)
        // with both bare `$x` (`self.last`) and inner expressions (`self.kills`).
        ("(reverse | ($x | length)) | . + 1", ok(&["3"]), 1),
        ("(sort_by(.) | ($x | length)) | . + 1", ok(&["3"]), 1),
        ("(group_by(.) | ($x | length)) | . + 1", ok(&["3"]), 1),
        ("(map(.) | ($x | length)) | . + 1", ok(&["3"]), 1),
        ("([.[]] | ($x | length)) | . + 1", ok(&["3"]), 1),
        ("(sort_by(. + $x[0]) | .[0]) | . + 1", ok(&["2"]), 1),
        ("(group_by(. + $x[0]) | length) | . + 1", ok(&["4"]), 1),
        ("(reverse | map(. + $x[0]) | length) | . + 1", ok(&["4"]), 1),
        // Live after `Optional` leaf or protected by sibling comma fork: `$x` stays intact.
        ("($x[0])? | . + $x[1]", ok(&["11"]), 0),
        ("(($x[0])?, $x[1])", ok(&["5", "6"]), 1),
        (
            "((reverse | ($x | length)), ($x | length))",
            ok(&["2", "2"]),
            1,
        ),
    ] {
        let filter = format!("{D}[1,2,3] as $a | [5,6] as $x | $a | {body}");
        assert_eq!(machine(&filter), want, "{filter}");
        assert_eq!(jq_kills(&filter), expected_kills, "{filter}");
    }

    // 3. `Optional(IndexExpr)` and `Optional(SliceExpr)` compiled via `constructs` (`index_expr`
    //    / `slice_expr`): `LastUse` puts the kill on `inner`, which does not go through
    //    `expr_here`.
    for (body, want, expected_kills) in [
        ("$x[0 | d(0)]? | . + 1", ok(&["6"]), 1),
        ("$x[0 | d(0)]? | . + $x[1]", ok(&["11"]), 0),
        ("($x[0 | d(0)]?, $x[1])", ok(&["5", "6"]), 1),
        ("1 as $n | $x[0:($n | d(0))]? | length", ok(&["1"]), 2),
    ] {
        let filter = format!("{D}[1,2,3] as $a | [5,6] as $x | $a | {body}");
        assert_eq!(machine(&filter), want, "{filter}");
        assert_eq!(jq_kills(&filter), expected_kills, "{filter}");
    }

    // 4. `inside(...)` (`Expr::As` with `is_bound_inside`): `LastUse` must treat it as opaque so
    //    both the leaf form (`inside($x)`) and the non-leaf `_sp_inside` form
    //    (`inside([$x[0 | d(0)]])`, whose argument compiles as a `Body::Lambda`) emit the `Kill`
    //    in the outer frame rather than dropping it or emitting a wrong-frame `Kill` in the
    //    lambda.
    for (body, want, expected_kills) in [
        ("[5] | inside($x)", ok(&["true"]), 1),
        ("[5] | inside($x[0:1])", ok(&["true"]), 1),
        ("[5] | inside([$x[0 | d(0)]])", ok(&["true"]), 1),
        (
            "([5] | inside([$x[0 | d(0)]]), $x[1])",
            ok(&["true", "6"]),
            1,
        ),
    ] {
        let filter = format!("{D}[1,2,3] as $a | [5,6] as $x | $a | {body}");
        assert_eq!(machine(&filter), want, "{filter}");
        assert_eq!(jq_kills(&filter), expected_kills, "{filter}");
    }

    // 5. `kill_cut` in `chain_len`: once an earlier stage in a chain finishes a variable's last
    //    read, stop before an input-free stage (`[range(3)]`) so `Kill` runs before the new
    //    allocation instead of holding the dead variable inside one fused leaf.
    for body in [
        "sort_by(. + $x[0]) | .[0] | [range(3)] | length",
        "sort_by(. + $x[0]) | [range(3)] | length",
        "group_by(. + $x[0]) | .[0] | [range(3)] | length",
        "reverse | ($x | length) | [range(3)] | length",
        "map(. + $x[0]) | .[:1] | [range(3)] | length",
        "[.[] + $x[0]] | .[0] | [range(3)] | length",
    ] {
        let filter = format!("{D}[1,2,3] as $a | [5,6] as $x | $a | {body}");
        assert_eq!(machine(&filter), ok(&["3"]), "{filter}");
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(&filter)).expect("compiles");
            let entry = code.funcs[code.main as usize].entry;
            let end = code
                .funcs
                .iter()
                .map(|f| f.entry)
                .filter(|&e| e > entry)
                .min()
                .unwrap_or(code.insns.len());
            let body_insns = &code.insns[entry..end];
            let kill_pos = body_insns
                .iter()
                .position(|i| matches!(i, Insn::Kill(_)))
                .unwrap_or_else(|| panic!("expected Kill in {filter}"));
            let last_leaf_pos = body_insns
                .iter()
                .rposition(|i| matches!(i, Insn::Leaf(_)))
                .unwrap_or_else(|| panic!("expected trailing Leaf in {filter}"));
            assert!(
                kill_pos < last_leaf_pos,
                "Kill ({kill_pos}) must precede trailing allocation Leaf ({last_leaf_pos}) in {filter}"
            );
        });
    }
}

/// #8571: `Compiler::map_fold` extends to `add` (with deferred catchable `+` error so `f` runs
/// on every element in order), constant `.[k]` (`k > 0` and `-64 <= k < -1` via a bounded ring
/// buffer, with larger negative indices falling back cleanly), parenthesized heads `(map(f))`,
/// compound postfix stages (`map(f) | .[k].x` / `.[k].x.y`), and owned-value inputs (`owned_top`).
#[test]
fn map_fold_extensions_add_index_paren_compound_and_owned_8571() {
    const F: &str = "def r($n): if $n <= 0 then . else r($n - 1) end; ";
    let err = |msg: &str| Answer {
        outputs: Vec::new(),
        error: Some(String::from(msg)),
    };
    let compiles_as_fold = |filter: &str| {
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(&format!("{F}{filter}"))).expect("compiles");
            let body = code.funcs.iter().any(|f| &*f.name == "_sp_map");
            let acc = code.insns.iter().any(|i| matches!(i, Insn::NewAcc(_)));
            let each = code.insns.iter().any(|i| matches!(i, Insn::Each(_)));
            !body && !acc && each
        })
    };

    // 1. All 5 extended shapes fold and match jq 1.7.1 answers.
    let owned_rows: &[(&str, Answer, bool)] = &[
        // `map(f) | add`
        ("[1,2,3] | map(. + 1) | add", ok(&["9"]), true),
        ("[] | map(. + 1) | add", ok(&["null"]), true),
        ("[false] | map(.) | add", ok(&["false"]), true),
        ("[false,null] | map(.) | add", ok(&["false"]), true),
        ("[null,false] | map(.) | add", ok(&["false"]), true),
        ("[1,null,2] | map(.) | add", ok(&["3"]), true),
        ("[1.5,2.5] | map(.) | add", ok(&["4"]), true),
        ("[0 * -1] | map(.) | add", ok(&["-0"]), true),
        ("[0, (0 * -1)] | map(.) | add", ok(&["0"]), true),
        ("[0 * -1, 0 * -1] | map(.) | add", ok(&["-0"]), true),
        (r#"["a","b","c"] | map(.) | add"#, ok(&[r#""abc""#]), true),
        ("[1,2,3] | map([.]) | add", ok(&["[1,2,3]"]), true),
        ("[1,2,3] | map({a: .}) | add", ok(&[r#"{"a":3}"#]), true),
        ("[1,2] | map(., . * 10) | add", ok(&["33"]), true),
        ("[1,2,3] | map(empty) | add", ok(&["null"]), true),
        (
            r#"[1,"a",3] | map(if . == 3 then error("x") else . end) | add"#,
            err("x"),
            true,
        ),
        (
            r#"[1,"a",3] | map(.) | add"#,
            err(r#"number (1) and string ("a") cannot be added"#),
            true,
        ),
        (
            r#"["a",1,true] | map(.) | add"#,
            err(r#"string ("a") and number (1) cannot be added"#),
            true,
        ),
        (
            r#"label $f | [1,"a",3] | map(if . == 3 then break $f else . end) | add"#,
            ok(&[]),
            true,
        ),
        (
            r#"try ([1,"a",3] | map(.) | add) catch ."#,
            ok(&[r#""number (1) and string (\"a\") cannot be added""#]),
            true,
        ),
        (
            "def add: 99; [1,2,3] | map(. + 1) | add",
            ok(&["99"]),
            false,
        ),
        // `map(f) | .[k]` for positive `k > 0` and negative `-64 <= k < -1`
        ("[10,20,30,40] | map(. + 1) | .[2]", ok(&["31"]), true),
        ("[10,20,30,40] | map(. + 1) | .[10]", ok(&["null"]), true),
        ("[] | map(. + 1) | .[2]", ok(&["null"]), true),
        ("[10,20,30,40] | map(. + 1) | .[-2]", ok(&["31"]), true),
        ("[10,20,30,40] | map(. + 1) | .[-4]", ok(&["11"]), true),
        ("[10,20,30,40] | map(. + 1) | .[-5]", ok(&["null"]), true),
        ("[] | map(. + 1) | .[-2]", ok(&["null"]), true),
        ("[1,2,3] | map(., . * 10) | .[3]", ok(&["20"]), true),
        ("[1,2,3] | map(., . * 10) | .[-3]", ok(&["20"]), true),
        (
            r#"[1,2,3,4] | map(if . == 4 then error("late") else . end) | .[1]"#,
            err("late"),
            true,
        ),
        (
            r#"[1,2,3,4] | map(if . == 4 then error("late") else . end) | .[-2]"#,
            err("late"),
            true,
        ),
        // Larger negative indices (`|k| > 64`) fall back cleanly without folding.
        ("[10,20,30,40] | map(. + 1) | .[-64]", ok(&["null"]), true),
        ("[10,20,30,40] | map(. + 1) | .[-65]", ok(&["null"]), false),
        (
            "[10,20,30,40] | map(. + 1) | .[-1000000000]",
            ok(&["null"]),
            false,
        ),
        // Parenthesized head
        ("[1,2,3] | (map(. + 1)) | length", ok(&["3"]), true),
        ("[1,2,3] | ((map(. + 1))) | first", ok(&["2"]), true),
        ("[10,20,30] | (map(. + 1)) | .[2]", ok(&["31"]), true),
        ("[10,20,30] | (map(. + 1)) | .[-2]", ok(&["21"]), true),
        ("[1,2,3] | (map(. + 1)) | add", ok(&["9"]), true),
        ("[10,20,30] | (map(. + 1))[1]", ok(&["21"]), true),
        // Compound `.[k].x` and `.[k].x.y`
        ("[10,20,30] | map({x: (. + 1)}) | .[0].x", ok(&["11"]), true),
        ("[10,20,30] | map({x: (. + 1)}) | .[2].x", ok(&["31"]), true),
        (
            "[10,20,30] | map({x: (. + 1)}) | .[-1].x",
            ok(&["31"]),
            true,
        ),
        (
            "[10,20,30] | map({x: (. + 1)}) | .[-2].x",
            ok(&["21"]),
            true,
        ),
        (
            "[10,20,30] | map({x: {y: (. + 1)}}) | .[1].x.y",
            ok(&["21"]),
            true,
        ),
        (
            "[10,20,30] | (map({x: (. + 1)})) | ((.[0]).x)",
            ok(&["11"]),
            true,
        ),
        (
            r#"[1,2,3] | map(if . == 2 then error("e") else . end) | .[0].x"#,
            err("e"),
            true,
        ),
        // Owned-value inputs (`owned_top`), including `[range(N)] | map(r(0)) | length`
        ("[range(10)] | map(r(0)) | length", ok(&["10"]), true),
        ("[range(5)] | map(r(0) + 1) | add", ok(&["15"]), true),
        ("[range(5)] | map(. + 1) | .[3]", ok(&["4"]), true),
        ("[range(5)] | map(. + 1) | .[-3]", ok(&["3"]), true),
        (
            "5 | map(. + 1) | add",
            err("Cannot iterate over number (5)"),
            true,
        ),
        (
            "5 | map(. + 1) | .[2]",
            err("Cannot iterate over number (5)"),
            true,
        ),
        (
            "5 | map(. + 1) | .[-2]",
            err("Cannot iterate over number (5)"),
            true,
        ),
        // Re-entering a fold via backtracking resets all fold slots cleanly.
        (
            "([1,2,3,4], [5,6]) | map(. + 1) | .[-3]",
            ok(&["3", "null"]),
            true,
        ),
        (
            r#"([1,"a"], [3,4]) | try (map(.) | add) catch ."#,
            ok(&[r#""number (1) and string (\"a\") cannot be added""#, "7"]),
            true,
        ),
    ];
    for (filter, want, folds) in owned_rows {
        let full = format!("{F}{filter}");
        assert_eq!(machine(&full), *want, "{filter}");
        assert_eq!(compiles_as_fold(filter), *folds, "{filter}");
    }

    // 2. Document-node runs (`Vm<DocVal>`), including `DocVal::Node` null/number/literal paths
    // in `FoldAdd`, `FoldNth`, and `FoldLastNth`.
    for (filter, doc, want) in [
        ("map(.) | add", "[1,2,3]", ok(&["6"])),
        ("map(. + 1) | add", "[1,2,3]", ok(&["9"])),
        ("map(.) | add", "[null,1,2]", ok(&["3"])),
        (
            "map(if . == 2 then . + 0 else . end) | add",
            "[null,1,2]",
            ok(&["3"]),
        ),
        ("map(.) | add", "[1,null,2]", ok(&["3"])),
        ("map(.) | add", "[1.000,null]", ok(&["1.000"])),
        ("map(.) | add", "[null,1.000]", ok(&["1.000"])),
        ("map(.) | add", "[1.000,0]", ok(&["1"])),
        ("map(.) | add", "[-0]", ok(&["-0"])),
        ("map(.) | add", "[0,-0]", ok(&["0"])),
        ("map(.) | add", "[-0,-0]", ok(&["-0"])),
        ("map(.) | add", r#"["a","b","c"]"#, ok(&[r#""abc""#])),
        (
            "map(.) | add",
            r#"[1,"a",3]"#,
            err(r#"number (1) and string ("a") cannot be added"#),
        ),
        ("map(.) | .[1]", "[1,1.000,3]", ok(&["1.000"])),
        ("map(.) | .[-2]", "[1,1.000,3]", ok(&["1.000"])),
        ("map(.) | .[-2]", "[1]", ok(&["null"])),
        ("map(.) | .[-2]", "[]", ok(&["null"])),
        ("(map(. + 1)) | length", "[1,2,3]", ok(&["3"])),
        ("map({x: (. + 1)}) | .[0].x", "[10,20,30]", ok(&["11"])),
        (
            "sort_by(.) | map(. + 1) | .[0].x",
            r#"[2,1,"x"]"#,
            err(r#"string ("x") and number (1) cannot be added"#),
        ),
    ] {
        let full = format!("{F}{filter}");
        assert_eq!(over_document(&full, doc), Some(want), "{filter} on {doc}");
    }

    // 3. `LastUse` kills are preserved (no #8580 leak) for parenthesized heads, `add`, `.[k]`,
    // `.[-k]`, and compound `.[k].x` (both when `$x` dies in `map` and when `$x` also reads in
    // the peeled tail).
    let kills = |filter: &str| {
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &program(filter)).expect("compiles");
            code.insns
                .iter()
                .filter(|i| matches!(i, Insn::Kill(_) | Insn::LoadLast(..)))
                .count()
        })
    };
    for (fold_expr, control_expr, want) in [
        (
            "(map(. + $x[0])) | length | . + 1",
            "(map(. + $x[0])) | . | length | . + 1",
            "4",
        ),
        (
            "((map(. + $x[0]))) | add | . + 1",
            "((map(. + $x[0]))) | . | add | . + 1",
            "22",
        ),
        (
            "map(. + $x[0]) | .[1] | . + 1",
            "map(. + $x[0]) | . | .[1] | . + 1",
            "8",
        ),
        (
            "map(. + $x[0]) | .[-2] | . + 1",
            "map(. + $x[0]) | . | .[-2] | . + 1",
            "8",
        ),
        (
            "(map({x: (. + $x[0])})) | .[0].x | . + 1",
            "(map({x: (. + $x[0])})) | . | .[0].x | . + 1",
            "7",
        ),
        (
            "map({x: (. + $x[0])}) | (.[0] | .x + $x[0]) | . + 1",
            "map({x: (. + $x[0])}) | (., empty) | (.[0] | .x + $x[0]) | . + 1",
            "12",
        ),
    ] {
        let fold = format!("{F}[1,2,3] as $a | [5] as $x | $a | {fold_expr}");
        let control = format!("{F}[1,2,3] as $a | [5] as $x | $a | {control_expr}");
        assert_eq!(machine(&fold), ok(&[want]), "{fold}");
        assert_eq!(machine(&control), ok(&[want]), "{control}");
        assert!(kills(&control) > 0, "{control}");
        assert_eq!(kills(&fold), kills(&control), "{fold}");
    }
}

/// `type == "<lit>"` and `type != "<lit>"` (in either operand order) compile to [`Insn::IsType`]
/// over both owned values and document nodes without allocating a type-name string (#8643),
/// matching `type` on all six JSON kinds, unknown names, malformed scalars, whole-materialized
/// documents, and shadowed `def type`.
#[test]
fn is_type_matches_builtin_type_over_owned_and_document_nodes_8643() {
    use crate::jq::{eval, JqSemantics, QueryResult};
    use crate::json::JsonIndex;

    let doc = br#"[null, true, false, 1, "s", [2, 3], {"a": 4}]"#;
    let idx = JsonIndex::build(doc);

    let filter = r#"def f($n): if $n == 0 then . else f($n - 1) end;
        [
            (.[] | f(1) | type == "null"),
            (.[] | f(1) | "boolean" == type),
            (.[] | f(1) | type == "number"),
            (.[] | f(1) | type == "string"),
            (.[] | f(1) | type == "array"),
            (.[] | f(1) | "object" == type),
            (.[] | f(1) | type == "bogus"),
            (.[] | f(1) | type != "array"),
            (.[] | f(1) | "bogus" != type)
        ]"#;
    // Verify `IsType` is emitted (and no `Leaf` for `type`).
    with_prelude(|prelude| {
        let it = Interp::new(prelude);
        let code = compile::compile(&it, &program(filter)).expect("compiles");
        assert!(
            code.insns.iter().any(|i| matches!(i, Insn::IsType(..))),
            "expected Insn::IsType"
        );
        assert!(
            !code
                .leaves
                .iter()
                .any(|l| matches!(l.expr, Expr::Builtin(Builtin::Type))),
            "unexpected Builtin::Type leaf"
        );
    });

    // Owned path vs document path agree.
    let owned_filter = format!(r#"[null, true, false, 1, "s", [2, 3], {{"a": 4}}] | {filter}"#);
    let owned_ans = machine(&owned_filter);
    assert!(owned_ans.error.is_none(), "{owned_ans:?}");

    let expr = program(filter);
    let doc_res = eval::<_, JqSemantics>(&expr, idx.root(doc));
    let QueryResult::Owned(doc_val) = doc_res else {
        panic!("expected owned array output, got {doc_res:?}");
    };
    assert_eq!(owned_ans.outputs, vec![doc_val.to_json()]);

    // Malformed scalar token must raise the same decode error as `type`.
    let bad = b"[truex]";
    let bad_idx = JsonIndex::build(bad);
    let bad_filter =
        r#"def f($n): if $n == 0 then . else f($n - 1) end; f(1) | .[0] | type == "array""#;
    let bad_res = eval::<_, JqSemantics>(&program(bad_filter), bad_idx.root(bad));
    assert!(
        matches!(bad_res, QueryResult::Error(_)),
        "malformed scalar should error on IsType, got {bad_res:?}"
    );

    // Shadowed `def type` must NOT compile to `IsType`, and must return the shadow's result even
    // when it disagrees with the input's actual JSON type (an array is not "string"; an object is
    // not "array").
    let obj_doc = br#"{"k": 1}"#;
    let obj_idx = JsonIndex::build(obj_doc);
    for (shadowed, input_bytes, input_idx) in [
        (
            r#"def type: "string"; def f($n): if $n == 0 then . else f($n - 1) end; f(1) | type == "string""#,
            doc.as_slice(),
            &idx,
        ),
        (
            r#"def type: "array"; def f($n): if $n == 0 then . else f($n - 1) end; f(1) | type == "array""#,
            obj_doc.as_slice(),
            &obj_idx,
        ),
    ] {
        let shadowed_expr = program(shadowed);
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &shadowed_expr).expect("compiles");
            assert!(
                !code.insns.iter().any(|i| matches!(i, Insn::IsType(..))),
                "shadowed `def type` must not emit Insn::IsType: {shadowed}"
            );
        });
        let shadowed_res = eval::<_, JqSemantics>(&shadowed_expr, input_idx.root(input_bytes));
        assert_eq!(
            match shadowed_res {
                QueryResult::Owned(v) => v.to_json(),
                other => panic!("unexpected {other:?}"),
            },
            "true",
            "{shadowed}"
        );
    }

    // Whole-materialized document (`doc.whole() == true`) after forcing a switch mid-run:
    // emit `0` first so `vm.emitted` is true when the switch happens (preventing a restart onto
    // the owned VM, so `Insn::IsType` genuinely runs `node_type_bit`'s `doc.whole()` branch),
    // place `f(1)` right before `type == ...`, assert `doc.whole() == true` and `!vm.restart`,
    // and check actual boolean elements for both true and false.
    let doc_text = core::str::from_utf8(doc).expect("utf8");
    for (filter, want) in [
        (
            r#"def f($n): if $n == 0 then . else f($n - 1) end;
            0, (. as $r | [range(200) | $r | .[0] | f(1) | type == "null"] | unique)"#,
            "[true]",
        ),
        (
            r#"def f($n): if $n == 0 then . else f($n - 1) end;
            0, (. as $r | [range(200) | $r | .[0] | f(1) | type == "array"] | unique)"#,
            "[false]",
        ),
        (
            r#"def f($n): if $n == 0 then . else f($n - 1) end;
            0, (. as $r | [range(200) | $r | .[5] | f(1) | type == "array"] | unique)"#,
            "[true]",
        ),
        (
            r#"def f($n): if $n == 0 then . else f($n - 1) end;
            0, (. as $r | [range(200) | $r | .[5] | f(1) | type == "null"] | unique)"#,
            "[false]",
        ),
    ] {
        let whole_expr = program(filter);
        with_prelude(|prelude| {
            let it = Interp::new(prelude);
            let code = compile::compile(&it, &whole_expr).expect("compiles");
            assert!(
                code.insns.iter().any(|i| matches!(i, Insn::IsType(..))),
                "expected Insn::IsType in {filter}"
            );
            super::super::super::eval_generic::with_json_document(doc_text, |doc_nodes| {
                doc_nodes.begin(false);
                let mut outputs = Vec::new();
                let mut vm: Vm<'_, '_, DocVal> =
                    Vm::with_spare(&it, &code, SHIPPED, Spare::default(), Some(doc_nodes));
                let result = vm.exec(DocVal::Node(doc_nodes.root()), &mut |v| {
                    let v = match v {
                        DocVal::Owned(v) => v,
                        DocVal::Node(n) => doc_nodes.owned(n).expect("node decodes"),
                        DocVal::Pos(p) => p.value.clone(),
                    };
                    outputs.push(v.to_json_jq_preserve());
                    true
                });
                assert!(result.is_ok(), "{filter}: {result:?}");
                assert!(
                    !vm.restart.get(),
                    "expected in-place doc.whole() execution without restart for {filter}"
                );
                #[cfg(feature = "std")]
                assert!(
                    doc_nodes.whole(),
                    "expected doc.whole() == true after switch for {filter}"
                );
                assert_eq!(outputs, vec!["0".to_string(), want.to_string()], "{filter}");
            });
        });
    }
}

/// #8643: `route_over_value` must preserve `over_value(program, route(program))` and
/// `PreparedRoute::dispatch_over_value` when a program combines a succinctly extension with a
/// dynamic path target (`dynamic == true`): if the call machine compiles it (`code.paths == false`,
/// e.g. the dynamic path form sits in an uncalled `def`), `route_over_value` returns
/// `Route::Shipped`, not `Route::Refused`; when the machine declines it (`code.paths == true`),
/// both return `Route::Refused`.
#[test]
fn route_over_value_dynamic_extension_preserves_shipped_route_8643() {
    use super::super::{
        over_value, prepare_route, route, route_over_value, PreparedDispatch, Route,
    };

    // Dynamic path form in an uncalled `def`: `dynamic == true`, `extension == Some("key")`,
    // `code.paths == false` -> machine compiles -> under #8611 D2-b, over-value runs on the call
    // machine (`Route::Interpreter` / `PreparedDispatch::Machine`) rather than `Route::Refused`.
    let machine_prog = program(
        "def dead: path(select(true)); def f($n): if $n == 0 then . else f($n - 1) end; f(1) | key",
    );
    assert!(
        matches!(route_over_value(&machine_prog), Route::Interpreter),
        "expected Route::Interpreter for dynamic extension with code.paths == false"
    );
    assert!(
        matches!(
            over_value(&machine_prog, route(&machine_prog)),
            Route::Interpreter
        ),
        "expected over_value(route) == Route::Interpreter"
    );
    assert!(
        matches!(
            prepare_route(&machine_prog).dispatch_over_value(),
            PreparedDispatch::Machine(_)
        ),
        "expected PreparedDispatch::Machine"
    );

    // Active dynamic path form beside an extension: `code.paths == true` -> machine declines ->
    // over-value refuses, matching `PreparedDispatch::Refused`.
    let refused_prog =
        program("def f($n): if $n == 0 then . else f($n - 1) end; path(f(1) | select(true)), key");
    assert!(
        matches!(route_over_value(&refused_prog), Route::Refused(_)),
        "expected Route::Refused for active dynamic path + extension"
    );
    assert!(
        matches!(
            prepare_route(&refused_prog).dispatch_over_value(),
            PreparedDispatch::Refused(_)
        ),
        "expected PreparedDispatch::Refused"
    );
}
