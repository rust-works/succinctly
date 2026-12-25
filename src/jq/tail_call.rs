//! Zero-argument tail calls of a user `def` run in place (#5379).
//!
//! jq compiles a call to a def that takes no arguments, and is followed by
//! nothing, to a jump (`TAIL_CALL_JQ`), so `def f: if . < 300000 then . + 1 | f
//! else . end; 0 | f` runs in constant space. The evaluators here are recursive
//! tree walks: a call nests the native frames of its body, and
//! [`MAX_EVAL_FRAMES`](super::eval::MAX_EVAL_FRAMES) and the native-stack floor
//! (ADR-0025) refuse it long before that.
//!
//! A tail call needs nothing from the call it leaves: no frames to return to,
//! no consumer to resume. This module holds the parts of that which do not
//! depend on which evaluator walks the body:
//!
//! - [`tail_reachable`] says, once per definition, whether a walk of the body's
//!   tail spine could reach a call at all. A body it says no to keeps the nested
//!   path it always took, so the loop costs a recursion that is not a tail call
//!   one read of a cell per call.
//! - [`stage_settles`] says whether a condition, a stage or an `as` source
//!   answers at most once, so the walk may run it to its one value ahead of the
//!   call that follows it.
//! - [`Tail`] is where one round's walk ended, and [`bind_next`] binds the body
//!   of the call it ended in.
//! - [`TailRounds`] bounds a loop that never ends, and one that never stops emitting.
//!
//! The evaluators own the walk itself (`tail_step`), because evaluating a stage
//! is each evaluator's own business; they differ in what a value is, not in
//! which nodes may be passed through.

#[cfg(not(test))]
use alloc::format;
#[cfg(not(test))]
use alloc::rc::Rc;
#[cfg(not(test))]
use alloc::vec::Vec;
#[cfg(test)]
use std::rc::Rc;

use super::error::EvalError;
use super::eval::{
    bind_def_call, bind_def_call_body, def_call_depth_refusal, loop_rounds,
    pipe_needs_path_context, single_valued_pure, yields_at_most_one_value, Flow, PureWalk,
};
use super::expr::{BoundBody, Builtin, Expr, FuncDefData, ObjectKey, PipeStages, StringPart};
use super::resolve::ModuleRun;
use super::walk::{search_subexpr, Visit};

/// Where a tail loop's walk of one round's body ended (#5379).
pub(crate) enum Tail<'e> {
    /// A call jq jumps to, over the value the walk left in the loop: run the
    /// callee's body next, with this level gone. `frames` and `bound` are the
    /// call node's own.
    Call {
        def: &'e Rc<FuncDefData>,
        frames: u32,
        bound: &'e BoundBody,
    },
    /// The walk reached something it does not pass through: evaluate it over the
    /// value, as the nested call would have.
    Rest(&'e Expr),
    /// The walk went on in an expression it built (a `def` declared in the body
    /// bound what follows it, an `as` rebuilt its body): carry on from there,
    /// over the same value, in the same round.
    Bound(Rc<Expr>),
    /// The round is over without a call: the walk delivered what the body
    /// yields, or ended in a flow the caller returns.
    Done(Flow),
}

/// The call a node makes in tail position, if it is one jq would jump to: no
/// arguments, to a def with no parameters; with the node's `frames` and cache.
///
/// jq's `TAIL_CALL_JQ` is emitted for a zero-argument call followed by `RET`; a
/// call with arguments is `CALL_JQ` and nests (`f(n - 1)`).
pub(crate) fn tail_def(expr: &Expr) -> Option<(&Rc<FuncDefData>, u32, &BoundBody)> {
    match expr {
        Expr::DefCall {
            def,
            args,
            frames,
            bound,
        } if args.is_empty() && def.params.is_empty() => Some((def, *frames, bound)),
        _ => None,
    }
}

/// Bind the body a tail call to `def` runs next (#5379), and the `frames` it was
/// bound with.
///
/// The first hop of a loop binds as the nested call would: through the call
/// node's own cache, with the node's `frames`, so the charge for the call's place
/// in a wide or deep body is paid once, and a call that repeats (`[range(n) | f]`)
/// reuses the body. Every later hop binds a fresh body with the `frames` of the
/// one it leaves: native depth does not grow across rounds, so neither does the
/// charge. Nothing caches it. A body kept by the previous round's call node would
/// chain every round's body to the one before it, and a body reused across rounds
/// would make each of its own calls hot (#3148), keeping their call trees where
/// the nested form freed them as they returned.
pub(crate) fn bind_next(
    def: &Rc<FuncDefData>,
    node_frames: u32,
    bound: &BoundBody,
    first_hop: bool,
    current_frames: u32,
) -> Result<(Rc<Expr>, u32), EvalError> {
    if first_hop {
        Ok((bind_def_call(def, &[], node_frames, bound)?, node_frames))
    } else {
        Ok((
            bind_def_call_body(def, &[], current_frames)?,
            current_frames,
        ))
    }
}

/// The visits one question to [`stage_settles`] or [`tail_reachable`] may make
/// before it answers no (the shipped evaluator's `SETTLE_ANALYSIS_BUDGET`, for the
/// same kind of question). The call machine's compiler keeps a stage this cannot
/// read whole off its tail spine (`vm::compile`, #8060).
pub(crate) const SETTLE_BUDGET: u32 = 1024;

/// What a question to [`settles`] knows beyond the expression: the mode, and the names
/// of the defs declared in the body being walked, whose calls are still calls by name
/// in the raw body.
struct Ctx<'a> {
    jq: bool,
    locals: &'a [&'a str],
    /// The definition whose body is being walked for [`answers_once`] (#7460): a call to
    /// itself with its arity, and a read of one of its bare parameters, are taken to settle.
    own: Option<&'a FuncDefData>,
    /// Whether this is [`answers_once`]'s question (#7713), which also reads the shapes that
    /// answer at most once without being a stage a tail loop runs ahead of its call: `try`, `?`, a
    /// `label`, a `reduce`, `first`/`last`, a call to another def with arguments, and
    /// a def declared in the body. The tail loop's own question (`wide: false`) is unchanged.
    wide: bool,
    /// The defs declared in the body being walked, innermost last, with whether each one's body
    /// settles (#7713; #7787: with parameters too, in the wide question): a call to one, by name
    /// and arity, settles when that body does and its arguments do.
    local_defs: &'a [LocalDef<'a>],
    /// The bare parameters in scope of the body being walked (#7787, wide only): each reads an
    /// argument the call that bound it was asked about, so a read of one settles.
    params: &'a [&'a str],
}

