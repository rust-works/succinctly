//! A jq-mode interpreter that **carries** jq 1.7.1's path register instead of
//! inferring it (#5223).
//!
//! The resolver in `eval.rs` reconstructs where jq's register would be from the
//! shape of the syntax (`Frame`, `Snapshot`, `FoldRegister`, ...). jq itself
//! keeps the register as three fields of `jq_state` -- `path`,
//! `value_at_path` and `subexp_nest` -- saved into every fork point and
//! restored on every backtrack, and applies one identity rule
//! (`jv_identical`) at three sites: the `INDEX`/`EACH` opcodes, `getpath`'s
//! `_jq_path_append`, and `PATH_END`. This module is that model, written down:
//!
//! - `Reg` is the register. Every output of `Interp::eval` carries its
//!   own, so a generator resumed for its next output continues from the
//!   register it had, which is what jq's fork-point restore amounts to.
//! - Values are [`OwnedValue`]s with jq's identity (`jv_identical`): arrays,
//!   objects, strings and number literals compare by storage, `null`/`true`/
//!   `false` by kind, and computed numbers by their `f64` bits. Every string
//!   and number literal the interpreter holds has storage of its own: the
//!   input document is promoted on entry, a constant once per site, and a C
//!   builtin's result as it is answered (`fresh`), as jq allocates every `jv`.
//!   So does every object key (#7401): one per object, which `.[]`, `keys`
//!   and `keys_unsorted` hand out, and which a write keeps or takes from the
//!   key it is given, as jq's `jv_object_set` does. A run whose program
//!   cannot reach either hand-out leaves the document's keys as they were
//!   read (`hands_out_keys`, #7489): no key's identity is ever asked there.
//! - Each `Expr` arm follows the bytecode `compile.c` emits for it, cited at
//!   the arm. The jq-defined builtins run their `builtin.jq` bodies
//!   ([`PRELUDE`]); the C-coded ones are delegated to the existing evaluator
//!   and answer a fresh value, unless jq's own function hands back its input
//!   or an argument (`c_builtin_identity`), when that value itself is the
//!   answer.
//!
//! `succinctly jq` runs a program through it when `route` sends it here
//! (ADR-0026, #5223, #5233): a jq-mode program with a dynamic path target,
//! that is an argument of `path`, `del` or `pick` or the left side of an
//! assignment that is not one of the static shapes the shipped walkers take
//! natively (`.k`, `.[n]`, `.[$k]`, `.[i:j]`, `.[]`, `..` and their pipes and
//! commas), such as `1 |= 1`, `del(1)` or `path(1)`, even in a branch that
//! never runs. The evaluator entries in `eval.rs` (`eval_full`,
//! `eval_owned_with_file_index`) and `eval_generic.rs` ask `route` and hand
//! such a program to `run_program`; `jq_runner.rs` refuses up front, through
//! [`refusal`], one that also uses a construct the interpreter declines. It is
//! also reachable from `succinctly dev jq-path-mode` (hidden) and from tests.
//! A construct it does not implement raises `Raise::Unsupported`, which
//! nothing in the interpreter catches, so a row it cannot run is never
//! mistaken for one it answers: the dev entry reports it apart (`path-mode:
//! unsupported`), and on the routed path, where `route` has already sent
//! every program holding such a construct elsewhere, `run_program` turns it
//! into an internal error. See
//! `docs/plan/jq-path-mode-interpreter-spike.md` for the Phase 0 go/no-go
//! report.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use super::c_builtin_identity::{array_index, binop_keeps, format_keeps_input, kept, Kept};
use super::error::{dump_truncated_with, Control, EvalError};
use super::eval::{
    apply_compare_op, arith_combine, arith_negate, compare_values, definition_zero_for,
    is_tree_descending_f, iterations_refusal, loop_rounds, named_depth_refusal,
    native_stack_exhausted, owned_to_string, range_max_exceeded_error, recurse_max_items,
    recurse_node_cost, recurse_value_size, shared_arg_depth_refusal, signed_number_repr,
    with_native_stack_floor_lifted, EvalTag, JqSemantics, LoopCounters, QueryResult, YqSemantics,
    MAX_EMPTY_REPEAT_ROUNDS, MAX_EVAL_FRAMES, MAX_LOOP_ROUNDS, MAX_RANGE, MAX_RANGE_TOTAL,
    MAX_REPEAT_ROUNDS, REPEAT_WIDTH_BUDGET,
};
use super::expr::{
    ArithOp, Builtin, CompareOp, Expr, FormatType, Literal, MergeFlags, NumberKey, ObjectKey,
    Param, Pattern, SliceBoundKey, StringPart,
};
use super::parser::parse;
use super::tail_call::{
    declared_tail_call, outputs_refusal, stage_settles, BOUND_ROUND_WEIGHT, MAX_LOOP_OUTPUTS,
    OUTPUT_BUDGET_AFTER_ROUNDS,
};
use super::value::FieldMap;
use super::value::{
    assert_value_tree_depth, jv_identical, ArrayVec, NumberRepr, ObjectMap, OwnedValue,
    SharableLiteral, SharableString,
};
use super::walk::{
    any_subexpr, builtin_kids, map_builtin_subexprs, search_subexpr, BuiltinKids, Visit,
};

/// A string with storage of its own: a fresh `jv_string`.
fn string(s: &str) -> OwnedValue {
    let mut s = SharableString::from(s);
    s.promote();
    OwnedValue::String(s)
}

/// A number literal with storage of its own: a fresh `jv_number_with_literal`.
fn literal(repr: NumberRepr, spelling: &str) -> OwnedValue {
    let mut spelling = SharableLiteral::from(spelling);
    spelling.promote();
    OwnedValue::NumberLiteral(repr, spelling)
}

/// An object's key as jq hands it out (`jv_object_iter_key`, which `.[]`,
/// `keys` and `keys_unsorted` read): the object's own key `jv`, so two reads
/// of one key are identical (#7401). Every object the interpreter holds has
/// its keys promoted (`promote_identities`, `promote_built`, the constructor)
/// in a run that can reach this ([`hands_out_keys`], #7489); a key that is
/// still inline gets fresh storage instead, as it did before.
fn object_key(key: &SharableString) -> OwnedValue {
    if key.is_shared() {
        OwnedValue::String(key.clone())
    } else {
        string(key)
    }
}

/// Whether a run of `program` can hand an object's key out as a value, the
/// only way a key's identity is ever asked (#7489).
///
/// The interpreter hands a key out at two sites, `EACH` on an object (the key
/// it appends to the register, which `path(f)` then answers) and `keys`/
/// `keys_unsorted`; [`object_key`] serves both. So a program reaches one only
/// through `.[]`, `..`, `recurse`, `keys`, `keys_unsorted` or a jq-defined
/// builtin whose [`PRELUDE`] body does (`to_entries`, `paths`, `map`, ...),
/// which is looked inside, as is every definition it calls. A run of any
/// other program never needs a key's identity, so its objects keep the keys
/// they were read with, which saves an allocation per key; jq's answer is
/// the same either way. Both hand-out sites assert the decision in debug
/// builds.
///
/// A `def` of the program is walked where it is defined, and a call of a
/// name the prelude also defines is taken to reach the prelude's definition,
/// which can only answer `true` more often. Which prelude definitions reach a
/// key is a constant of the build, [`KEY_HANDING_PRELUDE_DEFS`], so the
/// decision parses nothing: a run that starts at the native-stack floor,
/// where the parser refuses (#7475), decides it as any other run does.
fn hands_out_keys(program: &Expr) -> bool {
    reaches_a_key(program, &mut |name, arity| {
        KEY_HANDING_PRELUDE_DEFS
            .binary_search(&(name, arity))
            .is_ok()
    })
}

/// The [`PRELUDE`] definitions whose body can hand a key out, directly or
/// through a definition it calls (#7489), by name and arity, sorted.
///
/// Derived from the prelude's bodies by [`reaches_a_key`], which a unit test
/// re-runs over every parsed definition and fails when its answer and this
/// table disagree, so an edit of [`PRELUDE`] that changes the answer fails
/// there with the table to paste.
const KEY_HANDING_PRELUDE_DEFS: &[(&str, usize)] = &[
    ("_sp_INDEX", 1),
    ("_sp__flatten", 1),
    ("_sp_add", 0),
    ("_sp_all", 0),
    ("_sp_all", 1),
    ("_sp_any", 0),
    ("_sp_any", 1),
    ("_sp_ascii_downcase", 0),
    ("_sp_ascii_upcase", 0),
    ("_sp_capture", 1),
    ("_sp_capture", 2),
    ("_sp_combinations", 0),
    ("_sp_combinations", 1),
    ("_sp_flatten", 0),
    ("_sp_flatten", 1),
    ("_sp_from_entries", 0),
    ("_sp_group_by", 1),
    ("_sp_gsub", 2),
    ("_sp_gsub", 3),
    ("_sp_join", 1),
    ("_sp_leaf_paths", 0),
    ("_sp_map", 1),
    ("_sp_map_values", 1),
    ("_sp_match", 1),
    ("_sp_match", 2),
    ("_sp_max_by", 1),
    ("_sp_min_by", 1),
    ("_sp_paths", 0),
    ("_sp_paths", 1),
    ("_sp_recurse", 0),
    ("_sp_recurse_down", 0),
    ("_sp_scan", 1),
    ("_sp_scan", 2),
    ("_sp_sort_by", 1),
    ("_sp_split", 2),
    ("_sp_splits", 1),
    ("_sp_splits", 2),
    ("_sp_sub", 2),
    ("_sp_sub", 3),
    ("_sp_to_entries", 0),
    ("_sp_tostream", 0),
    ("_sp_transpose", 0),
    ("_sp_unique", 0),
    ("_sp_unique_by", 1),
    ("_sp_walk", 1),
    ("_sp_with_entries", 1),
];

/// Whether `expr` can hand a key out, `prelude_reaches(name, arity)` answering
/// it for a call of the prelude definition `name/arity` (or of a name the
/// prelude does not define, which answers `false`): the walk
/// [`hands_out_keys`] runs over a program, and the derivation of
/// [`KEY_HANDING_PRELUDE_DEFS`] over the prelude's own bodies.
fn reaches_a_key(expr: &Expr, prelude_reaches: &mut dyn FnMut(&str, usize) -> bool) -> bool {
    reaches(expr, hands_out_a_key, prelude_reaches)
}

/// Whether `expr` itself can hand a key out ([`reaches_a_key`]).
fn hands_out_a_key(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Iterate
            | Expr::RecursiveDescent
            | Expr::RecursiveDescentWithKeys
            | Expr::Builtin(Builtin::Keys | Builtin::KeysUnsorted | Builtin::Recurse)
    )
}

/// Whether a run of `program` can walk a value with [`Interp::recurse`] (`..`, `recurse`, or a
/// definition that runs one, such as `paths`), which lets go of each node of a document it
/// owned alone once the node's children are queued: such a run frees the document as it walks
/// it, so keeping it to the end would hold it beside everything the walk builds (#7697).
pub(crate) fn walks_recursively(program: &Expr) -> bool {
    reaches_a_descent(program, &mut |name, arity| {
        DESCENDING_PRELUDE_DEFS
            .binary_search(&(name, arity))
            .is_ok()
    })
}

/// The [`PRELUDE`] definitions whose body can run [`Interp::recurse`], directly or through a
/// definition it calls (#7697), by name and arity, sorted. Derived from the bodies by
/// [`reaches_a_descent`], which a unit test checks, as [`KEY_HANDING_PRELUDE_DEFS`] is.
const DESCENDING_PRELUDE_DEFS: &[(&str, usize)] = &[
    ("_sp_leaf_paths", 0),
    ("_sp_paths", 0),
    ("_sp_paths", 1),
    ("_sp_recurse", 0),
    ("_sp_recurse_down", 0),
];

/// [`reaches_a_key`] for [`walks_recursively`].
fn reaches_a_descent(expr: &Expr, prelude_reaches: &mut dyn FnMut(&str, usize) -> bool) -> bool {
    reaches(expr, descends, prelude_reaches)
}

/// Whether `expr` itself runs [`Interp::recurse`].
fn descends(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::RecursiveDescent
            | Expr::RecursiveDescentWithKeys
            | Expr::Builtin(Builtin::Recurse | Builtin::RecurseF(_) | Builtin::RecurseCond(..))
    )
}

/// Whether `program` contains an in-place update form (`|=`, `=`, `+=`..., `//=`, `setpath`,
/// `map_values`, `walk`, #8358): holding an extra [`kept_document`] handle on the document would
/// keep every ancestor container's refcount above 1 and force `Rc::make_mut` copy-on-write copies
/// of every mutated container across the document, doubling peak RSS.
///
/// `del` / `delpaths` are intentionally excluded: a dynamic `del(.users[] | .score as $y |
/// select($y < 100))` runs `promote_identities` over the whole document and removes matched
/// entries from the enclosing array once at the end without mutating surviving element objects,
/// so dropping `kept_document` there forces tearing down all promoted `Rc` blocks (+13-19%
/// instructions on `users_del_bound_select`, #7697).
#[cfg(feature = "std")]
pub(crate) fn mutates_document(program: &Expr) -> bool {
    any_subexpr(program, &mut |e| {
        matches!(
            e,
            Expr::Assign { .. }
                | Expr::Update { .. }
                | Expr::CompoundAssign { .. }
                | Expr::AlternativeAssign { .. }
                | Expr::Builtin(Builtin::SetPath(..) | Builtin::MapValues(_) | Builtin::Walk(_))
        )
    })
}

/// Whether `expr` holds a node `node` answers for, looking into the prelude definitions it
/// calls through `prelude_reaches` (the walk behind [`reaches_a_key`] and [`reaches_a_descent`]).
/// Generic over `node`, so that each walk tests its nodes inline: [`hands_out_keys`] runs once
/// per document, and a call through a pointer per node of the program cost a stream of small
/// records 0.6% of its instructions (cachegrind, AMD Ryzen 9 7950X).
fn reaches<N: Fn(&Expr) -> bool + Copy>(
    expr: &Expr,
    node: N,
    prelude_reaches: &mut dyn FnMut(&str, usize) -> bool,
) -> bool {
    any_subexpr(expr, &mut |e| {
        if node(e) {
            return true;
        }
        let (name, arity) = match e {
            Expr::Builtin(builtin) => match prelude_call(builtin) {
                Some((name, args)) => (name, args.len()),
                None => return false,
            },
            // The arms that run a prelude definition by name ([`Interp::call_prelude`]).
            Expr::Limit { .. } => ("_sp_limit", 2),
            Expr::FirstExpr(_) => ("_sp_first", 1),
            Expr::LastExpr(_) => ("_sp_last", 1),
            Expr::NthExpr { .. } => ("_sp_nth", 2),
            Expr::Until { .. } => ("_sp_until", 2),
            Expr::While { .. } => ("_sp_while", 2),
            Expr::Assign { .. } => ("_sp_assign", 2),
            // Every update-assignment runs `_sp_modify` (`_sp_upd_*` wraps it).
            Expr::Update { .. } | Expr::CompoundAssign { .. } | Expr::AlternativeAssign { .. } => {
                ("_sp_modify", 2)
            }
            Expr::FuncCall {
                name,
                args,
                builtin_fallback,
            } => {
                // The walk leaves out a call's unsettled builtin, which the call runs when no
                // `def` answers it.
                if builtin_fallback
                    .as_deref()
                    .is_some_and(|fallback| reaches(fallback, node, prelude_reaches))
                {
                    return true;
                }
                (name.as_str(), args.len())
            }
            _ => return false,
        };
        prelude_reaches(name, arity)
    })
}

/// A C builtin's result as jq's fresh `jv`.
///
/// The existing evaluator may hand back a value sharing storage with what it
/// was given (an `Rc` clone), where jq's builtin built a new `jv`: that would
/// read as identical where jq's is not, so a result identical to one of
/// `inputs` gets storage of its own at the top. Below the top, a container the
/// result shares came from the interpreter's own values, as jq's builtins
/// `jv_copy` their input's elements; everything else the builtin built gets
/// storage ([`promote_built`]). The builtins that *do* return their input
/// unchanged are not answered through here.
fn fresh(value: OwnedValue, inputs: &[&OwnedValue]) -> OwnedValue {
    let mut value = if inputs.iter().any(|i| jv_identical(&value, i)) {
        unshare_top(value)
    } else {
        value
    };
    promote_built(&mut value);
    value
}

/// `l op r` as jq's C operator answers it: an operand itself when the
/// operator hands it back ([`binop_keeps`]), a fresh value otherwise.
///
/// Two objects' `+` and `*` are `jv_object_merge` and
/// `jv_object_merge_recursive`, written here so the result keeps both
/// operands' key `jv`s (#7401): each sets `r`'s fields on `l`, and
/// `jv_object_set` keeps a key `l` already has and stores `r`'s for a new
/// one, so `{b: 1} + .` holds `.`'s own key.
fn combine(op: ArithOp, l: &OwnedValue, r: &OwnedValue) -> Result<OwnedValue, EvalError> {
    if let Some(kept) = binop_keeps(op, l, r) {
        return Ok(kept.clone());
    }
    match (op, l, r) {
        (ArithOp::Add, OwnedValue::Object(a), OwnedValue::Object(b)) => {
            let mut merged = a.clone();
            for (k, v) in b.iter_stored() {
                merged.insert_shared(k.clone(), v.clone());
            }
            Ok(fresh(OwnedValue::Object(merged), &[l, r]))
        }
        (ArithOp::Mul(flags), OwnedValue::Object(a), OwnedValue::Object(b))
            if flags == MergeFlags::default() =>
        {
            let merged = OwnedValue::Object(merge_recursive(a, b, 0));
            Ok(fresh(merged, &[l, r]))
        }
        _ => arith_combine::<JqSemantics>(op, l.clone(), r.clone()).map(|v| fresh(v, &[l, r])),
    }
}

// The mode bridge (#7977 step 10). The interpreter and the call machine carry their mode as a
// value ([`EvalTag`]), decided when the program is compiled, and reach each per-mode helper
// through a two-way `match`, as `LazySeq` bridges its tag back into a mode: the helpers already
// exist in both modes, so the bridge adds no copy of them, and the rules stay defined on
// `EvalSemantics` alone (ADR-0018). In jq mode each is the call it replaced.

/// [`combine`] in `mode`: yq's `+` and `*` are its own helper's, with no identities to keep.
fn combine_in(
    mode: EvalTag,
    op: ArithOp,
    l: &OwnedValue,
    r: &OwnedValue,
) -> Result<OwnedValue, EvalError> {
    match mode {
        EvalTag::Jq => combine(op, l, r),
        EvalTag::Yq => arith_combine::<YqSemantics>(op, l.clone(), r.clone()),
    }
}

/// [`apply_compare_op`] in `mode`.
fn compare_in(mode: EvalTag, op: CompareOp, l: &OwnedValue, r: &OwnedValue) -> bool {
    match mode {
        EvalTag::Jq => apply_compare_op::<JqSemantics>(op, l, r),
        EvalTag::Yq => apply_compare_op::<YqSemantics>(op, l, r),
    }
}

/// Whether two sort keys are one group, as `jv_group` cuts its sorted run: jq's `==`
/// (`jv_equal`), which answers `true` for two handles on one value before it compares any
/// contents, so an array holding NaN is one group with itself (#8413). The order the run was
/// sorted by never calls two NaN-holding values equal, identical or not, and cutting on it split
/// `[nan] as $t | [$t,$t] | unique` in two. yq mode keeps the order's test.
fn same_group(mode: EvalTag, a: &OwnedValue, b: &OwnedValue) -> bool {
    match mode {
        EvalTag::Jq => compare_in(mode, CompareOp::Eq, a, b),
        EvalTag::Yq => order_in(mode, a, b) == core::cmp::Ordering::Equal,
    }
}

/// [`arith_negate`] in `mode`.
fn negate_in(mode: EvalTag, v: OwnedValue) -> Result<OwnedValue, EvalError> {
    match mode {
        EvalTag::Jq => arith_negate::<JqSemantics>(v),
        EvalTag::Yq => arith_negate::<YqSemantics>(v),
    }
}

/// [`compare_values`] in `mode`.
fn order_in(mode: EvalTag, a: &OwnedValue, b: &OwnedValue) -> core::cmp::Ordering {
    match mode {
        EvalTag::Jq => compare_values::<JqSemantics>(a, b),
        EvalTag::Yq => compare_values::<YqSemantics>(a, b),
    }
}

/// [`definition_zero_for`] in `mode`.
fn zero_in(mode: EvalTag, step: &OwnedValue) -> OwnedValue {
    match mode {
        EvalTag::Jq => definition_zero_for::<JqSemantics>(step),
        EvalTag::Yq => definition_zero_for::<YqSemantics>(step),
    }
}

/// [`owned_to_string`] in `mode`.
fn to_string_in(mode: EvalTag, v: &OwnedValue) -> String {
    match mode {
        EvalTag::Jq => owned_to_string::<JqSemantics>(v),
        EvalTag::Yq => owned_to_string::<YqSemantics>(v),
    }
}

/// `set_value_at_path` in `mode`.
fn set_path_in(
    mode: EvalTag,
    before: OwnedValue,
    keys: &[OwnedValue],
    v: OwnedValue,
) -> Result<OwnedValue, EvalError> {
    match mode {
        EvalTag::Jq => super::eval::set_value_at_path::<JqSemantics>(before, keys, v),
        EvalTag::Yq => super::eval::set_value_at_path::<YqSemantics>(before, keys, v),
    }
}

/// Whether a `reduce` update only adds to its state, which
/// [`Interp::append_step`] runs in place when the state is an array (#7564):
/// `.`, `. + E`, or `if C then U else U end` of those, each `E` and `C`
/// [`is_input_free`]. builtin.jq's `add` (`. + $x`) and `_flatten`
/// (`if $i | ... then . + ($i | _flatten($x-1)) else . + [$i] end`) are.
fn is_append_update(update: &Expr) -> bool {
    match update {
        Expr::Paren(inner) => is_append_update(inner),
        Expr::Identity => true,
        Expr::Arithmetic {
            op: ArithOp::Add,
            left,
            right,
            ..
        } => matches!(**left, Expr::Identity) && is_input_free(right),
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => is_input_free(cond) && is_append_update(then_branch) && is_append_update(else_branch),
        _ => false,
    }
}

/// Whether a `reduce` state is an object or a string that no other value
/// shares, which [`Interp::grow_step`] adds to in place (#7610).
fn grows_in_place(state: &OwnedValue) -> bool {
    match state {
        OwnedValue::Object(map) => !map.is_shared(),
        OwnedValue::String(s) => !s.is_aliased(),
        _ => false,
    }
}

/// Whether `expr` never reads its input, so that running it on `null` gives
/// what running it on any input gives: constants and variables, and
/// constructors (string interpolation among them) and operators over them;
/// a pipe reads its input only in its first stage. Anything else (a call, a
/// builtin, a path) may read it.
pub(crate) fn is_input_free(expr: &Expr) -> bool {
    match expr {
        Expr::Literal(_) | Expr::Loc { .. } | Expr::Var(_) | Expr::TrackedVar(_) => true,
        Expr::Paren(inner) | Expr::Negate(inner) | Expr::Array(inner) => is_input_free(inner),
        Expr::Pipe(stages) => stages.first().is_some_and(is_input_free),
        Expr::Comma(items) => items.iter().all(is_input_free),
        // `"k\($i)"` reads the input only through its slots (#7610).
        Expr::StringInterpolation(parts) => parts.iter().all(|part| match part {
            StringPart::Expr(slot) => is_input_free(slot),
            StringPart::Literal(_) => true,
        }),
        Expr::Object(entries) => entries.iter().all(|entry| {
            let key_free = match &entry.key {
                ObjectKey::Literal(_) => true,
                ObjectKey::Expr(key) => is_input_free(key),
                ObjectKey::Bare => false,
            };
            key_free && is_input_free(&entry.value)
        }),
        Expr::Arithmetic { left, right, .. } | Expr::Compare { left, right, .. } => {
            is_input_free(left) && is_input_free(right)
        }
        Expr::And(a, b) | Expr::Or(a, b) | Expr::Alternative(a, b) => {
            is_input_free(a) && is_input_free(b)
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => is_input_free(cond) && is_input_free(then_branch) && is_input_free(else_branch),
        Expr::Range { from, to, step } => {
            is_input_free(from)
                && to.as_deref().map_or(true, is_input_free)
                && step.as_deref().map_or(true, is_input_free)
        }
        _ => false,
    }
}

/// `jv_object_merge_recursive`: `b`'s fields set on `a`, a field that is an
/// object on both sides merged in turn. A merge that sets nothing is `a`
/// itself, as jq's returns its `a`. Bounded as the shipped `*` is (#1017).
fn merge_recursive(a: &ObjectMap, b: &ObjectMap, depth: usize) -> ObjectMap {
    assert_value_tree_depth(depth);
    let mut merged = a.clone();
    for (k, v) in b.iter_stored() {
        let value = match (merged.get(k.as_str()), v) {
            (Some(OwnedValue::Object(x)), OwnedValue::Object(y)) => {
                OwnedValue::Object(merge_recursive(x, y, depth + 1))
            }
            _ => v.clone(),
        };
        merged.insert_shared(k.clone(), value);
    }
    merged
}

/// `value` with new storage at the top, its contents shared.
fn unshare_top(value: OwnedValue) -> OwnedValue {
    match value {
        OwnedValue::Array(items) => OwnedValue::Array(items.iter().cloned().collect()),
        // The keys stay the object's own (`jv_object_set` keeps them, #7401).
        OwnedValue::Object(map) => {
            let mut copy = FieldMap::with_capacity(map.len());
            for (k, v) in map.iter_stored() {
                copy.insert_shared(k.clone(), v.clone());
            }
            OwnedValue::Object(copy.into())
        }
        OwnedValue::String(s) => string(&s),
        OwnedValue::NumberLiteral(repr, spelling) => literal(repr, &spelling),
        other => other,
    }
}

/// Give storage to every string and number literal a builtin built, without
/// descending into a container whose storage is shared: such a container is
/// one of the interpreter's own values, whose scalars already have storage, and
/// writing through it would copy it and lose its identity.
fn promote_built(value: &mut OwnedValue) {
    match value {
        OwnedValue::String(s) => s.promote(),
        OwnedValue::NumberLiteral(_, spelling) => spelling.promote(),
        OwnedValue::Array(items) if !items.is_shared() => {
            items.iter_mut().for_each(promote_built);
        }
        // A key the builtin carried over from one of the interpreter's own
        // objects keeps its storage (#7401); a key it built gets some.
        OwnedValue::Object(map) if !map.is_shared() => {
            map.promote_keys();
            map.values_mut().for_each(promote_built);
        }
        _ => {}
    }
}

fn truthy(value: &OwnedValue) -> bool {
    value.is_truthy()
}

/// The longest path [`PathList::to_array`] gathers on the stack.
const SHORT_PATH: usize = 16;

/// A persistent path prefix: a fork shares its parent for free.
#[derive(Clone, Default)]
struct PathList(Option<Rc<(Self, OwnedValue, usize)>>);

/// Unlinks the list a node at a time: the default drop recurses once per
/// component, and a path as long as a `recurse` walk is deep (about 11,500 nodes
/// under the cap, #5378) would overflow a 2 MiB thread.
impl Drop for PathList {
    fn drop(&mut self) {
        let mut next = self.0.take();
        while let Some(node) = next {
            match Rc::try_unwrap(node) {
                Ok((mut parent, _key, _len)) => next = parent.0.take(),
                Err(_) => break,
            }
        }
    }
}

impl PathList {
    fn push(&self, key: OwnedValue) -> Self {
        Self(Some(Rc::new((self.clone(), key, self.len() + 1))))
    }

    /// The number of keys, in O(1).
    fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |node| node.2)
    }

    /// The keys as `path()` answers them, in a block of exactly their number
    /// of slots when the path is short (#7465). A `Vec` grown by `push` holds
    /// four, so a one- to three-key path took a 144-byte chunk on glibc, just
    /// past its 128-byte fastbin limit. Once a site's key no longer sat
    /// between them, many such paths freed in a row (a collected
    /// `[path(..)]` dropped) coalesced into a 64 KiB chunk, and that free
    /// sweeps every fastbin chunk the run has freed (`malloc_consolidate`),
    /// a pointer chase through the freed document costing more than the paths.
    fn to_array(&self) -> OwnedValue {
        let len = self.len();
        if len <= SHORT_PATH {
            let unset = OwnedValue::Null;
            let mut keys = [&unset; SHORT_PATH];
            let mut at = self;
            let mut i = len;
            while let Some(node) = &at.0 {
                i -= 1;
                keys[i] = &node.1;
                at = &node.0;
            }
            // A slice's iterator has an exact length, so the array is built
            // in a block of exactly `len` slots.
            return OwnedValue::Array(keys[..len].iter().map(|&k| k.clone()).collect());
        }
        let mut keys = Vec::new();
        let mut at = self;
        while let Some(node) = &at.0 {
            keys.push(node.1.clone());
            at = &node.0;
        }
        keys.reverse();
        OwnedValue::Array(keys.into())
    }
}

/// jq 1.7.1's register: `path` (`None` is the `jv_null` it holds outside any
/// `path()`, where nothing is tracked), `value_at_path` and `subexp_nest`.
#[derive(Clone)]
struct Reg {
    path: Option<PathList>,
    node: OwnedValue,
    nest: u32,
}

impl Reg {
    fn top() -> Self {
        Self {
            path: None,
            node: OwnedValue::Null,
            nest: 0,
        }
    }

    fn tracking(&self) -> bool {
        self.nest == 0 && self.path.is_some()
    }

    /// `path_intact`: true when not tracking, else `jv_identical`.
    fn intact(&self, value: &OwnedValue) -> bool {
        !self.tracking() || jv_identical(value, &self.node)
    }

    /// `path_append`: a no-op when not tracking.
    fn append(mut self, key: OwnedValue, value: OwnedValue) -> Self {
        if self.tracking() {
            self.path = Some(self.path.as_ref().map(|p| p.push(key)).unwrap_or_default());
            self.node = value;
        }
        self
    }

    /// `SUBEXP_BEGIN`: tracking suspended for the sub-expression.
    fn sub(&self) -> Self {
        let mut reg = self.clone();
        reg.nest += 1;
        reg
    }
}

/// How an evaluation stopped.
#[derive(Debug)]
enum Raise {
    /// A jq error. `catch` sees its payload.
    Error(EvalError),
    /// `break $label`: an error `{"__jq": n}` to `try`, which its own `label`
    /// alone stops.
    Break(u64),
    /// An error raised downstream of a `try` body, wrapped by `TRY_END` so the
    /// `try` re-raises it instead of handling it.
    Wrapped(Box<Self>),
    /// `halt`/`halt_error`: nothing catches it.
    Halt(i32),
    /// An uncatchable error: a resource limit (the recursion guard, or one a
    /// delegated builtin raised). Nothing catches it, as in the shipped
    /// evaluator.
    Fatal(EvalError),
    /// A construct the interpreter does not implement: nothing catches it
    /// either.
    Unsupported(String),
    /// The consumer of the program's outputs wants no more: unwinds the run
    /// past every handler.
    Stop,
}

impl Raise {
    /// Whether `try`, `?//` and `label` read this as a jq error.
    fn is_error(&self) -> bool {
        matches!(self, Self::Error(_) | Self::Break(_))
    }

    /// Whether `?//` retries on this: an error, also one a `try` or `label`
    /// wrapped on its way out. A halt or a stop is not one, wrapped or not.
    fn retries_alternative(&self) -> bool {
        match self {
            Self::Wrapped(inner) => inner.retries_alternative(),
            other => other.is_error(),
        }
    }
}

/// How many paths [`Interp::paths_then_writes`] holds back before it starts
/// writing them as they come (#5256).
const WRITE_LOOKAHEAD: usize = 4096;

/// How many nested `def` bodies [`Interp::pure`] and [`Interp::single`] walk into (#5263).
const MAX_DEF_WALK_DEPTH: usize = 16;

type R = Result<(), Raise>;
type Sink<'s> = dyn FnMut(OwnedValue, Reg) -> R + 's;
/// An update for [`Interp::modify_native`]: the value at a path in, each
/// output handed to the emitter.
type Update<'u, 'e> = dyn FnMut(&Interp<'e>, OwnedValue, &mut dyn FnMut(OwnedValue) -> R) -> R + 'u;

/// The label value `GENLABEL` makes: `{"__jq": n}`.
fn label_value(n: u64) -> OwnedValue {
    let mut map = FieldMap::new();
    map.insert(String::from("__jq"), OwnedValue::Int(n as i64));
    OwnedValue::Object(map.into())
}

/// What `catch` receives for a jq error: `error(v)`'s `v` itself, or the
/// message of any other error as a fresh string.
fn caught(raise: Raise) -> OwnedValue {
    match raise {
        Raise::Error(error) => {
            let mut payload = error.payload();
            promote_built(&mut payload);
            payload
        }
        Raise::Break(n) => label_value(n),
        other => unreachable!("only a jq error is caught: {other:?}"), // patchcov: coverage tolerate-line reason="unreachable: every caller checks Raise::is_error first"
    }
}

fn raise_eval(error: EvalError) -> Raise {
    if error.is_uncatchable() {
        Raise::Fatal(error)
    } else {
        Raise::Error(error)
    }
}

/// An error the interpreter raises itself (jq's three path messages, an object
/// key's type): a plain message, catchable like any jq error. Only
/// [`raise_eval`] reads `EvalError`'s own catchability, which describes the
/// shipped resolver's refusals, not jq.
fn raise_msg(error: EvalError) -> Raise {
    Raise::Error(EvalError::new(error.message))
}

fn unsupported(what: impl Into<String>) -> Raise {
    Raise::Unsupported(what.into())
}

/// The lexical environment: variables, function definitions, closure
/// parameters and labels, and below them all, in a leaf of the call machine
/// (#7977 step 3), the machine's slots its free variables are read from: a
/// borrowed view, inherited by every frame pushed on it, so a leaf's run builds
/// no frame for a variable it reads.
#[derive(Clone, Default)]
struct Env<'e>(Option<Rc<Frame<'e>>>, Option<&'e vm::LeafView<'e>>);

enum Frame<'e> {
    Var {
        name: &'e str,
        /// A cell, for `LOADVN` ([`Env::take_var`]), which empties it.
        value: RefCell<OwnedValue>,
        parent: Env<'e>,
    },
    /// A `def`: its body runs in the environment *this frame* closes, so it
    /// sees itself and every definition before it.
    Def {
        name: &'e str,
        params: &'e [Param],
        body: &'e Expr,
        parent: Env<'e>,
        /// Whether a call to this def with no parameters runs as a tail loop (#5379),
        /// worked out on the first call.
        tail: Cell<Option<bool>>,
    },
    /// A closure parameter: an argument expression and its caller's
    /// environment, and whether the argument is pure there
    /// ([`Interp::pure`]) and yields at most one output
    /// ([`Interp::single`]), each worked out on its first read.
    Arg {
        name: &'e str,
        body: &'e Expr,
        env: Env<'e>,
        parent: Env<'e>,
        pure: Cell<Option<bool>>,
        single: Cell<Option<bool>>,
    },
    Label {
        name: &'e str,
        id: u64,
        parent: Env<'e>,
    },
    /// The prelude's definitions, as one frame: a call finds a definition by
    /// name and arity here and parses it on its first call (#5858). Each
    /// definition's body runs in this frame, so it sees every definition.
    Prelude {
        prelude: &'e Prelude,
        parent: Env<'e>,
    },
}

/// A resolved function.
enum Callee<'e> {
    Def {
        name: &'e str,
        params: &'e [Param],
        body: &'e Expr,
        env: Env<'e>,
    },
    Arg {
        body: &'e Expr,
        env: Env<'e>,
        /// The parameter's own frame, which caches its purity.
        frame: Env<'e>,
    },
}

impl<'e> Env<'e> {
    fn push(frame: Frame<'e>) -> Self {
        let view = Self::parent(&frame).1;
        Self(Some(Rc::new(frame)), view)
    }

    /// The environment of a call machine leaf: no frame, the leaf's free variables read from
    /// `view`.
    fn over_slots(view: &'e vm::LeafView<'e>) -> Self {
        Self(None, Some(view))
    }

    fn parent<'a>(frame: &'a Frame<'e>) -> &'a Self {
        match frame {
            Frame::Var { parent, .. }
            | Frame::Def { parent, .. }
            | Frame::Arg { parent, .. }
            | Frame::Label { parent, .. }
            | Frame::Prelude { parent, .. } => parent,
        }
    }

    fn lookup_var(&self, name: &str) -> Option<OwnedValue> {
        let mut at = self;
        while let Some(frame) = &at.0 {
            if let Frame::Var { name: n, value, .. } = &**frame {
                if *n == name {
                    return Some(value.borrow().clone());
                }
            }
            at = Self::parent(frame);
        }
        self.1.and_then(|view| view.var(name))
    }

    /// `LOADVN`: the variable's value, leaving `null` in its place, so a later
    /// read of the same binding -- after a backtrack re-runs the code that
    /// read it -- finds `null` (jq's `$$$$v`, which only `_modify` uses).
    fn take_var(&self, name: &str) -> Option<OwnedValue> {
        let mut at = self;
        while let Some(frame) = &at.0 {
            if let Frame::Var { name: n, value, .. } = &**frame {
                if *n == name {
                    return Some(value.replace(OwnedValue::Null));
                }
            }
            at = Self::parent(frame);
        }
        None // patchcov: coverage tolerate-line reason="unreachable: only the prelude's _modify takes a variable, and it binds the one it takes"
    }

    fn lookup_label(&self, name: &str) -> Option<u64> {
        let mut at = self;
        while let Some(frame) = &at.0 {
            if let Frame::Label { name: n, id, .. } = &**frame {
                if *n == name {
                    return Some(*id);
                }
            }
            at = Self::parent(frame);
        }
        None
    }

    fn lookup_func(&self, name: &str, arity: usize) -> Option<Callee<'e>> {
        let mut at = self;
        while let Some(frame) = &at.0 {
            match &**frame {
                Frame::Def {
                    name: n,
                    params,
                    body,
                    ..
                } if *n == name && params.len() == arity => {
                    return Some(Callee::Def {
                        name: n,
                        params,
                        body,
                        env: at.clone(),
                    });
                }
                Frame::Arg {
                    name: n, body, env, ..
                } if *n == name && arity == 0 => {
                    return Some(Callee::Arg {
                        body,
                        env: env.clone(),
                        frame: at.clone(),
                    });
                }
                Frame::Prelude { prelude, .. } => {
                    if let Some(def) = prelude.find(name, arity) {
                        let Expr::FuncDef {
                            name: n,
                            params,
                            body,
                            ..
                        } = def.expr()
                        else {
                            // patchcov: coverage tolerate reason="unreachable: every PRELUDE definition starts with `def`, which a unit test pins"
                            unreachable!("a prelude definition parses to a FuncDef");
                            // patchcov: coverage end
                        };
                        return Some(Callee::Def {
                            name: n,
                            params,
                            body,
                            env: at.clone(),
                        });
                    }
                }
                _ => {}
            }
            at = Self::parent(frame);
        }
        None
    }

    /// Bind a variable whose name the program (or prelude) owns.
    fn var_ref(&self, name: &'e str, value: OwnedValue) -> Self {
        Env::push(Frame::Var {
            name,
            value: RefCell::new(value),
            parent: self.clone(),
        })
    }
}

const T_VAR: &str = "__sp_t";

/// The prefix of a variable read as `LOADVN` ([`Env::take_var`]): the prelude
/// spells jq's `$$$$v` as `$__lvn_v`, and [`Prelude::new`] renames it to start
/// with this, a character no jq variable name can hold, so a program's own
/// `$__lvn_x` stays an ordinary variable.
const LOADVN: &str = "\u{0}";

/// The prelude's spelling of a `LOADVN` read, before [`Prelude::new`] renames
/// it to [`LOADVN`].
const LOADVN_SPELLING: &str = "__lvn_";

/// `expr` with every prelude `LOADVN` read ([`LOADVN_SPELLING`]) renamed to
/// [`LOADVN`].
fn mark_loadvn(expr: &Expr) -> Expr {
    match expr {
        Expr::Var(name) if name.starts_with(LOADVN_SPELLING) => {
            Expr::Var(format!("{LOADVN}{}", &name[LOADVN_SPELLING.len()..]))
        }
        other => super::walk::map_subexprs(other, &mut mark_loadvn),
    }
}

/// The jq-defined builtins the interpreter runs from source.
///
/// This is jq 1.7.1's `src/builtin.jq`, verbatim but for three mechanical
/// changes. Every name
/// carries an `_sp_` prefix, so the parser cannot fold a definition back into
/// the `Builtin` it replaces. Closure parameters are renamed where
/// succinctly's parser would read the jq name as a builtin (`exp`, `paths`).
/// And `_modify`'s `$$$$v`/`$$$$dot` (`LOADVN`, which loads the variable and
/// nulls it, so a backtrack that re-reads it finds `null`) are spelled
/// `$__lvn_v`/`$__lvn_dot`. `builtin.jq`'s comments are left out.
///
/// `leaf_paths`, `skip`, `isvalid` and `recurse_down` are succinctly
/// extensions, not jq 1.7.1 builtins, defined here as the shipped evaluator
/// answers them: `leaf_paths` is the path of every childless node (scalars,
/// `null`, and empty arrays and objects), the root included when it is one;
/// `skip` is jq 1.8's definition; `isvalid(f)` is whether `f` yields at least
/// one output and no error; `recurse_down` is `recurse`.
///
/// Bodies call one another through the `Builtin` variants they parse to,
/// which `prelude_call` maps back here, plus a few direct `_sp_` calls. The
/// C functions those bodies call that succinctly has no builtin for
/// (`_sort_by_impl`, `_strindices`, `_match_impl`, ...) are `_sp_hook_*`
/// calls, answered by `Interp::hook`.
pub const PRELUDE: &str = r#"
def _sp_select(f): if f then . else empty end;
def _sp_map(f): [.[] | f];
def _sp_recurse(f): def r: ., (f | r); r;
def _sp_recurse(f; cond): def r: ., (f | select(cond) | r); r;
def _sp_recurse: recurse(.[]?);
def _sp_add: reduce .[] as $x (null; . + $x);
def _sp_del(f): delpaths([path(f)]);
def _sp_assign(sp_paths; $value): reduce path(sp_paths) as $p (.; setpath($p; $value));
def _sp_modify(sp_paths; sp_update):
    reduce path(sp_paths) as $p ([., []];
        . as $dot
      | null
      | label $out
      | ($dot[0] | getpath($p)) as $v
      | (
          (   $__lvn_v
            | sp_update
            | (., break $out) as $v
            | $__lvn_dot
            | setpath([0] + $p; $v)
          ),
          (
              $__lvn_dot
            | setpath([1, (.[1] | length)]; $p)
          )
        )
    ) | . as $dot | $dot[0] | delpaths($dot[1]);
def _sp_upd_add(sp_paths; $sp_t): _sp_modify(sp_paths; . + $sp_t);
def _sp_upd_sub(sp_paths; $sp_t): _sp_modify(sp_paths; . - $sp_t);
def _sp_upd_mul(sp_paths; $sp_t): _sp_modify(sp_paths; . * $sp_t);
def _sp_upd_div(sp_paths; $sp_t): _sp_modify(sp_paths; . / $sp_t);
def _sp_upd_mod(sp_paths; $sp_t): _sp_modify(sp_paths; . % $sp_t);
def _sp_upd_alt(sp_paths; $sp_t): _sp_modify(sp_paths; . // $sp_t);
def _sp_map_values(f): .[] |= f;
def _sp_to_entries: [keys_unsorted[] as $k | {key: $k, value: .[$k]}];
def _sp_from_entries: map({(.key // .Key // .name // .Name): (if has("value") then .value else .Value end)}) | add | .//={};
def _sp_with_entries(f): to_entries | map(f) | from_entries;
def _sp_reverse: [.[length - 1 - range(0;length)]];
def _sp_paths: path(..)|select(length > 0);
def _sp_paths(node_filter): path(..|select(node_filter))|select(length > 0);
def _sp_arrays: select(type == "array");
def _sp_objects: select(type == "object");
def _sp_iterables: select(type|. == "array" or . == "object");
def _sp_booleans: select(type == "boolean");
def _sp_numbers: select(type == "number");
def _sp_normals: select(isnormal);
def _sp_finites: select(isfinite);
def _sp_strings: select(type == "string");
def _sp_nulls: select(. == null);
def _sp_values: select(. != null);
def _sp_scalars: select(type|. != "array" and . != "object");
def _sp_join($x): reduce .[] as $i (null;
            (if .==null then "" else .+$x end) +
            ($i | if type=="boolean" or type=="number" then tostring else .//"" end)
        ) // "";
def _sp__flatten($x): reduce .[] as $i ([]; if $i | type == "array" and $x != 0 then . + ($i | _sp__flatten($x-1)) else . + [$i] end);
def _sp_flatten($x): if $x < 0 then error("flatten depth must not be negative") else _sp__flatten($x) end;
def _sp_flatten: _sp__flatten(-1);
def _sp_while(cond; sp_update):
     def _while:
         if cond then ., (sp_update | _while) else empty end;
     _while;
def _sp_until(cond; sp_next):
     def _until:
         if cond then . else (sp_next|_until) end;
     _until;
def _sp_limit($n; sp_exp):
    if $n > 0 then label $out | foreach sp_exp as $item ($n; .-1; $item, if . <= 0 then break $out else empty end)
    elif $n == 0 then empty
    else sp_exp end;
def _sp_range($init; $upto; $by):
    if $by > 0 then $init|while(. < $upto; . + $by)
  elif $by < 0 then $init|while(. > $upto; . + $by)
  else empty end;
def _sp_first(g): label $out | g | ., break $out;
def _sp_isempty(g): first((g|false), true);
def _sp_all(generator; condition): isempty(generator|condition and empty);
def _sp_any(generator; condition): isempty(generator|condition or empty)|not;
def _sp_all(condition): all(.[]; condition);
def _sp_any(condition): any(.[]; condition);
def _sp_all: all(.[]; .);
def _sp_any: any(.[]; .);
def _sp_nth($n; g):
  if $n < 0 then error("nth doesn't support negative indices")
  else label $out | foreach g as $item ($n + 1; . - 1; if . <= 0 then $item, break $out else empty end) end;
def _sp_first: .[0];
def _sp_last: .[-1];
def _sp_nth($n): .[$n];
def _sp_in(xs): . as $x | xs | has($x);
def _sp_inside(xs): . as $x | xs | contains($x);
def _sp_repeat(sp_exp):
     def _repeat:
         sp_exp, _repeat;
     _repeat;
def _sp_ascii_downcase:
  explode | map( if 65 <= . and . <= 90 then . + 32  else . end) | implode;
def _sp_ascii_upcase:
  explode | map( if 97 <= . and . <= 122 then . - 32  else . end) | implode;
def _sp_walk(f):
  def w:
    if type == "object"
    then map_values(w)
    elif type == "array" then map(w)
    else .
    end
    | f;
  w;
def _sp_pick(pathexps):
  . as $in
  | reduce path(pathexps) as $a (null;
      setpath($a; $in|getpath($a)) );
def _sp_IN(s): any(s == .; .);
def _sp_IN(src; s): any(src == s; .);
def _sp_abs: if . < 0 then - . else . end;
def _sp_sort_by(f): _sp_hook_sort_by(map([f]));
def _sp_group_by(f): _sp_hook_group_by(map([f]));
def _sp_unique: group_by(.) | map(.[0]);
def _sp_unique_by(f): group_by(f) | map(.[0]);
def _sp_max_by(f): _sp_hook_max_by(map([f]));
def _sp_min_by(f): _sp_hook_min_by(map([f]));
def _sp_indices($i): if type == "array" and ($i|type) == "array" then .[$i]
  elif type == "array" then .[[$i]]
  elif type == "string" and ($i|type) == "string" then _sp_hook_strindices($i)
  else .[$i] end;
def _sp_index($i):   indices($i) | .[0];
def _sp_rindex($i):  indices($i) | .[-1:][0];
def _sp_debug(msg): (msg | debug | empty), .;
def _sp_isfinite: type == "number" and (isinfinite | not);
def _sp_halt_error: halt_error(5);
def _sp_fromdateiso8601: strptime("%Y-%m-%dT%H:%M:%SZ")|mktime;
def _sp_todateiso8601: strftime("%Y-%m-%dT%H:%M:%SZ");
def _sp_fromdate: fromdateiso8601;
def _sp_todate: todateiso8601;
def _sp_match(sp_re; mode): _sp_hook_match_impl(sp_re; mode; false)|.[];
def _sp_match($val): ($val|type) as $vt | if $vt == "string" then match($val; null)
   elif $vt == "array" and ($val | length) > 1 then match($val[0]; $val[1])
   elif $vt == "array" and ($val | length) > 0 then match($val[0]; null)
   else error( $vt + " not a string or array") end;
def _sp_test(sp_re; mode): _sp_hook_match_impl(sp_re; mode; true);
def _sp_test($val): ($val|type) as $vt | if $vt == "string" then test($val; null)
   elif $vt == "array" and ($val | length) > 1 then test($val[0]; $val[1])
   elif $vt == "array" and ($val | length) > 0 then test($val[0]; null)
   else error( $vt + " not a string or array") end;
def _sp_capture(sp_re; mods): match(sp_re; mods) | reduce ( .captures | .[] | select(.name != null) | { (.name) : .string } ) as $pair ({}; . + $pair);
def _sp_capture($val): ($val|type) as $vt | if $vt == "string" then capture($val; null)
   elif $vt == "array" and ($val | length) > 1 then capture($val[0]; $val[1])
   elif $vt == "array" and ($val | length) > 0 then capture($val[0]; null)
   else error( $vt + " not a string or array") end;
def _sp_scan($re; $flags):
  match($re; "g" + $flags)
    | if (.captures|length > 0)
      then [ .captures | .[] | .string ]
      else .string
      end;
def _sp_scan($re): scan($re; null);
def _sp__nwise($n):
  def n: if length <= $n then . else .[0:$n] , (.[$n:] | n) end;
  n;
def _sp_splits($re; flags): . as $s
  | [ match($re; "g" + flags) | (.offset, .offset + .length) ]
  | [0] + . +[$s|length]
  | _sp__nwise(2)
  | $s[.[0]:.[1] ] ;
def _sp_splits($re): splits($re; null);
def _sp_split($re; flags): [ splits($re; flags) ];
def _sp_sub($re; s; $flags):
   . as $in
   | (reduce match($re; $flags) as $edit
        ({result: [], previous: 0};
            $in[ .previous: ($edit | .offset) ] as $gap
            | [reduce ( $edit | .captures | .[] | select(.name != null) | { (.name) : .string } ) as $pair
                 ({}; . + $pair) | s ] as $inserts
            | reduce range(0; $inserts|length) as $ix (.; .result[$ix] += $gap + $inserts[$ix])
            | .previous = ($edit | .offset + .length ) )
          | .result[] + $in[.previous:] )
      // $in;
def _sp_sub($re; s): sub($re; s; "");
def _sp_gsub($re; s; flags): sub($re; s; flags + "g");
def _sp_gsub($re; s): sub($re; s; "g");
def _sp_combinations:
    if length == 0 then [] else
        .[0][] as $x
          | (.[1:] | combinations) as $y
          | [$x] + $y
    end;
def _sp_combinations(n):
    . as $dot
      | [range(n) | $dot]
      | combinations;
def _sp_transpose: [range(0; map(length)|max // 0) as $i | [.[][$i]]];
def _sp_truncate_stream(stream):
  . as $n | null | stream | . as $input | if (.[0]|length) > $n then setpath([0];$input[0][$n:]) else empty end;
def _sp_fromstream(i): {x: null, e: false} as $init |
  foreach i as $i ($init
  ; if .e then $init else . end
  | if $i|length == 2
    then setpath(["e"]; $i[0]|length==0) | setpath(["x"]+$i[0]; $i[1])
    else setpath(["e"]; $i[0]|length==1) end
  ; if .e then .x else empty end);
def _sp_tostream:
  path(def r: (.[]?|r), .; r) as $p |
  getpath($p) |
  reduce path(.[]?) as $q ([$p, .]; [$p+$q]);
def _sp_bsearch($target):
  if length == 0 then -1
  elif length == 1 then
     if $target == .[0] then 0 elif $target < .[0] then -1 else -2 end
  else . as $in
    | [0, length-1, null]
    | until( .[0] > .[1] ;
             if .[2] != null then (.[1] = -1)
             else
               ( ( (.[1] + .[0]) / 2 ) | floor ) as $mid
               | $in[$mid] as $monkey
               | if $monkey == $target  then (.[2] = $mid)
                 elif .[0] == .[1]     then (.[1] = -1)
                 elif $monkey < $target then (.[0] = ($mid + 1))
                 else (.[1] = ($mid - 1))
                 end
             end )
    | if .[2] == null then
         if $in[ .[0] ] < $target then (-2 -.[0])
         else (-1 -.[0])
         end
      else .[2]
      end
  end;
def _sp_INDEX(stream; idx_expr):
  reduce stream as $row ({}; .[$row|idx_expr|tostring] = $row);
def _sp_INDEX(idx_expr): INDEX(.[]; idx_expr);
def _sp_leaf_paths: path(..|select(type != "object" and type != "array" or length == 0));
def _sp_skip($n; f):
  if $n > 0 then foreach f as $item ($n; . - 1; if . < 0 then $item else empty end)
  elif $n == 0 then f
  else error("skip doesn't support negative count") end;
def _sp_isvalid(f): try (reduce f as $x (false; true)) catch false;
def _sp_inputs: try repeat(input) catch if . == "break" then empty else error end;
def _sp_recurse_down: recurse;
.
"#;

/// The [`PRELUDE`] definitions the call machine runs in another spelling (#7977 step 7), which
/// [`Prelude::machine_find`] answers in place of the originals.
///
/// `_sp_from_entries` replaces jq's trailing `.//={}` with `// {}`, and `_sp_paths/1` /
/// `_sp_leaf_paths` walk via `paths` (`PathWalk`) and `getpath` instead of `path(..)` (#8391):
/// each produces identical outputs while avoiding `PathBegin` (so `code.identities` stays `false`
/// for `compile_for_value` over shared DAGs; when label numbering is observed, `compile.rs` still
/// selects [`PRELUDE`]).
///
/// `sub/3` folds its state with `.result[$ix] += $gap + $inserts[$ix]` and `.previous = ...`,
/// path forms the machine does not run yet (they need the path register, #7977 step 8), and the
/// fold costs several machine instructions over cloned values per match (#8232). Written as
/// jq's own spelling the whole fold would still copy `result[$ix]` at every match, as jq's
/// `_modify` does, and slice `$in` from its start at every match: quadratic in the number of
/// matches. So the machine keeps only what needs it: the replacement `[s]` of each match, run on
/// that match's named-capture object (`_sp_hook_sub_caps`, native, one array for all matches),
/// in match order. The rest is native. `_sp_hook_sub_ok` says whether the replacements can be
/// added to the gap, a string (a string or `null` can); when one cannot, the body adds them
/// itself, as jq does, so the error is raised at that match, before a later match's `s` runs.
/// `_sp_hook_sub_splice` then builds the answer: `result[$ix]` is the concatenation, in match
/// order, of `$gap + $inserts[$ix]` over the matches that have an `$ix`th replacement (`null`
/// adds nothing), one output per `$ix` up to the longest match's count, each followed by the text
/// after the last match; gaps are slices by codepoint, as `$in[a:b]`. An error `match` raises (an
/// input that is not a string, a bad pattern or flag) comes first, as in jq, whose `_match_impl`
/// takes every match before the fold starts. No match, or none with a replacement, answers `$in`,
/// through the `//` as in jq. Everything else is [`PRELUDE`]'s text.
const MACHINE_PRELUDE: &str = r#"
def _sp_from_entries: map({(.key // .Key // .name // .Name): (if has("value") then .value else .Value end)}) | add // {};
def _sp_paths(node_filter): (select(node_filter) | empty), (. as $in | paths as $p | ($in | getpath($p) | select(node_filter)) | $p);
def _sp_leaf_paths: (select(type != "object" and type != "array" or length == 0) | []), paths(type != "object" and type != "array" or length == 0);
def _sp_sub($re; s; $flags):
   . as $in
   | [match($re; $flags)] as $sp_edits
   | ($sp_edits | _sp_hook_sub_caps(null)) as $sp_caps
   | ( [ range(0; $sp_caps | length) as $sp_i
         | [$sp_caps[$sp_i] | s] as $sp_ins
         | if ($sp_ins | _sp_hook_sub_ok(null)) then $sp_ins
           else ([$in, $sp_edits, $sp_i] | _sp_hook_sub_gap(null)) as $sp_gap
              | [range(0; $sp_ins | length) as $ix | $sp_gap + $sp_ins[$ix]] | empty
           end ]
       | [$in, $sp_edits, .] | _sp_hook_sub_splice(null) | .[] )
      // $in;
.
"#;

/// The [`PRELUDE`], one definition per entry, parsed on its first call (#5858),
/// plus the few one-off expressions the interpreter needs a stable `&Expr` for.
///
/// Parsing all of it takes about 1 ms (Apple M5 Max, release build), a few
/// hundred times a small document's evaluation. Without `std` there is no cache
/// to spread that over, so every `eval` that reaches the interpreter paid it;
/// a program calls a handful of the ~110 definitions, so each parses only the
/// ones it reaches.
pub struct Prelude {
    /// In [`PRELUDE`]'s order. Each is parsed on its own: parsed as one chain
    /// the definitions nest about 150 deep, and the recursive-descent parser
    /// then needs more native stack than a 2 MiB debug thread has (a library
    /// caller's or a `cargo test` thread's).
    defs: Vec<PreludeDef>,
    /// Each definition's index in `defs`, by name and arity.
    index: BTreeMap<(&'static str, usize), usize>,
    /// [`MACHINE_PRELUDE`]'s definitions, which the call machine runs in place of the
    /// [`PRELUDE`] ones of the same name and arity ([`Prelude::machine_find`]).
    machine: Vec<PreludeDef>,
    /// `$__sp_t`: a compound assignment's right-hand value, re-read as the
    /// `$sp_t` argument of `_sp_upd_*`.
    t_var: Expr,
    /// `.[]`: the delegated `Cannot iterate over ...` error.
    iterate: Expr,
}

/// One [`PRELUDE`] definition: its header read without parsing, its `FuncDef`
/// parsed on first use.
struct PreludeDef {
    /// `name(a; $b): body;` or `name: body;`: the definition less its `def `, as
    /// [`prelude_definitions`] cuts it.
    source: &'static str,
    name: &'static str,
    arity: usize,
    parsed: core::cell::OnceCell<Expr>,
    /// What [`Interp::loops_in_place`] remembers on a `Frame::Def`, for a
    /// definition with no parameters.
    tail: Cell<Option<bool>>,
}

impl PreludeDef {
    fn new(source: &'static str) -> Self {
        let header = source;
        let end = header
            .find(['(', ':'])
            .expect("a prelude definition has a body");
        let arity = match header[end..].strip_prefix('(') {
            Some(params) => {
                let params = &params[..params.find(')').expect("a parameter list closes")];
                params.matches(';').count() + 1
            }
            None => 0,
        };
        Self {
            source,
            name: &header[..end],
            arity,
            parsed: core::cell::OnceCell::new(),
            tail: Cell::new(None),
        }
    }

    /// The definition's `FuncDef`, its chain `rest` an identity.
    ///
    /// The first call of a definition parses it wherever the evaluation is, no
    /// longer at the top. One definition's parse is shallow (a unit test parses
    /// every one on a thread of `TRUSTED_PARSE_STACK`), and the native-stack floor
    /// ([`native_stack_exhausted`]) leaves half of the registered stack unspent,
    /// so the parse has room at the floor. It runs with the floor lifted
    /// (#7676): since #7475 the parser refuses at the floor, which here was a
    /// panic, and the call this lookup serves refuses there anyway.
    fn expr(&self) -> &Expr {
        self.parsed.get_or_init(|| self.parse())
    }

    /// The definition's `FuncDef`, parsed; out of line, so a first use costs
    /// [`Self::expr`]'s frame nothing.
    #[cold]
    #[inline(never)]
    fn parse(&self) -> Expr {
        let src = format!("def {} .", self.source);
        let def = with_native_stack_floor_lifted(|| parse(&src))
            .unwrap_or_else(|e| panic!("prelude: {e:?}"));
        mark_loadvn(&def)
    }
}

impl Prelude {
    /// Read the prelude's definitions and parse its one-off expressions. Panics
    /// only if [`PRELUDE`] itself fails to parse, which a unit test pins. A
    /// thread's first path-mode run builds it, which can be at the native-stack
    /// floor, so its parses run with the floor lifted too (#7676).
    pub fn new() -> Self {
        let parse_ok = |src: &str| {
            with_native_stack_floor_lifted(|| parse(src))
                .unwrap_or_else(|e| panic!("prelude: {e:?}"))
        };
        let defs: Vec<PreludeDef> = prelude_definitions(PRELUDE).map(PreludeDef::new).collect();
        let index = defs
            .iter()
            .enumerate()
            .map(|(at, def)| ((def.name, def.arity), at))
            .collect();
        Self {
            defs,
            index,
            machine: prelude_definitions(MACHINE_PRELUDE)
                .map(PreludeDef::new)
                .collect(),
            t_var: parse_ok("$__sp_t"),
            iterate: parse_ok(".[]"),
        }
    }

    /// The definition named `name` taking `arity` parameters. A name is
    /// defined once (a unit test pins it), so the index holds them all.
    fn find(&self, name: &str, arity: usize) -> Option<&PreludeDef> {
        self.index.get(&(name, arity)).map(|&at| &self.defs[at])
    }

    /// The definition the call machine runs for `name/arity`: [`MACHINE_PRELUDE`]'s, or
    /// [`PRELUDE`]'s where that has none.
    fn machine_find(&self, name: &str, arity: usize) -> Option<&PreludeDef> {
        self.machine
            .iter()
            .find(|def| def.name == name && def.arity == arity)
            .or_else(|| self.find(name, arity))
    }
}

/// A prelude text's definitions ([`PRELUDE`], [`MACHINE_PRELUDE`]), one source text each
/// (`name: body;`): every one starts a line with `def `, which is cut, and the text ends before
/// the chain's `.`.
fn prelude_definitions(text: &'static str) -> impl Iterator<Item = &'static str> {
    let text = text
        .trim()
        .strip_suffix('.')
        .expect("the prelude ends with `.`");
    text.split("\ndef ").map(|def| {
        let def = def.trim();
        // Only the first definition keeps its `def `; the rest lost it to the split.
        def.strip_prefix("def ").unwrap_or(def)
    })
}

impl Default for Prelude {
    fn default() -> Self {
        Self::new()
    }
}

/// The interpreter: one per program run.
pub struct Interp<'e> {
    prelude: &'e Prelude,
    prelude_env: Env<'e>,
    /// One `jv` per constant site, as `LOADK` hands out (keyed by the `Expr`'s
    /// address, which is stable: the interpreter never rewrites the program).
    /// A substituted variable (`Expr::TrackedVar`) is one
    /// `jv` too, keyed by its marker, and so is an object constructor's literal key, keyed by its
    /// `ObjectKey`'s address (#7401), which holds no `Expr` inline and so is no
    /// `Expr`'s address. Only an `Expr` that [`constant_value`] can answer is looked up here
    /// ([`Self::constant`]).
    consts: RefCell<BTreeMap<usize, OwnedValue>>,
    /// A path component's key (`Expr::Field`, `Expr::Index`): one `jv` per site too (#7465),
    /// kept apart from [`Self::consts`] so that no reader of a constant by an `Expr`'s address
    /// can take the key of `.[0]` for the value of `.[0]` (#8352).
    site_keys: RefCell<BTreeMap<usize, OwnedValue>>,
    next_label: Cell<u64>,
    /// How many jq-function calls are live: the structural backstop under
    /// the native-stack floor, as `MAX_EVAL_FRAMES` is for the shipped
    /// evaluator.
    depth: Cell<u32>,
    /// The `def` bodies [`Self::pure`] and [`Self::single`] are looking inside right
    /// now, by address, so a definition that reaches itself is seen as it is (#5263).
    def_walk: RefCell<Vec<usize>>,
    /// Whether the objects of this run carry one identity per key (#7401):
    /// only when the program can hand a key out as a value
    /// ([`hands_out_keys`]), since nothing else could ever ask a key's
    /// identity, and the storage costs one allocation per key (#7489). On
    /// until a run decides, so an interpreter nobody configured stays exact.
    key_ids: Cell<bool>,
    /// The mode its operators and builtins follow (#7977 step 10): jq's, unless a call machine
    /// run in yq mode made it ([`Self::in_mode`]). Read at each per-mode helper (the mode
    /// bridge, [`compare_in`] and the rest).
    mode: EvalTag,
    /// The meter of the call-machine run this interpreter evaluates leaves for, if that run has
    /// a memory probe or its source; `None` elsewhere.
    meter: Cell<Option<vm::LeafMeter>>,
    /// The CPU counter's value from which a fold's step or a collector's growth reads the leaf
    /// meter's clock ([`vm::meter_due`], #8381): the last sample's plus a millisecond, `0` before
    /// the first read of a run, and `u64::MAX` with no meter on.
    meter_due: Cell<u64>,
}

/// The capacity, in values, from which a collector's or a leaf buffer's growth is a check point
/// of the leaf meter ([`Interp::meter_growth`], #8381): a smaller vector's growth is not, so a
/// collection of one to four values (`[$i]`, `[.]` in a fold's step) pays nothing, and what it
/// holds is seen by the process's sample at a growth of the vector that holds it. From 8, not
/// 64, since #8395's review: a collector that never reaches 64 values was never metered, so one
/// nested in another (`[range(40) | [range(60) | tostring * 1000000]]`), or one of a few huge
/// values (`[range(60) | tostring * 100000000]`), grew to 3 GB against 512 MiB.
const METER_SLOTS: usize = 8;

/// The bytes of slots a collector's growth adds from which the leaf meter samples the process
/// before it, whatever the clock says, and refuses a growth that would take the process past the
/// limit ([`Interp::meter_growth`], #8381), as the machine refuses an accumulator's growth.
const MIB_OF_SLOTS: usize = 1 << 20;

/// The steps of a `reduce` or `foreach` in a leaf between two reads of the leaf meter's clock
/// (#8381), counted in a local so a step pays an increment and a mask. Each read samples the
/// process once a millisecond has passed, so a fold whose every step allocates much (a 10 MB
/// string appended to its state) passes the limit by at most what 8 steps or a millisecond
/// allocate, where a read every 256 steps, the meter's first form, let it reach 2.4 GB against
/// 512 MiB.
const METER_STEPS: u32 = 8;

/// The steps of a fold in a leaf between two reads of the leaf meter's clock whatever the CPU's
/// counter says (#8381), so a counter that stalls cannot leave a fold unsampled.
const METER_BACKSTOP_STEPS: u32 = 512;

/// Count a step of a fold in a leaf ([`METER_STEPS`], #8381): whether it is one that reads the
/// leaf meter's clock, every [`METER_STEPS`]th once the CPU's counter has passed the meter's
/// deadline ([`vm::meter_due`], an inline compare), and every [`METER_BACKSTOP_STEPS`]th.
#[inline(always)]
fn fold_step(it: &Interp<'_>, steps: &Cell<u32>) -> bool {
    let n = steps.get().wrapping_add(1);
    steps.set(n);
    n % METER_STEPS == 0 && (n % METER_BACKSTOP_STEPS == 0 || vm::meter_due(it))
}

/// How a run ended.
#[derive(Debug)]
pub enum Outcome {
    /// Every output was produced.
    Done,
    /// An uncaught error.
    Error(EvalError),
    /// `halt`/`halt_error` with this exit code.
    Halt(i32),
    /// A construct the interpreter does not implement.
    Unsupported(String),
}

/// A finished run: the outputs produced before it ended, and how it ended.
#[derive(Debug)]
pub struct Run {
    /// Outputs, in order.
    pub outputs: Vec<OwnedValue>,
    /// How the run ended.
    pub outcome: Outcome,
}

/// Parse `filter` and run it on `input`, a parsed input document. `Err` is a
/// compile error: the filter does not parse, or jq would reject it.
///
/// The document's numbers are literals, as a JSON document's materialize
/// (`NumberLiteral`), and it is moved in, so that promoting its scalars copies
/// nothing.
pub fn run(filter: &str, input: OwnedValue) -> Result<Run, String> {
    Ok(run_compiled(&compile(filter)?, input))
}

/// Parse and resolve `filter` once, for [`run_compiled`].
///
/// Resolving runs jq's compile-time checks (an unbound `$x`, an undefined
/// function), which the interpreter alone would only meet if evaluation
/// reached them, and settles each shadowable call (`builtin_fallback`), as
/// the CLI hands the program over.
pub fn compile(filter: &str) -> Result<Expr, String> {
    let mut program = parse(filter).map_err(|e| format!("{e:?}"))?;
    let diagnostics = super::resolve::resolve_all_jq(&mut program);
    if !diagnostics.is_empty() {
        return Err(format!("{diagnostics:?}"));
    }
    Ok(program)
}

/// Run a [`compile`]d program on `input` (see [`run`]), with this thread's
/// parsed prelude.
pub fn run_compiled(program: &Expr, input: OwnedValue) -> Run {
    with_prelude(|prelude| Interp::new(prelude).run(program, input))
}

/// How `succinctly jq` runs a program ([`route`]).
#[derive(Debug, Clone)]
pub(crate) enum Route {
    /// Through this interpreter: the program holds a dynamic path target, or observes jq's label
    /// values; or, with the call machine on ([`set_call_machine`]), the machine takes it, and
    /// `run_program` runs it there instead (#7977).
    Interpreter,
    /// Through the shipped evaluator: every path target is static.
    Shipped,
    /// Not at all: a dynamic path target alongside a construct this
    /// interpreter does not run, which only a succinctly extension spells.
    Refused(EvalError),
}

/// How `succinctly jq` runs `program` (#5223, #5233): through this interpreter
/// when it holds a path target the shipped walkers cannot take natively, and
/// through the shipped evaluator otherwise. With the call machine on
/// ([`set_call_machine`], #7977), a program the machine takes goes to this route too, and runs
/// on the machine.
///
/// A program goes to the interpreter (#5223) when it holds a path target the
/// shipped walkers cannot take natively, and nothing the interpreter declines.
/// A path target is the argument of `path`, `del` or `pick`, or the left side
/// of `=`, `|=`, an arithmetic update-assignment or `//=`. The walkers take a
/// static one natively -- `.k`, `.[n]`, `.[$k]`, `.[i:j]`, `.[]`, `..`, and
/// pipes, commas and `?` of those, and the value filters over them in
/// [`is_static_target`] -- with no register to carry, and exactly; every other
/// target asks where jq's register is, which this interpreter answers by
/// carrying it, and which the shipped evaluator no longer answers at all.
///
/// So a program with a dynamic target that also uses a succinctly extension
/// the interpreter does not run (`key`, `file_index`, `parent`, bare `path`,
/// the cursor-metadata builtins `line`, `at_offset`, ...) is refused, naming
/// it: jq rejects the whole program at compile time anyway.
///
/// A program holding one of the shipped evaluator's own rewrites (`DefCall`,
/// `Shared`, `DeferredVar`), a module call or yq syntax stays on the shipped
/// route, as before #5233: only that evaluator makes the rewrites, when it
/// re-enters a part of a program already routed to it, whose targets were
/// static before a `$x` was substituted or a `def` bound into them.
#[inline]
pub(crate) fn route(program: &Expr) -> Route {
    match pinned_route(program) {
        Some(route) => route,
        None => route_unpinned(program),
    }
}

/// [`route`] for an entry that runs `program` over a value it holds rather than over a document's
/// index (`-s`'s array, a library call over an `OwnedValue`). Since #8611 Decision D2-b the call
/// machine carries built-value positions via `DocVal::Pos` with `doc: None`, so extension programs
/// over owned values run on the call machine just as they do over documents.
pub(crate) fn route_over_value(program: &Expr) -> Route {
    match pinned_route(program) {
        Some(route) => over_value(program, route),
        None => route_walked(program, LabelHints::default(), &mut None, true, true),
    }
}

/// [`route_over_value`] of a route already decided for `program`: for an entry that runs a program
/// the machine was handed over the document and every other over a value (`eval_full`, #8315).
pub(crate) fn over_value(_program: &Expr, route: Route) -> Route {
    route
}

/// The route and compiled call-machine code decided once for a program
/// ([`crate::jq::prepare`], #8322).
///
/// Holds both:
/// - `machine`: the call machine's compiled code when the machine was on at prepare time and took
///   the program;
/// - `fallback`: the route without the call machine, used whenever [`set_call_machine`] is turned
///   off after preparing, and by `eval_lenient` for a program with an effect or a second run
///   (#8332).
#[derive(Clone)]
pub(crate) struct PreparedRoute {
    machine: Option<Rc<vm::Compiled>>,
    fallback: Route,
}

/// Opaque borrowed handle to pre-compiled call-machine code inside a [`PreparedRoute`].
#[derive(Clone, Copy)]
pub(crate) struct PreparedMachine<'a>(&'a Rc<vm::Compiled>);

impl PreparedMachine<'_> {
    /// Whether every output of this program is guaranteed to be an owned value on the shipped
    /// evaluator too (#8643).
    #[inline]
    pub(crate) fn owns_output(&self) -> bool {
        self.0.owns_output()
    }
}

/// How a prepared jq-mode evaluation dispatches a program ([`PreparedRoute`]).
#[derive(Clone, Copy)]
pub(crate) enum PreparedDispatch<'a> {
    /// Run on the call machine with pre-compiled code.
    Machine(PreparedMachine<'a>),
    /// Run on the path-mode interpreter without the call machine.
    Interpreter,
    /// Run on the shipped evaluator.
    Shipped,
    /// Refuse before running (a dynamic path target alongside a succinctly extension).
    Refused(&'a EvalError),
}

impl PreparedRoute {
    /// The compiled call-machine code if this handle compiled one and the machine is still on.
    #[inline]
    fn active_machine(&self) -> Option<&Rc<vm::Compiled>> {
        if vm::switched_on() {
            self.machine.as_ref()
        } else {
            None
        }
    }

    /// How a jq-mode evaluation over a document runs this prepared program.
    #[inline]
    pub(crate) fn dispatch_document(&self) -> PreparedDispatch<'_> {
        if let Some(code) = self.active_machine() {
            return PreparedDispatch::Machine(PreparedMachine(code));
        }
        self.dispatch_fallback()
    }

    /// How a jq-mode evaluation over an already-materialized value runs this prepared program
    /// (`eval_owned_with_file_index`): since #8611 Decision D2-b, extension programs run on the
    /// call machine over owned values too (`Vm<DocVal>` with `doc: None`).
    #[inline]
    pub(crate) fn dispatch_over_value(&self) -> PreparedDispatch<'_> {
        if let Some(code) = self.active_machine() {
            return PreparedDispatch::Machine(PreparedMachine(code));
        }
        self.dispatch_fallback()
    }

    /// How `eval_lenient` runs this prepared program first (#8332): on the call machine where it
    /// took the program, as [`Self::dispatch_document`], unless a run of it has an effect a second
    /// run would repeat (`vm::Compiled::effects`): `eval_lenient` runs a program again on
    /// [`Self::dispatch_fallback`] where the machine answered an owned value its result cannot
    /// carry, so such a program takes that route from the start.
    #[inline]
    pub(crate) fn dispatch_lenient(&self) -> PreparedDispatch<'_> {
        match self.active_machine() {
            Some(code) if !code.effects() => PreparedDispatch::Machine(PreparedMachine(code)),
            _ => self.dispatch_fallback(),
        }
    }

    /// The route without the call machine: a prepared program after [`set_call_machine`] turned
    /// it off, and `eval_lenient`'s second run (#8332).
    #[inline]
    pub(crate) fn dispatch_fallback(&self) -> PreparedDispatch<'_> {
        match &self.fallback {
            Route::Interpreter => PreparedDispatch::Interpreter,
            Route::Shipped => PreparedDispatch::Shipped,
            Route::Refused(e) => PreparedDispatch::Refused(e),
        }
    }

    /// Short description of the prepared route for [`core::fmt::Debug`].
    pub(crate) fn debug_route(&self) -> &'static str {
        if self.machine.is_some() {
            "CallMachine"
        } else {
            match self.fallback {
                Route::Interpreter => "Interpreter",
                Route::Shipped => "Shipped",
                Route::Refused(_) => "Refused",
            }
        }
    }
}

/// Decide `program`'s route and compile its call-machine code once for a [`crate::jq::Prepared`]
/// handle (#8322).
///
/// Unlike [`pin_route`], nothing is stored in a thread-local slot: the returned [`PreparedRoute`]
/// owns its `Rc<vm::Compiled>` and its non-machine fallback route so multiple prepared handles
/// can be evaluated side by side without interfering with one another.
pub(crate) fn prepare_route(program: &Expr) -> PreparedRoute {
    let mut dynamic = false;
    let mut extension = None;
    let mut labels = LabelHints::default();
    let mut wants = vm::Wants::default();
    let shipped_only = any_subexpr(program, &mut |e| {
        dynamic |= is_dynamic_path_target(e);
        wants.note(e);
        labels.note(e);
        match declined_construct(e) {
            Some(Declined::Extension(name)) => {
                extension.get_or_insert(name);
                false
            }
            Some(Declined::ShippedOnly) => true,
            None => false,
        }
    });
    if shipped_only {
        return PreparedRoute {
            machine: None,
            fallback: Route::Shipped,
        };
    }
    let machine = if vm::switched_on() {
        let hints = vm::CompileHints {
            extensions: extension.is_some(),
            dynamic,
            alternatives: wants.chains(),
            labels: labels.label || labels.observes_label_values(program),
        };
        vm::decide_noted(program, wants, hints).map(Rc::new)
    } else {
        None
    };
    let fallback = if !dynamic {
        if extension.is_none() && labels.observes_label_values(program) {
            Route::Interpreter
        } else {
            Route::Shipped
        }
    } else {
        extension
            .map(|name| {
                format!(
                    "{name} is not supported in a program whose path expression does more than navigate"
                )
            })
            .map_or(Route::Interpreter, |message| {
                Route::Refused(EvalError::new(message))
            })
    };
    PreparedRoute { machine, fallback }
}

/// [`route`] decided afresh: the walk a run whose program [`pin_route`] did not
/// pin makes per document.
fn route_unpinned(program: &Expr) -> Route {
    route_walked(program, LabelHints::default(), &mut None, true, false)
}

/// [`route_unpinned`]'s walk, starting from `labels`: a caller that already
/// knows whether the run spells jq's label value ([`SentinelNote`]) says so
/// there, and the walk then reads no name or string for it.
///
/// A program the call machine takes (#7977) leaves its compiled code in
/// `machine`, for [`pin`] to keep for the run. For a caller that pins nothing
/// (`unpinned`), it is handed to that call's run instead ([`JUST_DECIDED`],
/// #8315), so the call compiles the program once. When `over_value` is true
/// ([`route_over_value`], #8643), a non-dynamic extension program declines the
/// machine without compiling or re-walking `program`; a dynamic extension
/// program still compiles so a program the machine takes with `code.paths == false`
/// routes to [`Route::Shipped`] (matching [`over_value`] and
/// [`PreparedRoute::dispatch_over_value`]) rather than [`Route::Refused`].
fn route_walked(
    program: &Expr,
    mut labels: LabelHints,
    machine: &mut Option<Rc<vm::Compiled>>,
    unpinned: bool,
    over_value: bool,
) -> Route {
    // One walk of the program: the entries ask once per document. It ends at
    // the first node the shipped route keeps, whatever else the program holds.
    let mut dynamic = false;
    let mut extension = None;
    // What the machine's rule asks of the program (`vm::Wants`), noted in this
    // walk: one without a `def` or a `?//` chain is declined without a walk
    // of its own, and the rule walks again only for what it holds (#8315).
    if unpinned {
        clear_handed_code();
    }
    let mut wants = vm::Wants::default();
    let shipped_only = any_subexpr(program, &mut |e| {
        dynamic |= is_dynamic_path_target(e);
        wants.note(e);
        labels.note(e);
        match declined_construct(e) {
            Some(Declined::Extension(name)) => {
                extension.get_or_insert(name);
                false
            }
            Some(Declined::ShippedOnly) => true,
            None => false,
        }
    });
    if shipped_only {
        return Route::Shipped;
    }
    // #7977: with the call machine on (`set_call_machine`), a program it takes runs on this
    // route, where `run_program_seeing` hands it to the machine. Off (`set_call_machine(false)`),
    // the machine is never asked, so nothing of it runs. Since #8314 it takes one that reads a
    // succinctly extension too, which then runs over its document read through the index
    // ([`run_program_over`]), and on the shipped route where an entry hands it a value
    // ([`route_over_value`]).
    if vm::switched_on() {
        // `eval_lenient`'s second run, after the machine answered a value its result cannot hold,
        // declines the machine (#8315, #8332), and an over-value run declines a non-dynamic
        // extension program (#8314, #8643) without compiling it. A dynamic extension program still
        // tries the machine: if it compiles (`code.paths == false`), `over_value` routes it to
        // `Route::Shipped` rather than `Route::Refused`.
        if (unpinned && nodes_only()) || (over_value && extension.is_some() && !dynamic) {
            vm::note(CallMachineEvent::Declined);
        } else {
            let hints = vm::CompileHints {
                extensions: extension.is_some(),
                dynamic,
                alternatives: wants.chains(),
                labels: labels.label || labels.observes_label_values(program),
            };
            *machine = vm::decide_noted(program, wants, hints).map(Rc::new);
            if unpinned && !(over_value && extension.is_some()) {
                hand_to_run(program, machine.as_ref());
            }
        }
        if machine.is_some() {
            return if over_value && extension.is_some() {
                Route::Shipped
            } else {
                Route::Interpreter
            };
        }
    }
    if !dynamic {
        // #7719: a program that can observe jq's label values runs here too,
        // where `label` and `break` are jq's; one this interpreter cannot run
        // keeps the shipped route, which models a caught `break` as `null`.
        return if extension.is_none() && labels.observes_label_values(program) {
            Route::Interpreter
        } else {
            Route::Shipped
        };
    }
    extension
        .map(|name| {
            format!(
                "{name} is not supported in a program whose path expression does more than navigate"
            )
        })
        .map_or(Route::Interpreter, |message| {
            Route::Refused(EvalError::new(message))
        })
}

#[cfg(test)]
std::thread_local! {
    /// The calls [`Interp::call_with`] has made on this thread: the tests that a program the call
    /// machine runs never reaches `Interp`'s call path, only its call-free leaves (#7977 step 8).
    static INTERP_CALLS: Cell<u64> = const { Cell::new(0) };
}

#[cfg(feature = "std")]
std::thread_local! {
    /// The route of the program a run evaluates, decided once (#7719).
    ///
    /// The evaluator entries ask [`route`] once per document, and the CLI runs one
    /// program over every document of a run, so it decides the route once when the
    /// program is compiled and pins it here for that program, per thread: a stream
    /// of small records then pays a pointer compare per record instead of a walk of
    /// the program. The pin holds while the [`RoutePin`] lives; a program it does
    /// not name (a library caller, or a part of a program a bridge hands over) is
    /// walked as before. `no_std` has no `thread_local!`, so there nothing is
    /// pinned.
    static PINNED_ROUTE: Cell<(usize, u8)> = const { Cell::new((0, PIN_NONE)) };

    /// The call machine's code for the pinned program, while its pin is [`PIN_MACHINE`]
    /// (#7977): compiled once as the route is pinned, and run on every document of the run.
    static PINNED_MACHINE: RefCell<Option<Rc<vm::Compiled>>> = const { RefCell::new(None) };
}

#[cfg(feature = "std")]
const PIN_NONE: u8 = 0;
#[cfg(feature = "std")]
const PIN_INTERPRETER: u8 = 1;
#[cfg(feature = "std")]
const PIN_SHIPPED: u8 = 2;
/// [`Route::Interpreter`], on the call machine: [`PINNED_MACHINE`] holds the code.
#[cfg(feature = "std")]
const PIN_MACHINE: u8 = 3;
/// A yq-mode program on the call machine ([`pin_yq_route`], #7977 step 10): [`PINNED_MACHINE`]
/// holds its code, compiled in yq mode. Only the yq-mode entries ask for it ([`yq_routed`]); to
/// [`route`], which only jq-mode entries ask, it is the shipped route.
#[cfg(feature = "std")]
const PIN_YQ_MACHINE: u8 = 4;

/// The pinned route of `program`, if [`pin_route`] pinned this program.
#[inline]
fn pinned_route(program: &Expr) -> Option<Route> {
    #[cfg(feature = "std")]
    {
        let (key, code) = PINNED_ROUTE.with(Cell::get);
        if key == program as *const Expr as usize {
            return match code {
                PIN_INTERPRETER | PIN_MACHINE => Some(Route::Interpreter),
                PIN_SHIPPED | PIN_YQ_MACHINE => Some(Route::Shipped),
                _ => None,
            };
        }
        None
    }
    #[cfg(not(feature = "std"))]
    {
        let _ = program;
        None
    }
}

/// Keeps [`pin_route`]'s pin for as long as it lives.
#[must_use = "the route stays pinned only while the pin lives"]
#[derive(Debug)]
pub struct RoutePin(());

impl Drop for RoutePin {
    fn drop(&mut self) {
        #[cfg(feature = "std")]
        {
            PINNED_ROUTE.with(|pin| pin.set((0, PIN_NONE)));
            PINNED_MACHINE.with(|machine| machine.borrow_mut().take());
            LabelNumbers::restart();
        }
    }
}

/// The call machine's code for `program` (#7977), when the machine runs it: the code pinned with
/// its route, or for a program that is not pinned, decided afresh. A pinned program the machine
/// was not given is not decided again.
fn machine_for(program: &Expr) -> Option<Rc<vm::Compiled>> {
    // An entry that declines the machine (`with_nodes_only`) declines it for every program,
    // one the router sent to the interpreter for a dynamic path or a label included (#8315).
    if nodes_only() {
        return None;
    }
    #[cfg(feature = "std")]
    {
        let (key, code) = PINNED_ROUTE.with(Cell::get);
        if key == program as *const Expr as usize {
            return match code {
                PIN_MACHINE | PIN_YQ_MACHINE => {
                    PINNED_MACHINE.with(|machine| machine.borrow().clone())
                }
                _ => None,
            };
        }
    }
    #[cfg(feature = "std")]
    if HANDED.with(|handed| handed.replace(false)) {
        if let Some((key, code)) = JUST_DECIDED.with(|slot| slot.borrow_mut().take()) {
            if key == program as *const Expr as usize {
                return Some(code);
            }
        }
    }
    vm::decide(program).map(Rc::new)
}

#[cfg(test)]
pub(crate) use vm::machine_off_here;

#[cfg(feature = "std")]
std::thread_local! {
    /// The call machine's code for the program [`route`] just decided, unpinned, keyed by its
    /// address, for [`machine_for`] in the same call to take (#8315). An unpinned call (an
    /// in-process caller of the library) has the route decided and then the code asked for, and
    /// the program was compiled for each. Nothing is kept across calls: every unpinned [`route`]
    /// empties the slot first ([`clear_handed_code`]), whatever it then decides and whether the
    /// machine is on, and a run asks [`route`] before [`machine_for`]. So the address can only
    /// name the program of the call that left it, never a later program built where a freed one
    /// was, and [`machine_for`] takes the code out.
    static JUST_DECIDED: RefCell<Option<(usize, Rc<vm::Compiled>)>> = const { RefCell::new(None) };

    /// Whether [`JUST_DECIDED`] holds code: a flag with nothing to drop, so the check every
    /// unpinned [`route`] makes is a load, and only a slot that holds code is touched.
    static HANDED: Cell<bool> = const { Cell::new(false) };
}

/// Leave `code`, decided for `program` by an unpinned [`route`], for that call's [`machine_for`]
/// ([`JUST_DECIDED`]); `None` leaves nothing (the route emptied the slot first).
fn hand_to_run(program: &Expr, code: Option<&Rc<vm::Compiled>>) {
    #[cfg(feature = "std")]
    if let Some(code) = code {
        JUST_DECIDED.with(|slot| {
            *slot.borrow_mut() = Some((program as *const Expr as usize, Rc::clone(code)));
        });
        HANDED.with(|handed| handed.set(true));
    }
    #[cfg(not(feature = "std"))]
    let _ = (program, code);
}

/// Empties [`JUST_DECIDED`] when it drops. Every evaluator entry that asks [`route`] holds one for
/// the call, so code the route left for a run the entry never reached (the document failed to
/// materialize, say) is not held after the call (#8315).
#[must_use = "the slot is emptied when the scope drops"]
pub(crate) struct HandedScope(());

impl Drop for HandedScope {
    #[inline]
    fn drop(&mut self) {
        clear_handed_code();
    }
}

/// A [`HandedScope`] for the call about to ask [`route`].
#[inline]
pub(crate) fn handed_scope() -> HandedScope {
    HandedScope(())
}

/// Whether [`route`] just handed code for `program` to its run ([`JUST_DECIDED`]): the call
/// machine takes it, and the run reads the document through its index wherever the code can
/// (#8315).
pub(crate) fn machine_handed(program: &Expr) -> bool {
    #[cfg(feature = "std")]
    {
        HANDED.with(Cell::get)
            && JUST_DECIDED.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .is_some_and(|(key, _)| *key == program as *const Expr as usize)
            })
    }
    #[cfg(not(feature = "std"))]
    {
        let _ = program;
        false
    }
}

#[cfg(feature = "std")]
std::thread_local! {
    /// Whether the evaluation on this thread answers only values it can borrow from the document
    /// ([`with_nodes_only`]).
    static NODES_ONLY: Cell<bool> = const { Cell::new(false) };
}

/// Whether [`with_nodes_only`] is in force on this thread.
fn nodes_only() -> bool {
    #[cfg(feature = "std")]
    {
        NODES_ONLY.with(Cell::get)
    }
    #[cfg(not(feature = "std"))]
    {
        false
    }
}

/// Run `f` with the call machine declining every program on this thread (#8315): since #8332 only
/// `eval_lenient`'s run on the route without the machine, whose result can only borrow from the
/// document. A run of the machine can answer a node of the document as an owned value (one through
/// a constructor or a variable, every output of a run that reaches a path form the machine runs
/// itself or reads its input as a whole value), which that result would lose, where the shipped
/// route answers it borrowed; the run also keeps the machine from a part of a shipped run that the
/// re-index bridge would hand it ([`shared_value_code`]), as every `eval_lenient` run did from
/// #8315 to #8332.
pub(crate) fn with_nodes_only<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(feature = "std")]
    {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                NODES_ONLY.with(|on| on.set(self.0));
            }
        }
        let _restore = Restore(NODES_ONLY.with(|on| on.replace(true)));
        f()
    }
    #[cfg(not(feature = "std"))]
    f()
}

#[cfg(feature = "std")]
std::thread_local! {
    /// Whether a run of the call machine on this thread copied a node of its document into a value
    /// that can reach an output, since [`copies_nodes`] last cleared it ([`note_copied`]).
    static COPIED: Cell<bool> = const { Cell::new(false) };
}

/// Note that a run of the call machine over a document copied one of its nodes into a value that
/// can reach an output (#8332): it promoted the node to an owned value other than to read it (a
/// comparison, truthiness, arithmetic on two numbers), it materialized the document, a leaf answered
/// a borrowed value or a container it built as an owned one, or a result mixed nodes with owned
/// values and so holds the nodes as owned. Where none of these happened, every output the run
/// answered owned is one the shipped route answers owned too.
#[inline]
pub(crate) fn note_copied() {
    #[cfg(feature = "std")]
    COPIED.with(|c| c.set(true));
}

/// Run `f`, and say whether a run of the call machine inside it copied a node of its document into
/// a value that can reach an output ([`note_copied`], #8332): `eval_lenient` runs a program again
/// without the machine only where one did. Without `std` there is no thread to note it on, and the
/// answer is always `true`, so every such program is run again, as it was before the flag.
pub(crate) fn copies_nodes<R>(f: impl FnOnce() -> R) -> (R, bool) {
    #[cfg(feature = "std")]
    {
        // An enclosing call's note survives this one's, which starts clear, also when `f` unwinds.
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                let outer = self.0;
                COPIED.with(|c| c.set(outer || c.get()));
            }
        }
        let restore = Restore(COPIED.with(|c| c.replace(false)));
        let result = f();
        let copied = COPIED.with(Cell::get);
        drop(restore);
        (result, copied)
    }
    #[cfg(not(feature = "std"))]
    {
        (f(), true)
    }
}

/// Empty [`JUST_DECIDED`] if it holds code, as every unpinned [`route`] does first.
#[inline]
fn clear_handed_code() {
    #[cfg(feature = "std")]
    if HANDED.with(|handed| handed.replace(false)) {
        JUST_DECIDED.with(|slot| slot.borrow_mut().take());
    }
}

/// The names a `?//` chain of `program` binds and reads in one of its own patterns' computed keys
/// (#8213), once each. jq gives those names one slot per chain, which the keys read, so a caller
/// that substitutes a value for `$name` before running the program (the CLI's named arguments)
/// would change what such a key reads; it binds those names with an `as` instead.
#[doc(hidden)]
#[must_use]
pub fn alternation_slot_names(program: &Expr) -> Vec<String> {
    vm::alternation_slot_names(program)
}

/// Turn the call machine (ADR-0032, #7977) on or off for every jq-mode evaluation in this process.
///
/// The machine runs a jq-mode program that holds a recursive `def` (or a `?//` chain whose keys
/// read its own variables) on its own stacks, so the program recurses as deep as jq 1.7.1 lets it
/// and answers as jq does; every other program runs on the evaluators it always ran on. It is on
/// by default, in the library since #8315 as in `succinctly jq` since #7977 step 6.
/// `set_call_machine(false)` turns it off: every program then runs on the shipped evaluators,
/// which recurse on the native stack. They refuse a recursion past the floor a caller armed with
/// [`with_stack_budget`](crate::jq::with_stack_budget) (`f/1 exceeded maximum recursion depth`)
/// where jq answers, and on a thread with no budget armed a deep enough recursion can overflow
/// the thread's stack. `succinctly jq` turned it off for `SUCCINCTLY_CALL_MACHINE=0` until #7977
/// step 11 retired that switch in jq mode; the library reads no environment.
///
/// **Depth floor (#8332).** Off, a recursion holds as many native frames as the shipped
/// evaluators keep live, and since #8332 they no longer run a call to its value before its
/// consumer except where it is an `as` source (`Q($n - 1) as $q1 | ...`). A tree recursion that
/// combines two calls through an operator, `and`, a bare-parameter pipe (`f(n - 1) | f(n - 1)`; the
/// `$n` pipe keeps its depth, as the tail-call loop runs its second call in place), an object or a
/// string interpolation (`t($n - 1) + t($n - 1)`) answers to depth 12 (4,096 leaves) and is
/// refused at 13 in an unoptimised or a release build (15 and 16 at `opt-level=1`), where jq
/// answers 16 and deeper: the floor is native stack bytes, so it moves with the build's frame
/// sizes. ADR-0032's #8332 amendment has the measured floors. The same floor
/// applies where the shipped evaluators run with the machine on: a program that reads one of
/// succinctly's extensions and that the machine declines or gives back, `eval_lenient`'s second
/// run, and the value entry over a value with no node.
///
/// The switch is process-wide and is read at each evaluation, so set it before evaluating rather
/// than while another thread does. The library pins no route, so each call decides it: a program
/// without a `def` is declined in the walk the route already makes, and one the machine runs is
/// compiled once per call, for that call only (#8315).
///
/// **Bounds.** The machine refuses a recursion that outgrows its stacks with the shipped
/// evaluators' wording (`f/0 exceeded maximum recursion depth`). On a thread where the caller
/// registered a stack budget ([`with_stack_budget`](crate::jq::with_stack_budget)), that is the
/// budget's reach, half of it, as the shipped evaluators' native-stack floor is: a server that
/// runs untrusted filters inside `with_stack_budget` keeps its bound. With no budget registered it
/// is 1 GiB of the machine's own state, where the shipped evaluators had only the thread's stack,
/// whose overflow ends the process.
///
/// **Shared subtrees.** With the machine on (the default), a value whose subtrees share storage
/// (such as `reduce range(N) as $i (0; [., 1] | [.[0:2], .[0:1]])`) that reaches the shipped
/// evaluators' JSON re-index bridge is handed to the call machine, which runs over the value as
/// held without spelling it out (#7946). Turning the machine off (`set_call_machine(false)`)
/// routes those values through the shipped evaluators' JSON re-index bridge instead, where binding
/// or reading a value with shared subtrees writes it out as JSON at its spelled-out size — `2^N`
/// for that fold, exponential in sharing depth — before re-indexing it (#8419). This is a
/// trade-off of the library opt-out rather than a reference divergence from jq, since jq has no
/// such switch and the default call-machine route handles such values without spelling them out,
/// as jq 1.7.1 does.
///
/// ```
/// use succinctly::jq::{eval, parse, set_call_machine, JqSemantics, OwnedValue, QueryResult};
/// use succinctly::json::JsonIndex;
///
/// let json = b"null";
/// let index = JsonIndex::build(json);
/// let expr = parse("def f($n): if $n == 0 then 0 else f($n - 1) + 1 end; f(20000)").unwrap();
/// // On (the default): jq's answer, however deep.
/// let answer = eval::<Vec<u64>, JqSemantics>(&expr, index.root(json));
/// assert!(matches!(answer, QueryResult::Owned(OwnedValue::Int(20000))), "{answer:?}");
///
/// // Off: the shipped evaluators, as before #8315.
/// set_call_machine(false);
/// let shallow = parse("def f($n): if $n == 0 then 0 else f($n - 1) + 1 end; f(10)").unwrap();
/// let answer = eval::<Vec<u64>, JqSemantics>(&shallow, index.root(json));
/// assert!(matches!(answer, QueryResult::Owned(OwnedValue::Int(10))), "{answer:?}");
/// ```
pub fn set_call_machine(on: bool) {
    vm::set_switched_on(on);
}

/// Turn the call machine on or off for yq-mode programs (#7977 step 10). Off until a caller turns
/// it on, and then a yq-mode program reaches it only through [`pin_yq_route`]. `succinctly yq`
/// turns it on, unless `SUCCINCTLY_CALL_MACHINE=0`, for a run whose output keeps nothing a YAML
/// document holds beside its values (JSON output, not `-i`): the machine's values are owned, and
/// carry no comment, anchor, alias, tag or style, which the shipped route writes back from the
/// document where its value is the document's node.
#[doc(hidden)]
pub fn set_call_machine_yq(on: bool) {
    vm::set_yq_switched_on(on);
}

/// Decide a yq-mode `program`'s route once and pin it for this thread (#7977 step 10).
///
/// It is the call machine, compiled in yq mode, when the machine is on for yq
/// ([`set_call_machine_yq`]) and takes it, and the shipped route otherwise. The yq-mode entries
/// run a program on the machine only when it is the one pinned here (`yq_routed`): a part of the
/// program the CLI evaluates on its own is not, so a program runs on the machine whole or not at
/// all.
pub fn pin_yq_route(program: &Expr) -> RoutePin {
    let machine = if vm::yq_switched_on() {
        vm::decide_in(program, EvalTag::Yq)
    } else {
        None
    };
    #[cfg(feature = "std")]
    {
        let code = if machine.is_some() {
            PIN_YQ_MACHINE
        } else {
            PIN_SHIPPED
        };
        PINNED_ROUTE.with(|pin| pin.set((program as *const Expr as usize, code)));
        PINNED_MACHINE.with(|pinned| *pinned.borrow_mut() = machine.map(Rc::new));
        LabelNumbers::restart();
    }
    #[cfg(not(feature = "std"))]
    let _ = machine;
    RoutePin(())
}

/// Whether a yq-mode entry runs `program` on the call machine (#7977 step 10): the machine is on
/// for yq and `program` is the one [`pin_yq_route`] pinned to it. One load when it is off.
#[inline]
pub(crate) fn yq_routed(program: &Expr) -> bool {
    #[cfg(feature = "std")]
    {
        vm::yq_switched_on() && {
            let (key, code) = PINNED_ROUTE.with(Cell::get);
            key == program as *const Expr as usize && code == PIN_YQ_MACHINE
        }
    }
    #[cfg(not(feature = "std"))]
    {
        let _ = program;
        false
    }
}

/// Bound the call machine (#8064) by the memory the process holds: `sample` answers the bytes it
/// holds now (`None` when they cannot be read), and a run is refused once they pass `limit`. The
/// first probe installed stays for the process. The library reads no figure of the process
/// itself; `succinctly jq` installs one sampling its resident memory, against a limit computed
/// once from the memory available to it. Without a probe the machine keeps the shipped tail
/// loop's bound on a loop's outputs (`MAX_LOOP_OUTPUTS`), so it is never unbounded; with one, no
/// loop is refused for its outputs.
#[doc(hidden)]
#[cfg(feature = "std")]
pub fn set_call_machine_memory(sample: fn() -> Option<usize>, limit: usize) {
    vm::set_memory_probe(vm::MemoryProbe { sample, limit });
}

/// [`set_call_machine_memory`], made only when a run of the machine first needs a sample: `source`
/// answers the probe's `sample` and `limit` (`None` when the process's memory cannot be read),
/// and is called at most once for the process. Until then the process reads no figure of itself
/// for the machine, and a run keeps the output bound, as without a probe; a run too short to
/// sample never calls it. `succinctly jq` installs its probe this way (#8064).
#[doc(hidden)]
#[cfg(feature = "std")]
pub fn set_call_machine_memory_lazily(source: fn() -> Option<CallMachineProbe>) {
    vm::set_memory_probe_source(source);
}

/// Set the call machine's bound on what the collectors of a path-tracking program hold (#8241):
/// the entries past the 64th of each array a `[...]` collects, of which a run's open collectors may
/// hold 2^26 together unless this sets another number, before it is refused as past its memory
/// limit. For the tests that drive the bound without filling gigabytes; `succinctly jq` sets it
/// from `SUCCINCTLY_DEBUG_CALL_MACHINE_COLLECTED_ENTRIES`.
#[doc(hidden)]
pub fn set_call_machine_collected_entries(entries: usize) {
    vm::set_collected_entries(entries);
}

/// Set the round cap of every loop in the process (#8698): `while`/`until`, the shipped tail loops
/// and the call machine's round and segment caps, which are 2^24 rounds unless this sets a number
/// from 2^17 up. For the CLI tests of those caps, which run their boundaries in seconds at 2^17
/// where 2^24 takes minutes in an unoptimised build; a debug build of `succinctly jq` sets it from
/// `SUCCINCTLY_DEBUG_LOOP_ROUNDS`. A number outside the range is refused, with the range.
#[doc(hidden)]
pub fn set_loop_rounds(rounds: usize) -> Result<(), core::ops::RangeInclusive<usize>> {
    super::eval::set_loop_rounds(rounds)
}

/// A memory probe of the call machine ([`set_call_machine_memory_lazily`]): what reads the bytes
/// the process holds now (`None` when they cannot be read), and the most it may hold.
#[doc(hidden)]
pub type CallMachineProbe = (fn() -> Option<usize>, usize);

/// What [`observe_call_machine`]'s observer is told of (#7977).
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallMachineEvent {
    /// The machine takes a program.
    Taken,
    /// The machine declines a program.
    Declined,
    /// The machine compiled a program, to decide whether it takes it. A run whose route is
    /// pinned compiles once whatever its number of documents (#7977 step 5).
    Compiled,
    /// The machine runs a program it takes over a document read through its index, rather than
    /// materialized, once per such document (#7977 step 9).
    OverDocument,
    /// A run over a document read through its index materialized the document's root, having
    /// read or materialized more of it than its share ([`READ_PERMILLE`]), and reads its nodes as
    /// values from then on (#7977 step 9).
    Switched,
    /// A run about to switch ([`Self::Switched`]) holds this many entries in its embed table: the
    /// subtrees its memo registered, at most 65 since #8360, and any binding's (#8360).
    SwitchEntries(usize),
    /// A yq-mode run gave its document back to the shipped route, having met a node it would
    /// have read as its owned value (#7977 step 10).
    GivenBack,
    /// The re-index bridge ran a part of a shipped-route program on the machine over a value
    /// that shares its parts, rather than write the value out (#7946, [`run_shared_value`]).
    SharedValue,
    /// The re-index bridge's text passed a limit, and the bridge asked whether its value shares
    /// its parts (#7946): once at 256 KiB with a capped walk, and again at 16 MiB for a value the
    /// capped walk could not settle.
    BridgeAsked,
    /// `eval_lenient` runs a program again without the machine, the machine's run having answered
    /// an owned value its result cannot carry after copying a node of the document (#8332).
    LenientRerun,
}

/// While the call machine is on, have `observer` told of each routing decision and each
/// compilation ([`CallMachineEvent`], #7977). `None` removes it. The CLI uses it for
/// `SUCCINCTLY_DEBUG_CALL_MACHINE_LOG`.
#[doc(hidden)]
#[cfg(feature = "std")]
pub fn observe_call_machine(observer: Option<fn(CallMachineEvent)>) {
    vm::set_observer(observer);
}

/// Decide `program`'s route once and pin it for this thread (#7719).
///
/// While the returned [`RoutePin`] lives, the evaluator entries, which ask per
/// document, find the route instead of walking the program again. `program`
/// must stay where it is for that time: the pin names it by address. A refused
/// program is not pinned (the CLI reports [`refusal`] and runs nothing).
pub fn pin_route(program: &Expr) -> RoutePin {
    let mut machine = None;
    let route = route_walked(program, LabelHints::default(), &mut machine, false, false);
    pin(program, &route, machine)
}

/// [`pin_route`] for a program whose named arguments were substituted into it
/// (#7880), or [`refusal`]'s message for a program that is refused: one walk
/// answers both.
///
/// `note` is [`SentinelNote::of`] the program before the substitution, so the
/// walk reads the names and strings of neither the program nor the argument
/// values spliced into it. A `--rawfile` value is one string literal of the
/// substituted program, and reading it for `__jq` cost a pass over the file
/// for each walk of every run.
///
/// Threading `labels.label || labels.observes_label_values(program)` from this
/// walk into `vm::CompileHints::labels` (#8643) is sound for the same reason:
/// `substitute_named_args` replaces `Expr::Var` only with literal data (and
/// `bound` wraps `program` in `Expr::As`), never introducing or removing
/// `Expr::Label`, `Expr::Break`, `Expr::Error`, `Expr::AsPattern`, or any
/// builtin. `route_walked` still tracks all of those on the substituted AST,
/// and without `error` or `label` a substituted data string holding `__jq`
/// cannot observe label numbering (`SentinelNote::of` already scans arguments
/// and `$ENV` whenever the program holds `error`).
pub fn pin_route_noted(program: &Expr, note: SentinelNote) -> Result<RoutePin, String> {
    let labels = LabelHints {
        sentinel: note.0,
        sentinel_noted: true,
        ..LabelHints::default()
    };
    let mut machine = None;
    match route_walked(program, labels, &mut machine, false, false) {
        Route::Refused(error) => Err(error.message),
        route => Ok(pin(program, &route, machine)),
    }
}

/// Pin `route` as `program`'s, for [`pin_route`], with the call machine's code when it takes the
/// program.
fn pin(program: &Expr, route: &Route, machine: Option<Rc<vm::Compiled>>) -> RoutePin {
    #[cfg(feature = "std")]
    {
        let code = match (route, &machine) {
            (Route::Interpreter, Some(_)) => PIN_MACHINE,
            (Route::Interpreter, None) => PIN_INTERPRETER,
            (Route::Shipped, _) => PIN_SHIPPED,
            (Route::Refused(_), _) => PIN_NONE,
        };
        PINNED_ROUTE.with(|pin| pin.set((program as *const Expr as usize, code)));
        PINNED_MACHINE.with(|pinned| *pinned.borrow_mut() = machine);
        LabelNumbers::restart();
    }
    #[cfg(not(feature = "std"))]
    let _ = (program, route, machine);
    RoutePin(())
}

/// Whether a run spells `__jq`, the key of jq's label value, where the program
/// can see it (#7880): what [`pin_route_noted`] takes in place of reading the
/// substituted program for it.
#[derive(Clone, Copy, Debug)]
pub struct SentinelNote(bool);

impl SentinelNote {
    /// The note for `program`, as parsed and before its named arguments are
    /// substituted, run with `arguments` (the values of `--arg`, `--argjson`,
    /// `--slurpfile`, `--rawfile` and of `$ARGS`); `environment` says whether
    /// a name or a value of the process environment holds `__jq`
    /// ([`text_spells_sentinel`]).
    ///
    /// The program's own text is read as [`route`] reads it: `__jq` in a
    /// string, a key or a field name. An argument's value is data, and is read
    /// only when the program holds an `error`, the one way a jq program raises
    /// a value that is not a string: without one, no `__jq` in a value can
    /// reach a label as an error, so a program that only measures or prints a
    /// 10 MB `--rawfile` does not pay a pass over it. With one, a value that
    /// holds `__jq` in a string or a key counts as spelled, as it did while the
    /// walk read the literal the value was substituted as: jq's label stops on
    /// `--argjson v '{"__jq":0}'`'s `error($v)` as on the same object written
    /// in the program. The environment is asked only by a program that holds
    /// an `error` and reads it (`$ENV`, `env`).
    pub fn of<'a, I>(program: &Expr, arguments: I, environment: impl FnOnce() -> bool) -> Self
    where
        I: IntoIterator<Item = &'a OwnedValue>,
    {
        let mut text = LabelHints::default();
        let mut raises = false;
        let mut reads_environment = false;
        let spelled = any_subexpr(program, &mut |e| {
            text.note(e);
            match e {
                Expr::Error(_) => raises = true,
                // `error` written where a `def error` may shadow it.
                Expr::FuncCall { name, .. } => raises |= name == "error",
                Expr::Env
                | Expr::Builtin(
                    Builtin::Env | Builtin::EnvVar(_) | Builtin::EnvObject(_) | Builtin::StrEnv(_),
                ) => reads_environment = true,
                _ => {}
            }
            text.sentinel
        });
        Self(
            spelled
                || (raises
                    && (arguments.into_iter().any(value_spells_sentinel)
                        || (reads_environment && environment()))),
        )
    }
}

/// Whether `text` holds `__jq` (#7880): [`SentinelNote::of`]'s question of one
/// name or value of the environment.
pub fn text_spells_sentinel(text: &[u8]) -> bool {
    text.windows(SENTINEL.len())
        .any(|w| w == SENTINEL.as_bytes())
}

/// Whether `value` holds `__jq` in a string or an object key at any depth
/// (#7880): what [`LabelHints::note`] found in the literal a named argument
/// was substituted as. A loop over a stack of its own, as a value may be
/// nested deeper than the native stack allows.
fn value_spells_sentinel(value: &OwnedValue) -> bool {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            OwnedValue::String(text) => {
                if text.as_str().contains(SENTINEL) {
                    return true;
                }
            }
            OwnedValue::Array(items) => pending.extend(items.iter()),
            OwnedValue::Object(fields) => {
                for (key, field) in fields {
                    if key.contains(SENTINEL) {
                        return true;
                    }
                    pending.push(field);
                }
            }
            _ => {}
        }
    }
    false
}

/// What [`route`]'s one walk notes for [`LabelHints::observes_label_values`].
#[derive(Default)]
struct LabelHints {
    /// The program holds a `label`.
    label: bool,
    /// The program spells `__jq` in a string, a key or a field name.
    sentinel: bool,
    /// `sentinel` was decided before the walk ([`pin_route_noted`]), which
    /// then reads no name or string for it.
    sentinel_noted: bool,
    /// The program holds a `?//` destructuring alternation.
    alternation: bool,
    /// The program raises with `error` a value it computes or reads, which may then be a label
    /// value no text of the run spells (#8271): [`raises_a_computed_value`].
    raises_computed: bool,
    /// The program enters a label jq's `builtin.jq` enters for it (#8271):
    /// [`enters_a_builtin_label`].
    enters_label: bool,
    /// Leave [`Self::raises_into_a_label`] out: the question of a yq program, whose `error` raises
    /// no label value ([`Self::in_mode`]), and the call machine's extension gate, which numbers
    /// labels itself ([`Self::spelled_only`]).
    computed_off: bool,
}

impl LabelHints {
    fn note(&mut self, expr: &Expr) {
        self.raises_computed |= raises_a_computed_value(expr);
        self.enters_label |= enters_a_builtin_label(expr);
        match expr {
            Expr::Label { .. } => self.label = true,
            Expr::AsPattern { patterns, .. } => self.alternation |= patterns.len() > 1,
            _ if self.sentinel_noted => {}
            Expr::Field(name) => self.sentinel |= spells_sentinel(name),
            Expr::Literal(Literal::String(text)) => self.sentinel |= spells_sentinel(text.as_str()),
            Expr::StringInterpolation(parts) => {
                self.sentinel |= parts
                    .iter()
                    .any(|part| matches!(part, StringPart::Literal(text) if spells_sentinel(text)));
            }
            Expr::Object(entries) => {
                self.sentinel |= entries
                    .iter()
                    .any(|entry| matches!(&entry.key, ObjectKey::Literal(k) if spells_sentinel(k)));
            }
            _ => {}
        }
    }

    /// Whether `program` can tell jq's `label`/`break` from the shipped
    /// evaluator's (#7719). jq's `break $x` raises the error `{"__jq": n}`,
    /// `n` the number `GENLABEL` gave the label instance `$x` names when it
    /// was entered (one counter for the run, which the `label`s jq's
    /// `builtin.jq` enters for `first`, `limit`, `isempty`, `_modify` and the
    /// rest also advance), and a `label` stops on any error equal to its own
    /// value. The shipped evaluator unwinds a `break` by name to the innermost
    /// active label of that name and hands a `catch` `null`, which no program
    /// can tell apart unless it
    ///
    /// - spells `__jq` (a hand-made `error({"__jq": 0})`, or a handler that
    ///   reads `.__jq`), or raises with `error` while an argument's value
    ///   holds it ([`SentinelNote`], #7880);
    /// - raises with `error` a value it computes or reads from its input while it
    ///   enters a label, its own or one of `builtin.jq`'s ([`Self::raises_into_a_label`],
    ///   #8271): `{"__jq": 0}` read from the input is then a `break` as much as written;
    /// - catches a `break` in a `try` whose handler reads its input (`catch
    ///   .`, `catch type`, `catch error`, whose re-raise only the label stops);
    /// - nests a label inside another of the same name, so that a `break` the
    ///   outer one binds unwinds through the inner one; or
    /// - passes a `break` as an argument to a definition that holds a label,
    ///   whose own instance (a recursive call's, say) is not the one the
    ///   `break` names; or
    /// - runs a `?//` alternation inside a `while` or `repeat` that feeds a
    ///   builtin jq runs through a label of its own (#7736). `DESTRUCTURE_ALT`
    ///   retries the next alternative on any error raised after it, a `break`
    ///   included, so `limit(3; while(. as [$x] ?// $x | $x; .))` runs the other
    ///   alternative after each of `limit`'s breaks. The shipped evaluator
    ///   retries the same way after its own native `first`/`limit`/... stop
    ///   (#1519), except through the loops of `while` and `repeat`.
    ///
    /// A `?//` in the update of a `|=` (`map_values`, `walk`) is left on the
    /// shipped route although jq retries there too: the shipped evaluator
    /// answers most such updates as jq does, in linear time, where the retry
    /// makes both jq and the interpreter quadratic in the number of paths.
    ///
    /// Each needs a user `label`, `__jq` spelled, or a `?//`, so every other
    /// program pays only [`Self::note`]'s match, and a pinned run
    /// ([`pin_route`]) not even that.
    fn observes_label_values(&self, program: &Expr) -> bool {
        if self.sentinel || self.raises_into_a_label(program) {
            return true;
        }
        if self.alternation && any_subexpr(program, &mut alternation_in_a_broken_loop) {
            return true;
        }
        if !self.label {
            return false;
        }
        let breaks = any_subexpr(program, &mut |e| matches!(e, Expr::Break(_)));
        if !breaks {
            return false;
        }
        let label_in_def = any_subexpr(program, &mut |e| {
            matches!(e, Expr::FuncDef { body, .. }
                if any_subexpr(body, &mut |b| matches!(b, Expr::Label { .. })))
        });
        any_subexpr(program, &mut |e| match e {
            Expr::Try {
                expr,
                catch: Some(handler),
            } => {
                !ignores_input(handler)
                    && any_subexpr(expr, &mut |b| {
                        matches!(b, Expr::Break(_) | Expr::FuncCall { .. })
                    })
            }
            Expr::Label { name, body } => any_subexpr(
                body,
                &mut |b| matches!(b, Expr::Label { name: inner, .. } if inner == name),
            ),
            Expr::FuncCall { args, .. } => {
                label_in_def
                    && args
                        .iter()
                        .any(|arg| any_subexpr(arg, &mut |b| matches!(b, Expr::Break(_))))
            }
            _ => false,
        })
    }
}

impl LabelHints {
    /// Whether the program raises a value it computes or reads with `error` and enters a label
    /// (#8271). jq's label stops on any error equal to its own value, so `{"__jq": 0}` read from
    /// the input, or built from pieces that never spell `__jq`, is the `break` of the label numbered
    /// 0 when such a program raises it: `[label $f | 1, error(.e), 2]` is `[1]` on `{"e":
    /// {"__jq":0}}`. The shipped evaluator does not number its labels, so it raised the object. A
    /// program that raises only a string, a number or an object whose keys it writes cannot raise
    /// a label value it does not spell, nor can one that enters no label be stopped by one.
    ///
    /// Only a raise that can run inside a label's extent counts ([`raises_inside_a_label`]): in
    /// the body of a `label`, in an argument of a builtin that enters one, in a `def`'s body or in
    /// an argument of a call (either may run inside one). `first(.[] | select(.id == 5)) //
    /// error(.)` raises after `first` has returned, where no label is left to stop it.
    fn raises_into_a_label(&self, program: &Expr) -> bool {
        !self.computed_off
            && self.raises_computed
            && (self.label || self.enters_label)
            && raises_inside_a_label(program)
    }

    /// The hints for a program of `mode`, before its walk: [`route`] asks of jq-mode programs only,
    /// the call machine of either.
    fn in_mode(mode: EvalTag) -> Self {
        Self {
            computed_off: mode != EvalTag::Jq,
            ..Self::default()
        }
    }

    /// The hints for the call machine's extension gate (`vm::compile::extension_gates`): only a
    /// spelled `__jq` and the other shapes [`Self::observes_label_values`] reads count, not a
    /// computed raise ([`Self::raises_into_a_label`]). The machine numbers labels as jq does, so a
    /// program that raises a computed value into one runs right there; it is the shipped route,
    /// where an extension program would go instead, that does not.
    #[cfg(test)]
    fn spelled_only() -> Self {
        Self {
            computed_off: true,
            ..Self::default()
        }
    }
}

/// Whether `expr` raises with `error` a value that may be an object with a key the program does
/// not write (#8271): `error` of its input, or of anything but a string, a number, an array or an
/// object whose keys are all written. `error` written where a `def error` may shadow it counts as
/// well, as [`SentinelNote::of`] counts it.
fn raises_a_computed_value(expr: &Expr) -> bool {
    match expr {
        Expr::Error(None) => true,
        Expr::Error(Some(payload)) => may_be_an_unwritten_object(payload),
        Expr::FuncCall { name, args, .. } if name == "error" => {
            args.first().map_or(true, may_be_an_unwritten_object)
        }
        _ => false,
    }
}

/// Whether `payload` may yield an object with a key the program does not write: anything but a
/// literal, a value that is never an object ([`never_an_object`]: a string, a number, an array),
/// or an object whose keys are all literals (a written `__jq` key routes on its own,
/// [`LabelHints::note`]).
fn may_be_an_unwritten_object(payload: &Expr) -> bool {
    match payload {
        Expr::Literal(_) => false,
        Expr::Paren(inner) => may_be_an_unwritten_object(inner),
        Expr::Object(entries) => entries
            .iter()
            .any(|entry| !matches!(entry.key, ObjectKey::Literal(_))),
        _ => !never_an_object(payload),
    }
}

/// Whether every output of `expr` is a string, a number, a boolean or an array, never an object
/// nor `null` (#8271): a literal other than `null`, an interpolated string or a format, an array,
/// a builtin that answers a string or a number or raises (`tostring`, `tojson`, `type`, `length`,
/// `ascii_downcase`, `join`, `trim`, ...), a `+` with such an operand, which answers that
/// operand's kind or raises (`"no id " + $id`, `.key + " is null"`), a pipe whose last stage is
/// one (`.id | tostring`) and an `if` whose branches both are. `ltrimstr`/`rtrimstr` hand a
/// non-string input back unchanged, so they do not count.
fn never_an_object(expr: &Expr) -> bool {
    use Builtin as B;
    match expr {
        Expr::Literal(literal) => !matches!(literal, Literal::Null),
        Expr::StringInterpolation(_) | Expr::Format(_) | Expr::Array(_) => true,
        Expr::Paren(inner) => never_an_object(inner),
        Expr::Pipe(stages) => stages.last().is_some_and(never_an_object),
        Expr::If {
            then_branch,
            else_branch,
            ..
        } => never_an_object(then_branch) && never_an_object(else_branch),
        Expr::Arithmetic {
            op: ArithOp::Add,
            left,
            right,
            ..
        } => never_an_object(left) || never_an_object(right),
        Expr::Builtin(builtin) => matches!(
            builtin,
            B::ToString
                | B::ToJson
                | B::ToNumber
                | B::Type
                | B::Length
                | B::AsciiDowncase
                | B::AsciiUpcase
                | B::Join(_)
                | B::Implode
                | B::Trim
                | B::Ltrim
                | B::Rtrim
        ),
        _ => false,
    }
}

/// Whether `program` raises a value [`raises_a_computed_value`] reads where a label may stop it
/// (#8271): inside a `label`'s body or an argument of a builtin that enters one
/// ([`enters_a_builtin_label`]), directly or through a call to a `def` that may raise
/// ([`DefFacts`]); or in an argument handed to a `def` that may run it inside a label of its own.
/// A raise anywhere else runs where no label is left to stop it: `first(.[] | select(.id == 5)) //
/// error(.)`, or an `assert` helper called after `first` has returned. Asked only of a program
/// that both raises such a value and enters a label, so the walks are paid by those alone.
fn raises_inside_a_label(program: &Expr) -> bool {
    let facts = DefFacts::of(program);
    let raises = |e: &Expr| {
        any_subexpr(e, &mut |inner| {
            raises_a_computed_value(inner)
                || matches!(inner, Expr::FuncCall { name, args, .. } if facts.raises(name, args.len()))
        })
    };
    any_subexpr(program, &mut |e| match e {
        Expr::Label { body, .. } => raises(body),
        Expr::FuncCall { name, args, .. } if name != "error" && !args.is_empty() => {
            facts.may_enter(name, args.len()) && args.iter().any(&raises)
        }
        Expr::DefCall { def, args, .. } if !args.is_empty() => {
            (facts.may_enter(&def.name, args.len()) || enters_somewhere(&def.body))
                && args.iter().any(&raises)
        }
        _ => enters_a_builtin_label(e) && raises(e),
    })
}

/// Whether `expr` enters a label anywhere inside it: its own, or one of `builtin.jq`'s.
fn enters_somewhere(expr: &Expr) -> bool {
    any_subexpr(expr, &mut |e| {
        matches!(e, Expr::Label { .. }) || enters_a_builtin_label(e)
    })
}

/// What [`raises_inside_a_label`] knows of a program's `def`s (#8271), by name and arity (two
/// definitions of one name and arity count together, so a shadowed one only adds): whether a call
/// may raise a value that may be a label value, and whether it may enter a label.
///
/// A `def` may raise when its body raises a computed value other than one of its own parameters,
/// or calls a `def` that may raise, or raises a parameter (`error($m)`, `error(m)`) that some call
/// hands a value that may be an object: `def assert(c; $m): if c then . else error($m) end` called
/// only with a string message never raises a label value. It may enter a label when its body
/// enters one or calls a `def` that may.
struct DefFacts {
    defs: Vec<DefFact>,
}

struct DefFact {
    name: String,
    arity: usize,
    /// The body raises a computed value that is not one of the parameters.
    raises_itself: bool,
    /// The parameters (by position) the body raises.
    raised_params: Vec<usize>,
    /// The body enters a label of its own.
    enters_itself: bool,
    /// The calls the body makes, by name and arity.
    calls: Vec<(String, usize)>,
    /// Whether the definition may raise, and may enter a label (the fixed point).
    raises: bool,
    enters: bool,
}

impl DefFacts {
    fn of(program: &Expr) -> Self {
        let mut defs = Vec::new();
        // For each call by name and arity, which argument positions every call fills with a
        // value that is never an object.
        let mut safe_args: BTreeMap<(String, usize), Vec<bool>> = BTreeMap::new();
        any_subexpr(program, &mut |e| {
            match e {
                Expr::FuncDef {
                    name, params, body, ..
                } => defs.push(DefFact::of(name, params, body)),
                Expr::FuncCall { name, args, .. } if !args.is_empty() => {
                    let safe = safe_args
                        .entry((name.clone(), args.len()))
                        .or_insert_with(|| vec![true; args.len()]);
                    for (slot, arg) in safe.iter_mut().zip(args) {
                        *slot &= never_an_object(arg);
                    }
                }
                _ => {}
            }
            false
        });
        for def in &mut defs {
            let safe = safe_args.get(&(def.name.clone(), def.arity));
            let unsafe_param = def
                .raised_params
                .iter()
                .any(|&i| safe.is_some_and(|safe| !safe[i]));
            def.raises = def.raises_itself || unsafe_param;
            def.enters = def.enters_itself;
        }
        let mut facts = Self { defs };
        loop {
            let mut changed = false;
            for i in 0..facts.defs.len() {
                let (mut raises, mut enters) = (facts.defs[i].raises, facts.defs[i].enters);
                for (name, arity) in &facts.defs[i].calls {
                    raises |= facts.raises(name, *arity);
                    enters |= facts.may_enter_known(name, *arity);
                }
                let def = &mut facts.defs[i];
                if (raises, enters) != (def.raises, def.enters) {
                    (def.raises, def.enters) = (raises, enters);
                    changed = true;
                }
            }
            if !changed {
                return facts;
            }
        }
    }

    /// Whether a call to `name`/`arity` may raise a value that may be a label value.
    fn raises(&self, name: &str, arity: usize) -> bool {
        self.defs
            .iter()
            .any(|d| d.name == name && d.arity == arity && d.raises)
    }

    /// Whether a call to `name`/`arity`, a `def` of the program, may enter a label.
    fn may_enter_known(&self, name: &str, arity: usize) -> bool {
        self.defs
            .iter()
            .any(|d| d.name == name && d.arity == arity && d.enters)
    }

    /// Whether a call to `name`/`arity` may run an argument inside a label: a `def` of the program
    /// that may enter one, or a name the program does not define (taken to, conservatively).
    fn may_enter(&self, name: &str, arity: usize) -> bool {
        let known = self.defs.iter().any(|d| d.name == name && d.arity == arity);
        !known || self.may_enter_known(name, arity)
    }
}

impl DefFact {
    fn of(name: &str, params: &[Param], body: &Expr) -> Self {
        // Every name the body binds again, whatever it binds it to: a `$name` of `as`, of a
        // destructuring pattern or `?//` alternative, of `reduce`/`foreach`, and a nested `def` or
        // its parameter. A raised name among them may not be the parameter, so it counts as the
        // body's own raise (conservative: scope is not followed).
        let mut rebound: Vec<String> = Vec::new();
        any_subexpr(body, &mut |e| {
            match e {
                Expr::As { var, .. } => rebound.push(var.clone()),
                Expr::AsPattern { patterns, .. }
                | Expr::Reduce { patterns, .. }
                | Expr::Foreach { patterns, .. } => {
                    for pattern in patterns {
                        super::eval::collect_pattern_var_names(pattern, &mut rebound);
                    }
                }
                Expr::FuncDef { name, params, .. } => {
                    rebound.push(name.clone());
                    rebound.extend(params.iter().map(|p| p.name().to_string()));
                }
                _ => {}
            }
            false
        });
        let param_of = |payload: Option<&Expr>| -> Option<usize> {
            // `$m` is bound only by a `$m` parameter (a bare `m` binds no `$m`, so a `$m` under
            // `def f(m)` comes from outside the def); `m` names either kind.
            let (named, var) = match payload.map(super::eval::unwrap_paren) {
                Some(Expr::Var(var)) => (var.trim_start_matches('$'), true),
                Some(Expr::FuncCall { name, args, .. }) if args.is_empty() => {
                    (name.as_str(), false)
                }
                _ => return None,
            };
            if rebound.iter().any(|r| r.trim_start_matches('$') == named) {
                return None;
            }
            params
                .iter()
                .position(|p| p.name().trim_start_matches('$') == named && (!var || p.is_dollar()))
        };
        let mut fact = Self {
            name: name.to_string(),
            arity: params.len(),
            raises_itself: false,
            raised_params: Vec::new(),
            enters_itself: false,
            calls: Vec::new(),
            raises: false,
            enters: false,
        };
        any_subexpr(body, &mut |e| {
            if raises_a_computed_value(e) {
                let payload = match e {
                    Expr::Error(payload) => payload.as_deref(),
                    Expr::FuncCall { args, .. } => args.first(),
                    _ => None,
                };
                match param_of(payload) {
                    Some(i) => fact.raised_params.push(i),
                    None => fact.raises_itself = true,
                }
            }
            fact.enters_itself |= matches!(e, Expr::Label { .. }) || enters_a_builtin_label(e);
            if let Expr::FuncCall { name, args, .. } = e {
                if name != "error" {
                    fact.calls.push((name.clone(), args.len()));
                }
            }
            false
        });
        fact
    }
}

/// Whether `expr` enters a label of jq 1.7.1's `builtin.jq` (#8271): `first/1`, `limit/2`,
/// `nth/2`, `isempty`, `any`/`all` at every arity and `IN`, which reach `label` through `first`;
/// `_modify`, so every `|=`, arithmetic update-assignment and `//=`, and `map_values`, `walk`,
/// `from_entries` and `with_entries` (`.//={}`), and `sub`/`gsub` (`+=`). Each advances jq's one
/// label counter and stops on an error equal to its own label value. yq's `any_c`/`all_c` are not
/// here: a yq program raises no label value ([`LabelHints::in_mode`]).
fn enters_a_builtin_label(expr: &Expr) -> bool {
    use Builtin as B;
    match expr {
        Expr::FirstExpr(_)
        | Expr::NthExpr { .. }
        | Expr::Limit { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. } => true,
        Expr::Builtin(builtin) => matches!(
            builtin,
            B::FirstStream(_)
                | B::NthStream(..)
                | B::Limit(..)
                | B::IsEmpty(_)
                | B::Any
                | B::All
                | B::AnyF(_)
                | B::AllF(_)
                | B::AnyCond(..)
                | B::AllCond(..)
                | B::UpperIn(_)
                | B::UpperInSrc(..)
                | B::MapValues(_)
                | B::Walk(_)
                | B::FromEntries
                | B::WithEntries(_)
                | B::Sub(..)
                | B::SubFlags(..)
                | B::Gsub(..)
                | B::GsubFlags(..)
        ),
        _ => false,
    }
}

/// Whether `text` holds `__jq`, the key of jq's label value (#7719): a byte
/// scan, as this runs on every name and string of a program that is not pinned.
fn spells_sentinel(text: &str) -> bool {
    text.len() >= 4 && text_spells_sentinel(text.as_bytes())
}

/// The key of jq's label value, `{"__jq": n}`.
const SENTINEL: &str = "__jq";

/// Whether `expr` is a builtin jq runs through a `label` of its own (`first/1`,
/// `limit`, `nth/2`, `isempty`, `any`/`all`, `IN`, per jq 1.7.1's and 1.8.2's
/// builtin.jq) whose generator holds a `while` or `repeat` with a `?//` inside
/// (#7736): see [`LabelHints::observes_label_values`].
fn alternation_in_a_broken_loop(expr: &Expr) -> bool {
    use Builtin as B;
    let generators: [Option<&Expr>; 2] = match expr {
        Expr::Limit { expr, .. } | Expr::NthExpr { expr, .. } => [Some(expr), None],
        Expr::FirstExpr(g) => [Some(g), None],
        Expr::Builtin(builtin) => match builtin {
            B::IsEmpty(g) | B::AnyF(g) | B::AllF(g) | B::UpperIn(g) | B::NthStream(_, g) => {
                [Some(g), None]
            }
            B::AnyCond(g, c) | B::AllCond(g, c) | B::UpperInSrc(g, c) => [Some(g), Some(c)],
            _ => return false,
        },
        _ => return false,
    };
    generators.into_iter().flatten().any(|g| {
        any_subexpr(g, &mut |e| {
            matches!(e, Expr::While { .. } | Expr::Repeat(_))
                && any_subexpr(
                    e,
                    &mut |a| matches!(a, Expr::AsPattern { patterns, .. } if patterns.len() > 1),
                )
        })
    })
}

/// Whether a `catch` handler answers the same whatever error it is handed: a
/// literal, or `empty`.
fn ignores_input(handler: &Expr) -> bool {
    match handler {
        Expr::Literal(_) | Expr::Builtin(Builtin::Empty) => true,
        Expr::Paren(inner) => ignores_input(inner),
        _ => false,
    }
}

/// Why `succinctly jq` refuses `program`, if it does (#5233).
///
/// A dynamic path target beside an extension builtin the path-mode interpreter
/// does not run is refused: the CLI reports this message once, as a compile
/// error, before any input is read.
pub fn refusal(program: &Expr) -> Option<String> {
    let _handed = handed_scope();
    match route_unpinned(program) {
        Route::Refused(error) => Some(error.message),
        Route::Interpreter | Route::Shipped => None,
    }
}

/// A node the interpreter does not run ([`declined_construct`]).
enum Declined {
    /// A succinctly extension builtin, by its name.
    Extension(&'static str),
    /// A node only the shipped evaluator's own rewrites, a module call or yq
    /// syntax make.
    ShippedOnly,
}

/// Whether the interpreter declines `expr`: a node [`runs`] rejects, or a
/// builtin that reads cursor metadata, which a materialized document does not
/// hold.
fn declined_construct(expr: &Expr) -> Option<Declined> {
    if let Expr::Builtin(builtin) = expr {
        if let Some(name) = cursor_metadata_name(builtin).or_else(|| path_context_name(builtin)) {
            return Some(Declined::Extension(name));
        }
    }
    (!runs(expr)).then_some(Declined::ShippedOnly)
}

/// A cursor-metadata builtin's name ([`super::walk::is_cursor_metadata_builtin`]).
fn cursor_metadata_name(builtin: &Builtin) -> Option<&'static str> {
    use Builtin as B;
    Some(match builtin {
        B::Line => "line",
        B::Column => "column",
        B::DocumentIndex => "document_index",
        B::Anchor => "anchor",
        B::Alias => "alias",
        B::Style => "style",
        B::LineComment => "line_comment",
        B::HeadComment => "head_comment",
        B::FootComment => "foot_comment",
        B::AtOffset(_) => "at_offset",
        B::AtPosition(..) => "at_position",
        _ => return None,
    })
}

/// A path-context builtin's name: one [`unsupported_builtin`] declines
/// because it reads the shipped evaluator's path context.
fn path_context_name(builtin: &Builtin) -> Option<&'static str> {
    use Builtin as B;
    Some(match builtin {
        B::Key => "key",
        B::FileIndex => "file_index",
        B::Filename => "filename",
        B::PathNoArg => "path",
        B::IsKey => "is_key",
        B::Parent | B::ParentN(_) => "parent",
        _ => return None,
    })
}

/// Whether `expr` is a path construct whose target is not static.
fn is_dynamic_path_target(expr: &Expr) -> bool {
    match expr {
        Expr::Builtin(Builtin::Path(target) | Builtin::Del(target) | Builtin::Pick(target)) => {
            !is_static_target(target)
        }
        Expr::Assign { path, .. }
        | Expr::Update { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::AlternativeAssign { path, .. } => !is_static_target(path),
        _ => false,
    }
}

/// A target the shipped walkers resolve natively: navigation only.
fn is_static_target(expr: &Expr) -> bool {
    match expr {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::Builtin(Builtin::Recurse) => true,
        // `recurse(.[]?)` is `..`, which the shipped walker takes 384 levels
        // deep (#3850) where a materialized document stops at 256.
        Expr::Builtin(Builtin::RecurseF(f)) => {
            matches!(&**f, Expr::Optional(inner) if matches!(**inner, Expr::Iterate))
        }
        // jq runs an index key as a subexpression, so a key that only computes
        // a value (`$x`, `$r.name`, `.k`, `$i + 1`) reads no register: jq's
        // identity check at `INDEX` is on the target, which is static here
        // (#4001's walker). A key that could retry, hide one in a call, or
        // hold a dynamic path target of its own stays dynamic (#5243). A NaN
        // key is a component the walker carries as jq does (#5245).
        Expr::IndexExpr { target, key } => is_value_only_key(key) && is_static_target(target),
        Expr::Paren(inner) | Expr::Optional(inner) => is_static_target(inner),
        Expr::Pipe(stages) => stages.iter().all(is_static_target),
        Expr::Comma(items) => items.iter().all(is_static_target),
        // Value-level filters over navigation: none moves the register off the
        // navigated value, so the walkers answer them as jq does, streaming.
        // `try S` and `try S catch empty` are `S?`; `first(S)` is its first
        // path; `S // T` takes the truthy paths of `S`, else `T`'s; and
        // `select(c)` keeps `.` for a condition that cannot reach back into
        // the paths (no `?//` to retry, no function to hide one, no input).
        Expr::Try { expr, catch } => {
            is_static_target(expr)
                && catch
                    .as_deref()
                    .map_or(true, |c| matches!(c, Expr::Builtin(Builtin::Empty)))
        }
        Expr::FirstExpr(inner) | Expr::Builtin(Builtin::FirstStream(inner)) => {
            is_static_target(inner)
        }
        Expr::Alternative(left, right) => is_static_target(left) && is_static_target(right),
        Expr::Builtin(Builtin::Select(cond)) => is_value_only_condition(cond),
        // The jq-defined `select(type == ...)` family: `nulls`, `strings`, `iterables`, ... keep `.`
        // or drop it by its type, with no condition that could reach back into the paths.
        Expr::Builtin(
            Builtin::Nulls
            | Builtin::Booleans
            | Builtin::Numbers
            | Builtin::Strings
            | Builtin::Arrays
            | Builtin::Objects
            | Builtin::Iterables
            | Builtin::Scalars
            | Builtin::Values,
        ) => true,
        _ => false,
    }
}

/// An expression inside a static target that only computes a value: a
/// `select` condition, or an index key (#5243). No `?//` that an error after
/// it could retry into, no function call (whose body could hold one) or label,
/// no input builtin, and no dynamic path target of its own, which would need
/// the register the shipped evaluator does not carry.
fn is_value_only_condition(cond: &Expr) -> bool {
    !search_subexpr(cond, &mut |e| match e {
        Expr::AsPattern { patterns, .. }
        | Expr::Reduce { patterns, .. }
        | Expr::Foreach { patterns, .. }
            if patterns.len() > 1 =>
        {
            Visit::Found
        }
        Expr::FuncCall { .. }
        | Expr::FuncDef { .. }
        | Expr::NamespacedCall { .. }
        | Expr::DefCall { .. }
        | Expr::Shared(_)
        | Expr::Label { .. }
        | Expr::Break(_)
        | Expr::Builtin(Builtin::Input | Builtin::Inputs) => Visit::Found,
        // A nested path construct: `is_static_target` judges its target,
        // keys and conditions included, so the target is not walked again
        // here -- that would judge every nested key once per enclosing level,
        // exponential in the nesting (#5243 review).
        Expr::Builtin(Builtin::Path(target) | Builtin::Del(target) | Builtin::Pick(target)) => {
            if is_static_target(target) {
                Visit::Skip
            } else {
                Visit::Found
            }
        }
        Expr::Assign { path, value }
        | Expr::CompoundAssign { path, value, .. }
        | Expr::AlternativeAssign { path, value }
        | Expr::Update {
            path,
            filter: value,
        } => {
            if is_static_target(path) && is_value_only_condition(value) {
                Visit::Skip
            } else {
                Visit::Found
            }
        }
        _ => Visit::Descend,
    })
}

/// An index key the shipped walker evaluates as jq does (#5243): one that
/// only computes a value ([`is_value_only_condition`]) and reads nothing the
/// interpreter declines. The walker evaluates a key off the cursor, so a
/// cursor-metadata or path-context builtin in it (`.a[line | tostring]`)
/// would read the wrong node; such a program stays dynamic, and is refused.
fn is_value_only_key(key: &Expr) -> bool {
    is_value_only_condition(key) && !any_subexpr(key, &mut |e| declined_construct(e).is_some())
}

/// Whether the interpreter runs this node: not a product of the shipped
/// evaluator's own run (`DefCall`, `Shared`, `DeferredVar`), not yq syntax,
/// and not a builtin it declines ([`unsupported_builtin`]).
fn runs(expr: &Expr) -> bool {
    match expr {
        Expr::DefCall { .. }
        | Expr::Shared(_)
        | Expr::DeferredVar(_)
        | Expr::NamespacedCall { .. }
        | Expr::MetaAssign { .. }
        | Expr::RecursiveDescentWithKeys
        | Expr::ArrayKey(_) => false,
        Expr::Object(entries) => entries
            .iter()
            .all(|entry| !matches!(entry.key, ObjectKey::Bare)),
        Expr::Builtin(builtin) => unsupported_builtin(builtin).is_none(),
        _ => true,
    }
}

/// A value of a call machine run over a document read through its index (#7977 step 9): an owned
/// value (a built-value root), a node of the document by its id ([`DocumentCursor::node_id`]), or
/// a navigated value carrying its parent and step key ([`PosVal`], #8611 Decision D2-b).
///
/// [`DocumentCursor::node_id`]: super::document::DocumentCursor::node_id
#[derive(Clone, Debug)]
pub(crate) enum DocVal {
    Owned(OwnedValue),
    Node(usize),
    Pos(Rc<PosVal>),
}

/// A value reached by one navigation step from [`Self::parent`] via [`Self::key`] (#8611 Decision
/// D2-b): either a descendant navigated from a built value, an absent field/index navigated from a
/// document node, or a slice. Dropping walks any uniquely-held parent chain iteratively so deep
/// navigation never overflows the native stack.
#[derive(Clone, Debug)]
pub(crate) struct PosVal {
    pub(crate) value: OwnedValue,
    pub(crate) parent: DocVal,
    pub(crate) key: OwnedValue,
}

impl Drop for PosVal {
    fn drop(&mut self) {
        let mut parent = core::mem::replace(&mut self.parent, DocVal::Owned(OwnedValue::Null));
        while let DocVal::Pos(rc) = parent {
            match Rc::try_unwrap(rc) {
                Ok(mut inner) => {
                    parent = core::mem::replace(&mut inner.parent, DocVal::Owned(OwnedValue::Null));
                }
                Err(_) => break,
            }
        }
    }
}

/// Which YAML/cursor metadata string a node extension reads (#8611).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NodeMeta {
    Anchor,
    Alias,
    Style,
    LineComment,
    HeadComment,
    FootComment,
}

/// What a node of a document is, as far as the call machine needs to know without reading it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NodeKind {
    Object,
    Array,
    /// Anything else: a string, a number, a boolean or `null`.
    Scalar,
}

/// The document a call machine run reads through its index (#7977 step 9), its cursor type
/// erased, so the machine is compiled once for a run over a document whatever its format. The
/// shipped evaluator implements it over its cursors (`eval_generic::CursorDocument`): every
/// read of a node is that evaluator's own, so a node reads as it reads on the shipped route.
pub(crate) trait DocNodes {
    /// The id of the node the run starts at.
    fn root(&self) -> usize;
    /// How many nodes the root's subtree holds, its own included, if the format can say.
    fn nodes(&self) -> Option<usize>;
    /// Whether the document is known to hold fewer than `least` nodes without counting them
    /// (#8288): an NDJSON record shorter than `least` bytes is.
    fn small(&self, least: usize) -> bool;
    /// Start remembering what the run materializes of the document, so a node read again (or a
    /// node inside one read before) shares the value built first (#8251's review). `lazy`: a run
    /// that never materializes the document (#8314: it reads an extension, which the nodes answer),
    /// which remembers nothing of it and counts no read share, as the shipped route reads it.
    fn begin(&self, lazy: bool);
    /// Whether the run has materialized the document's root, having materialized more of the
    /// document than the document holds: from then on it reads a node as its owned value, shared
    /// with the root's, as the materializing machine reads it.
    fn whole(&self) -> bool;
    /// What `node` is.
    fn kind(&self, node: usize) -> NodeKind;
    /// jq's type-kind bit ([`type_name_bit`]) of `node`, checking malformed scalar tokens as
    /// `type` does and counting the read, without allocating a type-name `String` (#8643).
    fn type_bit(&self, node: usize) -> Result<u8, EvalError>;
    /// The owned value of `node`, as materializing the document builds it (jq mode).
    fn owned(&self, node: usize) -> Result<OwnedValue, EvalError>;
    /// Whether `node` decodes, its error if not: what materializing it would raise, asked without
    /// keeping anything of it.
    fn decodes(&self, node: usize) -> Result<(), EvalError>;
    /// jq's truthiness of `node` (#8288): a container is true; a scalar is decoded as promoting it
    /// decodes, raising what that raises, but nothing of it is kept.
    fn truthy(&self, node: usize) -> Result<bool, EvalError>;
    /// `expr`, a field `.k`, an index `.[n]`, `type` or `length`, read on `node` as the shipped
    /// evaluator reads it in [`Self::eval`], without its streaming entry (#8288): its one output
    /// (a node where it answers a node) or its error. `None` leaves it to [`Self::eval`].
    fn single(&self, expr: &Expr, node: usize) -> Option<Result<DocVal, EvalError>>;
    /// `EACH` over an object node (#8288): the nodes of its values, in the order the shipped `.[]`
    /// hands them out, onto `out`, every member checked first as it checks them, or the error it
    /// raises; the members are counted as read only as [`Self::read_member`] hands them out.
    fn members(&self, node: usize, out: &mut Vec<usize>) -> Result<(), EvalError>;
    /// Count `member`, one [`Self::members`] listed, as read, as it is handed out.
    fn read_member(&self, member: usize);
    /// `expr`, a call-free leaf (or `.[]`, `.k`, `.[n]`), run by the shipped evaluator on `node`:
    /// its outputs pushed onto `out`, nodes where it answers nodes, and the escape that ended it.
    fn eval(&self, expr: &Expr, node: usize, out: &mut Vec<DocVal>) -> Option<Control>;
    /// [`Self::eval`] of a native path builtin (#8296), with nothing it materializes of the
    /// document remembered ([`Self::begin`]): it builds what it reads as the shipped route does,
    /// a tree of its own that `walk` and `tostream` consume as they go, where a tree the run
    /// remembered is shared, and `walk` wrote it out and indexed it again rather than copy it.
    fn eval_alone(&self, expr: &Expr, node: usize, out: &mut Vec<DocVal>) -> Option<Control>;
    /// `EACH` over an array node one element at a time (#8251's review): the node's first
    /// element, when it is an array whose first element the shipped `.[]` hands out without
    /// raising; `None` leaves the node to [`Self::eval`]'s `.[]`, which collects every element.
    fn first_element(&self, node: usize) -> Option<usize>;
    /// The element after `elem` of the array `node`, as the shipped `.[]` steps to it:
    /// `Ok(None)` past the last, or the error it raises at a malformed gap there.
    fn next_element(&self, node: usize, elem: usize) -> Result<Option<usize>, EvalError>;
    /// `paths` / `leaf_paths` over an array node (#8363): the first element `(node_id, kind)`,
    /// checking leading and empty-container gaps (`[,1]`, `[,]`). Does not count reads toward the
    /// root-materialization threshold.
    fn path_array_first(&self, node: usize) -> Result<Option<(usize, NodeKind)>, EvalError>;
    /// `paths` / `leaf_paths` over an array node (#8363): the element after `elem`
    /// `(node_id, kind)`, checking inter-element and trailing gaps (`[1,,2]`, `[1,]`).
    fn path_array_next(
        &self,
        node: usize,
        elem: usize,
    ) -> Result<Option<(usize, NodeKind)>, EvalError>;
    /// `paths` / `leaf_paths` over an object node (#8363): its effective `(key, value_node, kind)`
    /// entries in document order (collapsing duplicate keys in jq mode, checking every member and
    /// `{,}` gap, and sharing keys above containers as `collect_paths_generic` does).
    fn path_object_fields(
        &self,
        node: usize,
        out: &mut Vec<(OwnedValue, usize, NodeKind)>,
    ) -> Result<(), EvalError>;
    /// The materialized root, once the run materialized it ([`Self::whole`]), and the end of what
    /// the run remembers of the document ([`Self::begin`]), so that the run that takes it holds
    /// the only handle to it.
    fn take_root(&self) -> Result<OwnedValue, EvalError>;
    /// A handle on everything the run remembers of the document ([`Self::begin`]), for a caller
    /// that forgets it at the end of the process instead of freeing it with the run (#8289).
    fn remembered(&self) -> Option<OwnedValue> {
        None
    }
    /// `key` of `node`: the member's key or element's index in its parent, or `None` at the root
    /// (#8611 Decision D2-b).
    fn key(&self, node: usize) -> Result<Option<OwnedValue>, EvalError>;
    /// Bare `path` of `node`: the path from the document root (#8611 Decision D2-b).
    fn path(&self, node: usize) -> Result<Vec<OwnedValue>, EvalError>;
    /// `parent` of `node`: its parent's node id, or `None` at the document root (#8611).
    fn parent(&self, node: usize) -> Option<usize>;
    /// `parent(n)` of `node`: the ancestor `n` levels up, or `None` past the root (#8611).
    fn ancestor(&self, node: usize, n: usize) -> Option<usize>;
    /// 1-based line of `node` in the document text (#8611).
    fn line(&self, node: usize) -> i64;
    /// 1-based column of `node` in the document text (#8611).
    fn column(&self, node: usize) -> i64;
    /// `document_index` of `node` (#8611).
    fn document_index(&self, node: usize) -> i64;
    /// YAML metadata string (`anchor`, `style`, `*_comment`) of `node` (#8611).
    fn node_meta(&self, node: usize, kind: NodeMeta) -> Result<String, EvalError>;
    /// `at_offset(offset)` from `node`'s document: the node id at byte `offset` (#8611).
    fn at_offset(&self, node: usize, offset: usize) -> Option<usize>;
    /// `at_position(line; col)` from `node`'s document: the node id at 1-based `(line, col)`
    /// (#8611).
    fn at_position(&self, node: usize, line: usize, col: usize) -> Option<usize>;
}

/// The fewest nodes a document the call machine reads through its index holds (#7977 step 9).
///
/// A leaf over a node runs on the shipped evaluator, which costs more per leaf than `Interp` over
/// an owned value, so a run over a document is faster than materializing it only where it saves
/// more than its leaves cost: on a large document a program reads in part. A small one, an
/// NDJSON record or `-n`'s `null`, costs little to materialize and is materialized, as before.
/// Measured on an Apple M5 Max (instructions retired): `[range(1e6)]` in a leaf over `-n`'s
/// `null` took 21% more on the shipped evaluator.
const DOCUMENT_NODES: usize = 4096;

/// [`DOCUMENT_NODES`], unless a test or a fuzz run set another ([`set_call_machine_document_nodes`]).
static DOCUMENT_NODES_LEAST: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(DOCUMENT_NODES);

/// Have the re-index bridge ask whether its value shares its parts once its text passes `bytes`
/// bytes, where it asks past 16 MiB (#7946): a small value then reaches the shared-value run, for
/// the tests and the fuzz harness. The CLI sets it from `SUCCINCTLY_DEBUG_BRIDGE_TEXT_BUDGET`.
#[doc(hidden)]
pub fn set_bridge_text_budget(bytes: usize) {
    super::eval::set_bridge_text_budget(bytes);
}

/// Have the call machine read a document of `nodes` nodes or more through its index (#7977 step
/// 9), where it reads one of [`DOCUMENT_NODES`] or more: `0` takes every document, so a test or a
/// fuzz run reaches a run over a document with small inputs. The CLI sets it from
/// `SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES`.
#[doc(hidden)]
pub fn set_call_machine_document_nodes(nodes: usize) {
    DOCUMENT_NODES_LEAST.store(nodes, core::sync::atomic::Ordering::Relaxed);
}

/// How much of a document a run over it reads through its index before it materializes the
/// document's root instead, in thousandths of the document's nodes (#7977 step 9, #8251's
/// review): every node read counts, a leaf, an `INDEX` or an `EACH` over a node and each element
/// or member `EACH` hands out. A read through the index costs several times what materializing a
/// node costs, so a program that reads the same part of the document again and again is cheaper
/// materialized; one that reads little stays lazy, and so does one that reads each node a few times
/// and moves on, a walk ([`READS_PER_NODE`], #8299). Past the share, and that many reads for each
/// node reached, the run pays the reads it made and one materialization, as the materializing
/// machine pays the materialization.
///
/// Ski-rental break-even (#8337): materializing a document costs about 550 instructions per node
/// (~4.1G instructions on 70.9 MB `users` of ~7.5M nodes on both Ryzen 9 7950X and Apple M4 Pro),
/// while a marginal index re-read costs roughly 4.2k-8.5k instructions (`C_mat / C_read` ≈ 0.065,
/// about 60-65 per 1,000 nodes). The earlier 2‰ share was chosen before #8299 kept walks on the
/// index; on a 70 MB document it switched after 15k reads (paying full materialization for a 60k-
/// read loop: 1.90-1.92x instructions and 5x RSS), and on 10 MB `users` it switched `limit(3; .[])`
/// in a 3,000-iteration loop (3.18-3.80x). At 60‰, a short loop over a large document stays lazy
/// (1.06-1.08x instructions and 1.01x RSS at 70 MB; 1.22-1.28x on `limit(3; .[])` at 10 MB), while
/// a re-read loop on a 1 MB-class document (~140k nodes, share ~8.4k reads) still switches and
/// keeps its win, and any longer loop switches once lazy spend matches materialization cost.
const READ_PERMILLE: usize = 60;

/// How many reads of the document through its index a run makes for each node it reached, before
/// it counts as one that reads nodes again and again and switches (#8299). A walk reads each node
/// a few times and moves on (`type` twice or three times, then `.[]`), so it never gets here, and
/// stays on the index, which holds a fraction of the memory the materialized document does: a walk
/// of every node of a 12.6 MB `comprehensive` document peaked at 166 MB on the 7950X after the
/// switch and 55 MB before it (#8299). A program that reads the same few nodes again and again
/// (`limit(3; .users[])` in a loop, one member collected 3,000 times) reads far more than this per
/// node it reached, and is cheaper over the owned values.
const READS_PER_NODE: usize = 16;

static READS_PER_NODE_SET: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(READS_PER_NODE);

/// Have a run over a document switch to the materialized one once it has read `n` times as many
/// nodes as it reached ([`READS_PER_NODE`]). The CLI sets it from
/// `SUCCINCTLY_DEBUG_CALL_MACHINE_READS_PER_NODE`, for measurements and tests.
#[doc(hidden)]
pub fn set_call_machine_reads_per_node(n: usize) {
    READS_PER_NODE_SET.store(n, core::sync::atomic::Ordering::Relaxed);
}

/// [`READS_PER_NODE`], unless a measurement set another.
#[inline]
pub(crate) fn reads_per_node() -> usize {
    READS_PER_NODE_SET.load(core::sync::atomic::Ordering::Relaxed)
}

/// [`READ_PERMILLE`], unless a measurement set another ([`set_call_machine_read_permille`]).
static READ_PERMILLE_SET: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(READ_PERMILLE);

/// Have a run over a document materialize its root once it has read `permille` thousandths of
/// the document's nodes through its index ([`READ_PERMILLE`]). The CLI sets it from
/// `SUCCINCTLY_DEBUG_CALL_MACHINE_READ_PERMILLE`, for measurements and tests.
#[doc(hidden)]
pub fn set_call_machine_read_permille(permille: usize) {
    READ_PERMILLE_SET.store(permille, core::sync::atomic::Ordering::Relaxed);
}

/// Note how many entries a run's embed table holds as it switches ([`CallMachineEvent::SwitchEntries`]).
pub(crate) fn note_switch_entries(entries: usize) {
    vm::note(CallMachineEvent::SwitchEntries(entries));
}

/// Note a run's switch to the materialized document ([`CallMachineEvent::Switched`]).
pub(crate) fn note_switched() {
    vm::note(CallMachineEvent::Switched);
}

/// Note `eval_lenient`'s second run ([`CallMachineEvent::LenientRerun`]).
pub(crate) fn note_lenient_rerun() {
    vm::note(CallMachineEvent::LenientRerun);
}

/// The reads a run over a document of `nodes` nodes makes through its index before it
/// materializes the root ([`READ_PERMILLE`]).
///
/// A run whose route is not pinned (an in-process caller's) reads through the index whatever it
/// reads, and never switches to the materialized document (#8315): a switched run answers the
/// document's nodes as owned values, where the library's entries hand a node back borrowed, as the
/// shipped route does. `no_std` pins nothing, so every run there is such a run.
pub(crate) fn read_limit(nodes: usize) -> usize {
    if unpinned_run() {
        return usize::MAX;
    }
    let permille = READ_PERMILLE_SET.load(core::sync::atomic::Ordering::Relaxed);
    nodes.saturating_mul(permille) / 1000
}

#[cfg(feature = "std")]
std::thread_local! {
    /// Whether the run over a document starting on this thread is unpinned ([`read_limit`]), set
    /// by [`run_program_over`] around the document's `begin` ([`UnpinnedRun`]).
    static UNPINNED_RUN: Cell<bool> = const { Cell::new(false) };
}

/// Whether the run over a document starting on this thread is unpinned (an in-process caller's):
/// it reads through the index whatever it reads, and never switches to the materialized document
/// ([`read_limit`], and the document memo's own switch). `no_std` pins nothing, so every run there
/// is unpinned.
pub(crate) fn unpinned_run() -> bool {
    #[cfg(feature = "std")]
    {
        UNPINNED_RUN.with(Cell::get)
    }
    #[cfg(not(feature = "std"))]
    {
        true
    }
}

/// Sets [`UNPINNED_RUN`] for a document's `begin`, and puts it back when it drops, also when
/// `begin` unwinds.
struct UnpinnedRun(#[cfg(feature = "std")] bool);

impl UnpinnedRun {
    fn enter(unpinned: bool) -> Self {
        #[cfg(feature = "std")]
        {
            Self(UNPINNED_RUN.with(|on| on.replace(unpinned)))
        }
        #[cfg(not(feature = "std"))]
        {
            let _ = unpinned;
            Self()
        }
    }
}

impl Drop for UnpinnedRun {
    fn drop(&mut self) {
        #[cfg(feature = "std")]
        UNPINNED_RUN.with(|on| on.set(self.0));
    }
}

/// Run `program` on the document `doc` reads through its index, a program [`route`] gives
/// [`Route::Interpreter`], handing each output to `on_value` until it answers `false`. The escape
/// that ended the run, if any, is the shipped evaluator's `Control`.
///
/// On the call machine, a program that reaches no path form the machine runs, rather than a
/// native leaf (`vm::Compiled::reads_documents`, #8296),
/// runs over a document of [`DOCUMENT_NODES`] nodes or more itself (#7977 step 9): its input is
/// the root node, and nothing of the document is materialized but what an operator, a
/// constructor, a write or an `Interp` leaf reads, a leaf over a node running on the shipped
/// evaluator. Every other program, and every smaller document, has its document materialized, as
/// [`run_program`] takes it.
///
/// A program that reads one of succinctly's extensions (#8314) runs over every document through
/// its index, whatever its size, and never materializes it: a leaf reads the extension from the
/// node it runs over. Where a value would stand at a position the machine does not carry, the run
/// stops and gives the document back ([`HandedBack`]): the caller runs the shipped route over it
/// from the start, skipping the outputs this run already handed on, which are its first ones.
pub(crate) fn run_program_over(
    program: &Expr,
    doc: &dyn DocNodes,
    on_value: &mut dyn FnMut(DocVal) -> bool,
) -> Result<Option<Control>, HandedBack> {
    let machine = if vm::switched_on() {
        machine_for(program)
    } else {
        None
    };
    let pinned = pinned_route(program).is_some();
    run_program_over_inner(program, machine.as_ref(), doc, on_value, pinned)
}

/// [`run_program_over`] for a [`crate::jq::Prepared`] handle (#8322): uses the pre-compiled
/// `machine` (`None` for the path-mode interpreter) with library rules (#8315, #8320):
/// - reads the document through its index at any size and never switches to a materialized root;
/// - starts label numbering at 0 and neither reads nor writes the thread-local label counter.
pub(crate) fn run_prepared_over(
    program: &Expr,
    machine: Option<PreparedMachine<'_>>,
    doc: &dyn DocNodes,
    on_value: &mut dyn FnMut(DocVal) -> bool,
) -> Result<Option<Control>, HandedBack> {
    run_program_over_inner(program, machine.map(|m| m.0), doc, on_value, false)
}

fn run_program_over_inner(
    program: &Expr,
    machine: Option<&Rc<vm::Compiled>>,
    doc: &dyn DocNodes,
    on_value: &mut dyn FnMut(DocVal) -> bool,
    pinned: bool,
) -> Result<Option<Control>, HandedBack> {
    if let Some(machine) = machine.filter(|m| m.extensions()) {
        return run_extensions_over(program, machine, doc, on_value, pinned);
    }
    Ok(run_program_over_with(
        program, machine, doc, on_value, pinned,
    ))
}

/// A call machine run over a document gave it back to the shipped route after handing on this
/// many outputs (#8314, [`run_program_over`]).
#[derive(Debug)]
pub(crate) struct HandedBack(pub(crate) usize);

/// [`run_program_over`] of a program that reads one of succinctly's extensions (#8314).
fn run_extensions_over(
    program: &Expr,
    machine: &Rc<vm::Compiled>,
    doc: &dyn DocNodes,
    on_value: &mut dyn FnMut(DocVal) -> bool,
    pinned: bool,
) -> Result<Option<Control>, HandedBack> {
    vm::note(CallMachineEvent::OverDocument);
    doc.begin(true);
    let mut restart = false;
    let mut emitted = 0usize;
    let control = with_prelude(|prelude| {
        let interp = Interp::new(prelude);
        interp.next_label.set(if pinned {
            LabelNumbers::resume(program)
        } else {
            0
        });
        interp.key_ids.set(machine.hands_out_keys());
        let mut counting = |v: DocVal| {
            emitted += 1;
            on_value(v)
        };
        let result = vm::run_over(&interp, machine, doc, &mut counting, &mut restart);
        if pinned && !restart {
            LabelNumbers::keep(program, interp.next_label.get());
        }
        control_of(result)
    });
    if restart {
        vm::note(CallMachineEvent::GivenBack);
        return Err(HandedBack(emitted));
    }
    Ok(control)
}

/// [`run_program_over`] of a program that reads none of succinctly's extensions, with the
/// machine's code for it, if it takes it, in hand.
fn run_program_over_with(
    program: &Expr,
    machine: Option<&Rc<vm::Compiled>>,
    doc: &dyn DocNodes,
    on_value: &mut dyn FnMut(DocVal) -> bool,
    pinned: bool,
) -> Option<Control> {
    // A run whose route is pinned (the CLI) reads a document of [`DOCUMENT_NODES`] or more through
    // its index; an unpinned or prepared library run reads every document so, so that a node it
    // answers is a node of the document, which the library's entries hand back borrowed, as the
    // shipped route does (#8315, #8322).
    let least = if pinned {
        DOCUMENT_NODES_LEAST.load(core::sync::atomic::Ordering::Relaxed)
    } else {
        0
    };
    // Counted only for a program that would read the document, and only when its length does not
    // already say it is small: each count is a match of the root's parenthesis, paid per NDJSON
    // record before #8288.
    let reads = machine.filter(|m| {
        m.reads_documents()
            && (least == 0 || !doc.small(least) && doc.nodes().is_some_and(|n| n >= least))
    });
    if let Some(machine) = reads {
        // Nothing of the document is the run's to keep, the caller holding its text and index,
        // unless it is run again over the materialized document (below).
        #[cfg(feature = "std")]
        let keep = kept_document::requested();
        vm::note(CallMachineEvent::OverDocument);
        // An unpinned run reads through the index however much it reads ([`read_limit`]): one
        // that switched to the materialized document would answer its nodes as owned values.
        {
            // Whether the route is pinned, not the threshold: a pinned run at
            // `SUCCINCTLY_DEBUG_CALL_MACHINE_DOCUMENT_NODES=0` still switches.
            let _unpinned = UnpinnedRun::enter(!pinned);
            doc.begin(false);
        }
        let mut restart = false;
        let control = with_prelude(|prelude| {
            let interp = Interp::new(prelude);
            interp.next_label.set(if pinned {
                LabelNumbers::resume(program)
            } else {
                0
            });
            // The identities a node promoted to an owned value gets (`Vm::node_owned`): those
            // the document's tree would have had.
            interp.key_ids.set(machine.hands_out_keys());
            let result = vm::run_over(&interp, machine, doc, on_value, &mut restart);
            if pinned && !restart {
                LabelNumbers::keep(program, interp.next_label.get());
            }
            control_of(result)
        });
        if !restart {
            // #8289: what the run remembered of the document is the caller's to forget with the
            // process, where there is one: freed with the run, a collect that read the document
            // through its index and stayed there took it apart for a fifth of its instructions.
            #[cfg(feature = "std")]
            if keep {
                kept_document::leave(doc.remembered());
            }
            return control;
        }
        // The run read past its share of the document before its first output, with no effect:
        // it is run again over the document it materialized, as the materializing machine runs,
        // every node it answers then answered owned.
        note_copied();
        let input = match doc.take_root() {
            Ok(input) => input,
            // patchcov: coverage tolerate-line reason="unreachable: the run restarts only once the root materialized"
            Err(e) => return Some(Control::Error(e)),
        };
        // Handed to the caller to free with the run's other documents, as the materializing
        // machine's document is: freed here it cost a fifth of the run.
        #[cfg(feature = "std")]
        if keep {
            return kept_document::run(
                program,
                Some(machine),
                input,
                &mut |v| on_value(DocVal::Owned(v)),
                pinned,
            );
        }
        return run_program_with(
            program,
            Some(machine),
            input,
            &mut |v| on_value(DocVal::Owned(v)),
            pinned,
        );
    }
    // One that cannot be decoded (a lone surrogate, or nesting past the materializer's 256
    // levels) raises the decode error, as jq rejects that document when it parses it (#5233).
    // Every node this run answers, it answers owned.
    note_copied();
    let input = match doc.owned(doc.root()) {
        Ok(input) => input,
        Err(e) => return Some(Control::Error(e)),
    };
    run_program_with(
        program,
        machine,
        input,
        &mut |v| on_value(DocVal::Owned(v)),
        pinned,
    )
}

/// A yq-mode run of the call machine gave its document back to the shipped route ([`run_yq_over`]).
#[derive(Debug)]
pub(crate) struct GivenBack;

/// The outputs a yq-mode run of the call machine holds for its document before it gives the
/// document back to the shipped route ([`run_yq_over`], #7977 step 10).
///
/// The run holds every output until it ends, so that a hand-back shows nothing. The shipped route
/// holds a document's outputs too (yq answers it all or nothing), so the run's outputs are what it
/// would hold; the cap bounds what the run holds besides them, its buffer's slots and the leaf
/// outputs it has not handed on, to what this many outputs take, and bounds the work a hand-back
/// wastes for a document with more outputs.
pub(crate) const YQ_HELD_OUTPUTS: usize = 1 << 16;

/// Run a yq-mode `program` pinned to the call machine ([`pin_yq_route`], #7977 step 10) over
/// `doc`, read through its index: `Ok` with the escape that ended the run, or [`GivenBack`] when
/// the machine gave the document back to the shipped route, having met a node it would have
/// turned into an owned value (`Code::keeps_nodes`). The caller holds the outputs until the run
/// ends, so a run given back has shown nothing, and runs the document on the shipped route instead.
pub(crate) fn run_yq_over(
    program: &Expr,
    doc: &dyn DocNodes,
    on_value: &mut dyn FnMut(DocVal) -> bool,
) -> Result<Option<Control>, GivenBack> {
    let machine = machine_for(program).ok_or(GivenBack)?;
    vm::note(CallMachineEvent::OverDocument);
    doc.begin(false);
    let mut restart = false;
    let mut held = 0usize;
    let control = with_prelude(|prelude| {
        let interp = Interp::in_mode(prelude, machine.mode());
        interp.key_ids.set(machine.hands_out_keys());
        let mut hold = |v: DocVal| {
            held += 1;
            held <= YQ_HELD_OUTPUTS && on_value(v)
        };
        control_of(vm::run_over(
            &interp,
            &machine,
            doc,
            &mut hold,
            &mut restart,
        ))
    });
    if restart || held > YQ_HELD_OUTPUTS {
        vm::note(CallMachineEvent::GivenBack);
        return Err(GivenBack);
    }
    Ok(control)
}

/// The escape a run of the interpreter or the machine ended with, as the shipped evaluator's
/// `Control`.
fn control_of(result: R) -> Option<Control> {
    match result {
        Ok(()) | Err(Raise::Stop) => None,
        Err(raise) => match Interp::outcome(raise) {
            Outcome::Done => None, // patchcov: coverage tolerate-line reason="unreachable: an error outcome is never Done"
            Outcome::Error(e) => Some(Control::Error(e)),
            Outcome::Halt(code) => Some(Control::Halt(code)),
            // patchcov: coverage tolerate reason="unreachable: route refuses every program holding a construct the interpreter does not run"
            Outcome::Unsupported(what) => Some(Control::Error(EvalError::new(format!(
                "internal error: the path-mode interpreter cannot run {what}"
            )))),
            // patchcov: coverage end
        },
    }
}

/// Run `program` on `input` (a document, materialized for this run), handing
/// each output to `on_value` until it answers `false`. The escape that ended
/// the run, if any, is the shipped evaluator's `Control`.
pub(crate) fn run_program(
    program: &Expr,
    input: OwnedValue,
    on_value: &mut dyn FnMut(OwnedValue) -> bool,
) -> Option<Control> {
    let machine = if vm::switched_on() {
        machine_for(program)
    } else {
        None
    };
    let pinned = pinned_route(program).is_some();
    run_program_with(program, machine.as_ref(), input, on_value, pinned)
}

/// [`run_program`] for a [`crate::jq::Prepared`] handle (#8322): uses the pre-compiled `machine`
/// (`None` for the path-mode interpreter) with library label numbering (starts at 0, #8320).
pub(crate) fn run_prepared_program(
    program: &Expr,
    machine: Option<PreparedMachine<'_>>,
    input: OwnedValue,
    on_value: &mut dyn FnMut(OwnedValue) -> bool,
) -> Option<Control> {
    run_program_with(program, machine.map(|m| m.0), input, on_value, false)
}

/// The call machine's code for `program`, a part of a shipped-route program, to run over a value
/// the re-index bridge would otherwise write out as text (#7946): `None` where that run could
/// answer otherwise than the bridge.
///
/// The bridge writes its value out and indexes it, which is linear in the text: for a value whose
/// parts are shared (`reduce range(28) as $i (0; [., .])`) that is the size of the value with
/// every shared part written again at each place it stands, exponential in the depth, where jq
/// holds each part once. The machine runs a program over the value as it is held. It is asked
/// only for a program it runs on its own, as the router would hand it one:
///
/// - none of the shipped evaluator's non-value rewrites (`DeferredVar`, `Shared`, `DefCall`),
///   nor anything else the interpreter declines ([`declined_construct`]): those name definitions or
///   live state of the enclosing program, which the machine does not see; `TrackedVar` carries its
///   own `OwnedValue`, which `compile_for_value` compiles directly to `Insn::Const` without
///   promoting identities (#8391);
/// - every function and `$variable` it calls is defined in it or is jq's ([`resolve_all`]):
///   one an enclosing program defines, or a named argument, is not seen either (`resolve_all`, not
///   `resolve_all_jq`, so an outer `break` in `main` cannot hide an outer `break` or unresolved
///   name inside a local `def`, #8533);
/// - `input`/`inputs` read the same thread-local queue as the shipped route (`Insn::Input` /
///   `Insn::Inputs`, #8533);
/// - `label`/`break` are allowed (including breaks to enclosing outer labels outside the stage,
///   which are pre-bound in `main`'s first slots and mapped back to `Control::Break(name)` on
///   escape, #8533) as long as nothing can observe jq's label numbering
///   ([`LabelHints::observes_label_values`]), which counts from the start of the whole program,
///   and no inner label shadows an enclosing outer label;
/// - code that never asks a value's identity and reads no succinctly extension: a run that can
///   would promote the value's identities first ([`Interp::prepare`]), which copies every shared
///   part and so costs what the bridge does.
///
/// And not from inside such a run: a part of it the shipped evaluator answers re-enters the bridge,
/// which then writes its value out as before.
///
/// [`resolve_all`]: super::resolve::resolve_all
pub(crate) fn shared_value_code(program: &Expr) -> Option<SharedValueCode> {
    #[cfg(feature = "std")]
    {
        if IN_SHARED_VALUE_RUN.with(Cell::get) || !vm::switched_on() || nodes_only() {
            return None;
        }
        let mut labels = LabelHints::default();
        let foreign = any_subexpr(program, &mut |e| {
            labels.note(e);
            declined_construct(e).is_some()
        });
        if foreign {
            return None;
        }
        let mut outer_labels: Vec<String> = Vec::new();
        for err in super::resolve::resolve_all(&mut program.clone()) {
            match err {
                super::resolve::ResolveError::Break(u) => {
                    if !outer_labels.contains(&u.name) {
                        outer_labels.push(u.name);
                    }
                }
                _ => return None,
            }
        }
        if !outer_labels.is_empty() {
            labels.label = true;
            if labels.raises_computed
                || any_subexpr(
                    program,
                    &mut |e| matches!(e, Expr::Label { name, .. } if outer_labels.contains(name)),
                )
            {
                return None;
            }
        }
        if labels.observes_label_values(program) {
            return None;
        }
        let code = vm::compile_for_value(program, &outer_labels)?;
        (!code.identities() && !code.extensions()).then_some(SharedValueCode { code, outer_labels })
    }
    #[cfg(not(feature = "std"))]
    {
        let _ = program;
        None
    }
}

/// Whether the re-index bridge may ask whether its value shares its parts, noting that it asked
/// ([`CallMachineEvent::BridgeAsked`]) when it may: only while the machine is on, since only the
/// machine runs a shared value. With it off the bridge writes as before, without the walk, and
/// a shipped-evaluators-only run sees no machine event.
pub(crate) fn bridge_may_ask() -> bool {
    if !vm::switched_on() {
        return false;
    }
    vm::note(CallMachineEvent::BridgeAsked);
    true
}

/// [`shared_value_code`]'s answer: code [`run_shared_value`] runs, together with the names of any
/// enclosing outer labels (`0..outer_labels.len()`) pre-bound in `main`'s first slots (#8533).
pub(crate) struct SharedValueCode {
    code: vm::Compiled,
    outer_labels: Vec<String>,
}

#[cfg(feature = "std")]
std::thread_local! {
    /// A [`run_shared_value`] is running on this thread.
    static IN_SHARED_VALUE_RUN: Cell<bool> = const { Cell::new(false) };
}

/// Run `code` ([`shared_value_code`] of `program`) on the value `input` as it is held, handing
/// each output to `on_value` until it answers `false`. The escape that ended the run, if any, is
/// the shipped evaluator's `Control`.
pub(crate) fn run_shared_value(
    code: &SharedValueCode,
    input: OwnedValue,
    on_value: &mut dyn FnMut(OwnedValue) -> bool,
) -> Option<Control> {
    #[cfg(feature = "std")]
    struct Running(bool);
    #[cfg(feature = "std")]
    impl Drop for Running {
        fn drop(&mut self) {
            IN_SHARED_VALUE_RUN.with(|running| running.set(self.0));
        }
    }
    #[cfg(feature = "std")]
    let _running = Running(IN_SHARED_VALUE_RUN.with(|running| running.replace(true)));
    vm::note(CallMachineEvent::SharedValue);
    with_prelude(|prelude| {
        let interp = Interp::in_mode(prelude, EvalTag::Jq);
        // Reserve ids `0..outer_labels.len()` for enclosing labels outside this stage (#8533), so
        // inner `label`s never collide with them and an escaping `Raise::Break(id)` maps back to
        // `Control::Break(name)`.
        interp.next_label.set(code.outer_labels.len() as u64);
        // The code asks no identity, so the value keeps the storage it is held with, as a routed
        // run's document does (`run_program_seeing`).
        interp.key_ids.set(code.code.hands_out_keys());
        match vm::run(&interp, &code.code, input, on_value) {
            Err(Raise::Break(id)) if (id as usize) < code.outer_labels.len() => {
                Some(Control::Break(code.outer_labels[id as usize].clone()))
            }
            other => control_of(other),
        }
    })
}

/// [`run_program`] with the machine's code for `program`, if it takes it, already in hand.
fn run_program_with(
    program: &Expr,
    machine: Option<&Rc<vm::Compiled>>,
    input: OwnedValue,
    on_value: &mut dyn FnMut(OwnedValue) -> bool,
    pinned: bool,
) -> Option<Control> {
    #[cfg(feature = "std")]
    if kept_document::requested() {
        return kept_document::run(program, machine, input, on_value, pinned);
    }
    run_program_seeing(program, machine, input, on_value, |_| {}, pinned)
}

/// [`run_program`], showing `see` the document once its identities are promoted, before the
/// program runs on it.
#[inline(always)]
fn run_program_seeing(
    program: &Expr,
    machine: Option<&Rc<vm::Compiled>>,
    input: OwnedValue,
    on_value: &mut dyn FnMut(OwnedValue) -> bool,
    see: impl FnOnce(&OwnedValue),
    pinned: bool,
) -> Option<Control> {
    with_prelude(|prelude| {
        // The run's `Interp` takes the mode the code was compiled in (#7977 step 10).
        let mode = machine.map_or(EvalTag::Jq, |machine| machine.mode());
        let interp = Interp::in_mode(prelude, mode);
        interp.next_label.set(if pinned {
            LabelNumbers::resume(program)
        } else {
            0
        });
        let mut input = input;
        // The call machine's code knows the answer of `prepare`'s walk of the program, so a
        // document of a routed run does not walk it again (#7977 step 5). Code that never asks
        // a value's identity (it tracks no path, and none of its leaves does) leaves its
        // document with the storage it was read with (#8248): promoting it costs an allocation
        // per string, and per key where keys are handed out, which on `walk` was a large part
        // of the run.
        match machine {
            Some(machine) if machine.identities() => {
                interp.prepare_keys(machine.hands_out_keys(), &mut input);
            }
            Some(machine) => interp.key_ids.set(machine.hands_out_keys()),
            None => interp.prepare(program, &mut input),
        }
        see(&input);
        let result = if let Some(machine) = machine {
            vm::run(&interp, machine, input, on_value)
        } else {
            interp.eval(program, &Env::default(), input, Reg::top(), &mut |v, _| {
                if on_value(v) {
                    Ok(())
                } else {
                    Err(Raise::Stop)
                }
            })
        };
        if pinned {
            LabelNumbers::keep(program, interp.next_label.get());
        }
        control_of(result)
    })
}

/// A handle on the document of a [`run_program`] run, for a caller whose process ends with
/// the run to forget instead of freeing (#7697).
///
/// The interpreter's document is a tree materialized for the run, millions of small blocks for
/// a large file (each string and number of it has its own, see
/// [`OwnedValue::promote_identities`]), and the run frees them wherever the program lets go of
/// them: `.data` frees every other member of the document as it reads that one, at the start
/// of `[path(.data[] | .name // empty)]`. Taking that tree apart was more than a fifth of such
/// a run's instructions (cachegrind, AMD Ryzen 9 7950X, a 10 MB and a 100 MB document), and on
/// glibc the frees put the small blocks in its fast bins, which the first free that joins
/// larger blocks past 64 KiB (or the first large `malloc`) then sweeps whole
/// (`malloc_consolidate`), a pointer chase through every one of them. A run that keeps a
/// handle frees none of it, and a caller that forgets the handle at the end of the process
/// never takes the tree apart.
///
/// The handle does not change what the program sees: a write through a container it shares
/// copies the container where a write to one the run owned alone would have written it in
/// place, and in either case the result is a value no other handle of the run holds, as jq's
/// would be. What it costs is memory the program no longer reads, held to the end. That is
/// why the CLI asks for it only for a program that cannot walk its document with `..`
/// ([`walks_recursively`]): `[path(.. | strings)]` frees each node as the walk passes it, and
/// the memory goes to the paths it collects: a handle on the whole tree raised that run's peak
/// memory by 12% on an AMD Ryzen 9 7950X and 15% on an Apple M4 Pro at 100 MB.
#[cfg(feature = "std")]
pub(crate) mod kept_document {
    use super::OwnedValue;
    use core::cell::{Cell, RefCell};

    std::thread_local! {
        static REQUESTED: Cell<bool> = const { Cell::new(false) };
        static LEFT: RefCell<Option<OwnedValue>> = const { RefCell::new(None) };
    }

    /// Ask the next [`run_program`](super::run_program) on this thread to keep a handle on
    /// its document, for [`take`].
    pub(crate) fn keep_next() {
        REQUESTED.with(|requested| requested.set(true));
    }

    /// The handle the last run asked to keep left, if it ran; the request is withdrawn
    /// either way.
    pub(crate) fn take() -> Option<OwnedValue> {
        REQUESTED.with(|requested| requested.set(false));
        LEFT.with(|left| left.borrow_mut().take())
    }

    /// Leave `handle` for [`take`], unless the run already left one.
    pub(super) fn leave(handle: Option<OwnedValue>) {
        LEFT.with(|left| {
            let mut left = left.borrow_mut();
            if left.is_none() {
                *left = handle;
            }
        });
    }

    /// Whether this run keeps a handle (the request is used up).
    #[inline]
    pub(super) fn requested() -> bool {
        REQUESTED.with(|requested| requested.replace(false))
    }

    /// [`run_program`](super::run_program) keeping a handle on the document, taken after its
    /// identities are promoted (which writes the tree in place), and left for [`take`]. Out of
    /// line, so that a run that keeps nothing runs the code it ran before.
    #[cold]
    #[inline(never)]
    pub(super) fn run(
        program: &super::Expr,
        machine: Option<&super::Rc<super::vm::Compiled>>,
        input: OwnedValue,
        on_value: &mut dyn FnMut(OwnedValue) -> bool,
        pinned: bool,
    ) -> Option<super::Control> {
        let mut kept = None;
        let control = super::run_program_seeing(
            program,
            machine,
            input,
            on_value,
            |document| {
                kept = Some(document.clone());
            },
            pinned,
        );
        LEFT.with(|left| *left.borrow_mut() = kept);
        control
    }
}

/// jq's label counter across the documents of one run (#7719).
///
/// `GENLABEL` numbers label instances from one counter in `jq_state`, which jq
/// creates once per run, so the `n` of `{"__jq": n}` keeps counting from one
/// input to the next (`[label $f | try break $f catch .]` over `1 2 3` is
/// `[{"__jq":0}]`, `[{"__jq":1}]`, `[{"__jq":2}]` in jq 1.7.1 and 1.8.2).
/// [`run_program`] runs each document on a fresh [`Interp`], so the count it
/// reached is kept here, per thread, for the next document of the same run.
///
/// A run that spans calls is one whose program is pinned ([`pin_route`], the CLI's): the pin
/// holds the program in place for the run and ends with it, and the count starts at 0 as the
/// pin is made and is dropped with it. An unpinned call (an in-process caller of the library's
/// entries) is a run of its own, as `jq` run once over one input is, so it starts at 0 and
/// keeps nothing: the count never goes on from an earlier call of the same [`Expr`], nor from
/// an earlier program that stood at the same address (#8320). `no_std` has no `thread_local!`
/// and pins nothing, so there every document starts at 0.
struct LabelNumbers;

#[cfg(feature = "std")]
std::thread_local! {
    /// The next label number of the pinned program's run, valid while [`PINNED_ROUTE`] names it.
    static LABEL_NUMBERS: Cell<u64> = const { Cell::new(0) };
}

impl LabelNumbers {
    /// Where `program`'s next document starts counting.
    #[inline]
    fn resume(program: &Expr) -> u64 {
        #[cfg(feature = "std")]
        {
            if pinned_route(program).is_some() {
                return LABEL_NUMBERS.with(Cell::get);
            }
            0
        }
        #[cfg(not(feature = "std"))]
        {
            let _ = program;
            0
        }
    }

    /// Record where `program`'s document left the count, if `program`'s run spans documents.
    #[inline]
    fn keep(program: &Expr, next: u64) {
        #[cfg(feature = "std")]
        if pinned_route(program).is_some() {
            LABEL_NUMBERS.with(|cell| cell.set(next));
        }
        #[cfg(not(feature = "std"))]
        let _ = (program, next);
    }

    /// Start a run's count: as a program is pinned, and as its pin is dropped.
    #[cfg(feature = "std")]
    fn restart() {
        LABEL_NUMBERS.with(|cell| cell.set(0));
    }
}

/// Run `f` with this thread's parsed [`PRELUDE`]: parsed once per thread
/// under `std`, so a stream of inputs does not reparse it per document.
fn with_prelude<R>(f: impl FnOnce(&Prelude) -> R) -> R {
    // Parsed once per thread and freed with it. `with` hands out a shared
    // borrow, so a delegated builtin that re-enters the interpreter on the same
    // thread borrows the same prelude.
    //
    // `test` too: the lib's unit tests link `std` even without the feature
    // (`cfg_attr(not(test), no_std)`), and reparsing per program made the
    // #3856 sweeps 10x slower there, the tail of the `no-std` CI legs (#5845).
    #[cfg(any(feature = "std", test))]
    {
        std::thread_local! {
            static PRELUDE_PARSED: Prelude = Prelude::new();
        }
        PRELUDE_PARSED.with(|prelude| f(prelude))
    }
    #[cfg(not(any(feature = "std", test)))]
    {
        f(&Prelude::new())
    }
}

impl<'e> Interp<'e> {
    /// An interpreter over `prelude`'s definitions.
    pub fn new(prelude: &'e Prelude) -> Self {
        Self::in_mode(prelude, EvalTag::Jq)
    }

    /// An interpreter over `prelude`'s definitions whose operators and builtins follow `mode`
    /// (#7977 step 10).
    fn in_mode(prelude: &'e Prelude, mode: EvalTag) -> Self {
        let env = Env::push(Frame::Prelude {
            prelude,
            parent: Env::default(),
        });
        Self {
            prelude,
            prelude_env: env,
            consts: RefCell::new(BTreeMap::new()),
            site_keys: RefCell::new(BTreeMap::new()),
            next_label: Cell::new(0),
            depth: Cell::new(0),
            def_walk: RefCell::new(Vec::new()),
            key_ids: Cell::new(true),
            mode,
            meter: Cell::new(None),
            meter_due: Cell::new(u64::MAX),
        }
    }

    /// The leaf meter's check point for a collector or a leaf's buffer that is full at `cap`
    /// values, [`METER_SLOTS`] or more, and about to double ([`vm::LeafMeter`], #8381). A growth
    /// that adds 1 MiB of slots or more samples the process ([`vm::meter_growth_sample`]) and is
    /// refused if the process and the new slots pass the limit; a smaller one samples it once the
    /// CPU's counter has passed the meter's deadline, a millisecond past the last sample
    /// ([`vm::meter_due`]), whatever its slots weigh, so the strings or containers the values
    /// hold are seen too. A push that does not grow the vector costs nothing, where a check at
    /// every push cost `[range(3e6)]` in a leaf 7-8% more instructions; what the values hold is
    /// seen at a growth, so a collector takes at most as many values again as it held at its last
    /// sample before the next one can refuse the run.
    #[inline(never)]
    fn meter_growth(&self, cap: usize) -> R {
        let added = cap.saturating_mul(core::mem::size_of::<OwnedValue>());
        if added >= MIB_OF_SLOTS {
            return vm::meter_growth_sample(self, added);
        }
        if vm::meter_due(self) {
            return vm::meter_tick(self);
        }
        Ok(())
    }

    /// Push `v` onto `items`, a collector that is full (#8381). Out of line, so the collector's
    /// closure has no growth path; a small collector (`[.]`'s first push) grows here as `push`
    /// would, and one of [`METER_SLOTS`] values or more is a check point of the leaf meter first
    /// ([`Self::push_metered`]).
    #[inline(never)]
    fn push_growing(&self, items: &mut Vec<OwnedValue>, v: OwnedValue) -> R {
        if items.capacity() >= METER_SLOTS {
            return self.push_metered(items, v);
        }
        items.push(v);
        Ok(())
    }

    /// [`Self::push_growing`] for a collector of [`METER_SLOTS`] values or more: the leaf meter's
    /// check point ([`Self::meter_growth`]), then the push. Out of line, so a small collector's
    /// growth does not save the registers this path needs.
    #[inline(never)]
    fn push_metered(&self, items: &mut Vec<OwnedValue>, v: OwnedValue) -> R {
        self.meter_growth(items.capacity())?;
        items.push(v);
        Ok(())
    }

    /// Decide [`Self::key_ids`] for a run of `program`, and give `input`
    /// (a document, materialized for this run) its identities to match.
    fn prepare(&self, program: &Expr, input: &mut OwnedValue) {
        self.prepare_keys(hands_out_keys(program), input);
    }

    /// [`Self::prepare`], given [`hands_out_keys`] of the program.
    fn prepare_keys(&self, keys: bool, input: &mut OwnedValue) {
        self.key_ids.set(keys);
        input.promote_identities(keys);
    }

    /// Run `program` on `input`, a document: its strings and numbers are
    /// promoted first, so each node has one identity, as `jv_parse` gives it.
    pub fn run(&self, program: &'e Expr, mut input: OwnedValue) -> Run {
        self.prepare(program, &mut input);
        let mut outputs = Vec::new();
        let result = self.eval(program, &Env::default(), input, Reg::top(), &mut |v, _| {
            outputs.push(v);
            Ok(())
        });
        let outcome = match result {
            Ok(()) => Outcome::Done,
            Err(raise) => Self::outcome(raise),
        };
        Run { outputs, outcome }
    }

    fn outcome(raise: Raise) -> Outcome {
        match raise {
            Raise::Error(error) => Outcome::Error(error),
            Raise::Break(n) => Outcome::Error(EvalError::from_value(label_value(n))), // patchcov: coverage tolerate-line reason="unreachable: run() rejects a break with no enclosing label with resolve_all_jq, and a label stops its own break"
            Raise::Wrapped(inner) => Self::outcome(*inner), // patchcov: coverage tolerate-line reason="unreachable: a wrapped error is unwrapped by the try or label that wrapped it before it can reach the top"
            Raise::Halt(code) => Outcome::Halt(code),
            Raise::Fatal(error) => Outcome::Error(error),
            Raise::Unsupported(what) => Outcome::Unsupported(what),
            Raise::Stop => Outcome::Done, // patchcov: coverage tolerate-line reason="unreachable: only run_program's sink stops a run, and run_program reads the stop before asking for an outcome"
        }
    }

    fn eval(
        &self,
        expr: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        match expr {
            Expr::Identity => sink(input, reg),
            Expr::Paren(inner) => self.eval(inner, env, input, reg, sink),
            Expr::Pipe(stages) => self.eval_pipe(stages, env, input, reg, sink),
            // `FORK`: each branch starts from the register at entry.
            Expr::Comma(items) => {
                for item in items {
                    self.eval(item, env, input.clone(), reg.clone(), sink)?;
                }
                Ok(())
            }
            Expr::Literal(lit) => match self.constant(expr) {
                Some(value) => sink(value, reg),
                // A negative number is `_negate` of a literal, which jq 1.8
                // answers with a fresh literal (#7453, jqlang/jq#3242): not
                // a constant, and identical to nothing else. A synthesized
                // spelling-less `Int`/`Float` is computed.
                None => match lit {
                    Literal::NumberLiteral(repr, spelling) => sink(literal(*repr, spelling), reg),
                    Literal::Int(i) => sink(OwnedValue::Int(*i), reg),
                    Literal::Float(f) => sink(OwnedValue::Float(*f), reg),
                    _ => Err(unsupported("a literal that is not a constant")), // patchcov: coverage tolerate-line reason="unreachable: constant_value answers every literal but a negative number, which the arm above computes"
                },
            },
            Expr::Loc { .. } => {
                let value = self
                    .constant(expr)
                    .ok_or_else(|| unsupported("a location that is not a constant"))?;
                sink(value, reg)
            }
            Expr::Field(name) => self.field(expr, name, input, reg, false, sink),
            Expr::Index { idx, key } => {
                let key = self.site_key(expr, || index_key(*idx, key.as_ref()));
                self.index(input, reg, key, false, sink)
            }
            Expr::Slice {
                start,
                end,
                start_key,
                end_key,
            } => {
                let key = static_slice_key(*start, *end, start_key.as_ref(), end_key.as_ref());
                self.index(input, reg, key, false, sink)
            }
            Expr::Iterate => self.each(input, reg, false, sink),
            Expr::IndexExpr { target, key } => {
                self.index_expr(target, key, env, input, reg, false, sink)
            }
            Expr::SliceExpr { target, start, end } => {
                self.slice_expr(target, start, end, env, input, reg, false, sink)
            }
            Expr::Optional(inner) => self.optional(inner, env, input, reg, sink),
            Expr::Array(inner) => self.collect(expr, inner, env, input, reg, sink),
            Expr::Object(entries) => {
                if let Some(value) = self.constant(expr) {
                    return sink(value, reg);
                }
                let entries: Vec<(&'e ObjectKey, &'e Expr)> =
                    entries.iter().map(|e| (&e.key, &e.value)).collect();
                self.object(&entries, FieldMap::new(), env, &input, &reg, sink)
            }
            Expr::RecursiveDescent => self.recurse(None, None, env, input, reg, sink),
            Expr::Arithmetic {
                op, left, right, ..
            } => {
                // `. op K` and `K op .`, `K` a constant (#8352): out of line, so this frame,
                // which every nested `eval` stacks, does not grow.
                if matches!(**left, Expr::Identity) || matches!(**right, Expr::Identity) {
                    return self.arith_over_input(expr, *op, left, right, env, input, reg, sink);
                }
                if let Some(value) = self.constant(expr) {
                    return sink(value, reg);
                }
                let (op, mode) = (*op, self.mode);
                self.binop(left, right, env, &input, &reg, sink, &mut |l, r| {
                    combine_in(mode, op, l, r)
                })
            }
            Expr::Compare { op, left, right } => {
                if let Some(value) = self.constant(expr) {
                    return sink(value, reg);
                }
                let (op, mode) = (*op, self.mode);
                self.binop(left, right, env, &input, &reg, sink, &mut |l, r| {
                    Ok(OwnedValue::Bool(compare_in(mode, op, l, r)))
                })
            }
            // `'-' Exp` is `Exp | _negate`: the operand is tracked, not a
            // subexp, and the result is computed.
            Expr::Negate(inner) => self.eval(inner, env, input, reg, &mut |v, r| {
                let negated = negate_in(self.mode, v.clone()).map_err(raise_eval)?;
                sink(fresh(negated, &[&v]), r)
            }),
            Expr::And(a, b) => self.and_or(a, b, true, env, input, reg, sink),
            Expr::Or(a, b) => self.and_or(a, b, false, env, input, reg, sink),
            // Bytecoded `not`: a branch on the input, no call.
            Expr::Not => sink(OwnedValue::Bool(!truthy(&input)), reg),
            Expr::Alternative(a, b) => self.defined_or(a, b, env, input, reg, sink),
            // `gen_cond`: the condition is a subexp; each branch starts from
            // the register at entry.
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => self.eval(cond, env, input.clone(), reg.sub(), &mut |c, _| {
                let branch = if truthy(&c) { then_branch } else { else_branch };
                self.eval(branch, env, input.clone(), reg.clone(), sink)
            }),
            Expr::Try { expr: body, catch } => {
                self.try_catch(body, catch.as_deref(), env, input, reg, sink)
            }
            // C `error/1` on the input.
            Expr::Error(None) => Err(Raise::Error(EvalError::from_value(input))),
            // `def error(msg): msg|error;`: `msg` is tracked.
            Expr::Error(Some(msg)) => self.eval(msg, env, input, reg, &mut |v, _| {
                Err(Raise::Error(EvalError::from_value(v)))
            }),
            Expr::Builtin(builtin) => self.builtin(expr, builtin, env, input, reg, sink),
            Expr::StringInterpolation(parts) => self.interpolate(parts, env, &input, &reg, sink),
            // `@text` is `f_tostring`, which returns a string input itself.
            Expr::Format(format) if format_keeps_input(format, &input) => sink(input, reg),
            // #8391: answer `@csv`/`@tsv`/`@sh`/`@base64d` directly over `OwnedValue` in jq mode
            // so a shared container DAG is never serialized through `delegate_eval`. Outlined so
            // `Interp::eval`'s debug stack frame does not grow (#5379).
            Expr::Format(
                fmt @ (FormatType::Csv | FormatType::Tsv | FormatType::Sh | FormatType::Base64d),
            ) if self.mode == EvalTag::Jq => emit_direct_format(fmt, &input, reg, sink),
            Expr::Format(_) => emit_delegated(self.mode, expr, &input, &[], &reg, sink),
            // `env` never reads its input (#8391): delegating with `null` avoids bridging a shared
            // container just to discard it.
            Expr::Env => emit_delegated(self.mode, expr, &OwnedValue::Null, &[], &reg, sink),
            // #7843: `inside(xs)` as the parser binds a generator `xs` for the value evaluators
            // (#7474, #3487), `xs as $v | inside($v)`. jq's `def inside(xs): . as $x | xs |
            // contains($x);` runs `xs` as a path expression, not as a subexp, so the call runs as
            // written: `path(inside(.b |= 1))` raises the update's own path error, as in jq.
            Expr::As {
                expr: source,
                var,
                body,
            } if is_bound_inside(var, body) => {
                self.call_prelude("_sp_inside", &[source], env, input, reg, sink)
            }
            // `gen_destructure` with a plain `$var`: the source is a subexp,
            // and the body starts from the register at entry.
            Expr::As {
                expr: source,
                var,
                body,
            } => self.eval(source, env, input.clone(), reg.sub(), &mut |v, _| {
                let env = env.var_ref(var, v);
                self.eval(body, &env, input.clone(), reg.clone(), sink)
            }),
            Expr::AsPattern {
                expr: source,
                patterns,
                body,
            } => self.eval(source, env, input.clone(), reg.sub(), &mut |v, _| {
                self.destructure(patterns, v, env, reg.clone(), &mut |env, reg| {
                    self.eval(body, &env, input.clone(), reg, sink)
                })
            }),
            // A value substituted into the program (`--arg`, a library
            // caller's binding): one `jv` however often it is read.
            //
            // Its scalars get storage the way the run's input does
            // (`promote_identities`), as `jv_parse` gave a named argument's.
            // `fresh` would stop at the container: a named argument's is
            // shared with the program (#5690), so its strings and numbers
            // would have none, and `$d | path($d.a)` would refuse where jq
            // answers `["a"]` (#5692). The container is copied once per run,
            // as the literal it replaced was built once per run.
            Expr::TrackedVar(tracked) => {
                let key = Rc::as_ptr(tracked) as usize;
                let cached = self.consts.borrow().get(&key).cloned();
                let value = cached.unwrap_or_else(|| {
                    let mut value = tracked.value.clone();
                    value.promote_identities(self.key_ids.get());
                    self.consts.borrow_mut().insert(key, value.clone());
                    value
                });
                sink(value, reg)
            }
            // The prelude's spelling of `LOADVN` (`$$$$v`).
            Expr::Var(name) if name.starts_with(LOADVN) => {
                match env.take_var(&name[LOADVN.len()..]) {
                    Some(value) => sink(value, reg),
                    None => Err(unsupported(format!("${name} is not bound"))), // patchcov: coverage tolerate-line reason="unreachable: the prelude reads only variables it binds"
                }
            }
            Expr::Var(name) => match env.lookup_var(name) {
                Some(value) => sink(value, reg),
                // `compile()` rejects this up front; a library caller that skips
                // `resolve_all_jq` gets the shipped evaluator's error.
                None => Err(Raise::Error(EvalError::new(format!(
                    "undefined variable: ${name}"
                )))),
            },
            Expr::Reduce {
                input: source,
                patterns,
                init,
                update,
            } => self.reduce(source, patterns, init, update, env, input, reg, sink),
            Expr::Foreach {
                input: source,
                patterns,
                init,
                update,
                extract,
            } => self.foreach(
                source,
                patterns,
                init,
                update,
                extract.as_deref(),
                env,
                input,
                reg,
                sink,
            ),
            Expr::Limit { n, expr: g } => {
                self.call_prelude("_sp_limit", &[n, g], env, input, reg, sink)
            }
            Expr::FirstExpr(g) => self.call_prelude("_sp_first", &[g], env, input, reg, sink),
            Expr::LastExpr(g) => self.call_prelude("_sp_last", &[g], env, input, reg, sink),
            Expr::NthExpr { n, expr: g } => {
                self.call_prelude("_sp_nth", &[n, g], env, input, reg, sink)
            }
            Expr::Until { cond, update } => {
                self.until_while(cond, update, false, env, input, reg, sink)
            }
            Expr::While { cond, update } => {
                self.until_while(cond, update, true, env, input, reg, sink)
            }
            // `def _repeat: exp, _repeat;` in jq 1.7.1: every pass runs `exp` on
            // the same input from the entry register (`FORK`), so a loop is the
            // body exactly. A consumer ends it by raising (`limit`'s `break`).
            Expr::Repeat(g) => self.repeat(g, env, input, reg, sink),
            // `def range($x): range(0;$x);`: the parser spells range/1 as a
            // spelling-less `0` start, and its argument is a `$x` binding, a
            // subexp, where range/2's bounds are closures, tracked.
            Expr::Range {
                from,
                to: Some(to),
                step: None,
            } if matches!(**from, Expr::Literal(Literal::Int(0))) => {
                self.eval(to, env, input.clone(), reg.sub(), &mut |end, _| {
                    range_values(OwnedValue::Int(0), &end, &reg, sink)
                })
            }
            Expr::Range { from, to, step } => match (to, step) {
                (Some(to), None) => self.range(from, to, env, input, reg, sink),
                (Some(to), Some(step)) => self.range_by(from, to, step, env, input, reg, sink),
                (None, _) => Err(unsupported("range without an upper bound")),
            },
            Expr::Label { name, body } => self.label(name, body, env, input, reg, sink),
            Expr::Break(name) => match env.lookup_label(name) {
                Some(id) => Err(Raise::Break(id)),
                // jq's compile error, for a library caller that skips `resolve_all_jq`.
                None => Err(Raise::Error(EvalError::new(format!(
                    "$*label-{name} is not defined"
                )))),
            },
            Expr::FuncDef {
                name,
                params,
                body,
                then,
                ..
            } => {
                let env = Env::push(Frame::Def {
                    name,
                    params,
                    body,
                    parent: env.clone(),
                    tail: Cell::new(None),
                });
                self.eval(then, &env, input, reg, sink)
            }
            Expr::FuncCall {
                name,
                args,
                builtin_fallback,
            } => match env.lookup_func(name, args.len()) {
                Some(callee) => {
                    let args: Vec<&'e Expr> = args.iter().collect();
                    self.call(callee, &args, env, input, reg, sink)
                }
                None => match builtin_fallback {
                    Some(fallback) => self.eval(fallback, env, input, reg, sink),
                    None => self.hook(name, args, env, input, reg, sink),
                },
            },
            Expr::Assign { path, value } if !reg.tracking() => {
                self.assign_native(path, value, env, input, reg, sink)
            }
            Expr::Assign { path, value } => {
                self.call_prelude("_sp_assign", &[path, value], env, input, reg, sink)
            }
            Expr::Update { path, filter }
                if !reg.tracking()
                    && !Self::may_retry(path, env)
                    && !Self::may_retry(filter, env) =>
            {
                let mut update =
                    |this: &Self, v: OwnedValue, emit: &mut dyn FnMut(OwnedValue) -> R| {
                        this.eval(filter, env, v, Reg::top(), &mut |u, _| emit(u))
                    };
                self.modify_native(path, env, input, reg, &mut update, sink)
            }
            Expr::Update { path, filter } => {
                self.call_prelude("_sp_modify", &[path, filter], env, input, reg, sink)
            }
            Expr::CompoundAssign { op, path, value } => {
                let name = match op {
                    super::expr::AssignOp::Add => "_sp_upd_add",
                    super::expr::AssignOp::Sub => "_sp_upd_sub",
                    super::expr::AssignOp::Mul(_) => "_sp_upd_mul",
                    super::expr::AssignOp::Div => "_sp_upd_div",
                    super::expr::AssignOp::Mod => "_sp_upd_mod",
                };
                self.update_with(name, path, value, env, input, reg, sink)
            }
            Expr::AlternativeAssign { path, value } => {
                self.update_with("_sp_upd_alt", path, value, env, input, reg, sink)
            }
            other => Err(unsupported(format!("expression {}", variant_name(other)))), // patchcov: coverage tolerate-line reason="defensive: the remaining Expr variants are yq-only or resolver products the jq parser never emits"
        }
    }

    fn eval_pipe(
        &self,
        stages: &'e [Expr],
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        match stages {
            [] => sink(input, reg),
            [only] => self.eval(only, env, input, reg, sink),
            [first, rest @ ..] => self.eval(first, env, input, reg, &mut |v, r| {
                self.eval_pipe(rest, env, v, r, sink)
            }),
        }
    }

    /// `LOADK`: one value per constant site. `None` when `expr` is not
    /// something jq compiles to a single constant: decided by its form before the cache is
    /// read, as [`Self::consts`] holds values under addresses that are not constants' (#8352).
    fn constant(&self, expr: &'e Expr) -> Option<OwnedValue> {
        if !may_be_constant(expr) {
            return None;
        }
        let key = expr as *const Expr as usize;
        if let Some(value) = self.consts.borrow().get(&key) {
            return Some(value.clone());
        }
        let value = constant_value(self.mode, expr)?;
        self.consts.borrow_mut().insert(key, value.clone());
        Some(value)
    }

    /// [`Self::constant`] when it is a number, as the plain number jq's arithmetic reads from it
    /// (a `-0` literal is `-0.0`, [`signed_number_repr`]), taken from the cache without the copy
    /// and drop of the literal that `constant` makes on each call.
    fn number_constant(&self, expr: &'e Expr) -> Option<OwnedValue> {
        let plain = |value: &OwnedValue| match signed_number_repr::<JqSemantics>(value)? {
            NumberRepr::Int(n) => Some(OwnedValue::Int(n)),
            NumberRepr::Float(f) => Some(OwnedValue::Float(f)),
        };
        if !may_be_constant(expr) {
            return None;
        }
        if let Some(value) = self.consts.borrow().get(&(expr as *const Expr as usize)) {
            return plain(value);
        }
        plain(&self.constant(expr)?)
    }

    /// The key a path component spells, the `"a"` of `.a` or the `0` of
    /// `.[0]`: one `jv` per site, as jq's `gen_index(gen_noop(),
    /// gen_const(k))` loads it with `LOADK` (#7465). So the key read at two
    /// elements is identical (`[.[] | path(.a)[0]] | .[0] as $k | .[1] |
    /// path($k)` is `[]`), and a step allocates no key. Kept in
    /// [`Self::site_keys`], by the component's address.
    fn site_key(&self, site: &'e Expr, make: impl FnOnce() -> OwnedValue) -> OwnedValue {
        let at = site as *const Expr as usize;
        if let Some(value) = self.site_keys.borrow().get(&at) {
            return value.clone();
        }
        let value = make();
        self.site_keys.borrow_mut().insert(at, value.clone());
        value
    }

    /// `.name` at `site`: [`index`](Self::index) with the site's key. Outside
    /// any `path()`, or in a subexpression, `path_append` is a no-op and the
    /// key never leaves the step, so an object or `null` is read by the name
    /// itself and no key is fetched (#7465).
    fn field(
        &self,
        site: &'e Expr,
        name: &str,
        input: OwnedValue,
        reg: Reg,
        opt: bool,
        sink: &mut Sink<'_>,
    ) -> R {
        if !reg.tracking() {
            match &input {
                OwnedValue::Object(map) => {
                    let value = map.get(name).cloned().unwrap_or(OwnedValue::Null);
                    return sink(value, reg);
                }
                OwnedValue::Null => return sink(OwnedValue::Null, reg),
                _ => {}
            }
        }
        let key = self.site_key(site, || string(name));
        self.index(input, reg, key, opt, sink)
    }

    /// `INDEX`/`INDEX_OPT` on `container` with `key`: `path_intact` first
    /// (a failure raises even under `INDEX_OPT`), then `jv_get`, then
    /// `path_append` with the key as given. 1.7.1 does not renormalize a
    /// negative index (`[1,2,3] | path(.[-1])` is `[-1]`; 1.8 changed that).
    fn index(
        &self,
        container: OwnedValue,
        reg: Reg,
        key: OwnedValue,
        opt: bool,
        sink: &mut Sink<'_>,
    ) -> R {
        if !reg.intact(&container) {
            return Err(raise_msg(EvalError::invalid_path_expression_near_access(
                &key, &container,
            )));
        }
        match self.jv_get(&container, &key) {
            Ok(value) => {
                let reg = reg.append(key, value.clone());
                sink(value, reg)
            }
            // `INDEX_OPT` drops the get's own error, never an escape the
            // interpreter raises past every handler.
            Err(Raise::Error(_)) if opt => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// `jv_get`, natively for the shapes whose result keeps its identity, and
    /// through the existing evaluator for the rest (array-of-indices keys, and
    /// every error), whose results are fresh.
    // Reads no interpreter state since #6659 (a slice is the array's own window, not a view this
    // interpreter memoizes), but stays a method beside the other `jv_*` instructions it serves.
    #[allow(clippy::unused_self)]
    fn jv_get(&self, container: &OwnedValue, key: &OwnedValue) -> Result<OwnedValue, Raise> {
        match (container, key) {
            (OwnedValue::Object(map), OwnedValue::String(k)) => {
                Ok(map.get(k.as_str()).cloned().unwrap_or(OwnedValue::Null))
            }
            (OwnedValue::Array(items), k) if k.is_number() => {
                Ok(array_index(items.len(), k).map_or(OwnedValue::Null, |i| items[i].clone()))
            }
            (OwnedValue::Null, OwnedValue::String(_) | OwnedValue::Object(_)) => {
                Ok(OwnedValue::Null)
            }
            (OwnedValue::Null, k) if k.is_number() => Ok(OwnedValue::Null),
            // `jv_string_slice`: by codepoint, and always a fresh string.
            (OwnedValue::String(text), OwnedValue::Object(bounds))
                if slice_bounds(text.chars().count(), bounds).is_some() =>
            {
                let (start, end) = slice_bounds(text.chars().count(), bounds).unwrap_or_default();
                let slice: String = text.chars().skip(start).take(end - start).collect();
                Ok(string(&slice))
            }
            (OwnedValue::Array(items), OwnedValue::Object(bounds))
                if slice_bounds(items.len(), bounds).is_some() =>
            {
                let (start, end) = slice_bounds(items.len(), bounds).unwrap_or_default();
                // `jvp_array_slice`: an owned array is jq's window since #6659, so its own
                // `slice` is the one definition of the rule (an empty range is a fresh `[]`, the
                // whole array is the array, a range from offset 65,536 is copied).
                Ok(OwnedValue::Array(items.slice(start..end)))
            }
            // `jv_array_indexes` (#8391): subarray search over the owned array directly, avoiding
            // writing a shared DAG out through the re-index bridge.
            (OwnedValue::Array(hay), OwnedValue::Array(needle)) if self.mode == EvalTag::Jq => {
                Ok(super::value::subarray_indices::<JqSemantics>(hay, needle))
            }
            _ => {
                // #8448, #8391: in jq a get that raises reads nothing of an array or object (nor
                // of an array/object key, since valid `(Array, Array)` and slice lookups matched
                // above) beyond its kind, so the existing evaluator is handed an empty stand-in
                // rather than serializing a shared DAG.
                let stand_in;
                let container = match (container, key) {
                    (
                        OwnedValue::Array(_),
                        OwnedValue::String(_)
                        | OwnedValue::Bool(_)
                        | OwnedValue::Null
                        | OwnedValue::Object(_),
                    ) if self.mode == EvalTag::Jq => {
                        stand_in = OwnedValue::array_from(Vec::new());
                        &stand_in
                    }
                    (OwnedValue::Object(_), _) if self.mode == EvalTag::Jq => {
                        stand_in = OwnedValue::Object(ObjectMap::new());
                        &stand_in
                    }
                    _ => container,
                };
                let key_stand_in;
                let key = match key {
                    OwnedValue::Array(_) if self.mode == EvalTag::Jq => {
                        key_stand_in = OwnedValue::array_from(Vec::new());
                        &key_stand_in
                    }
                    OwnedValue::Object(_) if self.mode == EvalTag::Jq => {
                        key_stand_in = OwnedValue::Object(ObjectMap::new());
                        &key_stand_in
                    }
                    _ => key,
                };
                let expr = Expr::IndexExpr {
                    target: Box::new(Expr::Identity),
                    key: Box::new(Expr::tracked_value(key.clone())),
                };
                let (outputs, control) = delegate_eval(self.mode, &expr, container);
                if let Some(control) = control {
                    return Err(control_raise(control));
                }
                outputs
                    .into_iter()
                    .next()
                    .map(|v| fresh(v, &[container, key]))
                    .ok_or_else(|| unsupported("jv_get answered nothing")) // patchcov: coverage tolerate-line reason="defensive: the delegated `.[$k]` answers exactly one value or an error"
            }
        }
    }

    /// `EACH`/`EACH_OPT`: `path_intact` on the container (raising either
    /// way), then one output per element with the register appended.
    fn each(&self, container: OwnedValue, reg: Reg, opt: bool, sink: &mut Sink<'_>) -> R {
        if !reg.intact(&container) {
            return Err(raise_msg(EvalError::invalid_path_expression_near_iterate(
                &container,
            )));
        }
        match &container {
            OwnedValue::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    let key = OwnedValue::Int(i as i64);
                    sink(item.clone(), reg.clone().append(key, item.clone()))?;
                }
                Ok(())
            }
            OwnedValue::Object(map) => {
                // A key handed out unpromoted would be identical to nothing it should be (#7489).
                debug_assert!(self.key_ids.get(), "hands_out_keys missed an iteration");
                for (k, item) in map.iter_stored() {
                    sink(
                        item.clone(),
                        reg.clone().append(object_key(k), item.clone()),
                    )?;
                }
                Ok(())
            }
            _ if opt => Ok(()),
            _ => {
                let (_, control) = delegate_eval(self.mode, &self.prelude.iterate, &container);
                Err(control.map_or_else(|| unsupported("iterate answered"), control_raise))
            }
        }
    }

    /// `gen_index`: the key is a subexp evaluated (outermost) on this node's
    /// input, then the target runs on the same input from the entry register.
    #[allow(clippy::too_many_arguments)]
    fn index_expr(
        &self,
        target: &'e Expr,
        key: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        opt: bool,
        sink: &mut Sink<'_>,
    ) -> R {
        self.eval(key, env, input.clone(), reg.sub(), &mut |k, _| {
            self.eval(target, env, input.clone(), reg.clone(), &mut |t, rt| {
                self.index(t, rt, k.clone(), opt, sink)
            })
        })
    }

    /// `gen_slice_index`: the `{"start":..,"end":..}` key is built from two
    /// subexps (start outer), then the target, then `INDEX`.
    #[allow(clippy::too_many_arguments)]
    fn slice_expr(
        &self,
        target: &'e Expr,
        start: &'e Option<Box<Expr>>,
        end: &'e Option<Box<Expr>>,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        opt: bool,
        sink: &mut Sink<'_>,
    ) -> R {
        self.bound(start.as_deref(), env, &input, &reg, &mut |s| {
            self.bound(end.as_deref(), env, &input, &reg, &mut |e| {
                let key = slice_key(Some(s.clone()), Some(e));
                self.eval(target, env, input.clone(), reg.clone(), &mut |t, rt| {
                    self.index(t, rt, key.clone(), opt, sink)
                })
            })
        })
    }

    fn bound(
        &self,
        bound: Option<&'e Expr>,
        env: &Env<'e>,
        input: &OwnedValue,
        reg: &Reg,
        k: &mut dyn FnMut(OwnedValue) -> R,
    ) -> R {
        match bound {
            None => k(OwnedValue::Null),
            Some(e) => self.eval(e, env, input.clone(), reg.sub(), &mut |v, _| k(v)),
        }
    }

    /// `Term '?'` forms: `.k?`, `.[k]?`, `.[]?` and slices compile to the
    /// `_OPT` opcodes, which suppress the get's own error but still raise a
    /// `path_intact` failure. Anything else is `try E`.
    fn optional(
        &self,
        inner: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        match inner {
            Expr::Field(name) => self.field(inner, name, input, reg, true, sink),
            Expr::Index { idx, key } => {
                let key = self.site_key(inner, || index_key(*idx, key.as_ref()));
                self.index(input, reg, key, true, sink)
            }
            Expr::Slice {
                start,
                end,
                start_key,
                end_key,
            } => {
                let key = static_slice_key(*start, *end, start_key.as_ref(), end_key.as_ref());
                self.index(input, reg, key, true, sink)
            }
            Expr::Iterate => self.each(input, reg, true, sink),
            Expr::IndexExpr { target, key } => {
                self.index_expr(target, key, env, input, reg, true, sink)
            }
            Expr::SliceExpr { target, start, end } => {
                self.slice_expr(target, start, end, env, input, reg, true, sink)
            }
            _ => self.try_catch(inner, None, env, input, reg, sink),
        }
    }

    /// `gen_collect`: a constant array is one `LOADK`; otherwise `E` runs
    /// tracked from the entry register, and the array carries the register
    /// at entry (the `FORK` restores it).
    fn collect(
        &self,
        node: &'e Expr,
        inner: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        if let Some(value) = self.constant(node) {
            return sink(value, reg);
        }
        let mut items = Vec::new();
        self.eval(inner, env, input, reg.clone(), &mut |v, _| {
            // A full vector grows out of line, a check point of the leaf meter once it holds 64
            // values or more (#8381), so a push with room tests what `push` tests and nothing
            // more: the closure then has no growth path, and no frame to save for one.
            if items.len() == items.capacity() {
                return self.push_growing(&mut items, v);
            }
            items.push(v);
            Ok(())
        })?;
        sink(OwnedValue::Array(items.into()), reg)
    }

    /// `gen_dictpair` per entry: key then value, both subexps, earlier
    /// entries outermost; the object is fresh and carries the entry register.
    fn object(
        &self,
        entries: &[(&'e ObjectKey, &'e Expr)],
        built: FieldMap<OwnedValue>,
        env: &Env<'e>,
        input: &OwnedValue,
        reg: &Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let Some(((key, value), rest)) = entries.split_first() else {
            return sink(OwnedValue::Object(built.into()), reg.clone());
        };
        let mut with_key = |k: OwnedValue| -> R {
            let OwnedValue::String(name) = &k else {
                return Err(raise_msg(EvalError::cannot_use_as_object_key(&k)));
            };
            self.eval(value, env, input.clone(), reg.sub(), &mut |v, _| {
                // `INSERT` stores the key `jv` itself (#7401): `{($k): 1} | keys[0]` is `$k`.
                let mut name = name.clone();
                name.promote();
                let mut next = built.clone();
                next.insert_shared(name, v);
                self.object(rest, next, env, input, reg, sink)
            })
        };
        match key {
            // `{a: f}` is `gen_dictpair(gen_const("a"), f)`: one key `jv` per site, so every
            // object the site builds holds the same key (#7401).
            ObjectKey::Literal(s) => {
                let site = *key as *const ObjectKey as usize;
                let cached = self.consts.borrow().get(&site).cloned();
                let k = cached.unwrap_or_else(|| {
                    let k = string(s);
                    self.consts.borrow_mut().insert(site, k.clone());
                    k
                });
                with_key(k)
            }
            ObjectKey::Expr(k) => {
                self.eval(k, env, input.clone(), reg.sub(), &mut |kv, _| with_key(kv))
            }
            ObjectKey::Bare => Err(unsupported("a bare object entry (yq only)")), // patchcov: coverage tolerate-line reason="unreachable: a bare object entry is yq syntax, never produced by the jq parser"
        }
    }

    /// `expr`, the arithmetic `left op right` with `.` on one side: with a constant `K` on the
    /// other (`. op K`, `K op .`, #8352) neither operand is a generator or reads the register, so
    /// the operator runs on the input and the constant, where [`Self::binop`] would run two
    /// subexps to find them (about a third of `[.[] | . + 1]`'s instructions), and `+`, `-` or `*`
    /// on two numbers skips [`combine`]'s copies of both operands (another quarter); otherwise as
    /// [`Self::eval`] runs any arithmetic. Out of line, as `eval`'s frame is on every level.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn arith_over_input(
        &self,
        expr: &'e Expr,
        op: ArithOp,
        left: &'e Expr,
        right: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let mode = self.mode;
        let input_left = matches!(left, Expr::Identity);
        if mode == EvalTag::Jq
            && matches!(op, ArithOp::Add | ArithOp::Sub | ArithOp::Mul(_))
            && matches!(input, OwnedValue::Int(_) | OwnedValue::Float(_))
        {
            if let Some(k) = self.number_constant(if input_left { right } else { left }) {
                // Two numbers: [`combine`] keeps neither operand and [`fresh`] changes no
                // number, and `+`, `-` and `*` read a literal as its plain number and cannot
                // fail on two (`/` and `%` cite a literal's spelling in their errors), so the
                // operator answers alone, with no copy of either.
                let (l, r) = if input_left { (input, k) } else { (k, input) };
                let mut value = arith_combine::<JqSemantics>(op, l, r).map_err(raise_eval)?;
                promote_built(&mut value);
                return sink(value, reg);
            }
        }
        let value = match (left, right) {
            (Expr::Identity, k) => self.constant(k).map(|k| combine_in(mode, op, &input, &k)),
            (k, _) => self.constant(k).map(|k| combine_in(mode, op, &k, &input)),
        };
        if let Some(value) = value {
            return sink(value.map_err(raise_eval)?, reg);
        }
        if let Some(value) = self.constant(expr) {
            return sink(value, reg);
        }
        self.binop(left, right, env, &input, &reg, sink, &mut |l, r| {
            combine_in(mode, op, l, r)
        })
    }

    /// A C binary builtin (`_plus`, `_equal`, ...): both operands are
    /// subexps, the right one the outer loop (`[(1,2)+(10,20)]` is
    /// `[11,12,21,22]`); the result keeps the entry register.
    #[allow(clippy::too_many_arguments)]
    fn binop(
        &self,
        left: &'e Expr,
        right: &'e Expr,
        env: &Env<'e>,
        input: &OwnedValue,
        reg: &Reg,
        sink: &mut Sink<'_>,
        op: &mut dyn FnMut(&OwnedValue, &OwnedValue) -> Result<OwnedValue, EvalError>,
    ) -> R {
        self.eval(right, env, input.clone(), reg.sub(), &mut |r, _| {
            self.eval(left, env, input.clone(), reg.sub(), &mut |l, _| {
                let value = op(&l, &r).map_err(raise_eval)?;
                sink(value, reg.clone())
            })
        })
    }

    /// `gen_and`/`gen_or`: `A` is tracked from the entry register; `B` runs
    /// on the duplicated input with the register `A` left; the bool carries
    /// the register of whichever side decided it.
    #[allow(clippy::too_many_arguments)]
    fn and_or(
        &self,
        a: &'e Expr,
        b: &'e Expr,
        is_and: bool,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        self.eval(a, env, input.clone(), reg, &mut |av, ar| {
            if truthy(&av) != is_and {
                return sink(OwnedValue::Bool(!is_and), ar);
            }
            self.eval(b, env, input.clone(), ar, &mut |bv, br| {
                sink(OwnedValue::Bool(truthy(&bv)), br)
            })
        })
    }

    /// `gen_definedor`: `A`'s truthy outputs carry `A`'s register; if none
    /// was found, `B` starts from the entry register. An error in `A`
    /// propagates (`ON_BACKTRACK(FORK)` re-raises).
    fn defined_or(
        &self,
        a: &'e Expr,
        b: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let mut found = false;
        self.eval(a, env, input.clone(), reg.clone(), &mut |v, r| {
            if truthy(&v) {
                found = true;
                sink(v, r)
            } else {
                Ok(())
            }
        })?;
        if found {
            return Ok(());
        }
        self.eval(b, env, input, reg, sink)
    }

    /// `gen_try` (1.7.1's `TRY_BEGIN`/`TRY_END`): an error raised in the body
    /// runs the handler on its payload at the register of `try` entry; an
    /// error raised downstream of a body output passes through wrapped, and
    /// the `try` unwraps it once and re-raises it.
    fn try_catch(
        &self,
        body: &'e Expr,
        catch: Option<&'e Expr>,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let result = self.eval(body, env, input, reg.clone(), &mut |v, r| {
            sink(v, r).map_err(|e| Raise::Wrapped(Box::new(e)))
        });
        match result {
            Ok(()) => Ok(()),
            Err(Raise::Wrapped(inner)) => Err(*inner),
            Err(raise) if raise.is_error() => match catch {
                None => Ok(()),
                Some(handler) => self.eval(handler, env, caught(raise), reg, sink),
            },
            Err(other) => Err(other),
        }
    }

    /// `gen_label`: `try E catch (if . == $label then empty else error)`, the
    /// label a fresh `{"__jq": n}` (`GENLABEL`).
    fn label(
        &self,
        name: &'e str,
        body: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let id = self.next_label.get();
        self.next_label.set(id + 1);
        let env = Env::push(Frame::Label {
            name,
            id,
            parent: env.clone(),
        });
        let result = self.eval(body, &env, input, reg, &mut |v, r| {
            sink(v, r).map_err(|e| Raise::Wrapped(Box::new(e)))
        });
        match result {
            Ok(()) => Ok(()),
            Err(Raise::Wrapped(inner)) => Err(*inner),
            Err(Raise::Break(n)) if n == id => Ok(()),
            // `error({"__jq": n})` raised by hand is this label's break too.
            Err(Raise::Error(e)) if is_label_payload(&e, id) => Ok(()),
            Err(other) => Err(other),
        }
    }

    /// `bind_alternation_matchers`: one pattern binds directly. With `?//`,
    /// every variable any alternative names starts `null`; each alternative
    /// but the last is a `DESTRUCTURE_ALT` fork, which on *any* error raised
    /// after it -- in the pattern, the body, or further downstream -- tries
    /// the next alternative from the register the source left.
    fn destructure(
        &self,
        patterns: &'e [Pattern],
        value: OwnedValue,
        env: &Env<'e>,
        reg: Reg,
        k: &mut dyn FnMut(Env<'e>, Reg) -> R,
    ) -> R {
        if let [only] = patterns {
            return self.match_pattern(only, value, env.clone(), reg, k);
        }
        let mut names = Vec::new();
        for p in patterns {
            pattern_vars(p, &mut names);
        }
        let mut base = env.clone();
        for name in &names {
            base = base.var_ref(name, OwnedValue::Null);
        }
        let (last, alternatives) = patterns.split_last().expect("at least one pattern");
        for p in alternatives {
            match self.match_pattern(p, value.clone(), base.clone(), reg.clone(), k) {
                Ok(()) => return Ok(()),
                Err(raise) if raise.retries_alternative() => continue,
                Err(other) => return Err(other),
            }
        }
        self.match_pattern(last, value, base, reg, k)
    }

    /// One pattern: `$v` is a `STOREV`; `[p0, ..]` is `gen_array_matcher`,
    /// whose `INDEX`es run **last element first** on the bound value; and
    /// `{k: p, ..}` is `gen_object_matcher` per entry in order, its key a
    /// subexp of the bound value. Every `INDEX` checks and moves the register.
    fn match_pattern(
        &self,
        pattern: &'e Pattern,
        value: OwnedValue,
        env: Env<'e>,
        reg: Reg,
        k: &mut dyn FnMut(Env<'e>, Reg) -> R,
    ) -> R {
        match pattern {
            Pattern::Var(name) => k(env.var_ref(name, value), reg),
            Pattern::Array(elems) => self.match_array(elems, elems.len(), value, env, reg, k),
            Pattern::Object(entries) => self.match_object(entries, value, env, reg, k),
        }
    }

    fn match_array(
        &self,
        elems: &'e [Pattern],
        remaining: usize,
        value: OwnedValue,
        env: Env<'e>,
        reg: Reg,
        k: &mut dyn FnMut(Env<'e>, Reg) -> R,
    ) -> R {
        let Some(i) = remaining.checked_sub(1) else {
            return k(env, reg);
        };
        let key = OwnedValue::Int(i as i64);
        self.index(value.clone(), reg, key, false, &mut |element, r| {
            self.match_pattern(&elems[i], element, env.clone(), r, &mut |env, r| {
                self.match_array(elems, i, value.clone(), env, r, k)
            })
        })
    }

    fn match_object(
        &self,
        entries: &'e [super::expr::PatternEntry],
        value: OwnedValue,
        env: Env<'e>,
        reg: Reg,
        k: &mut dyn FnMut(Env<'e>, Reg) -> R,
    ) -> R {
        let Some((entry, rest)) = entries.split_first() else {
            return k(env, reg);
        };
        let mut with_key = |key: OwnedValue| -> R {
            self.index(value.clone(), reg.clone(), key, false, &mut |field, r| {
                let env = match &entry.bind {
                    Some(name) => env.var_ref(name, field.clone()),
                    None => env.clone(),
                };
                self.match_pattern(&entry.pattern, field, env, r, &mut |env, r| {
                    self.match_object(rest, value.clone(), env, r, k)
                })
            })
        };
        match &entry.key {
            ObjectKey::Literal(s) => with_key(string(s)),
            ObjectKey::Expr(e) => {
                self.eval(e, &env, value.clone(), reg.sub(), &mut |kv, _| with_key(kv))
            }
            ObjectKey::Bare => Err(unsupported("a bare pattern key")), // patchcov: coverage tolerate-line reason="unreachable: a bare pattern key is yq syntax, never produced by the jq parser"
        }
    }

    /// `gen_reduce`: `DUP; INIT; STOREV; FORK [DUPN; SOURCE; P; LOADVN;
    /// UPDATE; STOREV; BACKTRACK]; LOADVN`. Each step's `SOURCE` runs on the
    /// fold's input from the register `INIT` left; `UPDATE` starts at the
    /// register the source emission and pattern left, and its movement is
    /// undone; the state is the last `UPDATE` output, or `null` if there was
    /// none (`LOADVN`); the result carries the register after `INIT`. Only
    /// the first `INIT` output's `SOURCE` sees the input ([`FoldInput`]).
    #[allow(clippy::too_many_arguments)]
    fn reduce(
        &self,
        source: &'e Expr,
        patterns: &'e [Pattern],
        init: &'e Expr,
        update: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let fold_input = FoldInput::new(input.clone());
        let appends = is_append_update(update);
        self.eval(init, env, input, reg, &mut |initial, reg_init| {
            let state = RefCell::new(initial);
            let promoted = Cell::new(false);
            let steps = Cell::new(0_u32);
            self.eval(
                source,
                env,
                fold_input.take(),
                reg_init.clone(),
                &mut |s, reg_s| {
                    self.destructure(patterns, s, env, reg_s, &mut |env_p, reg_p| {
                        // Every 8th step of the fold reads the leaf meter's clock (#8381), in
                        // this closure, which calls out already, so that the source's closure
                        // stays a tail call with no frame of its own; the state is not weighed,
                        // which would count an appended-to state over and over.
                        if fold_step(self, &steps) {
                            vm::meter_tick(self)?;
                        }
                        let current = match state.replace(OwnedValue::Null) {
                            OwnedValue::Array(items) if appends => {
                                return self.append_step(update, &env_p, items, reg_p, &state);
                            }
                            base if appends && grows_in_place(&base) => {
                                return self
                                    .grow_step(update, &env_p, base, &reg_p, &state, &promoted);
                            }
                            current => current,
                        };
                        self.eval(update, &env_p, current, reg_p, &mut |u, _| {
                            *state.borrow_mut() = u;
                            promoted.set(false);
                            Ok(())
                        })
                    })
                },
            )?;
            sink(state.into_inner(), reg_init)
        })
    }

    /// One `reduce` step whose update [`is_append_update`] and whose state is
    /// the array `items`, run as jq runs it in place (#7564).
    ///
    /// jq's `f_plus` frees its input before `jv_array_concat`, so the state
    /// of `reduce .[] as $x (..; . + $x)` is the only reference to the array
    /// and every step appends to it in place: `add` and `flatten` are linear.
    /// The generic arms hold the state three times over (the update's input,
    /// `binop`'s two subexpression inputs), so `arith_combine` copied the
    /// whole state on every step, quadratic in the result.
    ///
    /// Here the update's right operands and conditions run on `null`, which
    /// they never read ([`is_input_free`]), so `items` stays unique. Each
    /// output is `items` cut back to the state's length plus that output's
    /// operand, in order: a later output of a generator still adds to the
    /// state, not to the earlier sum, and nothing but the next step reads the
    /// sum. `null` and `[]` add nothing, which keeps the state itself, as
    /// `binop_keeps` does; any other operand is `combine`'s type error.
    fn append_step(
        &self,
        update: &'e Expr,
        env: &Env<'e>,
        items: ArrayVec,
        reg: Reg,
        state: &RefCell<OwnedValue>,
    ) -> R {
        let base = items.len();
        // A state another value shares is kept, so that an output adding
        // nothing is that value itself (jq's refcount is above one, so it
        // copies on every append too); a unique one is cut back instead.
        let shared = items.is_shared().then(|| items.clone());
        let acc = RefCell::new(items);
        let mut produced = false;
        self.append_operands(update, env, &reg, &mut |operand| {
            let mut acc = acc.borrow_mut();
            let cut_back = |acc: &mut ArrayVec| match &shared {
                Some(state) => *acc = state.clone(),
                None if acc.len() > base => acc.make_vec().truncate(base),
                None => {}
            };
            match operand {
                OwnedValue::Null => cut_back(&mut acc),
                OwnedValue::Array(more) if more.is_empty() => cut_back(&mut acc),
                OwnedValue::Array(more) => {
                    cut_back(&mut acc);
                    let mut vec = acc.make_vec();
                    vec.extend(more.iter().cloned());
                    vec[base..].iter_mut().for_each(promote_built);
                }
                other => {
                    cut_back(&mut acc);
                    let state = OwnedValue::Array(acc.clone());
                    return match combine_in(self.mode, ArithOp::Add, &state, &other) {
                        Err(e) => Err(raise_eval(e)),
                        Ok(_) => Err(unsupported("an array plus a scalar that is not an error")), // patchcov: coverage tolerate-line reason="unreachable: jq's `+` of an array and a boolean, number, string or object always raises"
                    };
                }
            }
            produced = true;
            Ok(())
        })?;
        if produced {
            *state.borrow_mut() = OwnedValue::Array(acc.into_inner());
        }
        Ok(())
    }

    /// One `reduce` step whose update [`is_append_update`] and whose state
    /// `base` is an object or a string no other value shares, run in place
    /// as jq runs it (#7610): object `+` is `jv_object_merge`, string `+` is
    /// `jv_string_concat`, and `f_plus` frees its input first, so the state of
    /// `add` or `reduce ... (. + {(k): v})` is unique and grows in place.
    /// The generic arms hold the state as [`Interp::append_step`] says and
    /// so copied the whole object or string on every step.
    ///
    /// The operands run on `null`, as there. Each output of the update is
    /// `base` plus that output's operand, and only the last one is the next
    /// state, so each operand is checked against `base` as it comes (a type
    /// error names `base`, as `combine`'s does) and only the last is added.
    /// `null` and `{}` add nothing ([`binop_keeps`]). A shared state takes
    /// the generic arms, which copy it once; the copy is unique. A state
    /// that did not come from this step is promoted when something is first
    /// added to it, as `combine`'s [`fresh`] result would have been, so the
    /// values it holds are what the copying step left (`promoted`, which the
    /// generic arms clear).
    fn grow_step(
        &self,
        update: &'e Expr,
        env: &Env<'e>,
        mut base: OwnedValue,
        reg: &Reg,
        state: &RefCell<OwnedValue>,
        promoted: &Cell<bool>,
    ) -> R {
        let mut last: Option<OwnedValue> = None;
        self.append_operands(update, env, reg, &mut |operand| {
            let adds = match (&base, &operand) {
                (_, OwnedValue::Null) => false,
                (OwnedValue::Object(_), OwnedValue::Object(more)) => !more.is_empty(),
                (OwnedValue::String(_), OwnedValue::String(_)) => true,
                _ => {
                    return match combine_in(self.mode, ArithOp::Add, &base, &operand) {
                        Err(e) => Err(raise_eval(e)),
                        Ok(_) => Err(unsupported("a `+` of two kinds that is no error")), // patchcov: coverage tolerate-line reason="unreachable: jq's `+` of an object or string and a value of another kind always raises"
                    };
                }
            };
            last = Some(if adds { operand } else { OwnedValue::Null });
            Ok(())
        })?;
        let Some(operand) = last else {
            // No output: the state is `null`, as `LOADVN` leaves it.
            return Ok(());
        };
        let adds = !matches!(operand, OwnedValue::Null);
        if adds && !promoted.replace(true) {
            promote_built(&mut base);
        }
        match (&mut base, operand) {
            (OwnedValue::Object(map), OwnedValue::Object(more)) => {
                for (k, v) in more.iter_stored() {
                    let mut key = k.clone();
                    key.promote();
                    let mut value = v.clone();
                    promote_built(&mut value);
                    map.insert_shared(key, value);
                }
            }
            (OwnedValue::String(s), OwnedValue::String(more)) => {
                s.push_str(&more);
                s.promote();
            }
            _ => {}
        }
        *state.borrow_mut() = base;
        Ok(())
    }

    /// The right operands of an [`is_append_update`] update's outputs, in
    /// the order the generic arms produce its outputs.
    fn append_operands(
        &self,
        update: &'e Expr,
        env: &Env<'e>,
        reg: &Reg,
        f: &mut dyn FnMut(OwnedValue) -> R,
    ) -> R {
        match update {
            Expr::Paren(inner) => self.append_operands(inner, env, reg, f),
            Expr::Identity => f(OwnedValue::Null),
            Expr::Arithmetic { right, .. } => {
                self.eval(right, env, OwnedValue::Null, reg.sub(), &mut |r, _| f(r))
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => self.eval(cond, env, OwnedValue::Null, reg.sub(), &mut |c, _| {
                let branch = if truthy(&c) { then_branch } else { else_branch };
                self.append_operands(branch, env, reg, f)
            }),
            _ => Err(unsupported("an update that is not an append")), // patchcov: coverage tolerate-line reason="unreachable: `is_append_update` admits only the arms above"
        }
    }

    /// `gen_foreach`: as `reduce`, but `EXTRACT` runs straight after each
    /// `UPDATE` output, on that output and at the register `UPDATE` left.
    /// Every `INIT` output's `SOURCE` sees the input, not only the first's
    /// (#7519): jq 1.8 compiles `foreach` as `DUP; INIT; STOREV; DUP; SOURCE;
    /// ...` (jqlang/jq#3266, a fix of the `DUPN` that [`FoldInput`] models for
    /// `reduce`), so `{"a":1} | [path(foreach .a as $i ((1,2); $i))]` is
    /// `[["a"],["a"]]` in jq 1.8.2, where jq 1.7.1 raises on the second fork.
    #[allow(clippy::too_many_arguments)]
    fn foreach(
        &self,
        source: &'e Expr,
        patterns: &'e [Pattern],
        init: &'e Expr,
        update: &'e Expr,
        extract: Option<&'e Expr>,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        self.eval(init, env, input.clone(), reg, &mut |initial, reg_init| {
            let state = RefCell::new(initial);
            let steps = Cell::new(0_u32);
            self.eval(source, env, input.clone(), reg_init, &mut |s, reg_s| {
                self.destructure(patterns, s, env, reg_s, &mut |env_p, reg_p| {
                    // Every 8th step reads the leaf meter's clock (#8381), as in `reduce`.
                    if fold_step(self, &steps) {
                        vm::meter_tick(self)?;
                    }
                    let current = state.replace(OwnedValue::Null);
                    self.eval(update, &env_p, current, reg_p, &mut |u, reg_u| {
                        *state.borrow_mut() = u.clone();
                        match extract {
                            None => sink(u, reg_u),
                            Some(x) => self.eval(x, &env_p, u, reg_u, sink),
                        }
                    })
                })
            })
        })
    }

    /// `range/2` (bytecoded): `start` and `end` are closure calls, so both
    /// are tracked, `end` from the register `start` left; `RANGE` emits the
    /// start value itself first, then computed successors.
    fn range(
        &self,
        from: &'e Expr,
        to: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        self.eval(from, env, input.clone(), reg, &mut |start, reg_s| {
            self.eval(to, env, input.clone(), reg_s, &mut |end, reg_e| {
                range_values(start.clone(), &end, &reg_e, sink)
            })
        })
    }

    /// `range($init; $upto; $by)`:
    ///
    /// ```text
    /// def range($init; $upto; $by):
    ///     if $by > 0 then $init|while(. < $upto; . + $by)
    ///   elif $by < 0 then $init|while(. > $upto; . + $by)
    ///   else empty end;
    /// ```
    ///
    /// The three `$` parameters are subexps (earlier outermost). The loop
    /// emits `$init` itself first, then each `. + $by`, all at the entry
    /// register (a variable and a binary operator move nothing), and stops
    /// past the shipped `range` cap: `MAX_RANGE_TOTAL` values over numbers,
    /// `MAX_RANGE` over anything else.
    #[allow(clippy::too_many_arguments)]
    fn range_by(
        &self,
        init: &'e Expr,
        upto: &'e Expr,
        by: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        self.eval(init, env, input.clone(), reg.sub(), &mut |start, _| {
            self.eval(upto, env, input.clone(), reg.sub(), &mut |end, _| {
                self.eval(by, env, input.clone(), reg.sub(), &mut |step, _| {
                    // #6993: jq's `$by > 0` compares with a literal `0`.
                    let zero = zero_in(self.mode, &step);
                    let cmp = |op: CompareOp, a: &OwnedValue, b: &OwnedValue| {
                        compare_in(self.mode, op, a, b)
                    };
                    let below = if cmp(CompareOp::Gt, &step, &zero) {
                        CompareOp::Lt
                    } else if cmp(CompareOp::Lt, &step, &zero) {
                        CompareOp::Gt
                    } else {
                        return Ok(());
                    };
                    let mut current = start.clone();
                    let mut emitted = 0;
                    // #5292: a walk over numbers is capped at `MAX_RANGE_TOTAL`; one over
                    // anything else copies a growing value at every step, which makes
                    // it quadratic, so it keeps the `MAX_RANGE` cap.
                    let cap = if [&start, &end, &step]
                        .iter()
                        .all(|v| number_f64(v).is_some())
                    {
                        MAX_RANGE_TOTAL
                    } else {
                        MAX_RANGE
                    };
                    while cmp(below, &current, &end) {
                        emitted += 1;
                        if emitted > cap {
                            return Err(Raise::Fatal(range_max_exceeded_error()));
                            // patchcov: coverage tolerate-line reason="expensive: reached only after MAX_RANGE_TOTAL (2^24) values, or MAX_RANGE of a walk over non-numbers, have been emitted through the path interpreter; the cap itself is pinned by test_range_total_cap_is_exact_5292 and the each_range_batches unit tests (#5292)"
                            // patchcov: coverage tolerate-line reason="expensive: reached only after MAX_RANGE_TOTAL (2^24) values have been emitted, seconds of CPU and no test of the 2^26-value kind is cheap; the cap is pinned by the each_range_batches_* unit tests (#5292)"
                        }
                        sink(current.clone(), reg.clone())?;
                        current = compound_step(self.mode, "_sp_upd_add", &current, &step)?;
                    }
                    Ok(())
                })
            })
        })
    }

    /// `expr`'s outputs collected, then handed to `sink` in order, and the
    /// error that ended `expr` raised after them. For a pure `expr` (no side
    /// effect, always terminating: [`Self::pure`]) this is indistinguishable
    /// from producing them lazily -- a consumer that stops early stops the
    /// replay before the deferred error, as it would stop `expr` -- and the
    /// native stack `expr` used is released before the consumer runs.
    fn eager(
        &self,
        expr: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let outputs = self.collect_outputs(expr, env, input, reg);
        for (value, reg) in outputs.values {
            sink(value, reg)?;
        }
        outputs.end
    }

    fn collect_outputs(
        &self,
        expr: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
    ) -> Outputs {
        let mut values = Vec::new();
        let end = self.eval(expr, env, input, reg, &mut |v, r| {
            values.push((v, r));
            Ok(())
        });
        Outputs { values, end }
    }

    fn arg_is_pure(&self, frame: &Env<'e>) -> bool {
        let Some(frame) = &frame.0 else {
            return false; // patchcov: coverage tolerate-line reason="unreachable: a Callee::Arg's frame is the parameter's own, never empty"
        };
        let Frame::Arg {
            body, env, pure, ..
        } = &**frame
        else {
            return false; // patchcov: coverage tolerate-line reason="unreachable: a Callee::Arg's frame is always a Frame::Arg"
        };
        if let Some(known) = pure.get() {
            return known;
        }
        // Not yet known while it is being worked out: a parameter whose
        // argument reads itself (it cannot, lexically) counts as impure.
        pure.set(Some(false));
        let known = self.pure(body, env);
        pure.set(Some(known));
        known
    }

    fn arg_is_single(&self, frame: &Env<'e>) -> bool {
        let Some(frame) = &frame.0 else {
            return false; // patchcov: coverage tolerate-line reason="unreachable: a Callee::Arg's frame is the parameter's own, never empty"
        };
        let Frame::Arg {
            body, env, single, ..
        } = &**frame
        else {
            return false; // patchcov: coverage tolerate-line reason="unreachable: a Callee::Arg's frame is always a Frame::Arg"
        };
        if let Some(known) = single.get() {
            return known;
        }
        single.set(Some(false));
        let known = self.single(body, env);
        single.set(Some(known));
        known
    }

    /// Whether `expr` in `env` yields at most one output, so collecting it
    /// before its consumer runs costs no laziness: there is no second output
    /// a consumer could have stopped before. Conservative, like
    /// [`Self::pure`]: a generator (`,`, `.[]`, `..`, `range`, ...) or a
    /// call to a `def` with parameters counts as one that may yield more.
    fn single(&self, expr: &'e Expr, env: &Env<'e>) -> bool {
        use Expr as E;
        match expr {
            E::Identity
            | E::Literal(_)
            | E::Loc { .. }
            | E::Var(_)
            | E::TrackedVar(_)
            | E::Field(_)
            | E::Index { .. }
            | E::Slice { .. }
            | E::Not
            | E::Env
            | E::Format(_)
            | E::Array(_)
            | E::Error(None) => true,
            E::Paren(e) | E::Optional(e) | E::Negate(e) | E::Error(Some(e)) => self.single(e, env),
            E::Pipe(stages) => stages.iter().all(|e| self.single(e, env)),
            E::IndexExpr { target, key } => self.single(target, env) && self.single(key, env),
            E::SliceExpr { target, start, end } => {
                self.single(target, env)
                    && start.as_deref().map_or(true, |e| self.single(e, env))
                    && end.as_deref().map_or(true, |e| self.single(e, env))
            }
            E::Object(entries) => entries.iter().all(|entry| {
                self.single(&entry.value, env)
                    && match &entry.key {
                        ObjectKey::Expr(k) => self.single(k, env),
                        ObjectKey::Literal(_) | ObjectKey::Bare => true,
                    }
            }),
            E::Arithmetic { left, right, .. }
            | E::Compare { left, right, .. }
            | E::And(left, right)
            | E::Or(left, right)
            | E::Alternative(left, right) => self.single(left, env) && self.single(right, env),
            E::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.single(cond, env)
                    && self.single(then_branch, env)
                    && self.single(else_branch, env)
            }
            E::Try { expr, catch } => {
                self.single(expr, env) && catch.as_deref().map_or(true, |c| self.single(c, env))
            }
            E::StringInterpolation(parts) => parts.iter().all(|part| match part {
                StringPart::Expr(e) => self.single(e, env),
                StringPart::Literal(_) => true,
            }),
            E::As { expr, body, .. } => self.single(expr, env) && self.single(body, env),
            E::FuncCall { name, args, .. } if args.is_empty() => match env.lookup_func(name, 0) {
                Some(Callee::Arg { frame, .. }) => self.arg_is_single(&frame),
                // A call to a `def` with no parameters yields what its body does (#5263).
                Some(Callee::Def {
                    params: [],
                    body,
                    env: def_env,
                    ..
                }) => self
                    .in_def_body(body, || self.single(body, &def_env))
                    .unwrap_or(false),
                _ => false,
            },
            E::Builtin(builtin) => {
                pure_builtin(builtin)
                    && !matches!(builtin, Builtin::Path(_))
                    && builtin_args(builtin).iter().all(|a| self.single(a, env))
            }
            _ => false,
        }
    }

    /// Whether evaluating `expr` in `env` has no side effect and always
    /// terminates, so that collecting its outputs ([`Self::eager`]) cannot
    /// be told from producing them one at a time. Conservative: no call to a
    /// `def` with parameters or one that reaches itself (a call to any other is
    /// as pure as its body), no loop, no builtin that writes, reads input or
    /// halts. A closure parameter is pure when its own argument is, in its own
    /// environment.
    fn pure(&self, expr: &'e Expr, env: &Env<'e>) -> bool {
        use Expr as E;
        match expr {
            E::Identity
            | E::Literal(_)
            | E::Loc { .. }
            | E::Var(_)
            | E::TrackedVar(_)
            | E::Field(_)
            | E::Index { .. }
            | E::Slice { .. }
            | E::Iterate
            | E::RecursiveDescent
            | E::Not
            | E::Env
            | E::Format(_)
            | E::Error(None) => true,
            E::Paren(e) | E::Optional(e) | E::Negate(e) | E::Array(e) => self.pure(e, env),
            E::Error(Some(e)) => self.pure(e, env),
            E::Pipe(stages) => stages.iter().all(|e| self.pure(e, env)),
            E::Comma(items) => items.iter().all(|e| self.pure(e, env)),
            E::IndexExpr { target, key } => self.pure(target, env) && self.pure(key, env),
            E::SliceExpr { target, start, end } => {
                self.pure(target, env)
                    && start.as_deref().map_or(true, |e| self.pure(e, env))
                    && end.as_deref().map_or(true, |e| self.pure(e, env))
            }
            E::Object(entries) => entries.iter().all(|entry| {
                self.pure(&entry.value, env)
                    && match &entry.key {
                        ObjectKey::Expr(k) => self.pure(k, env),
                        ObjectKey::Literal(_) | ObjectKey::Bare => true,
                    }
            }),
            E::Arithmetic { left, right, .. }
            | E::Compare { left, right, .. }
            | E::And(left, right)
            | E::Or(left, right)
            | E::Alternative(left, right) => self.pure(left, env) && self.pure(right, env),
            E::If {
                cond,
                then_branch,
                else_branch,
            } => self.pure(cond, env) && self.pure(then_branch, env) && self.pure(else_branch, env),
            E::Try { expr, catch } => {
                self.pure(expr, env) && catch.as_deref().map_or(true, |c| self.pure(c, env))
            }
            E::StringInterpolation(parts) => parts.iter().all(|part| match part {
                StringPart::Expr(e) => self.pure(e, env),
                StringPart::Literal(_) => true,
            }),
            E::As { expr, body, .. } => self.pure(expr, env) && self.pure(body, env),
            E::FuncCall { name, args, .. } if args.is_empty() => match env.lookup_func(name, 0) {
                Some(Callee::Arg { frame, .. }) => self.arg_is_pure(&frame),
                // A call to a `def` with no parameters is as pure as its body, in the
                // definition's own scope (#5263); one that reaches itself never is.
                Some(Callee::Def {
                    params: [],
                    body,
                    env: def_env,
                    ..
                }) => self
                    .in_def_body(body, || self.pure(body, &def_env))
                    .unwrap_or(false),
                _ => false,
            },
            E::Builtin(builtin) => {
                pure_builtin(builtin) && builtin_args(builtin).iter().all(|a| self.pure(a, env))
            }
            _ => false,
        }
    }

    /// Run `f` with `body` marked as being walked, or `None` when it already is (a
    /// definition that reaches itself) or the walk is `MAX_DEF_WALK_DEPTH` definitions
    /// deep (#5263).
    fn in_def_body<T>(&self, body: &'e Expr, f: impl FnOnce() -> T) -> Option<T> {
        let key = body as *const Expr as usize;
        {
            let mut walk = self.def_walk.borrow_mut();
            if walk.contains(&key) || walk.len() >= MAX_DEF_WALK_DEPTH {
                return None;
            }
            walk.push(key);
        }
        let result = f();
        self.def_walk.borrow_mut().pop();
        Some(result)
    }

    /// `until(cond; next)` and `while(cond; update)`:
    ///
    /// ```text
    /// def until(cond; next): def _until: if cond then . else (next|_until) end; _until;
    /// def while(cond; update): def _while: if cond then ., (update | _while) else empty end; _while;
    /// ```
    ///
    /// jq runs the recursive call as a tail call, in constant stack. With a
    /// pure `cond` and step this walks the same depth-first order on a heap
    /// work list -- the condition a subexp, the step tracked -- so a loop
    /// of any length costs no native stack per iteration. Otherwise it runs
    /// the `builtin.jq` body itself.
    #[allow(clippy::too_many_arguments)]
    fn until_while(
        &self,
        cond: &'e Expr,
        step: &'e Expr,
        is_while: bool,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        if !(self.pure(cond, env) && self.pure(step, env)) {
            let name = if is_while { "_sp_while" } else { "_sp_until" };
            return self.call_prelude(name, &[cond, step], env, input, reg, sink);
        }
        // The shipped evaluator's budgets, a documented divergence from jq's
        // unbounded loop (#5292, [`crate::jq::eval::LoopBudget`]): one state per
        // test against `MAX_LOOP_ROUNDS` for the whole tree, and each branch a
        // forking round starts against `WHILE_UNTIL_MAX_STEPS`, charged when the
        // branch is entered.
        let mut counters = LoopCounters::new();
        let which = if is_while { "while" } else { "until" };
        let mut work = vec![Work::Test(input, reg, false)];
        while let Some(item) = work.pop() {
            match item {
                Work::Emit(v, r) => sink(v, r)?,
                Work::Raise(raise) => return Err(raise),
                Work::Test(v, r, forked) => {
                    // A branch a fork started is charged when it is entered (as the
                    // value and cursor evaluators charge on recursing into it), not
                    // when its siblings are queued: a consumer that stops never enters
                    // the rest. The refusal is the uncatchable resource limit (#2132).
                    let mut budget = counters.budget();
                    let charged = if forked {
                        budget.fork(which).map(drop)
                    } else {
                        Ok(())
                    };
                    charged
                        .and_then(|()| budget.charge(which))
                        .map_err(control_raise)?;
                    let conds = self.collect_outputs(cond, env, v.clone(), r.sub());
                    // A round steps in place when `cond` answers once without a
                    // trailing error; otherwise the branches it starts are forks.
                    let forks = conds.values.len() != 1 || conds.end.is_err();
                    if let Err(raise) = conds.end {
                        work.push(Work::Raise(raise));
                    }
                    for (c, _) in conds.values.into_iter().rev() {
                        match (truthy(&c), is_while) {
                            (true, true) => {
                                work.push(Work::Step(v.clone(), r.clone(), forks));
                                work.push(Work::Emit(v.clone(), r.clone()));
                            }
                            (true, false) => work.push(Work::Emit(v.clone(), r.clone())),
                            (false, true) => {}
                            (false, false) => work.push(Work::Step(v.clone(), r.clone(), forks)),
                        }
                    }
                }
                Work::Step(v, r, cond_forked) => {
                    let steps = self.collect_outputs(step, env, v, r);
                    let forks = cond_forked || steps.values.len() != 1 || steps.end.is_err();
                    if let Err(raise) = steps.end {
                        work.push(Work::Raise(raise));
                    }
                    for (next, reg) in steps.values.into_iter().rev() {
                        work.push(Work::Test(next, reg, forks));
                    }
                }
            }
        }
        Ok(())
    }

    /// `recurse(f)`, `recurse(f; cond)` and `..` (`recurse(.[]?)`):
    ///
    /// ```text
    /// def recurse(f): def r: ., (f | r); r;
    /// def recurse(f; cond): def r: ., (f | select(cond) | r); r;
    /// ```
    ///
    /// With a pure `f` (and `cond`) the same depth-first order on a heap work
    /// list, `f` tracked and `cond` a subexp (`select`'s `if`), so a deep
    /// recursion costs no native stack per level; otherwise the
    /// `builtin.jq` body. `f` of `None` is `.[]?`, which `EACH_OPT` answers.
    #[allow(clippy::too_many_arguments)]
    fn recurse(
        &self,
        f: Option<&'e Expr>,
        cond: Option<&'e Expr>,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let pure =
            f.map_or(true, |f| self.pure(f, env)) && cond.map_or(true, |c| self.pure(c, env));
        if !pure {
            let args: Vec<&'e Expr> = f.into_iter().chain(cond).collect();
            return self.call_prelude("_sp_recurse", &args, env, input, reg, sink);
        }
        // The shipped evaluator's node cap (`RECURSE_MAX_ITEMS`, a documented
        // divergence: jq's `recurse(.a)` on `null` never ends): an `f` that
        // descends a tree is uncapped until a `cond` forks a child.
        let mut cap = match f {
            None => None,
            Some(f) if is_tree_descending_f(f) => None,
            Some(_) => Some(recurse_max_items()),
        };
        let mut visited = 0usize;
        let mut work = vec![Work::Test(input, reg, false)];
        while let Some(item) = work.pop() {
            match item {
                Work::Raise(raise) => return Err(raise),
                Work::Emit(v, r) | Work::Step(v, r, _) => work.push(Work::Test(v, r, false)), // patchcov: coverage tolerate-line reason="unreachable: recurse pushes only Test and Raise items"
                Work::Test(v, r, _) => {
                    if cap.is_some_and(|cap| visited >= cap) {
                        return Err(Raise::Fatal(EvalError::resource_limit(
                            "recurse: maximum nodes exceeded",
                        )));
                    }
                    visited += recurse_node_cost(
                        r.path.as_ref().map_or(0, PathList::len) + recurse_value_size(&v),
                    );
                    sink(v.clone(), r.clone())?;
                    let children = match f {
                        Some(f) => self.collect_outputs(f, env, v, r),
                        None => {
                            let mut values = Vec::new();
                            let end = self.each(v, r, true, &mut |c, rc| {
                                values.push((c, rc));
                                Ok(())
                            });
                            Outputs { values, end }
                        }
                    };
                    if let Err(raise) = children.end {
                        work.push(Work::Raise(raise));
                    }
                    let mut kept = Vec::with_capacity(children.values.len());
                    for (child, rc) in children.values {
                        let Some(cond) = cond else {
                            kept.push((child, rc));
                            continue;
                        };
                        // `select(cond)`: `cond` a subexp on the child, the
                        // child once per truthy output.
                        let tests = self.collect_outputs(cond, env, child.clone(), rc.sub());
                        let mut verdicts = 0;
                        for (t, _) in tests.values {
                            if truthy(&t) {
                                verdicts += 1;
                                kept.push((child.clone(), rc.clone()));
                            }
                        }
                        if verdicts > 1 && cap.is_none() {
                            cap = Some(recurse_max_items());
                        }
                        // An error in `cond` ends the walk once the children
                        // kept before it are done; `f`'s own later outputs and
                        // error are never reached.
                        if let Err(raise) = tests.end {
                            work.push(Work::Raise(raise));
                            break;
                        }
                    }
                    for (child, rc) in kept.into_iter().rev() {
                        work.push(Work::Test(child, rc, false));
                    }
                }
            }
        }
        Ok(())
    }

    /// `repeat(exp)` (`def _repeat: exp, _repeat;` in jq 1.7.1): `exp` on the
    /// same input, from the entry register, round after round, which a loop
    /// is exactly. jq hangs where no round can end it; the shipped
    /// evaluator's backstops, each a documented divergence, are kept: a run
    /// of `MAX_EMPTY_REPEAT_ROUNDS` empty rounds ends the stream, and in path
    /// mode so do 1,000 rounds, with more than `REPEAT_WIDTH_BUDGET` outputs
    /// raising the uncatchable `repeat: maximum iterations exceeded`.
    fn repeat(
        &self,
        g: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        const PATH_MODE_ROUNDS: usize = MAX_REPEAT_ROUNDS;
        let tracking = reg.tracking();
        let (mut rounds, mut empty_rounds, mut outputs) = (0usize, 0usize, 0usize);
        loop {
            if tracking && rounds == PATH_MODE_ROUNDS {
                return Ok(());
            }
            rounds += 1;
            let mut produced = false;
            self.eval(g, env, input.clone(), reg.clone(), &mut |v, r| {
                produced = true;
                outputs += 1;
                if tracking && outputs > REPEAT_WIDTH_BUDGET {
                    return Err(Raise::Fatal(iterations_refusal("repeat")));
                }
                sink(v, r)
            })?;
            if produced {
                empty_rounds = 0;
            } else {
                empty_rounds += 1;
                if empty_rounds == MAX_EMPTY_REPEAT_ROUNDS {
                    return Ok(());
                }
            }
        }
    }

    /// `PATH_BEGIN … PATH_END`: a fresh register on the input; each output
    /// must be identical to where the register ended, and yields the path
    /// with the outer register restored.
    fn path_mode(
        &self,
        f: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let inner = Reg {
            path: Some(PathList::default()),
            node: input.clone(),
            nest: 0,
        };
        self.eval(f, env, input, inner, &mut |v, r| {
            if !r.intact(&v) {
                return Err(raise_msg(EvalError::invalid_path_expression(&v)));
            }
            let path = r.path.as_ref().map_or(OwnedValue::Null, PathList::to_array);
            sink(path, reg.clone())
        })
    }

    /// `getpath(p)`, the one register-aware C builtin: `p` is a subexp; on an
    /// input identical to the register's node the path is extended and the
    /// register moves to the result (`_jq_path_append`); otherwise the value
    /// is returned and the register is untouched.
    fn getpath(
        &self,
        p: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        self.eval(p, env, input.clone(), reg.sub(), &mut |path, _| {
            let OwnedValue::Array(keys) = &path else {
                return Err(raise_msg(EvalError::path_must_be_array()));
            };
            let mut value = input.clone();
            for key in &**keys {
                value = self.jv_get(&value, key)?;
            }
            if !reg.tracking() || !jv_identical(&input, &reg.node) {
                return sink(value, reg.clone());
            }
            let mut moved = reg.clone();
            let mut list = moved.path.take().unwrap_or_default();
            for key in &**keys {
                list = list.push(key.clone());
            }
            moved.path = Some(list);
            moved.node = value.clone();
            sink(value, moved)
        })
    }

    fn builtin(
        &self,
        node: &'e Expr,
        builtin: &'e Builtin,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        match builtin {
            Builtin::Path(f) => self.path_mode(f, env, input, reg, sink),
            Builtin::GetPath(p) => self.getpath(p, env, input, reg, sink),
            Builtin::Empty => Ok(()),
            // `f_min`/`f_max` (`minmax_by(x, x)`) and `f_sort` (`jv_sort(x, x)`)
            // keep the input's elements; anything but an array is the shipped
            // builtin's error.
            Builtin::Min | Builtin::Max if matches!(input, OwnedValue::Array(_)) => {
                let is_min = matches!(builtin, Builtin::Min);
                sink(min_max_by(self.mode, &input, &input, is_min)?, reg)
            }
            Builtin::Sort if matches!(input, OwnedValue::Array(_)) => {
                sink(sort_by_keys(self.mode, &input, &input, false)?, reg)
            }
            // #5390: `pick`'s fold moves its state from write to write, as
            // `=` and `|=` do, instead of running jq's `reduce` body.
            Builtin::Pick(f) if !reg.tracking() && !Self::may_retry(f, env) => {
                self.pick_native(f, env, input, reg, sink)
            }
            Builtin::Recurse => self.recurse(None, None, env, input, reg, sink),
            Builtin::RecurseF(f) => self.recurse(Some(f), None, env, input, reg, sink),
            Builtin::RecurseCond(f, c) => self.recurse(Some(f), Some(c), env, input, reg, sink),
            _ => {
                if let Some((name, args)) = prelude_call(builtin) {
                    return self.call_prelude(name, &args, env, input, reg, sink);
                }
                if let Some(why) = unsupported_builtin(builtin) {
                    return Err(unsupported(why));
                }
                self.c_builtin(node, builtin, env, input, reg, sink)
            }
        }
    }

    /// A C builtin: its arguments are subexps the interpreter evaluates itself
    /// (so a closure parameter in one resolves here), then the call is
    /// delegated with the argument values in place. It answers fresh, unless
    /// the builtin is one that hands back its input or an argument
    /// ([`kept`]), when that value itself is the answer.
    fn c_builtin(
        &self,
        node: &'e Expr,
        builtin: &'e Builtin,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        // A key handed out unpromoted would be identical to nothing it should be (#7489).
        debug_assert!(
            self.key_ids.get() || !matches!(builtin, Builtin::Keys | Builtin::KeysUnsorted),
            "hands_out_keys missed {builtin:?}"
        );
        let key_ids = self.key_ids.get();
        let kids = builtin_args(builtin);
        if kids.is_empty() {
            return emit_c_builtin(self.mode, node, builtin, &input, &[], &reg, key_ids, sink);
        }
        self.c_args(&kids, env, &input, &reg, &mut |values| {
            let mut next = values.iter();
            let call = map_builtin_subexprs(builtin, &mut |_| {
                Expr::tracked_value(next.next().cloned().unwrap_or(OwnedValue::Null))
            });
            emit_c_builtin(
                self.mode,
                &Expr::Builtin(call),
                builtin,
                &input,
                values,
                &reg,
                key_ids,
                sink,
            )
        })
    }

    /// The arguments of a C function call (`expand_call_arglist`): each a
    /// subexp on the call's input, the **last** the outermost loop
    /// (`[pow((1,2);(3,4))]` is `[1,8,1,16]` in jq 1.7.1). `k` gets the
    /// values in argument order.
    fn c_args(
        &self,
        args: &[&'e Expr],
        env: &Env<'e>,
        input: &OwnedValue,
        reg: &Reg,
        k: &mut dyn FnMut(&[OwnedValue]) -> R,
    ) -> R {
        let Some((last, init)) = args.split_last() else {
            return k(&[]);
        };
        self.eval(last, env, input.clone(), reg.sub(), &mut |v, _| {
            self.c_args(init, env, input, reg, &mut |values| {
                let mut all = values.to_vec();
                all.push(v.clone());
                k(&all)
            })
        })
    }

    /// String interpolation, `"a\(E)b"`: jq's parser builds it from
    /// `format("text")` (or the prefix's format, which the parser already
    /// put in each slot) and `_plus`, so each slot is a C argument, the last
    /// slot the outermost loop, and the result is a fresh string.
    fn interpolate(
        &self,
        parts: &'e [StringPart],
        env: &Env<'e>,
        input: &OwnedValue,
        reg: &Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let slots: Vec<&'e Expr> = parts
            .iter()
            .filter_map(|part| match part {
                StringPart::Expr(e) => Some(&**e),
                StringPart::Literal(_) => None,
            })
            .collect();
        self.c_args(&slots, env, input, reg, &mut |values| {
            let mut text = String::new();
            let mut next = values.iter();
            for part in parts {
                match part {
                    StringPart::Literal(s) => text.push_str(s),
                    StringPart::Expr(_) => {
                        if let Some(v) = next.next() {
                            text.push_str(&to_string_in(self.mode, v));
                        }
                    }
                }
            }
            sink(string(&text), reg.clone())
        })
    }

    /// The C functions the prelude's `builtin.jq` bodies call that succinctly
    /// has no builtin for. Each argument is a subexp; the sort, group and
    /// min/max helpers keep the input's elements (`jv_copy`), so their
    /// identity survives as it does in jq.
    fn hook(
        &self,
        name: &str,
        args: &'e [Expr],
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let undefined = || unsupported(format!("{name}/{} is not defined", args.len()));
        if name == "_sp_hook_match_impl" {
            return self.match_impl(args, env, input, reg, sink);
        }
        let [arg] = args else {
            return Err(undefined());
        };
        let Some(hook) = Hook::named(name) else {
            return Err(undefined());
        };
        self.eval(arg, env, input.clone(), reg.sub(), &mut |a, _| match hook {
            Hook::SortBy => sink(sort_by_keys(self.mode, &input, &a, false)?, reg.clone()),
            Hook::GroupBy => sink(sort_by_keys(self.mode, &input, &a, true)?, reg.clone()),
            Hook::MinBy => sink(min_max_by(self.mode, &input, &a, true)?, reg.clone()),
            Hook::MaxBy => sink(min_max_by(self.mode, &input, &a, false)?, reg.clone()),
            Hook::StrIndices => {
                let call =
                    Expr::Builtin(Builtin::Indices(Box::new(Expr::tracked_value(a.clone()))));
                emit_delegated(self.mode, &call, &input, &[&a], &reg, sink)
            }
            Hook::SubCaps | Hook::SubOk | Hook::SubGap | Hook::SubSplice => {
                sink(hook.over(self.mode, &input, &a)?, reg.clone())
            }
        })
    }

    /// `_match_impl(re; mode; test)`: a C function, so its three arguments
    /// are subexps (the last outermost). `test` answers `test(re; mode)`'s
    /// boolean; otherwise the array of every match, which `match/2` iterates.
    fn match_impl(
        &self,
        args: &'e [Expr],
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let kids: Vec<&'e Expr> = args.iter().collect();
        self.c_args(&kids, env, &input, &reg, &mut |values| {
            let [re, mode, test] = values else {
                // patchcov: coverage tolerate reason="unreachable: the prelude calls the hook with three arguments only"
                return Err(unsupported(format!("_match_impl/{}", values.len())));
                // patchcov: coverage end
            };
            match_impl_over(self.mode, &input, re, mode, test, &reg, sink)
        })
    }

    /// `last(g)` as jq 1.8 compiles it (`gen_last_1`, jqlang/jq#3179, #7518):
    ///
    /// ```text
    /// DUP; null; STOREV last; DUP; true; STOREV is_empty;
    /// FORK [CALL g; DUP; STOREV last; false; STOREV is_empty; BACKTRACK];
    /// LOADVN is_empty; JUMP_F L; BACKTRACK; L: LOADVN last
    /// ```
    ///
    /// `g` runs from the entry register and its movement is undone by the
    /// backtrack, as it is for a `reduce` source; the last value it emitted is
    /// answered at the entry register, and nothing at all when `g` emitted
    /// nothing (1.7.1's `reduce g as $item (null; $item)` answered `null`).
    fn last_fold(
        &self,
        g: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let last: RefCell<Option<OwnedValue>> = RefCell::new(None);
        self.eval(g, env, input, reg.clone(), &mut |v, _| {
            *last.borrow_mut() = Some(v);
            Ok(())
        })?;
        match last.into_inner() {
            Some(v) => sink(v, reg),
            None => Ok(()),
        }
    }

    fn call_prelude(
        &self,
        name: &str,
        args: &[&'e Expr],
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        // `last(g)` is bytecoded in jq 1.8 (`gen_last_1`), not a `reduce`: see
        // [`Self::last_fold`]. The 0-arity `last` is still the prelude's `.[-1]`.
        if name == "_sp_last" && args.len() == 1 {
            return self.last_fold(args[0], env, input, reg, sink);
        }
        let callee = self
            .prelude_env
            .lookup_func(name, args.len())
            .ok_or_else(|| unsupported(format!("prelude {name}/{}", args.len())))?;
        self.call(callee, args, env, input, reg, sink)
    }

    /// `CALL_JQ`: closure parameters bind the argument expressions with the
    /// caller's environment; a `$name` parameter is jq's `name as $name`
    /// desugaring, its argument a subexp, earlier parameters outermost.
    fn call(
        &self,
        callee: Callee<'e>,
        args: &[&'e Expr],
        caller: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let args: Vec<(&'e Expr, Env<'e>)> = args.iter().map(|a| (*a, caller.clone())).collect();
        self.call_with(callee, &args, input, reg, sink)
    }

    /// [`Self::call`] with each argument closing over its own environment.
    fn call_with(
        &self,
        callee: Callee<'e>,
        args: &[(&'e Expr, Env<'e>)],
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        #[cfg(test)]
        INTERP_CALLS.with(|calls| calls.set(calls.get() + 1));
        // #5379: a `def` with no parameters whose body ends in a call jq jumps to
        // runs as a loop, not as nested frames.
        let loops = matches!(
            &callee,
            Callee::Def { name, params: [], body, env } if Self::loops_in_place(env, name, body)
        );
        if loops {
            return self.call_def_loop(callee, input, reg, sink);
        }
        let _depth = self.enter_call(&callee)?;
        match callee {
            // A pure argument with at most one output is evaluated before the
            // caller's continuation runs, so a chain of reads (`def f(n): ..
            // f(n - 1)`) unwinds level by level instead of nesting every
            // level's frames under the next; nothing can tell the two apart.
            // A generator stays lazy, so `first(g)` and `limit` still stop it.
            Callee::Arg { body, env, frame } => {
                if self.arg_is_pure(&frame) && self.arg_is_single(&frame) {
                    self.eager(body, &env, input, reg, sink)
                } else {
                    self.eval(body, &env, input, reg, sink)
                }
            }
            Callee::Def {
                params, body, env, ..
            } => {
                let mut body_env = env;
                for (param, (arg, arg_env)) in params.iter().zip(args) {
                    body_env = Env::push(Frame::Arg {
                        name: param.name(),
                        body: arg,
                        env: arg_env.clone(),
                        parent: body_env.clone(),
                        pure: Cell::new(None),
                        single: Cell::new(None),
                    });
                }
                self.bind_dollars(params, body, body_env, input, reg, sink)
            }
        }
    }

    /// A call to a `def` with no parameters whose body ends in a call jq jumps
    /// to (`TAIL_CALL_JQ`, #5379), run as a loop.
    ///
    /// Each round is one [`Self::enter_call`], left before the next, so the live
    /// call count and the native stack do not grow with the number of rounds.
    /// The walk of a round's body passes through exactly what has nothing left to
    /// run after the call: the condition of an `if`, the stages of a pipe and the
    /// branches of a comma in front of it, a `def` declared in the body. It
    /// follows the input and the register from stage to stage as `eval_pipe`
    /// does, and a condition runs from `reg.sub()` as `Expr::If`'s arm does. A
    /// condition or a stage that does not [`Self::settles`] ends the walk there:
    /// that node, and the call in it, nest as before.
    #[inline(never)]
    fn call_def_loop(
        &self,
        callee: Callee<'e>,
        mut input: OwnedValue,
        mut reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let mut callee = callee;
        let mut rounds = loop_rounds();
        // Rounds taken and outputs emitted ahead of the calls, for the output bound.
        let (mut taken, mut outputs) = (0usize, 0usize);
        // The def the loop started at, which a refusal is named for.
        let Callee::Def { name: entry, .. } = &callee else {
            // patchcov: coverage tolerate reason="unreachable: call_with starts a loop for a Callee::Def only"
            return Err(unsupported("a tail loop over a closure parameter"));
            // patchcov: coverage end
        };
        let entry: &str = entry;
        loop {
            let _depth = self.enter_call(&callee)?;
            let Callee::Def { body, env, .. } = &callee else {
                // patchcov: coverage tolerate reason="unreachable: a round continues with a Callee::Def"
                return Err(unsupported("a tail loop over a closure parameter"));
                // patchcov: coverage end
            };
            let mut env = env.clone();
            let mut expr: &'e Expr = body;
            let next = loop {
                match expr {
                    Expr::Paren(inner) => expr = inner,
                    Expr::FuncDef {
                        name,
                        params,
                        body,
                        then,
                        ..
                    } => {
                        env = Env::push(Frame::Def {
                            name,
                            params,
                            body,
                            parent: env.clone(),
                            tail: Cell::new(None),
                        });
                        expr = then;
                    }
                    Expr::FuncCall { name, args, .. } if args.is_empty() => {
                        match env.lookup_func(name, 0) {
                            Some(next @ Callee::Def { params: [], .. }) => break next,
                            // patchcov: coverage tolerate reason="defensive: declared_tail_call named a call that is not to a def with no parameters (a def of that name taking some)"
                            _ => return self.eval(expr, &env, input, reg, sink),
                            // patchcov: coverage end
                        }
                    }
                    Expr::If {
                        cond,
                        then_branch,
                        else_branch,
                    } if Self::settles(cond) => {
                        let Some((c, _)) = self.one(cond, &env, input.clone(), reg.sub())? else {
                            return Ok(());
                        };
                        expr = if truthy(&c) { then_branch } else { else_branch };
                    }
                    // `gen_destructure` with a plain `$var`, as `Expr::As`'s arm: the
                    // source runs from `reg.sub()` and the body from the register at entry.
                    Expr::As {
                        expr: source,
                        var,
                        body: as_body,
                    } if Self::settles(source) => {
                        let Some((v, _)) = self.one(source, &env, input.clone(), reg.sub())? else {
                            return Ok(());
                        };
                        env = env.var_ref(var, v);
                        expr = as_body;
                    }
                    Expr::Pipe(stages)
                        if stages.len() > 1
                            && stages[..stages.len() - 1].iter().all(Self::settles) =>
                    {
                        let (last, before) = stages.split_last().expect("two or more stages");
                        for stage in before {
                            let Some((v, r)) = self.one(stage, &env, input, reg)? else {
                                return Ok(());
                            };
                            (input, reg) = (v, r);
                        }
                        expr = last;
                    }
                    Expr::Comma(items) if !items.is_empty() => {
                        let (last, before) = items.split_last().expect("one or more items");
                        for item in before {
                            let mut emitted = 0usize;
                            self.eval(item, &env, input.clone(), reg.clone(), &mut |v, r| {
                                emitted += 1;
                                sink(v, r)
                            })?;
                            outputs = outputs.saturating_add(emitted);
                            if outputs > MAX_LOOP_OUTPUTS && taken >= OUTPUT_BUDGET_AFTER_ROUNDS {
                                return Err(Raise::Fatal(outputs_refusal(
                                    entry.strip_prefix("_sp_").unwrap_or(entry),
                                    0,
                                )));
                            }
                        }
                        expr = last;
                    }
                    _ => return self.eval(expr, &env, input, reg, sink),
                }
            };
            rounds = rounds.checked_sub(1).ok_or_else(|| {
                Raise::Fatal(named_depth_refusal(
                    entry.strip_prefix("_sp_").unwrap_or(entry),
                    0,
                ))
            })?;
            callee = next;
            taken += 1;
        }
    }

    /// Whether a call to the `def` `name` with no parameters, whose body is `body` and whose
    /// frame is the innermost of `env`, runs as a loop (#5379): its spine ends in a call to
    /// the def itself or to one declared in it. Asked on every call, so remembered on the frame.
    fn loops_in_place(env: &Env<'e>, name: &str, body: &'e Expr) -> bool {
        let tail = match env.0.as_deref() {
            Some(Frame::Def { tail, .. }) => tail,
            // A prelude definition's env is the prelude's frame: its memo is on the definition.
            Some(Frame::Prelude { prelude, .. }) => match prelude.find(name, 0) {
                Some(def) => &def.tail,
                None => return declared_tail_call(body, name), // patchcov: coverage tolerate-line reason="unreachable: a Callee::Def of the prelude's frame was found there by name"
            },
            _ => return declared_tail_call(body, name), // patchcov: coverage tolerate-line reason="unreachable: a Callee::Def's env is its own Def frame or the prelude's"
        };
        if let Some(known) = tail.get() {
            return known;
        }
        let known = declared_tail_call(body, name);
        tail.set(Some(known));
        known
    }

    /// Whether a tail loop may run `expr` to its one output before the call it leads to
    /// (#5379): the question the shipped evaluators ask ([`stage_settles`]), of the program as
    /// written. A call to a def is a call by name here and is not followed, so a stage that
    /// calls one nests, where on the shipped routes it settles when the def's body does.
    fn settles(expr: &Expr) -> bool {
        stage_settles(expr, true)
    }

    /// `expr`'s one output, for an `expr` that [`Self::settles`] says yields at
    /// most one: `None` if it yields nothing. A second output is raised, not dropped.
    fn one(
        &self,
        expr: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
    ) -> Result<Option<(OwnedValue, Reg)>, Raise> {
        let mut out = None;
        let mut more = false;
        self.eval(expr, env, input, reg, &mut |v, r| {
            if out.is_some() {
                more = true; // patchcov: coverage tolerate-line reason="unreachable while stage_settles admits only stages that answer at most once"
            } else {
                out = Some((v, r));
            }
            Ok(())
        })?;
        if more {
            // patchcov: coverage tolerate reason="unreachable while stage_settles admits only stages that answer at most once; kept so a mis-admission is loud, not a lost output"
            return Err(unsupported(
                "a stage a tail loop ran ahead of its call answered more than once",
            ));
            // patchcov: coverage end
        }
        Ok(out)
    }

    /// The recursion guard every closure call passes through, as every
    /// unbounded recursion does once per level (ADR-0025): refuse once the
    /// thread's registered native stack is half spent, or past
    /// `MAX_EVAL_FRAMES` live calls, with the shipped evaluator's uncatchable
    /// `exceeded maximum recursion depth`.
    fn enter_call(&self, callee: &Callee<'e>) -> Result<DepthGuard<'_>, Raise> {
        let depth = self.depth.get() + 1;
        if depth > MAX_EVAL_FRAMES || native_stack_exhausted() {
            return Err(Raise::Fatal(match callee {
                Callee::Def { name, params, .. } => {
                    named_depth_refusal(name.strip_prefix("_sp_").unwrap_or(name), params.len())
                }
                Callee::Arg { .. } => shared_arg_depth_refusal(),
            }));
        }
        self.depth.set(depth);
        Ok(DepthGuard(&self.depth))
    }

    fn bind_dollars(
        &self,
        params: &'e [Param],
        body: &'e Expr,
        env: Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let Some((param, rest)) = params.split_first() else {
            return self.eval(body, &env, input, reg, sink);
        };
        let Param::Dollar(name) = param else {
            return self.bind_dollars(rest, body, env, input, reg, sink);
        };
        let callee = env
            .lookup_func(name, 0)
            .ok_or_else(|| unsupported(format!("${name} parameter")))?;
        self.call(callee, &[], &env, input.clone(), reg.sub(), &mut |v, _| {
            let env = env.var_ref(name, v);
            self.bind_dollars(rest, body, env, input.clone(), reg.clone(), sink)
        })
    }

    /// `_modify(paths; update)` (`|=`, the arithmetic update-assignments and
    /// `//=`) outside path mode, with jq 1.7.1's body's meaning:
    ///
    /// ```text
    /// def _modify(paths; update):
    ///     reduce path(paths) as $p ([., []];
    ///         . as $dot | null | label $out | ($dot[0] | getpath($p)) as $v
    ///         | (($v | update | (., break $out) as $v | $dot | setpath([0] + $p; $v)),
    ///            ($dot | setpath([1, (.[1] | length)]; $p))))
    ///     | . as $dot | $dot[0] | delpaths($dot[1]);
    /// ```
    ///
    /// For each path of `paths` (computed on the input, lazily), the value
    /// there in the state so far goes through `update`. Its first output is
    /// written there, and a `break` to the fold's own label ends the update
    /// (jq's `(., break $out)`); an update with no output queues the path for
    /// deletion, all of them deleted together at the end. The state moves
    /// from write to write, so a uniquely owned document is written in place
    /// rather than copied per path. The caller has checked that neither
    /// `update` nor `paths` can retry ([`Self::may_retry`]): a `?//` in the
    /// update catches the fold's `break`, and one in `paths` catches any
    /// error the update or its write raises (the fold runs inside the path
    /// generator's fork), and either retry re-reads `_modify`'s
    /// `LOADVN`-emptied variables, which only jq's body reproduces.
    fn modify_native(
        &self,
        paths: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        update: &mut Update<'_, 'e>,
        sink: &mut Sink<'_>,
    ) -> R {
        let generated = input.clone();
        let state = RefCell::new(input);
        let mut deletions: Vec<OwnedValue> = Vec::new();
        let mut deletions_null = false;
        self.paths_then_writes(paths, env, generated, &reg, &mut |path| {
            let OwnedValue::Array(keys) = &path else {
                return Err(unsupported("a path that is not an array")); // patchcov: coverage tolerate-line reason="unreachable: path() emits arrays only"
            };
            let label = self.next_label.get();
            self.next_label.set(label + 1);
            let current = self.getpath_value(&state.borrow(), keys)?;
            let mut wrote = false;
            let result = update(self, current, &mut |u| {
                let before = state.replace(OwnedValue::Null);
                let after = set_path_in(self.mode, before, keys, u).map_err(raise_eval)?;
                *state.borrow_mut() = after;
                wrote = true;
                Err(Raise::Break(label))
            });
            match result {
                Err(Raise::Break(id)) if id == label => Ok(()),
                Err(Raise::Error(e)) if is_label_payload(&e, label) => {
                    // `_modify`'s `label $out` stops on an error equal to its own
                    // value (`{"__jq": label}`), so this `reduce` step produces no
                    // output and the fold state `[doc, dels]` becomes `null`: both
                    // halves are `null` (`dels` stays `null` until a later step
                    // deletes a path, else the closing `delpaths` raises
                    // `Paths must be specified as an array`) (#8371).
                    *state.borrow_mut() = OwnedValue::Null;
                    deletions.clear();
                    deletions_null = true;
                    Ok(())
                }
                Ok(()) => {
                    // No `?//` can have caught the `break`, so no output was
                    // written: the path is deleted.
                    debug_assert!(!wrote, "a write without its break");
                    deletions_null = false;
                    deletions.push(path.clone());
                    Ok(())
                }
                Err(other) => Err(other),
            }
        })?;
        let state = state.into_inner();
        if deletions_null {
            return Err(Raise::Error(EvalError::paths_must_be_array()));
        }
        let result = if deletions.is_empty() {
            state
        } else {
            super::eval::delpaths_jq_owned(state, OwnedValue::Array(deletions.into()))
                .map_err(raise_eval)?
        };
        sink(result, reg)
    }

    /// `_assign(paths; $value)` (`=`) outside path mode: `def _assign(paths;
    /// $value): reduce path(paths) as $p (.; setpath($p; $value));` -- the
    /// value a `$` parameter (a subexp, its outputs the outer loop), and the
    /// state moved from write to write.
    fn assign_native(
        &self,
        paths: &'e Expr,
        value: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let write = |paths: &'e Expr, input: OwnedValue, v: &OwnedValue, reg: &Reg| {
            let generated = input.clone();
            let state = RefCell::new(input);
            self.paths_then_writes(paths, env, generated, reg, &mut |path| {
                let OwnedValue::Array(keys) = &path else {
                    return Err(unsupported("a path that is not an array")); // patchcov: coverage tolerate-line reason="unreachable: path() emits arrays only"
                };
                let before = state.replace(OwnedValue::Null);
                let after = set_path_in(self.mode, before, keys, v.clone()).map_err(raise_eval)?;
                *state.borrow_mut() = after;
                Ok(())
            })?;
            Ok(state.into_inner())
        };
        // One value: take it before the paths run, so nothing here holds the
        // input once they are done and the write can be in place (#5256).
        if self.single(value, env) {
            let mut assigned = None;
            self.eval(value, env, input.clone(), reg.sub(), &mut |v, _| {
                assigned = Some(v);
                Ok(())
            })?;
            let Some(v) = assigned else { return Ok(()) };
            return sink(write(paths, input, &v, &reg)?, reg);
        }
        self.eval(value, env, input.clone(), reg.sub(), &mut |v, _| {
            sink(write(paths, input.clone(), &v, &reg)?, reg.clone())
        })
    }

    /// `pick(paths)` outside path mode, with jq 1.7.1's body's meaning:
    ///
    /// ```text
    /// def pick(pathexps): . as $in
    ///   | reduce path(pathexps) as $a (null; setpath($a; $in | getpath($a)));
    /// ```
    ///
    /// Each path of `paths` (computed on the input) is read from the input and
    /// written into a state that starts as `null`. The state moves from write
    /// to write, so the containers it builds are written in place rather than
    /// copied per path: jq's body, run by the interpreter, held the state and
    /// copied it once per path, quadratic in the paths picked (#5390). (A pick
    /// of a whole container shares it with the input, and the first write
    /// inside it copies that one container, once.) The caller has checked that
    /// `paths` cannot retry ([`Self::may_retry`]) and that no path is being
    /// tracked: inside `path(...)` or an assignment's target `pick` keeps its
    /// prelude body, as `=` does. `Interp` runs jq programs only, as
    /// [`Self::assign_native`] relies on, so the writes are `JqSemantics`'.
    fn pick_native(
        &self,
        paths: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let source = input.clone();
        let state = RefCell::new(OwnedValue::Null);
        self.paths_then_writes(paths, env, input, &reg, &mut |path| {
            let OwnedValue::Array(keys) = &path else {
                return Err(unsupported("a path that is not an array")); // patchcov: coverage tolerate-line reason="unreachable: path() emits arrays only"
            };
            let picked = self.getpath_value(&source, keys)?;
            let before = state.replace(OwnedValue::Null);
            let after = set_path_in(self.mode, before, keys, picked).map_err(raise_eval)?;
            *state.borrow_mut() = after;
            Ok(())
        })?;
        sink(state.into_inner(), reg)
    }

    /// `path(paths)` on `input`, each path handed to `write` in order -- but
    /// with up to [`WRITE_LOOKAHEAD`] of them held back until the paths are
    /// done (#5256). The path evaluator holds the document it runs on until
    /// it returns, so a write made while it runs finds the state shared and
    /// copies the container it writes into: one copy per `reduce` step, the
    /// fold quadratic. Held back, the writes find the state alone, and
    /// `write`'s `make_mut` writes in place, as jq's does.
    ///
    /// Nothing observable moves: a write is pure, and the paths run on the
    /// input, not on what the writes make. An error from `paths` after some
    /// paths were held back is raised after their writes, so a write's own
    /// error, which jq reaches first, still wins. Only when `paths` has an
    /// effect of its own (`input`, `debug`) are the writes not held, since a
    /// write that fails would otherwise no longer stop it. The first
    /// `WRITE_LOOKAHEAD` paths are held at most: a longer run of paths writes
    /// as it goes, from there, as before.
    fn paths_then_writes(
        &self,
        paths: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: &Reg,
        write: &mut dyn FnMut(OwnedValue) -> R,
    ) -> R {
        let mut hold = if self.pure(paths, env) {
            WRITE_LOOKAHEAD
        } else {
            0
        };
        let mut held: Vec<OwnedValue> = Vec::new();
        let generated = self.path_mode(paths, env, input, reg.clone(), &mut |path, _| {
            if hold == 0 {
                return write(path);
            }
            held.push(path);
            if held.len() == hold {
                hold = 0;
                for path in core::mem::take(&mut held) {
                    write(path)?;
                }
            }
            Ok(())
        });
        // A write's error is the one jq raises first.
        for path in held {
            write(path)?;
        }
        generated
    }

    /// `getpath(p)`'s value on `root` (`jv_getpath`): each key in turn,
    /// as `.[k]` reads it.
    fn getpath_value(&self, root: &OwnedValue, keys: &ArrayVec) -> Result<OwnedValue, Raise> {
        let mut value = root.clone();
        for key in &**keys {
            value = self.jv_get(&value, key)?;
        }
        Ok(value)
    }

    /// Whether evaluating `expr` in `env` can catch an error raised *after*
    /// one of its outputs -- only a `?//` (`DESTRUCTURE_ALT`) can, here or in
    /// a `def` or closure argument it reaches. Conservative: a call it cannot
    /// see into counts as one that can.
    fn may_retry(expr: &'e Expr, env: &Env<'e>) -> bool {
        let mut seen: Vec<usize> = Vec::new();
        Self::may_retry_in(expr, env, &mut seen)
    }

    fn may_retry_in(expr: &'e Expr, env: &Env<'e>, seen: &mut Vec<usize>) -> bool {
        any_subexpr(expr, &mut |e| match e {
            Expr::AsPattern { patterns, .. }
            | Expr::Reduce { patterns, .. }
            | Expr::Foreach { patterns, .. }
                if patterns.len() > 1 =>
            {
                true
            }
            Expr::FuncCall { name, args, .. } => match env.lookup_func(name, args.len()) {
                Some(Callee::Def {
                    body, env: def_env, ..
                }) => {
                    let key = body as *const Expr as usize;
                    if seen.contains(&key) {
                        return false;
                    }
                    seen.push(key);
                    Self::may_retry_in(body, &def_env, seen)
                }
                Some(Callee::Arg {
                    body, env: arg_env, ..
                }) => {
                    let key = body as *const Expr as usize;
                    if seen.contains(&key) {
                        return false;
                    }
                    seen.push(key);
                    Self::may_retry_in(body, &arg_env, seen)
                }
                None => false,
            },
            Expr::DefCall { .. } | Expr::Shared(_) | Expr::NamespacedCall { .. } => true, // patchcov: coverage tolerate-line reason="unreachable: runs() declines these, so route never hands the interpreter one"
            _ => false,
        })
    }

    /// `gen_update`/`gen_definedor_assign`: `DUP; VALUE; STOREV tmp;
    /// _modify(path; . op $tmp)`. `VALUE` is tracked (not a subexp), so its
    /// register effect carries into the `_modify` call.
    #[allow(clippy::too_many_arguments)]
    fn update_with(
        &self,
        name: &str,
        path: &'e Expr,
        value: &'e Expr,
        env: &Env<'e>,
        input: OwnedValue,
        reg: Reg,
        sink: &mut Sink<'_>,
    ) -> R {
        let modify = |t: OwnedValue, reg_t: Reg, input: OwnedValue, sink: &mut Sink<'_>| {
            if !reg_t.tracking() && !Self::may_retry(path, env) {
                // `. op $t` and `. // $t` are single-valued and catch nothing.
                let mut update =
                    |_: &Self, v: OwnedValue, emit: &mut dyn FnMut(OwnedValue) -> R| {
                        emit(compound_step(self.mode, name, &v, &t)?)
                    };
                return self.modify_native(path, env, input, reg_t, &mut update, sink);
            }
            // `path` closes over the caller's environment; the re-read
            // `$__sp_t` over one that binds the value just computed.
            let env_t = env.var_ref(T_VAR, t);
            let callee = self
                .prelude_env
                .lookup_func(name, 2)
                .ok_or_else(|| unsupported(format!("prelude {name}/2")))?;
            let args = [(path, env.clone()), (&self.prelude.t_var, env_t)];
            self.call_with(callee, &args, input, reg_t, sink)
        };
        // One value: take it before the paths run, so the input is handed on
        // rather than kept here, and the write can be in place (#5256).
        if self.single(value, env) {
            let mut computed = None;
            self.eval(value, env, input.clone(), reg, &mut |t, reg_t| {
                computed = Some((t, reg_t));
                Ok(())
            })?;
            let Some((t, reg_t)) = computed else {
                return Ok(());
            };
            return modify(t, reg_t, input, sink);
        }
        self.eval(value, env, input.clone(), reg, &mut |t, reg_t| {
            modify(t, reg_t, input.clone(), sink)
        })
    }
}

/// `RANGE`: the start value itself first, then computed successors, each
/// at `reg`, while below `end`. Past `MAX_RANGE_TOTAL` values it raises the
/// shipped evaluator's uncatchable cap (a documented divergence: jq's
/// `range` is bounded only by memory).
fn range_values(start: OwnedValue, end: &OwnedValue, reg: &Reg, sink: &mut Sink<'_>) -> R {
    let (Some(mut cur), Some(max)) = (number_f64(&start), number_f64(end)) else {
        return Err(Raise::Error(EvalError::new("Range bounds must be numeric")));
    };
    let mut first = Some(start);
    let mut emitted = 0;
    // `RANGE` stops only on `>=`, which a NaN bound never is.
    loop {
        if cur >= max {
            return Ok(());
        }
        emitted += 1;
        if emitted > MAX_RANGE_TOTAL {
            return Err(Raise::Fatal(range_max_exceeded_error())); // patchcov: coverage tolerate-line reason="expensive: reached only after MAX_RANGE_TOTAL (2^24) values have been emitted, seconds of CPU and no test of the 2^26-value kind is cheap; the cap is pinned by the each_range_batches_* unit tests (#5292)"
        }
        let value = first.take().unwrap_or_else(|| number_owned(cur));
        sink(value, reg.clone())?;
        cur += 1.0;
    }
}

/// One step of an arithmetic update-assignment or `//=`, named by its prelude
/// definition: `. op $t` (`binop_plus`'s operand rule included), or
/// `. // $t`.
fn compound_step(
    mode: EvalTag,
    name: &str,
    v: &OwnedValue,
    t: &OwnedValue,
) -> Result<OwnedValue, Raise> {
    let op = match name {
        "_sp_upd_alt" => return Ok(if truthy(v) { v.clone() } else { t.clone() }),
        "_sp_upd_add" => ArithOp::Add,
        "_sp_upd_sub" => ArithOp::Sub,
        "_sp_upd_mul" => ArithOp::Mul(MergeFlags::default()),
        "_sp_upd_div" => ArithOp::Div,
        _ => ArithOp::Mod,
    };
    combine_in(mode, op, v, t).map_err(raise_eval)
}

/// What [`Interp::collect_outputs`] gathered: every output with its register,
/// and how the expression ended.
struct Outputs {
    values: Vec<(OwnedValue, Reg)>,
    end: R,
}

/// One item of a native loop's depth-first work list
/// ([`Interp::until_while`], [`Interp::recurse`]), pushed in reverse so the
/// list pops in jq's order.
enum Work {
    /// Hand this output to the consumer.
    Emit(OwnedValue, Reg),
    /// Run the loop's condition (or `recurse`'s visit) on this value; the flag is
    /// whether the round that produced it forked (#5292, `LoopBudget`), which is
    /// charged when the branch is entered.
    Test(OwnedValue, Reg, bool),
    /// Run the loop's step on this value; the flag is whether `cond` forked.
    Step(OwnedValue, Reg, bool),
    /// Raise the error a condition or step ended in, once the work it
    /// produced before the error is done.
    Raise(Raise),
}

/// Lowers the live-call count when a call returns.
struct DepthGuard<'a>(&'a Cell<u32>);

impl Drop for DepthGuard<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

/// Whether `error` is `error({"__jq": id})`: the error a `break $label` is.
fn is_label_payload(error: &EvalError, id: u64) -> bool {
    let super::error::EvalErrorPayload::Value(OwnedValue::Object(map)) = &error.value else {
        return false;
    };
    map.len() == 1
        && map
            .get("__jq")
            .and_then(OwnedValue::as_f64)
            .is_some_and(|n| n == id as f64)
}

/// The fold's input as `DUPN` leaves it: `gen_reduce` starts each loop with
/// `DUPN`, which *moves* the input out of a stack slot that `INIT`'s fork
/// point shares, so every `INIT` output after the first runs `SOURCE` on
/// `null` (`{"a":1} | [reduce .a as $i ((1,2); [$i,.])]` is `[[1,1],[null,2]]`
/// in jq 1.7.1 and 1.8.2, which value mode already reproduces). `gen_foreach`
/// did the same in jq 1.7.1; jq 1.8 dropped its `DUPN` (jqlang/jq#3266, #7519).
struct FoldInput(RefCell<Option<OwnedValue>>);

impl FoldInput {
    fn new(input: OwnedValue) -> Self {
        Self(RefCell::new(Some(input)))
    }

    fn take(&self) -> OwnedValue {
        self.0.borrow_mut().take().unwrap_or(OwnedValue::Null)
    }
}

/// The prelude's C helpers of one argument ([`Interp::hook`]), which the call machine runs as
/// [`vm`]'s `Insn::Hook` (#8311).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hook {
    SortBy,
    GroupBy,
    MinBy,
    MaxBy,
    StrIndices,
    /// `sub`'s named-capture objects, one per match ([`sub_captures`]).
    SubCaps,
    /// Whether one match's replacements may be added to a string ([`sub_inserts_ok`]).
    SubOk,
    /// The text between the previous match and match `i` ([`sub_gap`]).
    SubGap,
    /// `sub`'s result strings from the matches and each match's replacements ([`sub_splice`]).
    SubSplice,
}

impl Hook {
    /// The helper a prelude body calls as `name` (`_sort_by_impl` is `_sp_hook_sort_by`).
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "_sp_hook_sort_by" => Self::SortBy,
            "_sp_hook_group_by" => Self::GroupBy,
            "_sp_hook_min_by" => Self::MinBy,
            "_sp_hook_max_by" => Self::MaxBy,
            "_sp_hook_strindices" => Self::StrIndices,
            "_sp_hook_sub_caps" => Self::SubCaps,
            "_sp_hook_sub_ok" => Self::SubOk,
            "_sp_hook_sub_gap" => Self::SubGap,
            "_sp_hook_sub_splice" => Self::SubSplice,
            _ => return None,
        })
    }

    /// The helper over its input and its argument's value, as jq's C function answers: the
    /// sort, group and min/max helpers keep the input's elements, and `_strindices` is the
    /// existing evaluator's `indices` of a string in a string.
    fn over(self, mode: EvalTag, input: &OwnedValue, a: &OwnedValue) -> Result<OwnedValue, Raise> {
        match self {
            Self::SortBy => sort_by_keys(mode, input, a, false),
            Self::GroupBy => sort_by_keys(mode, input, a, true),
            Self::MinBy => min_max_by(mode, input, a, true),
            Self::MaxBy => min_max_by(mode, input, a, false),
            Self::SubCaps => sub_captures(input),
            Self::SubOk => Ok(OwnedValue::Bool(sub_inserts_ok(input))),
            Self::SubGap => sub_gap(input),
            Self::SubSplice => sub_splice(input),
            Self::StrIndices => {
                let call =
                    Expr::Builtin(Builtin::Indices(Box::new(Expr::tracked_value(a.clone()))));
                let (outputs, control) = delegate_eval(mode, &call, input);
                if let Some(control) = control {
                    return Err(control_raise(control));
                }
                match outputs.into_iter().next() {
                    Some(v) => Ok(v),
                    // patchcov: coverage tolerate-line reason="unreachable: `indices` of a string in a string answers once"
                    None => Err(unsupported("_strindices answered nothing")),
                }
            }
        }
    }
}

/// What a `sub` helper is given when the prelude body did not build its input.
fn sub_shape() -> Raise {
    // patchcov: coverage tolerate-line reason="unreachable: the machine's `_sp_sub` builds every helper's input"
    unsupported("a sub helper over a value of the wrong shape")
}

/// A match object's number field (`offset`, `length`), a codepoint count.
fn match_count(object: &OwnedValue, key: &str) -> Result<usize, Raise> {
    match object {
        OwnedValue::Object(map) => map
            .get(key)
            .and_then(OwnedValue::as_f64)
            .map(|n| n as usize)
            .ok_or_else(sub_shape),
        _ => Err(sub_shape()),
    }
}

/// `sub`'s per-match capture object: `reduce (.captures[] | select(.name != null) | {(.name):
/// .string}) as $pair ({}; . + $pair)` over each match of the array `edits`, the later of two
/// captures of one name replacing the earlier (#8232).
fn sub_captures(edits: &OwnedValue) -> Result<OwnedValue, Raise> {
    let OwnedValue::Array(edits) = edits else {
        return Err(sub_shape());
    };
    let mut all = Vec::with_capacity(edits.len());
    for edit in edits {
        let mut named = FieldMap::new();
        let OwnedValue::Object(edit) = edit else {
            return Err(sub_shape());
        };
        if let Some(OwnedValue::Array(captures)) = edit.get("captures") {
            for capture in captures {
                let OwnedValue::Object(capture) = capture else {
                    return Err(sub_shape());
                };
                match capture.get("name") {
                    Some(OwnedValue::String(name)) => {
                        let value = capture.get("string").cloned().unwrap_or(OwnedValue::Null);
                        named.insert(String::from(&**name), value);
                    }
                    Some(OwnedValue::Null) | None => {}
                    // patchcov: coverage tolerate-line reason="unreachable: a capture's name is a string or null"
                    Some(_) => return Err(sub_shape()),
                }
            }
        }
        all.push(OwnedValue::Object(named.into()));
    }
    Ok(OwnedValue::Array(all.into()))
}

/// Whether every replacement of one match is a string or `null`, the two values `$gap + $insert`
/// adds to a string without an error; otherwise the prelude body raises jq's own error from `+`.
fn sub_inserts_ok(inserts: &OwnedValue) -> bool {
    match inserts {
        OwnedValue::Array(items) => items
            .iter()
            .all(|v| matches!(v, OwnedValue::String(_) | OwnedValue::Null)),
        _ => false,
    }
}

/// The codepoint offset `want` as a byte offset into `text`, from a cursor `(codepoints, bytes)`
/// that only moves forward unless asked for an earlier offset, and stops at the end.
fn byte_at(text: &str, cursor: &mut (usize, usize), want: usize) -> usize {
    if want < cursor.0 {
        *cursor = (0, 0);
    }
    for c in text[cursor.1..].chars() {
        if cursor.0 == want {
            break;
        }
        cursor.0 += 1;
        cursor.1 += c.len_utf8();
    }
    cursor.1
}

/// `$in[$previous:$offset]` for the `i`th match of `edits`, `$previous` the end of the match
/// before it (0 for the first): `sub`'s `$gap`.
fn sub_gap(input: &OwnedValue) -> Result<OwnedValue, Raise> {
    let OwnedValue::Array(parts) = input else {
        return Err(sub_shape());
    };
    let [OwnedValue::String(text), OwnedValue::Array(edits), i] = &parts[..] else {
        return Err(sub_shape());
    };
    let i = i.as_f64().ok_or_else(sub_shape)? as usize;
    let previous = match i.checked_sub(1).and_then(|p| edits.get(p)) {
        Some(edit) => match_count(edit, "offset")? + match_count(edit, "length")?,
        None => 0,
    };
    let offset = match_count(edits.get(i).ok_or_else(sub_shape)?, "offset")?;
    let text: &str = text;
    let mut cursor = (0, 0);
    let from = byte_at(text, &mut cursor, previous);
    let to = if offset > previous {
        byte_at(text, &mut cursor, offset)
    } else {
        from
    };
    Ok(string(&text[from..to]))
}

/// `sub`'s results, as jq 1.7.1's `reduce` over the matches builds them (#8232): `result[$ix]` is
/// the concatenation, in match order, of `$gap + $inserts[$ix]` over each match that has an
/// `$ix`th replacement, one output per index up to the longest match's count, each followed by
/// the text after the last match. `$gap` is the text since the previous match's end. Every
/// replacement is a string or `null` (which adds nothing): [`sub_inserts_ok`] has seen to it.
fn sub_splice(input: &OwnedValue) -> Result<OwnedValue, Raise> {
    let OwnedValue::Array(parts) = input else {
        return Err(sub_shape());
    };
    let [OwnedValue::String(text), OwnedValue::Array(edits), OwnedValue::Array(inserts)] =
        &parts[..]
    else {
        return Err(sub_shape());
    };
    if edits.len() != inserts.len() {
        return Err(sub_shape());
    }
    let text: &str = text;
    let mut cursor = (0, 0);
    let mut previous = 0;
    let mut results: Vec<String> = Vec::new();
    for (edit, inserts) in edits.iter().zip(inserts.iter()) {
        let OwnedValue::Array(inserts) = inserts else {
            return Err(sub_shape());
        };
        let (offset, length) = (match_count(edit, "offset")?, match_count(edit, "length")?);
        let gap = if offset > previous {
            let from = byte_at(text, &mut cursor, previous);
            let to = byte_at(text, &mut cursor, offset);
            &text[from..to]
        } else {
            ""
        };
        if results.len() < inserts.len() {
            results.resize(inserts.len(), String::new());
        }
        for (result, insert) in results.iter_mut().zip(inserts.iter()) {
            result.push_str(gap);
            match insert {
                OwnedValue::String(s) => result.push_str(s),
                OwnedValue::Null => {}
                _ => return Err(sub_shape()),
            }
        }
        previous = offset + length;
    }
    let tail = &text[byte_at(text, &mut cursor, previous)..];
    Ok(OwnedValue::Array(
        results
            .into_iter()
            .map(|mut result| {
                result.push_str(tail);
                string(&result)
            })
            .collect::<Vec<_>>()
            .into(),
    ))
}

/// `type_error2`: `"<kind> (<dump>) and <kind> (<dump>) <msg>"`.
fn type_error2(a: &OwnedValue, b: &OwnedValue, msg: &str) -> Raise {
    Raise::Error(EvalError::new(format!(
        "{} ({}) and {} ({}) {msg}",
        a.type_name(),
        dump_truncated_with(EvalTag::Jq, a),
        b.type_name(),
        dump_truncated_with(EvalTag::Jq, b)
    )))
}

/// `_sort_by_impl`/`_group_by_impl`: a stable sort of the input's elements by
/// `keys` (`jv_sort`/`jv_group`), grouping runs of equal keys when `group`.
fn sort_by_keys(
    mode: EvalTag,
    input: &OwnedValue,
    keys: &OwnedValue,
    group: bool,
) -> Result<OwnedValue, Raise> {
    let (OwnedValue::Array(items), OwnedValue::Array(ks)) = (input, keys) else {
        return Err(type_error2(
            input,
            keys,
            "cannot be sorted, as they are not both arrays",
        ));
    };
    if items.len() != ks.len() {
        return Err(type_error2(
            input,
            keys,
            "cannot be sorted, as they are not both arrays",
        ));
    }
    let mut order: Vec<usize> = (0..items.len()).collect();
    // Each key is `[f]`, so its elements are compared in place (`compare_key_arrays`, as the
    // shipped sort family does), not through the array that holds them (#8311).
    let slices: Option<Vec<&[OwnedValue]>> = ks
        .iter()
        .map(|k| match k {
            OwnedValue::Array(parts) => Some(&parts[..]),
            _ => None,
        })
        .collect();
    let has_nan = |&i: &usize| super::eval::value_has_nan(&ks[i]);
    match (&slices, mode) {
        (Some(slices), EvalTag::Jq) => super::eval::sort_like_jq(
            &mut order,
            |&a, &b| super::eval::compare_key_arrays::<JqSemantics>(slices[a], slices[b]),
            has_nan,
        ),
        _ => {
            super::eval::sort_like_jq(&mut order, |&a, &b| order_in(mode, &ks[a], &ks[b]), has_nan);
        }
    }
    if !group {
        return Ok(OwnedValue::Array(
            order.iter().map(|&i| items[i].clone()).collect(),
        ));
    }
    let mut groups: Vec<OwnedValue> = Vec::new();
    let mut current: Vec<OwnedValue> = Vec::new();
    let mut key: Option<usize> = None;
    for &i in &order {
        if let Some(k) = key {
            if !same_group(mode, &ks[k], &ks[i]) {
                groups.push(OwnedValue::Array(core::mem::take(&mut current).into()));
                key = Some(i);
            }
        } else {
            key = Some(i);
        }
        current.push(items[i].clone());
    }
    if key.is_some() {
        groups.push(OwnedValue::Array(current.into()));
    }
    Ok(OwnedValue::Array(groups.into()))
}

/// `unique` of an array as jq 1.7.1 defines it, `group_by(.) | map(.[0])`: the first element of
/// each run of equal elements, in order (#8311). Each key `[x]` compares as `x` does, so the
/// elements are their own keys, compared as `[f]` keys are ([`sort_by_keys`]): ordered by
/// [`compare_key_arrays`](super::eval::compare_key_arrays), and one run while
/// [`same_group`] holds, jq's `==` with its identity test (#8413).
fn unique_of(mode: EvalTag, items: &[OwnedValue]) -> OwnedValue {
    let mut order: Vec<usize> = (0..items.len()).collect();
    let key = |i: usize| core::slice::from_ref(&items[i]);
    let cmp = |a: usize, b: usize| match mode {
        EvalTag::Jq => super::eval::compare_key_arrays::<JqSemantics>(key(a), key(b)),
        EvalTag::Yq => super::eval::compare_key_arrays::<YqSemantics>(key(a), key(b)),
    };
    super::eval::sort_like_jq(
        &mut order,
        |&a, &b| cmp(a, b),
        |&i| super::eval::value_has_nan(&items[i]),
    );
    let mut out: Vec<OwnedValue> = Vec::new();
    let mut first: Option<usize> = None;
    for &i in &order {
        if first.map_or(true, |k| !same_group(mode, &items[k], &items[i])) {
            first = Some(i);
            out.push(items[i].clone());
        }
    }
    OwnedValue::Array(out.into())
}

/// Which `*_by` builtin [`apply_jq_by_keys`] runs in jq mode (#8611).
#[derive(Clone, Copy)]
pub(crate) enum JqByKind {
    Sort,
    Group,
    Unique,
    Min,
    Max,
}

/// Apply jq's `sort_by` / `group_by` / `unique_by` / `min_by` / `max_by` to `input` given its
/// precomputed `map([f])` `keys`, sharing [`sort_by_keys`] and [`min_max_by`] between the call
/// machine and the shipped owned-identity route (#8611).
pub(crate) fn apply_jq_by_keys(
    kind: JqByKind,
    input: &OwnedValue,
    keys: &OwnedValue,
) -> Result<OwnedValue, EvalError> {
    let res = match kind {
        JqByKind::Sort => sort_by_keys(EvalTag::Jq, input, keys, false),
        JqByKind::Group => sort_by_keys(EvalTag::Jq, input, keys, true),
        JqByKind::Unique => sort_by_keys(EvalTag::Jq, input, keys, true).map(|grouped| {
            let OwnedValue::Array(groups) = grouped else {
                return grouped;
            };
            OwnedValue::array_from(
                groups
                    .iter()
                    .map(|g| match g {
                        OwnedValue::Array(elems) => {
                            elems.first().cloned().unwrap_or(OwnedValue::Null)
                        }
                        _ => OwnedValue::Null,
                    })
                    .collect(),
            )
        }),
        JqByKind::Min => min_max_by(EvalTag::Jq, input, keys, true),
        JqByKind::Max => min_max_by(EvalTag::Jq, input, keys, false),
    };
    res.map_err(|raise| match raise {
        Raise::Error(e) | Raise::Fatal(e) => e,
        _ => EvalError::new("unexpected non-error control in *_by"),
    })
}

/// `minmax_by`: the first element with the least key, or the last with the
/// greatest; `null` for an empty array.
fn min_max_by(
    mode: EvalTag,
    values: &OwnedValue,
    keys: &OwnedValue,
    is_min: bool,
) -> Result<OwnedValue, Raise> {
    let (OwnedValue::Array(items), OwnedValue::Array(ks)) = (values, keys) else {
        return Err(type_error2(values, keys, "cannot be iterated over"));
    };
    if items.len() != ks.len() {
        return Err(type_error2(values, keys, "have wrong length"));
    }
    let Some(first) = items.first() else {
        return Ok(OwnedValue::Null);
    };
    let (mut best, mut best_key) = (first, 0);
    for i in 1..items.len() {
        let less = order_in(mode, &ks[i], &ks[best_key]) == core::cmp::Ordering::Less;
        if less == is_min {
            best = &items[i];
            best_key = i;
        }
    }
    Ok(best.clone())
}

/// Whether a builtin, given pure arguments, is pure itself ([`Interp::pure`]):
/// it writes nothing (`debug`, `stderr`), reads no input, does not halt, and
/// always terminates (no `range`, `limit` or `recurse`, whose bounds or
/// generators decide that).
fn pure_builtin(builtin: &Builtin) -> bool {
    use Builtin as B;
    matches!(
        builtin,
        B::Length
            | B::Utf8ByteLength
            | B::Type
            | B::ToString
            | B::ToNumber
            | B::Keys
            | B::KeysUnsorted
            | B::Has(_)
            | B::Contains(_)
            | B::Startswith(_)
            | B::Endswith(_)
            | B::Ltrimstr(_)
            | B::Rtrimstr(_)
            | B::Split(_)
            | B::Explode
            | B::Implode
            | B::ToJson
            | B::FromJson
            | B::Floor
            | B::Ceil
            | B::Round
            | B::Sqrt
            | B::Fabs
            | B::Min
            | B::Max
            | B::Sort
            | B::GetPath(_)
            | B::IsInfinite
            | B::IsNan
            | B::IsNormal
            | B::IsFinite
            | B::Infinite
            | B::Nan
            | B::Empty
            | B::Select(_)
            | B::Map(_)
            | B::Add
            | B::Reverse
            | B::ToEntries
            | B::FromEntries
            | B::WithEntries(_)
            | B::Arrays
            | B::Objects
            | B::Iterables
            | B::Booleans
            | B::Numbers
            | B::Normals
            | B::Finites
            | B::Strings
            | B::Nulls
            | B::Values
            | B::Scalars
            | B::Join(_)
            | B::Any
            | B::All
            | B::AnyF(_)
            | B::AllF(_)
            | B::In(_)
            | B::Inside(_)
            | B::Abs
            | B::AsciiDowncase
            | B::AsciiUpcase
            | B::First
            | B::Last
            | B::Nth(_)
            | B::Path(_)
    )
}

/// A builtin's sub-expressions, in argument order (`map_builtin_subexprs`
/// visits them in the same order).
fn builtin_args(builtin: &Builtin) -> Vec<&Expr> {
    match builtin_kids(builtin) {
        BuiltinKids::None => Vec::new(),
        BuiltinKids::One(a) => vec![a],
        BuiltinKids::Two(a, b) => vec![a, b],
        BuiltinKids::Three(a, b, c) => vec![a, b, c],
    }
}

/// Whether `E as $var | body` is the parser's binding of `inside(E)` (`parser::bind_value_args`,
/// #7474): `body` is `inside($var)` with `$var` one of the parser's unspellable argument
/// variables. `inside` is the one bound builtin whose jq definition takes a closure, not a
/// `$`-parameter, so only it has a path-mode answer the binding changes (#7843).
fn is_bound_inside(var: &str, body: &Expr) -> bool {
    super::parser::is_value_arg_var(var)
        && matches!(body, Expr::Builtin(Builtin::Inside(arg))
            if matches!(&**arg, Expr::Var(name) if name == var))
}

/// The jq-defined builtins the prelude implements, as `(definition, args)`.
fn prelude_call(builtin: &Builtin) -> Option<(&'static str, Vec<&Expr>)> {
    use Builtin as B;
    let call: (&'static str, Vec<&Expr>) = match builtin {
        B::Select(f) => ("_sp_select", vec![f]),
        B::Map(f) => ("_sp_map", vec![f]),
        B::MapValues(f) => ("_sp_map_values", vec![f]),
        B::Recurse => ("_sp_recurse", vec![]),
        B::RecurseF(f) => ("_sp_recurse", vec![f]),
        B::RecurseCond(f, c) => ("_sp_recurse", vec![f, c]),
        B::Add => ("_sp_add", vec![]),
        B::Del(f) => ("_sp_del", vec![f]),
        B::ToEntries => ("_sp_to_entries", vec![]),
        B::FromEntries => ("_sp_from_entries", vec![]),
        B::WithEntries(f) => ("_sp_with_entries", vec![f]),
        B::Reverse => ("_sp_reverse", vec![]),
        B::Paths => ("_sp_paths", vec![]),
        B::PathsFilter(f) => ("_sp_paths", vec![f]),
        B::Arrays => ("_sp_arrays", vec![]),
        B::Objects => ("_sp_objects", vec![]),
        B::Iterables => ("_sp_iterables", vec![]),
        B::Booleans => ("_sp_booleans", vec![]),
        B::Numbers => ("_sp_numbers", vec![]),
        B::Normals => ("_sp_normals", vec![]),
        B::Finites => ("_sp_finites", vec![]),
        B::Strings => ("_sp_strings", vec![]),
        B::Nulls => ("_sp_nulls", vec![]),
        B::Values => ("_sp_values", vec![]),
        B::Scalars => ("_sp_scalars", vec![]),
        B::Join(x) => ("_sp_join", vec![x]),
        B::Flatten => ("_sp_flatten", vec![]),
        B::FlattenDepth(x) => ("_sp_flatten", vec![x]),
        B::Limit(n, g) => ("_sp_limit", vec![n, g]),
        B::FirstStream(g) => ("_sp_first", vec![g]),
        B::LastStream(g) => ("_sp_last", vec![g]),
        B::NthStream(n, g) => ("_sp_nth", vec![n, g]),
        B::IsEmpty(g) => ("_sp_isempty", vec![g]),
        B::Any => ("_sp_any", vec![]),
        B::All => ("_sp_all", vec![]),
        B::AnyF(c) => ("_sp_any", vec![c]),
        B::AllF(c) => ("_sp_all", vec![c]),
        B::AnyCond(g, c) => ("_sp_any", vec![g, c]),
        B::AllCond(g, c) => ("_sp_all", vec![g, c]),
        B::First => ("_sp_first", vec![]),
        B::Last => ("_sp_last", vec![]),
        B::Nth(n) => ("_sp_nth", vec![n]),
        B::In(xs) => ("_sp_in", vec![xs]),
        B::Inside(xs) => ("_sp_inside", vec![xs]),
        B::UpperIn(s) => ("_sp_IN", vec![s]),
        B::UpperInSrc(src, s) => ("_sp_IN", vec![src, s]),
        B::AsciiDowncase => ("_sp_ascii_downcase", vec![]),
        B::AsciiUpcase => ("_sp_ascii_upcase", vec![]),
        B::Walk(f) => ("_sp_walk", vec![f]),
        B::Pick(f) => ("_sp_pick", vec![f]),
        B::Abs => ("_sp_abs", vec![]),
        B::SortBy(f) => ("_sp_sort_by", vec![f]),
        B::GroupBy(f) => ("_sp_group_by", vec![f]),
        B::Unique => ("_sp_unique", vec![]),
        B::UniqueBy(f) => ("_sp_unique_by", vec![f]),
        B::MinBy(f) => ("_sp_min_by", vec![f]),
        B::MaxBy(f) => ("_sp_max_by", vec![f]),
        B::Indices(i) => ("_sp_indices", vec![i]),
        B::Index(i) => ("_sp_index", vec![i]),
        B::Rindex(i) => ("_sp_rindex", vec![i]),
        B::DebugMsg(m) => ("_sp_debug", vec![m]),
        B::IsFinite => ("_sp_isfinite", vec![]),
        B::HaltError => ("_sp_halt_error", vec![]),
        B::Fromdateiso8601 => ("_sp_fromdateiso8601", vec![]),
        B::Todateiso8601 => ("_sp_todateiso8601", vec![]),
        B::Fromdate => ("_sp_fromdate", vec![]),
        B::Todate => ("_sp_todate", vec![]),
        B::Match(v) => ("_sp_match", vec![v]),
        B::MatchFlags(re, mode) => ("_sp_match", vec![re, mode]),
        B::Test(v) => ("_sp_test", vec![v]),
        B::TestFlags(re, mode) => ("_sp_test", vec![re, mode]),
        B::Capture(v) => ("_sp_capture", vec![v]),
        B::CaptureFlags(re, mods) => ("_sp_capture", vec![re, mods]),
        B::Scan(re) => ("_sp_scan", vec![re]),
        B::ScanFlags(re, flags) => ("_sp_scan", vec![re, flags]),
        B::Splits(re) => ("_sp_splits", vec![re]),
        B::SplitsFlags(re, flags) => ("_sp_splits", vec![re, flags]),
        B::SplitRegex(re, flags) => ("_sp_split", vec![re, flags]),
        B::Sub(re, s) => ("_sp_sub", vec![re, s]),
        B::SubFlags(re, s, flags) => ("_sp_sub", vec![re, s, flags]),
        B::Gsub(re, s) => ("_sp_gsub", vec![re, s]),
        B::GsubFlags(re, s, flags) => ("_sp_gsub", vec![re, s, flags]),
        B::Combinations => ("_sp_combinations", vec![]),
        B::CombinationsN(n) => ("_sp_combinations", vec![n]),
        B::Transpose => ("_sp_transpose", vec![]),
        B::TruncateStream(stream) => ("_sp_truncate_stream", vec![stream]),
        B::FromStream(i) => ("_sp_fromstream", vec![i]),
        B::ToStream => ("_sp_tostream", vec![]),
        B::BSearch(target) => ("_sp_bsearch", vec![target]),
        B::UpperIndex(idx) => ("_sp_INDEX", vec![idx]),
        B::UpperIndexStream(stream, idx) => ("_sp_INDEX", vec![stream, idx]),
        B::LeafPaths => ("_sp_leaf_paths", vec![]),
        B::Skip(n, f) => ("_sp_skip", vec![n, f]),
        B::IsValid(f) => ("_sp_isvalid", vec![f]),
        // One `input` per demand, as jq's own definition: delegated whole, the
        // shipped evaluator would drain the queue.
        B::Inputs => ("_sp_inputs", vec![]),
        B::RecurseDown => ("_sp_recurse_down", vec![]),
        _ => return None,
    };
    Some(call)
}

/// Builtins the interpreter refuses outright: succinctly extensions with no
/// jq 1.7.1 model, and yq-only ones that reach path mode.
///
/// The input builtins and `halt_error` are C builtins like any other: the
/// shipped ones read the CLI's input queue, and `halt_error` writes its own
/// message before it halts.
fn unsupported_builtin(builtin: &Builtin) -> Option<&'static str> {
    use Builtin as B;
    Some(match builtin {
        B::AtOffset(_) | B::AtPosition(..) => "at_offset/at_position (a succinctly extension)",
        B::PathNoArg | B::Parent | B::ParentN(_) => "a yq path builtin",
        B::AnyC(..) | B::AllC(..) => "a yq builtin", // patchcov: coverage tolerate-line reason="unreachable in jq mode: only the yq parser builds any_c/all_c"
        // These read the shipped evaluator's path context (`needs_path_context`),
        // which a delegated builtin call does not carry.
        B::Key | B::IsKey | B::FileIndex | B::Filename => "a path-context builtin",
        _ => return None,
    })
}

/// `parse_slice` for an array of `len` elements (or a string of `len`
/// codepoints): the `[start, end)` range a
/// `{"start": s, "end": e}` key selects (`null` bounds default; the start
/// rounds down and the end up). `None` when a bound is missing or not a
/// number, which `jv_get` reports as an error.
fn slice_bounds(len: usize, bounds: &FieldMap<OwnedValue>) -> Option<(usize, usize)> {
    // `jv_object_get` answers *invalid* for a missing key, which is not a
    // number: only an explicit `null` takes the default.
    let bound = |name: &str, default: f64| -> Option<f64> {
        match bounds.get(name) {
            Some(OwnedValue::Null) => Some(default),
            Some(v) if v.is_number() => number_f64(v),
            None | Some(_) => None,
        }
    };
    let n = len as f64;
    Some(slice_range(len, bound("start", 0.0)?, bound("end", n)?))
}

/// [`slice_bounds`] of the two bounds as numbers, `parse_slice`'s rule.
fn slice_range(len: usize, mut dstart: f64, mut dend: f64) -> (usize, usize) {
    let n = len as f64;
    if dstart.is_nan() {
        dstart = 0.0;
    }
    if dstart < 0.0 {
        dstart += n;
    }
    let start = dstart.clamp(0.0, n) as usize;
    if dend.is_nan() {
        dend = n;
    }
    if dend < 0.0 {
        dend += n;
    }
    let mut end = if dend < 0.0 {
        start
    } else {
        dend.min(f64::from(i32::MAX)) as usize
    };
    end = end.min(len);
    if end < len && (end as f64) < dend {
        end += 1;
    }
    (start, end.max(start))
}

/// `.[start:end]` of a string or an array with integer bounds (`None` for either bound is `null`,
/// the default), as `jv_get` answers it for the key [`static_slice_key`] builds; `None` for any
/// other container, which the general path answers.
fn slice_static(
    container: &OwnedValue,
    start: Option<i64>,
    end: Option<i64>,
) -> Option<OwnedValue> {
    let bound = |b: Option<i64>, default: usize| b.map_or(default as f64, |b| b as f64);
    match container {
        OwnedValue::String(text) => {
            let len = text.chars().count();
            let (start, end) = slice_range(len, bound(start, 0), bound(end, len));
            let slice: String = text.chars().skip(start).take(end - start).collect();
            Some(string(&slice))
        }
        OwnedValue::Array(items) => {
            let (start, end) = slice_range(items.len(), bound(start, 0), bound(end, items.len()));
            Some(OwnedValue::Array(items.slice(start..end)))
        }
        _ => None,
    }
}

/// A number's double, `None` for anything else.
fn number_f64(value: &OwnedValue) -> Option<f64> {
    if value.is_number() {
        value.as_f64()
    } else {
        None
    }
}

/// `-1` is `_negate` applied to the literal `1` at run time (`'-' Exp`), so a
/// negative number is a fresh literal (jq 1.8, #7453), never a constant.
fn literal_value(lit: &Literal) -> Option<OwnedValue> {
    Some(match lit {
        Literal::Null => OwnedValue::Null,
        Literal::Bool(b) => OwnedValue::Bool(*b),
        Literal::NumberLiteral(_, spelling) if spelling.starts_with('-') => return None,
        Literal::NumberLiteral(repr, spelling) => literal(*repr, spelling),
        // No spelling: a negation the parser folded (`-01`), which jq
        // computes with `_negate`.
        Literal::Int(_) | Literal::Float(_) => return None,
        Literal::String(s) => string(s),
    })
}

/// Whether `expr` has a form [`constant_value`] can answer: the check every read of a constant
/// by an `Expr`'s address makes first, so a `.[0]` or `.a` is never taken for a constant (#8352).
fn may_be_constant(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Literal(_)
            | Expr::Paren(_)
            | Expr::Loc { .. }
            | Expr::Array(_)
            | Expr::Object(_)
            | Expr::Arithmetic { .. }
            | Expr::Compare { .. }
    )
}

/// What jq compiles to one constant (`LOADK`): a literal, and arrays and
/// objects of constants that `gen_const_array`/`gen_const_object` fold, and a
/// binary operator over two constants (`constant_fold`).
fn constant_value(mode: EvalTag, expr: &Expr) -> Option<OwnedValue> {
    match expr {
        Expr::Literal(lit) => literal_value(lit),
        Expr::Paren(inner) => constant_value(mode, inner),
        Expr::Loc { line, file } => {
            let mut map = FieldMap::new();
            map.insert(
                String::from("file"),
                string(file.as_deref().unwrap_or("<top-level>")),
            );
            map.insert(
                String::from("line"),
                literal(NumberRepr::Int(*line as i64), &line.to_string()),
            );
            map.promote_keys();
            Some(OwnedValue::Object(map.into()))
        }
        Expr::Array(inner) => match &**inner {
            Expr::Comma(items) => {
                let values: Option<Vec<OwnedValue>> =
                    items.iter().map(|e| constant_value(mode, e)).collect();
                Some(OwnedValue::Array(values?.into()))
            }
            single => {
                let v = constant_value(mode, single)?;
                Some(OwnedValue::Array(vec![v].into()))
            }
        },
        Expr::Object(entries) => {
            let mut built: FieldMap<OwnedValue> = FieldMap::new();
            for entry in entries {
                let ObjectKey::Literal(key) = &entry.key else {
                    return None;
                };
                built.insert(key.clone(), constant_value(mode, &entry.value)?);
            }
            built.promote_keys();
            Some(OwnedValue::Object(built.into()))
        }
        Expr::Arithmetic {
            op, left, right, ..
        } => {
            let (l, r) = (constant_value(mode, left)?, constant_value(mode, right)?);
            combine_in(mode, *op, &l, &r).ok()
        }
        Expr::Compare { op, left, right } => {
            let (l, r) = (constant_value(mode, left)?, constant_value(mode, right)?);
            Some(OwnedValue::Bool(compare_in(mode, *op, &l, &r)))
        }
        // Every arm above is a form [`may_be_constant`] names.
        _ => {
            debug_assert!(
                !may_be_constant(expr),
                "constant_value lacks an arm for a form"
            );
            None
        }
    }
}

fn pattern_vars<'e>(pattern: &'e Pattern, out: &mut Vec<&'e str>) {
    match pattern {
        Pattern::Var(name) => {
            if !out.contains(&name.as_str()) {
                out.push(name);
            }
        }
        Pattern::Array(items) => items.iter().for_each(|p| pattern_vars(p, out)),
        Pattern::Object(entries) => {
            for entry in entries {
                if let Some(name) = &entry.bind {
                    if !out.contains(&name.as_str()) {
                        out.push(name);
                    }
                }
                pattern_vars(&entry.pattern, out);
            }
        }
    }
}

/// `.[n]`'s key: a program literal, `_negate` of one for a negative index,
/// or the number it was spelled as (`.[1.0]` records `1.0`).
fn index_key(idx: i64, spelled: Option<&NumberKey>) -> OwnedValue {
    spelled.map_or_else(|| literal_int(idx), number_key)
}

/// A spelled number key: a source literal keeps its spelling and is
/// allocated; one the parser computed (a negated literal) is a double.
fn number_key(key: &NumberKey) -> OwnedValue {
    match key {
        NumberKey::Float(f) => OwnedValue::Float(*f),
        NumberKey::Literal(f, spelling) => literal(NumberRepr::Float(*f), spelling),
    }
}

/// A static slice's key as `gen_slice_index` builds it: each bound's own
/// spelling when it kept one, the raw value jq never parsed (a `null`
/// target), else the integer literal (`null` when absent); or, for a
/// descriptor the program named whole (`SliceBoundKey::Verbatim`), that
/// object as written.
fn static_slice_key(
    start: Option<i64>,
    end: Option<i64>,
    start_key: Option<&SliceBoundKey>,
    end_key: Option<&SliceBoundKey>,
) -> OwnedValue {
    if let Some(SliceBoundKey::Verbatim(descriptor)) = start_key {
        return fresh((**descriptor).clone(), &[]); // patchcov: coverage tolerate-line reason="unreachable: only the shipped evaluator's runtime slice rewrite builds a Verbatim key, and the interpreter sees parsed programs"
    }
    let bound = |n: Option<i64>, key: Option<&SliceBoundKey>| match key {
        Some(SliceBoundKey::Number(k)) => Some(number_key(k)),
        Some(SliceBoundKey::Raw(value) | SliceBoundKey::Verbatim(value)) => {
            Some(fresh((**value).clone(), &[])) // patchcov: coverage tolerate-line reason="unreachable: Raw and Verbatim keys come only from the shipped evaluator's runtime slice rewrite"
        }
        None => n.map(literal_int),
    };
    slice_key(bound(start, start_key), bound(end, end_key))
}

fn literal_int(n: i64) -> OwnedValue {
    if n < 0 {
        OwnedValue::Int(n)
    } else {
        literal(NumberRepr::Int(n), &n.to_string())
    }
}

/// `gen_slice_index`'s key, `{"start": s, "end": e}` (an absent bound is
/// `null`), fresh per evaluation.
fn slice_key(start: Option<OwnedValue>, end: Option<OwnedValue>) -> OwnedValue {
    let mut map = FieldMap::new();
    map.insert(String::from("start"), start.unwrap_or(OwnedValue::Null));
    map.insert(String::from("end"), end.unwrap_or(OwnedValue::Null));
    OwnedValue::Object(map.into())
}

fn number_owned(value: f64) -> OwnedValue {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        OwnedValue::Int(value as i64)
    } else {
        OwnedValue::Float(value)
    }
}

/// Emit what the existing evaluator answers for C builtin `builtin` (called
/// as `expr`, its arguments' values `args` in place) on `input`: the input or
/// argument itself when the builtin hands it back unchanged ([`kept`]), a
/// fresh value otherwise. The call runs either way, for its side effects
/// (`debug`) and its errors.
///
/// `key_ids` is the run's [`Interp::key_ids`]: whether a parsed document's
/// keys get an identity each.
#[allow(clippy::too_many_arguments)]
fn emit_c_builtin(
    tag: EvalTag,
    expr: &Expr,
    builtin: &Builtin,
    input: &OwnedValue,
    args: &[OwnedValue],
    reg: &Reg,
    key_ids: bool,
    sink: &mut Sink<'_>,
) -> R {
    if tag == EvalTag::Yq {
        // yq's builtins are the shipped evaluator's, whole (#7977 step 10): the shortcuts below
        // are jq's (`length` of a string counts its characters, yq's its bytes), and so is the
        // identity a kept answer keeps.
        return emit_delegated(tag, expr, input, &[], reg, sink);
    }
    let keep = kept(builtin, input, args);
    // A kept answer is known without the call, and only `debug`/`stderr`
    // have a side effect to run it for.
    if let Some(k) = keep {
        if !matches!(builtin, Builtin::Debug | Builtin::Stderr) {
            let value = match k {
                Kept::Input => input.clone(),
                Kept::Arg(i) => args[i].clone(),
            };
            return sink(value, reg.clone());
        }
    }
    // `length` and `type` of a value that is not a number, natively: delegated, they
    // re-serialize the whole input for the shipped evaluator, which makes a `reduce`
    // whose key is `.[length]` quadratic in the size of its state (#5263).
    match (builtin, args, input) {
        (Builtin::Length, [], OwnedValue::Null) => return sink(OwnedValue::Int(0), reg.clone()),
        (Builtin::Length, [], OwnedValue::String(text)) => {
            return sink(OwnedValue::Int(text.chars().count() as i64), reg.clone());
        }
        (Builtin::Length, [], OwnedValue::Array(items)) => {
            return sink(OwnedValue::Int(items.len() as i64), reg.clone());
        }
        (Builtin::Length, [], OwnedValue::Object(map)) => {
            return sink(OwnedValue::Int(map.len() as i64), reg.clone());
        }
        (Builtin::Type, [], _) => {
            return sink(string(super::eval::owned_type_name(input)), reg.clone());
        }
        // `jv_keys`/`jv_keys_unsorted` collect the object's own key `jv`s
        // (`jv_object_foreach`), so a key read twice is identical (#7401);
        // `keys` then sorts them by their bytes (`string_cmp`).
        (Builtin::Keys | Builtin::KeysUnsorted, [], OwnedValue::Object(map)) => {
            let mut keys: Vec<&SharableString> = map.iter_stored().map(|(k, _)| k).collect();
            if matches!(builtin, Builtin::Keys) {
                keys.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            }
            let keys: Vec<OwnedValue> = keys.into_iter().map(object_key).collect();
            return sink(OwnedValue::Array(keys.into()), reg.clone());
        }
        (Builtin::Keys | Builtin::KeysUnsorted, [], OwnedValue::Array(items)) => {
            let keys: Vec<OwnedValue> = (0..items.len())
                .map(|i| OwnedValue::Int(i as i64))
                .collect();
            return sink(OwnedValue::Array(keys.into()), reg.clone());
        }
        (Builtin::IsNull, [], _) => {
            return sink(
                OwnedValue::Bool(matches!(input, OwnedValue::Null)),
                reg.clone(),
            );
        }
        (Builtin::IsBoolean, [], _) => {
            return sink(
                OwnedValue::Bool(matches!(input, OwnedValue::Bool(_))),
                reg.clone(),
            );
        }
        (Builtin::IsNumber, [], _) => {
            return sink(OwnedValue::Bool(input.is_number()), reg.clone());
        }
        (Builtin::IsString, [], _) => {
            return sink(
                OwnedValue::Bool(matches!(input, OwnedValue::String(_))),
                reg.clone(),
            );
        }
        (Builtin::IsArray, [], _) => {
            return sink(
                OwnedValue::Bool(matches!(input, OwnedValue::Array(_))),
                reg.clone(),
            );
        }
        (Builtin::IsObject, [], _) => {
            return sink(
                OwnedValue::Bool(matches!(input, OwnedValue::Object(_))),
                reg.clone(),
            );
        }
        (Builtin::IsInfinite | Builtin::IsNan | Builtin::IsNormal, [], _) if !input.is_number() => {
            return sink(OwnedValue::Bool(false), reg.clone());
        }
        (Builtin::Has(_), [key], OwnedValue::Object(map)) => {
            return match key {
                OwnedValue::String(k) => {
                    sink(OwnedValue::Bool(map.contains_key(k.as_str())), reg.clone())
                }
                other => Err(raise_eval(EvalError::cannot_check_has(
                    "object",
                    other.type_name(),
                ))),
            };
        }
        (Builtin::Has(_), [key], OwnedValue::Array(items)) => {
            return if key.is_number() {
                let in_bounds = super::eval::numeric_key_to_array_index::<JqSemantics>(key)
                    .is_some_and(|idx| {
                        super::eval::index_in_array_bounds::<JqSemantics>(idx, items.len() as i64)
                    });
                sink(OwnedValue::Bool(in_bounds), reg.clone())
            } else {
                Err(raise_eval(EvalError::cannot_check_has(
                    "array",
                    key.type_name(),
                )))
            };
        }
        (Builtin::Contains(_), [needle], _) => {
            return match super::eval::owned_contains_verdict::<JqSemantics>(input, needle) {
                Some(v) => sink(v, reg.clone()),
                None => Err(raise_eval(EvalError::containment_check(input, needle))),
            };
        }
        (Builtin::Sort, [], _) if !matches!(input, OwnedValue::Array(_)) => {
            return Err(raise_eval(EvalError::cannot_be_sorted(input)));
        }
        (Builtin::Min | Builtin::Max, [], _) if !matches!(input, OwnedValue::Array(_)) => {
            return Err(raise_eval(EvalError::pair_cannot_be_iterated(input, input)));
        }
        (Builtin::Startswith(_), [arg], _)
            if !matches!(input, OwnedValue::String(_)) || !matches!(arg, OwnedValue::String(_)) =>
        {
            return Err(raise_eval(EvalError::new(
                "startswith() requires string inputs",
            )));
        }
        (Builtin::Endswith(_), [arg], _)
            if !matches!(input, OwnedValue::String(_)) || !matches!(arg, OwnedValue::String(_)) =>
        {
            return Err(raise_eval(EvalError::new(
                "endswith() requires string inputs",
            )));
        }
        (Builtin::Split(_), [arg], _)
            if !matches!(input, OwnedValue::String(_)) || !matches!(arg, OwnedValue::String(_)) =>
        {
            return Err(raise_eval(EvalError::new(
                "split input and separator must be strings",
            )));
        }
        (Builtin::Trim | Builtin::Ltrim | Builtin::Rtrim, [], _)
            if !matches!(input, OwnedValue::String(_)) =>
        {
            return Err(raise_eval(EvalError::new("trim input must be a string")));
        }
        (Builtin::ToBoolean, [], _)
            if !matches!(input, OwnedValue::Bool(_) | OwnedValue::String(_)) =>
        {
            return Err(raise_eval(EvalError::cannot_parse_as_boolean(input)));
        }
        (Builtin::Gmtime, [], _) if !input.is_number() => {
            return Err(raise_eval(EvalError::datetime_requires_number("gmtime")));
        }
        (Builtin::Localtime, [], _) if !input.is_number() => {
            return Err(raise_eval(EvalError::datetime_requires_number("localtime")));
        }
        (Builtin::Mktime, [], _) if !matches!(input, OwnedValue::Array(_)) => {
            return Err(raise_eval(EvalError::mktime_requires_array()));
        }
        (Builtin::Mktime, [], OwnedValue::Array(items))
            if super::eval::broken_down_array_fields(items).is_none() =>
        {
            return Err(raise_eval(EvalError::mktime_requires_parsed_datetime()));
        }
        (Builtin::Strftime(_) | Builtin::Strflocaltime(_), [fmt], _) => {
            let name = if matches!(builtin, Builtin::Strflocaltime(_)) {
                "strflocaltime"
            } else {
                "strftime"
            };
            match input {
                OwnedValue::NumberLiteral(..) | OwnedValue::Int(_) | OwnedValue::Float(_) => {}
                OwnedValue::Array(items) => {
                    if !matches!(fmt, OwnedValue::String(_)) {
                        return Err(raise_eval(EvalError::requires_string_format(name)));
                    }
                    if super::eval::broken_down_array_fields(items).is_none() {
                        return Err(raise_eval(EvalError::requires_parsed_datetime_inputs(name)));
                    }
                }
                _ => {
                    return Err(raise_eval(EvalError::requires_parsed_datetime_inputs(name)));
                }
            }
        }
        (Builtin::Strptime(_), [arg], _)
            if !matches!(input, OwnedValue::String(_)) || !matches!(arg, OwnedValue::String(_)) =>
        {
            return Err(raise_eval(EvalError::strptime_requires_string()));
        }
        (Builtin::ModuleMeta, [], _) if !matches!(input, OwnedValue::String(_)) => {
            return Err(raise_eval(EvalError::new(
                "modulemeta input module name must be a string",
            )));
        }
        (Builtin::FormatNamed(_), [name], _) => match name {
            OwnedValue::String(s) if matches!(s.as_str(), "csv" | "tsv" | "sh" | "base64d") => {
                let fmt = match s.as_str() {
                    "csv" => FormatType::Csv,
                    "tsv" => FormatType::Tsv,
                    "sh" => FormatType::Sh,
                    _ => FormatType::Base64d,
                };
                let text = super::eval::format_owned::<JqSemantics>(&fmt, input, false)
                    .map_err(raise_eval)?;
                return sink(string(&text), reg.clone());
            }
            OwnedValue::String(s)
                if matches!(s.as_str(), "text" | "json" | "html" | "uri" | "base64") => {}
            _ => return Err(raise_eval(EvalError::not_a_valid_format(name))),
        },
        (Builtin::HaltErrorCode(_), [code], _) if !code.is_number() => {
            return Err(raise_eval(EvalError::halt_error_number_required(input)));
        }
        (Builtin::Pow(..) | Builtin::Atan2(..) | Builtin::Libm2(..) | Builtin::Libm3(..), _, _) => {
            if let Some(bad) = args.iter().find(|arg| !arg.is_number()) {
                return Err(raise_eval(EvalError::number_required(bad)));
            }
        }
        _ => {}
    }
    // `setpath`/`delpaths` write natively, with copy-on-write: the input is
    // shared with the caller, so the written containers are copied once, as
    // jq's own `setpath` copies a shared input (no round trip through the
    // shipped evaluator).
    match (builtin, args) {
        (Builtin::SetPath(..), [OwnedValue::Array(keys), v]) => {
            let written =
                super::eval::set_value_at_path::<JqSemantics>(input.clone(), keys, v.clone())
                    .map_err(raise_eval)?;
            return sink(written, reg.clone());
        }
        (Builtin::SetPath(..), [_, _]) => {
            return Err(raise_eval(EvalError::path_must_be_array()));
        }
        (Builtin::DelPaths(_), [paths]) => {
            let deleted =
                super::eval::delpaths_jq_owned(input.clone(), paths.clone()).map_err(raise_eval)?;
            return sink(deleted, reg.clone());
        }
        _ => {}
    }
    // #8391: builtins that ignore `.` (or datetime builtins that only read the first 8 numeric
    // slots of an array) never need a shared container input written out by `delegate_eval`.
    let trimmed_input;
    let delegate_input = match (builtin, input) {
        (
            Builtin::Pow(..)
            | Builtin::Atan2(..)
            | Builtin::Libm2(..)
            | Builtin::Libm3(..)
            | Builtin::Infinite
            | Builtin::Nan
            | Builtin::Now
            | Builtin::NullLit
            | Builtin::Env
            | Builtin::Builtins
            | Builtin::Input
            | Builtin::InputLineNumber
            | Builtin::InputFilename
            | Builtin::GetSearchList
            | Builtin::GetJqOrigin
            | Builtin::GetProgOrigin
            | Builtin::Halt,
            _,
        ) => &OwnedValue::Null,
        (
            Builtin::Mktime | Builtin::Strftime(_) | Builtin::Strflocaltime(_),
            OwnedValue::Array(items),
        ) if items.len() > 8 => {
            trimmed_input = OwnedValue::array_from(items[..8].to_vec());
            &trimmed_input
        }
        _ => input,
    };
    let (outputs, control) = delegate_eval(tag, expr, delegate_input);
    let mut inputs: Vec<&OwnedValue> = Vec::with_capacity(args.len() + 1);
    inputs.push(input);
    inputs.extend(args);
    for v in outputs {
        // Only `debug`/`stderr` reach the call with a kept answer, and both keep
        // their input.
        let value = if keep.is_some() {
            input.clone()
        } else if matches!(builtin, Builtin::FromJson | Builtin::Input) {
            // A parsed document, as the run's input is: the reader shares one
            // key among sibling records (#7260), where jq's parser allocates
            // each, so each object's keys get storage of their own (#7401),
            // in a run that can hand one out (#7489).
            let mut v = v;
            v.promote_identities(key_ids);
            v
        } else {
            fresh(v, &inputs)
        };
        sink(value, reg.clone())?;
    }
    match control {
        Some(control) => Err(control_raise(control)),
        None => Ok(()),
    }
}

/// Emit `@csv`/`@tsv`/`@sh`/`@base64d` in jq mode directly over `OwnedValue` (#8391), outlined
/// out of [`Interp::eval`] so its recursive debug stack frame stays lean.
#[inline(never)]
fn emit_direct_format(fmt: &FormatType, input: &OwnedValue, reg: Reg, sink: &mut Sink<'_>) -> R {
    let text = super::eval::format_owned::<JqSemantics>(fmt, input, false).map_err(raise_eval)?;
    sink(string(&text), reg)
}

/// Emit what the existing evaluator answers for `expr` on `input`, each
/// output fresh (against `input` and the argument values `args`) and at
/// `reg`.
fn emit_delegated(
    tag: EvalTag,
    expr: &Expr,
    input: &OwnedValue,
    args: &[&OwnedValue],
    reg: &Reg,
    sink: &mut Sink<'_>,
) -> R {
    let (outputs, control) = delegate_eval(tag, expr, input);
    let mut inputs = Vec::with_capacity(args.len() + 1);
    inputs.push(input);
    inputs.extend_from_slice(args);
    for v in outputs {
        sink(fresh(v, &inputs), reg.clone())?;
    }
    match control {
        Some(control) => Err(control_raise(control)),
        None => Ok(()),
    }
}

/// `_match_impl(re; mode; test)` over its three argument values: `test`
/// answers `test(re; mode)`'s boolean, otherwise the array of every match,
/// which `match/2` iterates. Both are delegated to the existing evaluator's
/// `test/2` and `[match/2]`, so the path-mode interpreter ([`Interp::hook`])
/// and the call machine (`Insn::MatchImpl`) answer from one regex engine.
fn match_impl_over(
    tag: EvalTag,
    input: &OwnedValue,
    re: &OwnedValue,
    mode: &OwnedValue,
    test: &OwnedValue,
    reg: &Reg,
    sink: &mut Sink<'_>,
) -> R {
    // jq's `f_match` rejects a non-string input before inspecting `re`/`mode`/`test` (#5309).
    // Raising here avoids delegating a shared container through the reindex bridge (#8392).
    #[cfg(feature = "regex")]
    if tag == EvalTag::Jq && !matches!(input, OwnedValue::String(_)) {
        return Err(raise_eval(EvalError::cannot_be_matched(input)));
    }
    let (re_arg, mode_arg) = (
        Box::new(Expr::tracked_value(re.clone())),
        Box::new(Expr::tracked_value(mode.clone())),
    );
    let call = if truthy(test) {
        Expr::Builtin(Builtin::TestFlags(re_arg, mode_arg))
    } else {
        Expr::Array(Box::new(Expr::Builtin(Builtin::MatchFlags(
            re_arg, mode_arg,
        ))))
    };
    emit_delegated(tag, &call, input, &[re, mode], reg, sink)
}

/// A regex or path builtin the call machine runs whole on the existing
/// evaluator, as the shipped route runs it (#7977 step 7, #8248):
/// `expr` on `input`, each of `vars` bound around it as `$name` (the outermost
/// first), its outputs, and the error that ended it. The outputs are not made
/// [`fresh`]: the machine runs such a leaf only in a program that never asks
/// a value's identity of a value it did not navigate to, and promotes them
/// only where it tracks a path at all, since promoting every string of a
/// `[splits(",")]` of 100,000 pieces cost about a fifth of its run (Apple M5
/// Max, release build).
fn delegate_bound(
    tag: EvalTag,
    expr: &Expr,
    vars: Vec<(&str, OwnedValue)>,
    input: &OwnedValue,
) -> (Vec<OwnedValue>, Option<Raise>) {
    let bound;
    let expr = if vars.is_empty() {
        expr
    } else {
        let mut body = expr.clone();
        for (name, value) in vars.into_iter().rev() {
            body = Expr::As {
                expr: Box::new(Expr::tracked_value(value)),
                var: String::from(name),
                body: Box::new(body),
            };
        }
        bound = body;
        &bound
    };
    let (outputs, control) = delegate_eval(tag, expr, input);
    (outputs, control.map(control_raise))
}

/// Run `expr` on `input` through the existing evaluator: its outputs, and
/// the escape that ended it.
fn delegate_eval(
    tag: EvalTag,
    expr: &Expr,
    input: &OwnedValue,
) -> (Vec<OwnedValue>, Option<Control>) {
    match tag {
        EvalTag::Jq => delegate_eval_in::<JqSemantics>(expr, input),
        EvalTag::Yq => delegate_eval_in::<YqSemantics>(expr, input),
    }
}

/// [`delegate_eval`] in the mode `S`.
fn delegate_eval_in<S: super::eval::EvalSemantics>(
    expr: &Expr,
    input: &OwnedValue,
) -> (Vec<OwnedValue>, Option<Control>) {
    // Unrouted: a delegated call is one builtin over values, never a program
    // the interpreter would take.
    let result = super::eval::eval_owned_unrouted::<Vec<u64>, S>(expr, input, &[]);
    match result {
        QueryResult::One(v) => match super::eval_generic::to_owned::<S, _>(&v) {
            Ok(o) => (vec![o], None),
            Err(e) => (vec![], Some(Control::Error(e))),
        },
        QueryResult::OneCursor(c) => match super::eval_generic::to_owned::<S, _>(&c.value()) {
            Ok(o) => (vec![o], None),
            Err(e) => (vec![], Some(Control::Error(e))),
        },
        QueryResult::Many(vs) => {
            let mut out = Vec::new();
            for v in &vs {
                match super::eval_generic::to_owned::<S, _>(v) {
                    Ok(o) => out.push(o),
                    Err(e) => return (out, Some(Control::Error(e))),
                }
            }
            (out, None)
        }
        QueryResult::None => (vec![], None),
        QueryResult::Error(e) => (vec![], Some(Control::Error(e))),
        QueryResult::Owned(v) => (vec![v], None),
        QueryResult::ManyOwned(vs) => (vs, None),
        QueryResult::Break(label) => (vec![], Some(Control::Break(label))),
        QueryResult::Halt(code) => (vec![], Some(Control::Halt(code))),
        QueryResult::Partial(vs, control) => (vs, Some(control)),
    }
}

fn control_raise(control: Control) -> Raise {
    match control {
        Control::Error(e) => raise_eval(e),
        Control::Break(label) => unsupported(format!("a delegated break to {label}")), // patchcov: coverage tolerate-line reason="unreachable: a delegated call is a builtin whose arguments are already values (tracked_value), so it holds no break"
        Control::Halt(code) => Raise::Halt(code),
    }
}

fn variant_name(expr: &Expr) -> String {
    let debug = match expr {
        Expr::Builtin(builtin) => format!("{builtin:?}"),
        other => format!("{other:?}"), // patchcov: coverage tolerate-line reason="defensive: only reached for an Expr variant the interpreter does not implement"
    };
    debug
        .split(|c: char| !c.is_alphanumeric())
        .next()
        .unwrap_or("?")
        .to_string()
}

pub(crate) use vm::type_name_bit;
mod vm;

#[cfg(test)]
mod reference;

#[cfg(test)]
mod tests;