/// A def declared in a body [`settles`] walks: what a call to it by name settles on.
#[derive(Clone, Copy)]
struct LocalDef<'a> {
    name: &'a str,
    arity: usize,
    settles: bool,
}

/// Whether `expr` yields at most one output and does nothing observable besides
/// once it has: the recognition [`single_valued_pure`] gives an operand that
/// [`settles_before_consumer`](super::eval::settles_before_consumer) (without its
/// requirement that a `def` be called), widened to the shapes a loop that keeps
/// its state in the value writes ahead of its call.
///
/// A condition or a stage in front of the call that passes this can be
/// evaluated to its one value before the call runs, with nothing left of it to
/// resume once the call has returned: the call is the last thing that runs, so
/// the loop may drop the level.
///
/// One compositional question: an operator, an `if`, a pipe or an assignment
/// settles when its parts do, a call to a def with no parameters when the def's
/// body does (remembered on the definition), and a leaf by
/// [`yields_at_most_one_value`] (the builtins that answer once: `length`,
/// `select`, `tostring`, a slice) or [`single_valued_pure`]. An effect (`debug`,
/// `input`) does not disqualify: it happens while the stage runs, before its one
/// output, which is where jq runs it relative to the call too, and none of those
/// shapes can emit a value and then raise.
///
/// In yq mode a key or a slice bound that is computed does not settle: an index
/// whose key yields nothing answers every child there (`.a[select(false)]`).
pub(crate) fn stage_settles(expr: &Expr, jq: bool) -> bool {
    settles_in(
        expr,
        &Ctx {
            jq,
            locals: &[],
            own: None,
            wide: false,
            local_defs: &[],
            params: &[],
        },
    )
}

fn settles_in(expr: &Expr, cx: &Ctx<'_>) -> bool {
    let mut budget = SETTLE_BUDGET;
    settles(expr, &mut budget, cx)
}

fn settles(expr: &Expr, budget: &mut u32, cx: &Ctx<'_>) -> bool {
    let Some(left) = budget.checked_sub(1) else {
        return false;
    };
    *budget = left;
    match expr {
        Expr::Paren(inner) | Expr::Negate(inner) => settles(inner, budget, cx),
        Expr::Pipe(stages) => stages.iter().all(|stage| settles(stage, budget, cx)),
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            settles(cond, budget, cx)
                && settles(then_branch, budget, cx)
                && settles(else_branch, budget, cx)
        }
        Expr::Arithmetic { left, right, .. }
        | Expr::Compare { left, right, .. }
        | Expr::And(left, right)
        | Expr::Or(left, right)
        | Expr::Alternative(left, right) => settles(left, budget, cx) && settles(right, budget, cx),
        // `[f]` collects every output of `f`: one array, or the error `f` raised.
        // An update answers once whatever its filter yields (it takes the first).
        Expr::Array(_) | Expr::Update { .. } => true,
        // An assignment answers once per output of its right side (`rhs as $v | ...`
        // in jq's own definition).
        Expr::Assign { value, .. }
        | Expr::CompoundAssign { value, .. }
        | Expr::AlternativeAssign { value, .. } => settles(value, budget, cx),
        // A call to a def declared in the body being walked: optimistic, the bound
        // call is asked the real question when the walk reaches it.
        Expr::FuncCall { name, .. } if cx.locals.contains(&name.as_str()) => true,
        // #7460: within a definition's body, a call to the definition itself settles by induction
        // on the recursion (every level's body settles given that its calls do), once its arguments
        // do, and a bare parameter's read reads an argument its call already checked.
        Expr::FuncCall { name, args, .. }
            if cx.own.is_some_and(|def| {
                (*name == def.name && args.len() == def.params.len())
                    || (args.is_empty() && def.params.iter().any(|p| p.name() == name))
            }) && !shadowed_by_local(cx, name, args.len()) =>
        {
            args.iter().all(|arg| settles(arg, budget, cx))
        }
        // #7460: one value bound, then one body run for it, as `single_valued_pure` reads `as`;
        // asked only for a call at a pipe's head, so the tail loop's own question is unchanged.
        Expr::As {
            expr: source, body, ..
        } if cx.own.is_some() => settles(source, budget, cx) && settles(body, budget, cx),
        Expr::YqAsWithOuter(b) if cx.own.is_some() => {
            settles(&b.expr, budget, cx) && settles(&b.body, budget, cx)
        }
        // One write, or read, per path (and value) its arguments yield: a memoised recursion
        // stores its answer with `setpath` (Rosetta Code's Hofstadter Q sequence).
        Expr::Builtin(Builtin::SetPath(path, value)) if cx.own.is_some() => {
            settles(path, budget, cx) && settles(value, budget, cx)
        }
        Expr::Builtin(Builtin::GetPath(path) | Builtin::DelPaths(path)) if cx.own.is_some() => {
            settles(path, budget, cx)
        }
        // #7713, #7787: the call-head question (`wide`) reads every form of the language, each by
        // what it yields: at most one output, and nothing left to run once it has given it but an
        // `empty`, a `break` or an error (see `comma_settles`). A form that can yield more, or
        // whose count depends on the values it reads (`.[]`, `..`, `range`, `limit(2; ...)`, the
        // regex generators), does not settle; nor does a form this walk cannot see into
        // (a call by namespace). The tail loop's question (`wide: false`) is unchanged.
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::ArrayKey(_)
        | Expr::Literal(_)
        | Expr::Var(_)
        | Expr::TrackedVar(_)
        | Expr::DeferredVar(_)
        | Expr::Loc { .. }
        | Expr::Env
        | Expr::Not
        | Expr::Format(_)
        | Expr::Break(_)
            if cx.wide =>
        {
            true
        }
        Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys
        | Expr::Range { .. }
        | Expr::Repeat(_)
        | Expr::While { .. }
        | Expr::NamespacedCall { .. }
        | Expr::MetaAssign { .. }
            if cx.wide =>
        {
            false
        }
        Expr::Comma(items) if cx.wide => comma_settles(items, budget, cx),
        // A `try` or `?`: its body's one output, or else its handler's.
        Expr::Try { expr, catch } if cx.wide => {
            settles(expr, budget, cx) && catch.as_deref().is_none_or(|c| settles(c, budget, cx))
        }
        // A `label` only stops what it holds (a `break` settles, see `comma_settles`).
        Expr::Optional(inner) | Expr::Label { body: inner, .. } if cx.wide => {
            settles(inner, budget, cx)
        }
        // One output per output of the initial value; the source and the update run inside it.
        Expr::Reduce { init, .. } if cx.wide => settles(init, budget, cx),
        // One round, for a source and an update that answer once.
        Expr::Foreach {
            input,
            patterns,
            init,
            update,
            extract,
        } if cx.wide => {
            patterns.len() == 1
                && settles(input, budget, cx)
                && settles(init, budget, cx)
                && settles(update, budget, cx)
                && extract.as_deref().is_none_or(|e| settles(e, budget, cx))
        }
        // `first`, `last` and `nth(n; f)` answer at most once whatever they read; `limit(n; f)`
        // does for a literal count of 0 or 1, or for a source that does. (A `?//` that a later
        // failure retries through them is refused at the question's entry, `answers_once`.)
        Expr::NthExpr { n, .. } if cx.wide => settles(n, budget, cx),
        Expr::Limit { n, expr } if cx.wide => {
            limit_settles(n) || (settles(n, budget, cx) && settles(expr, budget, cx))
        }
        Expr::Until { cond, update } if cx.wide => {
            settles(cond, budget, cx) && settles(update, budget, cx)
        }
        Expr::As {
            expr: source, body, ..
        } if cx.wide => settles(source, budget, cx) && settles(body, budget, cx),
        Expr::YqAsWithOuter(b) if cx.wide => {
            settles(&b.expr, budget, cx) && settles(&b.body, budget, cx)
        }
        // A destructuring bind with one pattern binds once per output of its source; one with
        // alternatives (`?//`) is retried by a failure raised after it, so it streams.
        Expr::AsPattern {
            expr: source,
            patterns,
            body,
        } if cx.wide => {
            patterns.len() == 1 && settles(source, budget, cx) && settles(body, budget, cx)
        }
        // An object construction yields at most one value when every entry is a
        // key/value pair whose key and value settle; walking it here (rather
        // than falling through to `yields_at_most_one_value`) keeps `budget`
        // and yq mode's computed-index refusal (`!cx.jq`) in effect.
        Expr::Object(entries) => entries.iter().all(|entry| {
            (match &entry.key {
                ObjectKey::Expr(key) => settles(key, budget, cx),
                ObjectKey::Literal(_) => true,
                ObjectKey::Bare => false,
            }) && settles(&entry.value, budget, cx)
        }),
        // #7795: `first(f)` stops `f` at its first output, but a `?//` in `f` is still retried by a
        // failure raised after the call has returned (jq retries it through `first`), so it keeps
        // the streaming route. `last(f)` runs `f` to the end, and jq does not retry through it.
        Expr::FirstExpr(inner) if cx.wide => !super::eval::contains_retrying_pattern_bind(inner),
        Expr::LastExpr(_) if cx.wide => true,
        Expr::StringInterpolation(parts) if cx.wide => parts.iter().all(|part| match part {
            StringPart::Literal(_) => true,
            StringPart::Expr(inner) => settles(inner, budget, cx),
        }),
        Expr::IndexExpr { target, key } if cx.wide => {
            settles(target, budget, cx) && settles(key, budget, cx)
        }
        Expr::SliceExpr { target, start, end } if cx.wide => {
            settles(target, budget, cx)
                && start.as_deref().is_none_or(|e| settles(e, budget, cx))
                && end.as_deref().is_none_or(|e| settles(e, budget, cx))
        }
        Expr::Error(msg) if cx.wide => msg.as_deref().is_none_or(|m| settles(m, budget, cx)),
        Expr::Builtin(builtin) if cx.wide => builtin_settles_wide(builtin, budget, cx),
        // An argument a call captured: caller-scope code, asked the question once (its answer is
        // remembered on it), so a closure passed down a recursion is not re-walked at each level.
        Expr::Shared(arg) if cx.wide => arg.settles_or_init(|inner| {
            let mut fresh = SETTLE_BUDGET;
            settles(inner, &mut fresh, &Ctx::wide())
        }),
        Expr::DefCall { .. } if cx.wide => def_call_settles(expr, budget),
        // A def declared in the body: its calls settle when its body does, which is walked with
        // its own calls taken to settle (induction, as for the definition being asked about) and,
        // in the wide question, its bare parameters too. In both questions for a def with no
        // parameters: a module's forwarding stub is one (`def g: <link name>;` wrapped into the
        // body of a def that calls `g`, `jq::ModuleRun`), #7713.
        Expr::FuncDef {
            name,
            params,
            body,
            then,
            ..
        } => {
            let mut inner_defs: Vec<LocalDef<'_>> = cx.local_defs.to_vec();
            inner_defs.push(LocalDef {
                name,
                arity: params.len(),
                settles: true,
            });
            let mut inner_params: Vec<&str> = cx.params.to_vec();
            if cx.wide {
                inner_params.extend(params.iter().map(super::expr::Param::name));
            } else {
                // The tail loop's question takes no induction step: as before #7787.
                inner_defs.pop();
            }
            let body_settles = (cx.wide || params.is_empty())
                && settles(
                    body,
                    budget,
                    &Ctx {
                        // A call from in here to the definition being asked about is still one
                        // of its recursive calls (wide); the tail loop's question never had one.
                        own: if cx.wide { cx.own } else { None },
                        local_defs: &inner_defs,
                        params: &inner_params,
                        ..*cx
                    },
                );
            let mut known: Vec<LocalDef<'_>> = cx.local_defs.to_vec();
            known.push(LocalDef {
                name,
                arity: params.len(),
                settles: body_settles,
            });
            settles(
                then,
                budget,
                &Ctx {
                    local_defs: &known,
                    ..*cx
                },
            )
        }
        // A call by name to a def declared in the body (the innermost of that name and arity),
        // then a read of a bare parameter in scope.
        Expr::FuncCall { name, args, .. }
            if cx
                .local_defs
                .iter()
                .any(|local| local.name == name && local.arity == args.len()) =>
        {
            let local = cx
                .local_defs
                .iter()
                .rev()
                .find(|local| local.name == name && local.arity == args.len())
                .copied();
            local.is_some_and(|local| local.settles)
                && (cx.wide || args.is_empty())
                && args.iter().all(|arg| settles(arg, budget, cx))
        }
        Expr::FuncCall { name, args, .. }
            if cx.wide && args.is_empty() && cx.params.contains(&name.as_str()) =>
        {
            true
        }
        Expr::DefCall { def, args, .. } if args.is_empty() && def.params.is_empty() => def
            .settles_or_init(cx.jq, |body| {
                let mut fresh = SETTLE_BUDGET;
                settles(
                    body,
                    &mut fresh,
                    &Ctx {
                        jq: cx.jq,
                        locals: &[],
                        own: None,
                        wide: false,
                        local_defs: &[],
                        params: &[],
                    },
                )
            }),
        Expr::IndexExpr { .. } | Expr::SliceExpr { .. } if !cx.jq => false,
        Expr::Builtin(builtin) if builtin_settles(builtin) => true,
        _ => {
            yields_at_most_one_value(expr)
                || single_valued_pure(expr, None, &mut PureWalk::new(false)).is_some()
        }
    }
}

/// The builtins that collect, or compute, one answer per input, which
/// [`yields_at_most_one_value`] (written for key positions) leaves out.
fn builtin_settles(builtin: &Builtin) -> bool {
    matches!(
        builtin,
        Builtin::Map(_)
            | Builtin::MapValues(_)
            | Builtin::WithEntries(_)
            | Builtin::ToEntries
            | Builtin::FromEntries
            | Builtin::Sort
            | Builtin::SortBy(_)
            | Builtin::GroupBy(_)
            | Builtin::Unique
            | Builtin::UniqueBy(_)
            | Builtin::Reverse
            | Builtin::Flatten
            | Builtin::Transpose
            | Builtin::Del(_)
            | Builtin::MinBy(_)
            | Builtin::MaxBy(_)
            | Builtin::Floor
            | Builtin::Ceil
            | Builtin::Round
            | Builtin::Sqrt
            | Builtin::Fabs
            | Builtin::Abs
            | Builtin::ToJson
            | Builtin::Utf8ByteLength
            | Builtin::Explode
            | Builtin::Implode
            | Builtin::Trim
            | Builtin::Ltrim
            | Builtin::Rtrim
    )
}

/// [`settles`] for a builtin, in the wide question (#7787): every builtin of the language, by
/// what it yields for one input. One value (or an error, or nothing) per input when its arguments
/// answer once: the scalar and container functions, the type filters, `select`, the path readers
/// and writers, `test` and `sub`; one value whatever its closure yields: the collectors (`map`,
/// `sort_by`, `with_entries`, `del`, `pick`, `INDEX`) and the ones that stop at a first output
/// (`isempty`, `any`, `all`, `IN`, `first(f)`); and an effect before the one output is no
/// obstacle (`debug`, `stderr`, `input`, `input_line_number`, `halt`), since it happens there on
/// the streaming route too. The generators (`.[]`-like, `recurse`, `paths`, `tostream`, `inputs`,
/// `splits`, `scan`, `match`, `capture`, `combinations`) do not, nor do yq's node and document
/// builtins, which jq mode never reaches. Listed without a wildcard, so a new builtin is a
/// compile error here rather than an unasked answer.
fn builtin_settles_wide(builtin: &Builtin, budget: &mut u32, cx: &Ctx<'_>) -> bool {
    let mut each = |args: &[&Expr]| args.iter().all(|arg| settles(arg, budget, cx));
    match builtin {
        Builtin::Type
        | Builtin::IsNull
        | Builtin::IsBoolean
        | Builtin::IsNumber
        | Builtin::IsString
        | Builtin::IsArray
        | Builtin::IsObject
        | Builtin::Values
        | Builtin::Nulls
        | Builtin::Booleans
        | Builtin::Numbers
        | Builtin::Strings
        | Builtin::Arrays
        | Builtin::Objects
        | Builtin::Iterables
        | Builtin::Scalars
        | Builtin::Normals
        | Builtin::Finites
        | Builtin::Length
        | Builtin::Utf8ByteLength
        | Builtin::Keys
        | Builtin::KeysUnsorted
        | Builtin::Empty
        | Builtin::Add
        | Builtin::Any
        | Builtin::All
        | Builtin::Min
        | Builtin::Max
        | Builtin::AsciiDowncase
        | Builtin::AsciiUpcase
        | Builtin::Downcase
        | Builtin::Upcase
        | Builtin::First
        | Builtin::Last
        | Builtin::Reverse
        | Builtin::Flatten
        | Builtin::Unique
        | Builtin::Sort
        | Builtin::ToEntries
        | Builtin::FromEntries
        | Builtin::ToString
        | Builtin::ToNumber
        | Builtin::ToJson
        | Builtin::FromJson
        | Builtin::Explode
        | Builtin::Implode
        | Builtin::Floor
        | Builtin::Ceil
        | Builtin::Round
        | Builtin::Sqrt
        | Builtin::Fabs
        | Builtin::Log
        | Builtin::Log10
        | Builtin::Log2
        | Builtin::Exp
        | Builtin::Exp10
        | Builtin::Exp2
        | Builtin::Sin
        | Builtin::Cos
        | Builtin::Tan
        | Builtin::Asin
        | Builtin::Acos
        | Builtin::Atan
        | Builtin::Sinh
        | Builtin::Cosh
        | Builtin::Tanh
        | Builtin::Asinh
        | Builtin::Acosh
        | Builtin::Atanh
        | Builtin::Libm1(_)
        | Builtin::Infinite
        | Builtin::Nan
        | Builtin::IsInfinite
        | Builtin::IsNan
        | Builtin::IsNormal
        | Builtin::IsFinite
        | Builtin::Debug
        | Builtin::Halt
        | Builtin::Stderr
        | Builtin::HaltError
        | Builtin::Env
        | Builtin::EnvObject(_)
        | Builtin::StrEnv(_)
        | Builtin::NullLit
        | Builtin::Trim
        | Builtin::Ltrim
        | Builtin::Rtrim
        | Builtin::Transpose
        | Builtin::ModuleMeta
        | Builtin::Now
        | Builtin::Input
        | Builtin::InputLineNumber
        | Builtin::InputFilename
        | Builtin::GetSearchList
        | Builtin::GetJqOrigin
        | Builtin::GetProgOrigin
        | Builtin::Abs
        | Builtin::Builtins
        | Builtin::Gmtime
        | Builtin::Localtime
        | Builtin::Mktime
        | Builtin::Todate
        | Builtin::Fromdate
        | Builtin::Todateiso8601
        | Builtin::Fromdateiso8601
        | Builtin::Trunc
        | Builtin::ToBoolean => true,
        // Collect every output of their closure, or stop at its first: one value either way.
        Builtin::Map(_)
        | Builtin::MapValues(_)
        | Builtin::WithEntries(_)
        | Builtin::MinBy(_)
        | Builtin::MaxBy(_)
        | Builtin::GroupBy(_)
        | Builtin::UniqueBy(_)
        | Builtin::SortBy(_)
        | Builtin::Del(_)
        | Builtin::Pick(_)
        | Builtin::UpperIndex(_)
        | Builtin::UpperIndexStream(_, _)
        | Builtin::AnyF(_)
        | Builtin::AllF(_)
        | Builtin::AnyCond(_, _)
        | Builtin::AllCond(_, _)
        | Builtin::UpperIn(_)
        | Builtin::UpperInSrc(_, _)
        | Builtin::IsEmpty(_)
        | Builtin::FirstStream(_)
        | Builtin::LastStream(_) => true,
        Builtin::NthStream(n, _) => each(&[n]),
        Builtin::Limit(n, f) => limit_settles(n) || each(&[n, f]),
        // One value per value of their arguments.
        Builtin::Has(a)
        | Builtin::In(a)
        | Builtin::Select(a)
        | Builtin::Ltrimstr(a)
        | Builtin::Rtrimstr(a)
        | Builtin::Startswith(a)
        | Builtin::Endswith(a)
        | Builtin::Split(a)
        | Builtin::Join(a)
        | Builtin::Contains(a)
        | Builtin::Inside(a)
        | Builtin::Nth(a)
        | Builtin::FlattenDepth(a)
        | Builtin::Test(a)
        | Builtin::Indices(a)
        | Builtin::Index(a)
        | Builtin::Rindex(a)
        | Builtin::GetPath(a)
        | Builtin::Walk(a)
        | Builtin::IsValid(a)
        | Builtin::Path(a)
        | Builtin::DelPaths(a)
        | Builtin::DebugMsg(a)
        | Builtin::HaltErrorCode(a)
        | Builtin::EnvVar(a)
        | Builtin::BSearch(a)
        | Builtin::Strftime(a)
        | Builtin::FormatNamed(a)
        | Builtin::Strflocaltime(a)
        | Builtin::Strptime(a)
        | Builtin::AtOffset(a) => each(&[a]),
        Builtin::SetPath(a, b)
        | Builtin::Pow(a, b)
        | Builtin::Atan2(a, b)
        | Builtin::Libm2(_, a, b)
        | Builtin::TestFlags(a, b)
        | Builtin::Sub(a, b)
        | Builtin::Gsub(a, b)
        | Builtin::SplitRegex(a, b)
        | Builtin::AtPosition(a, b) => each(&[a, b]),
        Builtin::Libm3(_, a, b, c) | Builtin::SubFlags(a, b, c) | Builtin::GsubFlags(a, b, c) => {
            each(&[a, b, c])
        }
        // Generators, and what jq mode never reaches (yq's node and document builtins).
        Builtin::ToJsonStream
        | Builtin::FromJsonStream
        | Builtin::ToStream
        | Builtin::FromStream(_)
        | Builtin::TruncateStream(_)
        | Builtin::Recurse
        | Builtin::RecurseF(_)
        | Builtin::RecurseCond(_, _)
        | Builtin::RecurseDown
        | Builtin::PathNoArg
        | Builtin::IsKey
        | Builtin::Parent
        | Builtin::ParentN(_)
        | Builtin::Paths
        | Builtin::PathsFilter(_)
        | Builtin::LeafPaths
        | Builtin::Inputs
        | Builtin::Match(_)
        | Builtin::MatchFlags(_, _)
        | Builtin::Capture(_)
        | Builtin::CaptureFlags(_, _)
        | Builtin::Scan(_)
        | Builtin::ScanFlags(_, _)
        | Builtin::Splits(_)
        | Builtin::SplitsFlags(_, _)
        | Builtin::Combinations
        | Builtin::CombinationsN(_)
        | Builtin::Skip(_, _)
        | Builtin::FromYaml
        | Builtin::TextCodec(_)
        | Builtin::Envsubst(_)
        | Builtin::Filter(_)
        | Builtin::AnyC(..)
        | Builtin::AllC(..)
        | Builtin::Omit(_)
        | Builtin::Tag
        | Builtin::Anchor
        | Builtin::Alias
        | Builtin::Style
        | Builtin::Kind
        | Builtin::Key
        | Builtin::Line
        | Builtin::Column
        | Builtin::DocumentIndex
        | Builtin::LineComment
        | Builtin::HeadComment
        | Builtin::FootComment
        | Builtin::FileIndex
        | Builtin::Filename
        | Builtin::Shuffle
        | Builtin::Pivot
        | Builtin::ArrayToMap
        | Builtin::SplitDoc
        | Builtin::SortKeys(_)
        | Builtin::SortKeysOneLevel
        | Builtin::FromUnix
        | Builtin::ToUnix
        | Builtin::Tz(_)
        | Builtin::FormatDatetime(_)
        | Builtin::WithDtf(_, _)
        | Builtin::EvalExpr(_, _)
        | Builtin::Load(_, _)
        | Builtin::System(_, _) => false,
    }
}

/// How many nodes [`answers_once`] walks of a call's arguments. Small: they are walked each time
/// the question is asked, and a long one (a lazy argument chain) only keeps the route taken before.
const CALL_ARGS_BUDGET: u32 = 128;

/// Whether `expr` is a call to a def (inside parentheses or not) that answers at most once, whether
/// or not the def may recurse: the owned-call door's question for a pipe a call leads (#7483,
/// #7702), which runs the call to its outputs and the rest of the pipe over each with the value
/// handed down. A door that settles a helper's call writes in place where the re-index bridge
/// would copy, whatever the helper's depth. Asked only by the door (`eval::owned_call`).
pub(crate) fn call_answers_once(expr: &Expr) -> bool {
    matches!(super::eval::unwrap_paren(expr), Expr::DefCall { .. }) && answers_once(expr)
}

/// Whether `expr` answers at most once and leaves nothing observable to run after its output
/// (#7460, #7713, #7787): every form of the language read by what it yields; a definition's body
/// is asked once, with its own recursive calls and bare parameters taken to settle, and
/// remembered on the definition. Asked by the owned-call door ([`call_answers_once`]), the fold
/// hand-off of #8305 and the shipped evaluators' `as`-source check
/// ([`recursive_call_answers_once`]); their other jq-mode settle sites went with #8332 (the call
/// machine runs those recursions).
pub(crate) fn answers_once(expr: &Expr) -> bool {
    let mut budget = CALL_ARGS_BUDGET;
    !super::eval::contains_retrying_pattern_bind(expr) && settles(expr, &mut budget, &Ctx::wide())
}

/// Whether `expr` (in parentheses or not) is a call to a def that may recurse and answers at most
/// once ([`def_may_recurse`], [`answers_once`]): the shipped evaluators run such a call to its
/// value before its consumer in jq mode (an `as` source, #7460, #7803), so the consumer does not
/// run on top of the recursion's frames.
///
/// It looks through any number of parentheses, where the `may_hold_call` walk it replaces (#8332)
/// stopped at four levels of spine. That is harmless: the call must still answer once, and a
/// settled call holds at most `SETTLED_OUTPUT_CAP` outputs before it streams the rest (#8331).
pub(crate) fn recursive_call_answers_once(expr: &Expr) -> bool {
    matches!(super::eval::unwrap_paren(expr), Expr::DefCall { def, .. } if def_may_recurse(def))
        && answers_once(expr)
}

/// Whether a call to `def` may recurse (#7787), remembered on the definition: its body calls a def
/// by name (itself, a def it declares, or a bare parameter, which may be any closure), a def bound
/// into it that may recurse, or a module's def; or the walk runs out of budget.
#[inline]
pub(crate) fn def_may_recurse(def: &FuncDefData) -> bool {
    def.may_recurse_or_init(|body| {
        let mut budget = SETTLE_BUDGET;
        holds_recursion(body, &mut budget)
    })
}

/// [`def_may_recurse`]'s walk: whether `expr` holds a call that may recurse, out of `budget`
/// nodes, answering yes when they run out. Out of line: `def_may_recurse` is asked by every
/// evaluator's `DefCall` arm (#7856), whose frame each level of a recursion pays for.
#[inline(never)]
fn holds_recursion(expr: &Expr, budget: &mut u32) -> bool {
    let mut out_of_budget = false;
    let found = search_subexpr(expr, &mut |e: &Expr| {
        let Some(left) = budget.checked_sub(1) else {
            out_of_budget = true;
            return Visit::Found;
        };
        *budget = left;
        match e {
            Expr::FuncCall { .. } | Expr::NamespacedCall { .. } => Visit::Found,
            Expr::DefCall { def, args, .. } => {
                if def_may_recurse(def) || args.iter().any(|arg| holds_recursion(arg, budget)) {
                    Visit::Found
                } else {
                    Visit::Skip
                }
            }
            _ => Visit::Descend,
        }
    });
    found || out_of_budget
}

/// [`settles`] for a call to `def` with `args` (#7460): the definition's body, taking its own
/// recursive calls and its bare parameters to settle (remembered on the definition), then the
/// arguments, out of `budget`.
fn call_settles(def: &FuncDefData, args: &[Expr], budget: &mut u32) -> bool {
    let body_settles = def.call_settles_or_init(|body| {
        let mut fresh = SETTLE_BUDGET;
        settles(
            body,
            &mut fresh,
            &Ctx {
                own: Some(def),
                ..Ctx::wide()
            },
        )
    });
    body_settles && args.iter().all(|arg| settles(arg, budget, &Ctx::wide()))
}

/// The arm of [`settles`] for a bound call (wide question).
fn def_call_settles(expr: &Expr, budget: &mut u32) -> bool {
    match expr {
        Expr::DefCall { def, args, .. } => call_settles(def, args, budget),
        _ => false,
    }
}

impl Ctx<'static> {
    /// The wide question's context with nothing in scope ([`answers_once`]), which only jq mode
    /// asks.
    const fn wide() -> Self {
        Self {
            jq: true,
            locals: &[],
            own: None,
            wide: true,
            local_defs: &[],
            params: &[],
        }
    }
}

/// [`settles`] for `items` joined by `,` (#7787): the items in front of the one that yields
/// yield nothing (`empty`, an error, a `break`, or a pipe through one of those: they run before
/// any output, as they would on the streaming route), the one that yields settles, and the items
/// after it can only end the evaluation (`empty`, a `break`, an error with a constant message):
/// what runs after the output is nothing that can be observed in a different order, so
/// `label $f | 1, break $f` and `1, empty` settle and `1, 2` and `1, debug` do not.
fn comma_settles(items: &[Expr], budget: &mut u32, cx: &Ctx<'_>) -> bool {
    let mut rest = items.iter();
    for item in rest.by_ref() {
        if yields_nothing(item) {
            continue;
        }
        return settles(item, budget, cx) && rest.all(only_ends);
    }
    true
}

/// Whether `expr` never yields an output (#7787): an error, `empty`, a `break`, or a sequence or
/// pipe made of one.
fn yields_nothing(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => yields_nothing(inner),
        Expr::Error(_) | Expr::Break(_) | Expr::Builtin(Builtin::Empty) => true,
        Expr::Comma(items) => items.iter().all(yields_nothing),
        Expr::Pipe(stages) => stages.iter().any(yields_nothing),
        _ => false,
    }
}

/// Whether `expr`, run after an output, only ends the evaluation and does nothing that can be
/// seen (#7787): `empty`, a `break`, or an error whose message is a constant or `.`.
fn only_ends(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => only_ends(inner),
        Expr::Break(_) | Expr::Builtin(Builtin::Empty) => true,
        Expr::Error(msg) => msg.as_deref().is_none_or(|m| {
            matches!(
                m,
                Expr::Literal(_) | Expr::Identity | Expr::Var(_) | Expr::Field(_)
            )
        }),
        Expr::Comma(items) => items.iter().all(only_ends),
        _ => false,
    }
}

/// Whether a def declared in the body being walked hides the call `name/arity` (#7787): the
/// definition being asked about, or its bare parameter, is then not what the call reaches.
fn shadowed_by_local(cx: &Ctx<'_>, name: &str, arity: usize) -> bool {
    cx.local_defs
        .iter()
        .any(|local| local.name == name && local.arity == arity)
}

/// Whether `limit(n; ...)` answers at most once for a constant `n` of 0 or 1 (#7787), whatever
/// its source yields: it stops the source at its first output.
fn limit_settles(n: &Expr) -> bool {
    matches!(super::eval::constant_number(n), Some(c) if c == 0.0 || c == 1.0)
}

/// Whether a pipe's stages in front of its last are all [`stage_settles`], and
/// the evaluator would not take a different route for the pipe than running
/// them in order (`needs_path_context`).
pub(crate) fn pipe_settles_before_last(stages: &PipeStages, jq: bool) -> bool {
    pipe_settles_in(
        stages,
        &Ctx {
            jq,
            locals: &[],
            own: None,
            wide: false,
            local_defs: &[],
            params: &[],
        },
    )
}

fn pipe_settles_in(stages: &PipeStages, cx: &Ctx<'_>) -> bool {
    let Some((_, before)) = stages.split_last() else {
        return false;
    };
    !pipe_needs_path_context(stages) && before.iter().all(|stage| settles_in(stage, cx))
}

/// Whether a walk of `def`'s body could reach a call that can bring the loop round
/// again, for jq (`jq`) or yq mode; remembered on the definition (#5379).
///
/// Asked on every call of every `def`, so the whole answer is a read of a cell
/// after the first. It is asked of the raw body, where the definition's own calls
/// (and those of a def declared inside it) are still calls by name, and only such a
/// call can bring a loop round: a call to the def itself, or to one declared in
/// its body, whose own calls may come back. A call to an earlier def (a helper,
/// which is a call already resolved in the raw body) or to a closure parameter
/// cannot, and a helper that loops runs its own loop when it is called, so a body
/// that ends in one keeps the nested path and its pipes the fused evaluation they
/// had. The stages in front of the call are asked with the local defs taken to
/// settle: a yes only sends the call through a loop that finds out for itself.
#[inline]
pub(crate) fn tail_reachable(def: &FuncDefData, jq: bool) -> bool {
    def.tail_reachable_or_init(jq, |body| reach(body, def, jq, &mut Vec::new()))
}

fn reach<'a>(body: &'a Expr, def: &FuncDefData, jq: bool, locals: &mut Vec<&'a str>) -> bool {
    let depth = locals.len();
    let mut expr = body;
    let reached = loop {
        match expr {
            Expr::Paren(inner) => expr = inner,
            Expr::FuncCall { name, args, .. } => {
                break args.is_empty()
                    && ((def.params.is_empty() && *name == def.name)
                        || locals.contains(&name.as_str()));
            }
            // The walk binds what follows a `def` declared in the body.
            Expr::FuncDef { name, then, .. } => {
                locals.push(name.as_str());
                expr = then;
            }
            // `src as $x | body` is passed through in jq mode only.
            Expr::As {
                expr: source, body, ..
            } => {
                if !jq
                    || !settles_in(
                        source,
                        &Ctx {
                            jq,
                            locals,
                            own: None,
                            wide: false,
                            local_defs: &[],
                            params: &[],
                        },
                    )
                {
                    break false;
                }
                expr = body;
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                if !settles_in(
                    cond,
                    &Ctx {
                        jq,
                        locals,
                        own: None,
                        wide: false,
                        local_defs: &[],
                        params: &[],
                    },
                ) {
                    break false;
                }
                if reach(then_branch, def, jq, locals) {
                    break true;
                }
                expr = else_branch;
            }
            Expr::Pipe(stages) => match stages.last() {
                Some(last)
                    if pipe_settles_in(
                        stages,
                        &Ctx {
                            jq,
                            locals,
                            own: None,
                            wide: false,
                            local_defs: &[],
                            params: &[],
                        },
                    ) =>
                {
                    expr = last;
                }
                _ => break false,
            },
            Expr::Comma(items) => match items.last() {
                Some(last) => expr = last,
                None => break false,
            },
            _ => break false,
        }
    };
    locals.truncate(depth);
    reached
}

/// [`tail_reachable`] for the path-mode interpreter, which walks the program as
/// written (a call is a call by name there, a helper included) and keeps its own
/// notion of "answers once" over its environment: only the call at the end of the
/// spine is asked, and it is `name`'s own or a def declared in the body.
pub(crate) fn declared_tail_call(body: &Expr, name: &str) -> bool {
    fn walk<'a>(body: &'a Expr, name: &str, locals: &mut Vec<&'a str>) -> bool {
        let depth = locals.len();
        let mut expr = body;
        let reached = loop {
            match expr {
                Expr::Paren(inner) => expr = inner,
                Expr::As { body, .. } => expr = body,
                Expr::FuncCall {
                    name: callee, args, ..
                } => {
                    break args.is_empty() && (callee == name || locals.contains(&callee.as_str()));
                }
                Expr::FuncDef { name, then, .. } => {
                    locals.push(name.as_str());
                    expr = then;
                }
                Expr::If {
                    then_branch,
                    else_branch,
                    ..
                } => {
                    if walk(then_branch, name, locals) {
                        break true;
                    }
                    expr = else_branch;
                }
                Expr::Pipe(stages) => match stages.last() {
                    Some(last) => expr = last,
                    None => break false,
                },
                Expr::Comma(items) => match items.last() {
                    Some(last) => expr = last,
                    None => break false,
                },
                _ => break false,
            }
        };
        locals.truncate(depth);
        reached
    }
    walk(body, name, &mut Vec::new())
}

/// How many calls of the tail spine of `expr` jump (#5379): [`tail_def`]s through
/// parentheses, an `as` body, both branches of an `if`, the last stage of a pipe
/// and the last branch of a comma.
fn spine_calls(expr: &Expr) -> usize {
    let mut expr = expr;
    loop {
        match expr {
            Expr::Paren(inner) => expr = inner,
            Expr::As { body, .. } => expr = body,
            Expr::DefCall { .. } => return usize::from(tail_def(expr).is_some()),
            Expr::If {
                then_branch,
                else_branch,
                ..
            } => return spine_calls(then_branch) + spine_calls(else_branch),
            Expr::Pipe(stages) => match stages.last() {
                Some(last) => expr = last,
                None => return 0,
            },
            Expr::Comma(items) => match items.last() {
                Some(last) => expr = last,
                None => return 0,
            },
            _ => return 0,
        }
    }
}

/// Whether a round's bound `body` can be run again for the next round as it is
/// (#5379): its only calls are the ones the loop jumps from, and it declares no
/// `def`. Then no node of it is ever evaluated through its own cache, so none can turn hot
/// (#3148) and keep a call tree, and binding the same body again would only
/// rebuild what it already holds. Asked once for a body, not per round.
pub(crate) fn body_is_reusable(body: &Expr) -> bool {
    let mut calls = 0usize;
    let declares = search_subexpr(body, &mut |e| match e {
        Expr::DefCall { .. } => {
            calls += 1;
            Visit::Skip
        }
        Expr::FuncDef { .. } => Visit::Found,
        _ => Visit::Descend,
    });
    !declares && calls == spine_calls(body)
}

/// The most outputs a tail loop may emit ahead of its calls (the front branches
/// of a comma), over all its rounds (#5379): 2^20.
///
/// A generator that tail-calls itself (`def f: ., (. + 1 | f)`) emits one output
/// per round, and a consumer that collects (`[...]`, an argument of a builtin) holds
/// them all: the round budget alone would let it hold 2^24 of them, gigabytes,
/// before it refused. jq's own loop runs until its heap is gone. Counted in
/// outputs, not bytes.
pub(crate) const MAX_LOOP_OUTPUTS: usize = 1 << 20;

/// Rounds a loop runs before it is charged for the outputs it emitted, so a def
/// that is not recursive at all, whose one round emits a long range, is not.
pub(crate) const OUTPUT_BUDGET_AFTER_ROUNDS: usize = 64;

/// What a round that binds a body of its own is charged against [`MAX_LOOP_ROUNDS`](super::eval::MAX_LOOP_ROUNDS), in
/// rounds that bind none (#5379).
pub(crate) const BOUND_ROUND_WEIGHT: usize = 16;

/// What a tail loop may still spend (#5379).
///
/// jq loops forever on `def f: f; f`, in constant memory. This stops it, with the
/// refusal the nested form reached, after [`MAX_LOOP_ROUNDS`](super::eval::MAX_LOOP_ROUNDS) rounds: the same
/// bound `until` and `while` keep for a loop that steps in place (#5292), counted
/// from the start of each loop, and it cannot tell a loop that ends from one that
/// does not. The outputs it emits ahead of its calls are bounded separately.
pub(crate) struct TailRounds {
    rounds: usize,
    taken: usize,
    emitted: usize,
    def: Rc<FuncDefData>,
}

impl TailRounds {
    /// The budget of a loop that started at a call to `def`, which it is named for.
    pub(crate) fn new(def: &Rc<FuncDefData>) -> Self {
        Self {
            rounds: loop_rounds(),
            taken: 0,
            emitted: 0,
            def: Rc::clone(def),
        }
    }

    /// Charge one more round, which `bound` a body of its own: such a round costs the
    /// bind (a rebuilt copy of the body) as well as the walk, and is charged
    /// [`BOUND_ROUND_WEIGHT`] times as much, so the time to refuse a loop that never ends
    /// does not grow with the size of its body as fast as it would.
    pub(crate) fn charge_round(&mut self, bound: bool) -> Result<(), EvalError> {
        self.taken += 1;
        let weight = if bound { BOUND_ROUND_WEIGHT } else { 1 };
        match self.rounds.checked_sub(weight) {
            Some(left) => {
                self.rounds = left;
                Ok(())
            }
            None => Err(def_call_depth_refusal(&self.def)),
        }
    }

    /// Charge `emitted` outputs a round sent to the consumer, once the loop has
    /// run [`OUTPUT_BUDGET_AFTER_ROUNDS`] rounds.
    pub(crate) fn charge_outputs(&mut self, emitted: usize) -> Result<(), EvalError> {
        self.emitted = self.emitted.saturating_add(emitted);
        if self.emitted > MAX_LOOP_OUTPUTS && self.taken >= OUTPUT_BUDGET_AFTER_ROUNDS {
            return Err(outputs_refusal(&self.def.name, self.def.params.len()));
        }
        Ok(())
    }
}

/// The refusal of the tail loop of `name/arity` past [`MAX_LOOP_OUTPUTS`]
/// (`f/0: maximum outputs exceeded`), the one wording every route gives.
pub(crate) fn outputs_refusal(name: &str, arity: usize) -> EvalError {
    EvalError::resource_limit(format!(
        "{}/{arity}: maximum outputs exceeded",
        ModuleRun::display_name(name),
    ))
}

#[cfg(test)]
mod tests;
