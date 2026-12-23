//! Structural traversal of a parsed jq filter.
//!
//! One exhaustive definition of "what sub-expressions does this node own",
//! shared by every caller that needs to ask "does this tree mention X
//! anywhere" (#1309).
//!
//! Before this module there were two hand-written answers to that question and
//! they disagreed. `jq_runner`'s `input`/`inputs`/`input_line_number` gate was
//! a substring scan of the *raw filter source*, so a call inside a
//! `-L`/`import`/`include`-loaded module body — which only exists in the tree
//! after `ModuleLoader::process_program` inlines it — was invisible, and the
//! filter silently took a path that never seeds the input queue.
//! `yq_runner::contains_split_doc` did walk the tree, exhaustively over `Expr`
//! but with a `_ => false` wildcard over `Builtin`, so it silently treated
//! twelve sub-expression-carrying builtins as leaves. Both are the failure
//! mode a single definition exists to prevent.
//!
//! The guard against a third divergence is [`builtin_kids`]: it has no
//! wildcard arm, so adding a `Builtin` variant is a compile error here until
//! its sub-expressions are declared, and every caller picks the fix up at once.

use alloc::borrow::Cow;
use alloc::boxed::Box;
#[cfg(not(test))]
use alloc::rc::Rc;
use alloc::vec;
#[cfg(test)]
use std::rc::Rc;

use super::expr::ArithSettleMemo;
use super::{
    BoundBody, Builtin, Expr, FuncDefBound, MetaSlot, ObjectEntry, ObjectKey, Pattern,
    PatternEntry, StringPart, YqAsWithOuter,
};
#[cfg(test)]
use super::{FuncDefData, Param};

/// The sub-expressions a [`Builtin`] owns, in source order.
///
/// Four shapes because that is all `Builtin` actually uses: of its 207
/// variants, 126 carry no sub-expression, 59 carry one, 20 carry two and 2
/// carry three.
#[derive(Debug, Clone, Copy)]
pub enum BuiltinKids<'a> {
    /// A builtin with no sub-expression — `length`, `keys`, `inputs`, and the
    /// 123 others, including the two that carry a non-expression payload
    /// (`$ENV`-style `EnvObject(String)` and `StrEnv(String)`).
    None,
    /// One sub-expression — `map(f)`, `select(f)`, `first(f)`, …
    One(&'a Expr),
    /// Two sub-expressions — `limit(n; f)`, `sub(re; s)`, `any(gen; cond)`, …
    Two(&'a Expr, &'a Expr),
    /// Three sub-expressions — `sub(re; s; flags)` and `gsub(re; s; flags)`.
    Three(&'a Expr, &'a Expr, &'a Expr),
}

/// The sub-expressions `builtin` owns.
///
/// **Deliberately has no wildcard arm.** Every one of `Builtin`'s variants is
/// named, so adding a variant fails to compile here until its sub-expressions
/// are declared — which is what keeps [`any_subexpr`] and everything built on
/// it honest as the builtin set grows. `yq_runner::contains_split_doc` ended
/// in `_ => false` and, for its whole life before #1309, silently reported "no
/// `split_doc` in here" for `any(split_doc; .)`, `all(...)`, `IN`/`INDEX`,
/// `fromstream`, `truncate_stream`, `at_offset` and `at_position`.
///
/// Resist the temptation to shorten this with a catch-all: the cost of the
/// long match is paid once, by whoever adds a variant; the cost of a wildcard
/// is paid silently and repeatedly by everyone downstream.
pub fn builtin_kids(builtin: &Builtin) -> BuiltinKids<'_> {
    match builtin {
        // --- No sub-expression (128) ---------------------------------------
        Builtin::SortKeysOneLevel
        | Builtin::Type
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
        | Builtin::FromYaml
        | Builtin::TextCodec(_)
        | Builtin::Envsubst(_)
        | Builtin::Explode
        | Builtin::Implode
        | Builtin::ToJsonStream
        | Builtin::FromJsonStream
        | Builtin::ToStream
        | Builtin::Recurse
        | Builtin::PathNoArg
        | Builtin::IsKey
        | Builtin::Parent
        | Builtin::Paths
        | Builtin::LeafPaths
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
        | Builtin::Now
        | Builtin::Input
        | Builtin::Inputs
        | Builtin::InputLineNumber
        | Builtin::InputFilename
        | Builtin::GetSearchList
        | Builtin::GetJqOrigin
        | Builtin::GetProgOrigin
        | Builtin::Abs
        | Builtin::Builtins
        | Builtin::Normals
        | Builtin::Finites
        | Builtin::RecurseDown
        | Builtin::Gmtime
        | Builtin::Localtime
        | Builtin::Mktime
        | Builtin::Todate
        | Builtin::Fromdate
        | Builtin::Todateiso8601
        | Builtin::Fromdateiso8601
        | Builtin::Combinations
        | Builtin::Trunc
        | Builtin::ToBoolean
        | Builtin::FromUnix
        | Builtin::ToUnix => BuiltinKids::None,

        // --- One sub-expression (60) ---------------------------------------
        Builtin::Has(e)
        | Builtin::In(e)
        | Builtin::UpperIn(e)
        | Builtin::Select(e)
        | Builtin::Map(e)
        | Builtin::Filter(e)
        | Builtin::MapValues(e)
        | Builtin::AnyF(e)
        | Builtin::AllF(e)
        | Builtin::MinBy(e)
        | Builtin::MaxBy(e)
        | Builtin::Ltrimstr(e)
        | Builtin::Rtrimstr(e)
        | Builtin::Startswith(e)
        | Builtin::Endswith(e)
        | Builtin::Split(e)
        | Builtin::Join(e)
        | Builtin::Contains(e)
        | Builtin::Inside(e)
        | Builtin::Nth(e)
        | Builtin::FlattenDepth(e)
        | Builtin::GroupBy(e)
        | Builtin::UniqueBy(e)
        | Builtin::SortBy(e)
        | Builtin::WithEntries(e)
        | Builtin::Test(e)
        | Builtin::Indices(e)
        | Builtin::Index(e)
        | Builtin::Rindex(e)
        | Builtin::UpperIndex(e)
        | Builtin::FromStream(e)
        | Builtin::TruncateStream(e)
        | Builtin::GetPath(e)
        | Builtin::RecurseF(e)
        | Builtin::Walk(e)
        | Builtin::IsValid(e)
        | Builtin::Path(e)
        | Builtin::ParentN(e)
        | Builtin::PathsFilter(e)
        | Builtin::DelPaths(e)
        | Builtin::DebugMsg(e)
        | Builtin::HaltErrorCode(e)
        | Builtin::EnvVar(e)
        | Builtin::BSearch(e)
        | Builtin::Pick(e)
        | Builtin::Omit(e)
        | Builtin::Del(e)
        | Builtin::FirstStream(e)
        | Builtin::LastStream(e)
        | Builtin::IsEmpty(e)
        | Builtin::Strftime(e)
        | Builtin::FormatNamed(e)
        | Builtin::Strflocaltime(e)
        | Builtin::Strptime(e)
        | Builtin::Match(e)
        | Builtin::Capture(e)
        | Builtin::Scan(e)
        | Builtin::Splits(e)
        | Builtin::CombinationsN(e)
        | Builtin::Tz(e)
        | Builtin::FormatDatetime(e)
        | Builtin::EvalExpr(e, _)
        | Builtin::Load(e, _)
        | Builtin::AtOffset(e) => BuiltinKids::One(e),
        // `Option<Box<Expr>>`, not `Box<Expr>` -- #2855's `None` case (a
        // bare `sort_keys`/`sort_keys()` call with no usable argument) has
        // no sub-expression at all, so it can't join the group above.
        Builtin::SortKeys(path) => match path {
            Some(e) => BuiltinKids::One(e),
            None => BuiltinKids::None,
        },
        // #7025: the command, and its arguments when there are any.
        Builtin::System(command, args) => match args {
            Some(args) => BuiltinKids::Two(command, args),
            None => BuiltinKids::One(command),
        },

        // --- Two sub-expressions (21) --------------------------------------
        Builtin::UpperInSrc(a, b)
        | Builtin::AnyCond(a, b)
        | Builtin::AllCond(a, b)
        | Builtin::UpperIndexStream(a, b)
        | Builtin::RecurseCond(a, b)
        | Builtin::SetPath(a, b)
        | Builtin::Pow(a, b)
        | Builtin::Atan2(a, b)
        | Builtin::Limit(a, b)
        | Builtin::NthStream(a, b)
        | Builtin::TestFlags(a, b)
        | Builtin::MatchFlags(a, b)
        | Builtin::CaptureFlags(a, b)
        | Builtin::Sub(a, b)
        | Builtin::Gsub(a, b)
        | Builtin::ScanFlags(a, b)
        | Builtin::SplitRegex(a, b)
        | Builtin::SplitsFlags(a, b)
        | Builtin::Skip(a, b)
        | Builtin::WithDtf(a, b)
        | Builtin::AtPosition(a, b)
        | Builtin::Libm2(_, a, b) => BuiltinKids::Two(a, b),

        // --- One or two, by the call's written arity (4) -------------------
        Builtin::AnyC(a, None) | Builtin::AllC(a, None) => BuiltinKids::One(a),
        Builtin::AnyC(a, Some(b)) | Builtin::AllC(a, Some(b)) => BuiltinKids::Two(a, b),

        // --- Three sub-expressions (3) -------------------------------------
        Builtin::SubFlags(a, b, c) | Builtin::GsubFlags(a, b, c) | Builtin::Libm3(_, a, b, c) => {
            BuiltinKids::Three(a, b, c)
        }
    }
}

/// The mapping twin of [`builtin_kids`]: reconstructs `builtin` with each of
/// its sub-expressions replaced by `f`'s answer for it, in the same source
/// order `builtin_kids` reports them in.
///
/// **Deliberately has no wildcard arm, for the same reason `builtin_kids`
/// doesn't** — a new `Builtin` variant is a compile error here until its
/// sub-expressions (if any) are declared, keeping this function honest
/// alongside `builtin_kids` as the set grows, rather than silently treating
/// a new variant as a leaf. `rewrite_namespaced_calls`
/// (`src/bin/succinctly/jq_runner/module_loader.rs`) is exactly this shape's motivating
/// caller (#1505): before it existed, that function's own `Builtin`
/// traversal ended in `Expr::Builtin(_) => expr`, so a namespaced call
/// inside any of the 82 sub-expression-carrying builtins (`map`, `select`,
/// `limit`, `sub`, ...) was never rewritten from `Expr::NamespacedCall` to
/// `Expr::FuncCall`, and evaluation failed with "module not loaded".
///
/// `&mut dyn FnMut`, not a generic `F`, matching [`any_subexpr`]'s own
/// reasoning: this recurses, so a generic parameter would monomorphise the
/// whole traversal per call site. Borrowing, not consuming, `builtin` --
/// matching `builtin_kids`'s own convention -- costs one clone per
/// sub-expression at `rewrite_namespaced_calls`'s call site specifically,
/// because that caller's own transform (`Expr -> Expr`, not `&Expr ->
/// Expr`) needs an owned value to hand back into itself (bounded by the
/// parser's own `MAX_EXPR_DEPTH`, since it runs once per parsed program,
/// not per document); a consuming signature would avoid that at the cost of
/// breaking symmetry with `builtin_kids`, considered and not taken (#1526
/// review of a similar tradeoff elsewhere reached the same call for a
/// comparable one-time, depth-bounded traversal). The three `eval.rs`
/// callers added by #1506 (below) pay no such clone: their transforms are
/// already `&Expr -> Expr`, the same shape this function hands them.
///
/// #1506 consolidated this function's three former siblings in `eval.rs`
/// (`substitute_var_in_builtin`, `expand_func_calls_in_builtin`,
/// `substitute_func_param_in_builtin`) onto this one, after confirming each
/// was pure structural recursion -- every arm forwarding its sub-expression
/// unchanged to one fixed transform, with no per-variant special-casing --
/// so no behavior moved in the process, only the traversal itself. Unlike
/// `rewrite_namespaced_calls` (parse-time, once per program),
/// `substitute_var_in_builtin` and `expand_func_calls_in_builtin` sit on the
/// AST-substitution path this codebase uses in place of a runtime variable
/// environment (see #1371), so they can re-run per binding evaluation --
/// potentially many times per document, not just once at parse time.
/// `builtin_kids` remains the sole surviving hand-maintained accessor
/// alongside this one; nothing else duplicates the variant-to-sub-expression
/// mapping now.
///
/// **The dispatch cost this now carries, not just the clone cost above**
/// (#1506 review): every sub-expression visit goes through `f`'s vtable
/// call, and the no-sub-expression bucket's shared `builtin.clone()` arm
/// compiles (confirmed via release-build disassembly, not source-level
/// guessing) to a tail call into the derived `<Builtin as Clone>::clone` --
/// its own ~200-arm switch re-deciding the variant a second time -- rather
/// than the old hand-written code's zero-cost direct materialization
/// (`Builtin::Type => Builtin::Type`) for each of the 126 fieldless
/// variants. Neither cost is new to this function; #1506 is what newly
/// exposes both to genuinely hot per-element callers instead of only
/// `rewrite_namespaced_calls`'s one-shot parse-time one. Measured
/// end-to-end rather than assumed either way, per this file's own
/// benchmarking-discipline precedent: an interleaved A/B (pre-#1506 binary
/// vs. post) over `.[] as $x | $x | length | ... | length` chains of 20/50/
/// 100 fieldless-builtin substitutions across 150k-500k elements -- built to
/// maximize exposure to exactly this path -- showed no consistent,
/// reproducible delta (each configuration's sign flipped between runs,
/// magnitude ~1-2%, on a heavily loaded shared machine rather than one of
/// this project's dedicated benchmark nodes). If a real regression on this
/// path ever does surface under properly isolated measurement, the fix is
/// narrow: give the no-sub-expression bucket its own per-variant arms
/// (`Builtin::Type => Builtin::Type`, ...) instead of the shared
/// `builtin.clone()`, restoring the old zero-cost path without touching the
/// sub-expression-carrying arms at all.
pub fn map_builtin_subexprs(builtin: &Builtin, f: &mut dyn FnMut(&Expr) -> Expr) -> Builtin {
    match builtin {
        // --- No sub-expression (128) ---------------------------------------
        Builtin::SortKeysOneLevel
        | Builtin::Type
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
        | Builtin::FromYaml
        | Builtin::TextCodec(_)
        | Builtin::Envsubst(_)
        | Builtin::Explode
        | Builtin::Implode
        | Builtin::ToJsonStream
        | Builtin::FromJsonStream
        | Builtin::ToStream
        | Builtin::Recurse
        | Builtin::PathNoArg
        | Builtin::IsKey
        | Builtin::Parent
        | Builtin::Paths
        | Builtin::LeafPaths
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
        | Builtin::Now
        | Builtin::Input
        | Builtin::Inputs
        | Builtin::InputLineNumber
        | Builtin::InputFilename
        | Builtin::GetSearchList
        | Builtin::GetJqOrigin
        | Builtin::GetProgOrigin
        | Builtin::Abs
        | Builtin::Builtins
        | Builtin::Normals
        | Builtin::Finites
        | Builtin::RecurseDown
        | Builtin::Gmtime
        | Builtin::Localtime
        | Builtin::Mktime
        | Builtin::Todate
        | Builtin::Fromdate
        | Builtin::Todateiso8601
        | Builtin::Fromdateiso8601
        | Builtin::Combinations
        | Builtin::Trunc
        | Builtin::ToBoolean
        | Builtin::FromUnix
        | Builtin::ToUnix => builtin.clone(),

        // --- One sub-expression (60) ---------------------------------------
        Builtin::Has(e) => Builtin::Has(Box::new(f(e))),
        Builtin::In(e) => Builtin::In(Box::new(f(e))),
        Builtin::UpperIn(e) => Builtin::UpperIn(Box::new(f(e))),
        Builtin::Select(e) => Builtin::Select(Box::new(f(e))),
        Builtin::Map(e) => Builtin::Map(Box::new(f(e))),
        Builtin::Filter(e) => Builtin::Filter(Box::new(f(e))),
        Builtin::MapValues(e) => Builtin::MapValues(Box::new(f(e))),
        Builtin::AnyF(e) => Builtin::AnyF(Box::new(f(e))),
        Builtin::AllF(e) => Builtin::AllF(Box::new(f(e))),
        Builtin::AnyC(e, extra) => {
            Builtin::AnyC(Box::new(f(e)), extra.as_deref().map(|x| Box::new(f(x))))
        }
        Builtin::AllC(e, extra) => {
            Builtin::AllC(Box::new(f(e)), extra.as_deref().map(|x| Box::new(f(x))))
        }
        Builtin::MinBy(e) => Builtin::MinBy(Box::new(f(e))),
        Builtin::MaxBy(e) => Builtin::MaxBy(Box::new(f(e))),
        Builtin::Ltrimstr(e) => Builtin::Ltrimstr(Box::new(f(e))),
        Builtin::Rtrimstr(e) => Builtin::Rtrimstr(Box::new(f(e))),
        Builtin::Startswith(e) => Builtin::Startswith(Box::new(f(e))),
        Builtin::Endswith(e) => Builtin::Endswith(Box::new(f(e))),
        Builtin::Split(e) => Builtin::Split(Box::new(f(e))),
        Builtin::Join(e) => Builtin::Join(Box::new(f(e))),
        Builtin::Contains(e) => Builtin::Contains(Box::new(f(e))),
        Builtin::Inside(e) => Builtin::Inside(Box::new(f(e))),
        Builtin::Nth(e) => Builtin::Nth(Box::new(f(e))),
        Builtin::FlattenDepth(e) => Builtin::FlattenDepth(Box::new(f(e))),
        Builtin::GroupBy(e) => Builtin::GroupBy(Box::new(f(e))),
        Builtin::UniqueBy(e) => Builtin::UniqueBy(Box::new(f(e))),
        Builtin::SortBy(e) => Builtin::SortBy(Box::new(f(e))),
        Builtin::WithEntries(e) => Builtin::WithEntries(Box::new(f(e))),
        Builtin::Test(e) => Builtin::Test(Box::new(f(e))),
        Builtin::Indices(e) => Builtin::Indices(Box::new(f(e))),
        Builtin::Index(e) => Builtin::Index(Box::new(f(e))),
        Builtin::Rindex(e) => Builtin::Rindex(Box::new(f(e))),
        Builtin::UpperIndex(e) => Builtin::UpperIndex(Box::new(f(e))),
        Builtin::FromStream(e) => Builtin::FromStream(Box::new(f(e))),
        Builtin::TruncateStream(e) => Builtin::TruncateStream(Box::new(f(e))),
        Builtin::GetPath(e) => Builtin::GetPath(Box::new(f(e))),
        Builtin::RecurseF(e) => Builtin::RecurseF(Box::new(f(e))),
        Builtin::Walk(e) => Builtin::Walk(Box::new(f(e))),
        Builtin::IsValid(e) => Builtin::IsValid(Box::new(f(e))),
        Builtin::Path(e) => Builtin::Path(Box::new(f(e))),
        Builtin::ParentN(e) => Builtin::ParentN(Box::new(f(e))),
        Builtin::PathsFilter(e) => Builtin::PathsFilter(Box::new(f(e))),
        Builtin::DelPaths(e) => Builtin::DelPaths(Box::new(f(e))),
        Builtin::DebugMsg(e) => Builtin::DebugMsg(Box::new(f(e))),
        Builtin::HaltErrorCode(e) => Builtin::HaltErrorCode(Box::new(f(e))),
        Builtin::EnvVar(e) => Builtin::EnvVar(Box::new(f(e))),
        Builtin::BSearch(e) => Builtin::BSearch(Box::new(f(e))),
        Builtin::Pick(e) => Builtin::Pick(Box::new(f(e))),
        Builtin::Omit(e) => Builtin::Omit(Box::new(f(e))),
        Builtin::Del(e) => Builtin::Del(Box::new(f(e))),
        Builtin::SortKeys(path) => Builtin::SortKeys(path.as_deref().map(|e| Box::new(f(e)))),
        Builtin::System(command, args) => Builtin::System(
            Box::new(f(command)),
            args.as_deref().map(|e| Box::new(f(e))),
        ),
        Builtin::FirstStream(e) => Builtin::FirstStream(Box::new(f(e))),
        Builtin::LastStream(e) => Builtin::LastStream(Box::new(f(e))),
        Builtin::IsEmpty(e) => Builtin::IsEmpty(Box::new(f(e))),
        Builtin::Strftime(e) => Builtin::Strftime(Box::new(f(e))),
        Builtin::FormatNamed(e) => Builtin::FormatNamed(Box::new(f(e))),
        Builtin::Strflocaltime(e) => Builtin::Strflocaltime(Box::new(f(e))),
        Builtin::Strptime(e) => Builtin::Strptime(Box::new(f(e))),
        Builtin::Match(e) => Builtin::Match(Box::new(f(e))),
        Builtin::Capture(e) => Builtin::Capture(Box::new(f(e))),
        Builtin::Scan(e) => Builtin::Scan(Box::new(f(e))),
        Builtin::Splits(e) => Builtin::Splits(Box::new(f(e))),
        Builtin::CombinationsN(e) => Builtin::CombinationsN(Box::new(f(e))),
        Builtin::Tz(e) => Builtin::Tz(Box::new(f(e))),
        Builtin::FormatDatetime(e) => Builtin::FormatDatetime(Box::new(f(e))),
        Builtin::EvalExpr(e, ext) => Builtin::EvalExpr(Box::new(f(e)), *ext),
        Builtin::Load(e, kind) => Builtin::Load(Box::new(f(e)), *kind),
        Builtin::AtOffset(e) => Builtin::AtOffset(Box::new(f(e))),

        // --- Two sub-expressions (21) --------------------------------------
        Builtin::UpperInSrc(a, b) => Builtin::UpperInSrc(Box::new(f(a)), Box::new(f(b))),
        Builtin::AnyCond(a, b) => Builtin::AnyCond(Box::new(f(a)), Box::new(f(b))),
        Builtin::AllCond(a, b) => Builtin::AllCond(Box::new(f(a)), Box::new(f(b))),
        Builtin::UpperIndexStream(a, b) => {
            Builtin::UpperIndexStream(Box::new(f(a)), Box::new(f(b)))
        }
        Builtin::RecurseCond(a, b) => Builtin::RecurseCond(Box::new(f(a)), Box::new(f(b))),
        Builtin::SetPath(a, b) => Builtin::SetPath(Box::new(f(a)), Box::new(f(b))),
        Builtin::Pow(a, b) => Builtin::Pow(Box::new(f(a)), Box::new(f(b))),
        Builtin::Atan2(a, b) => Builtin::Atan2(Box::new(f(a)), Box::new(f(b))),
        Builtin::Libm2(func, a, b) => Builtin::Libm2(*func, Box::new(f(a)), Box::new(f(b))),
        Builtin::Libm3(func, a, b, c) => {
            Builtin::Libm3(*func, Box::new(f(a)), Box::new(f(b)), Box::new(f(c)))
        }
        Builtin::Limit(a, b) => Builtin::Limit(Box::new(f(a)), Box::new(f(b))),
        Builtin::NthStream(a, b) => Builtin::NthStream(Box::new(f(a)), Box::new(f(b))),
        Builtin::TestFlags(a, b) => Builtin::TestFlags(Box::new(f(a)), Box::new(f(b))),
        Builtin::MatchFlags(a, b) => Builtin::MatchFlags(Box::new(f(a)), Box::new(f(b))),
        Builtin::CaptureFlags(a, b) => Builtin::CaptureFlags(Box::new(f(a)), Box::new(f(b))),
        Builtin::Sub(a, b) => Builtin::Sub(Box::new(f(a)), Box::new(f(b))),
        Builtin::Gsub(a, b) => Builtin::Gsub(Box::new(f(a)), Box::new(f(b))),
        Builtin::ScanFlags(a, b) => Builtin::ScanFlags(Box::new(f(a)), Box::new(f(b))),
        Builtin::SplitRegex(a, b) => Builtin::SplitRegex(Box::new(f(a)), Box::new(f(b))),
        Builtin::SplitsFlags(a, b) => Builtin::SplitsFlags(Box::new(f(a)), Box::new(f(b))),
        Builtin::Skip(a, b) => Builtin::Skip(Box::new(f(a)), Box::new(f(b))),
        Builtin::WithDtf(a, b) => Builtin::WithDtf(Box::new(f(a)), Box::new(f(b))),
        Builtin::AtPosition(a, b) => Builtin::AtPosition(Box::new(f(a)), Box::new(f(b))),

        // --- Three sub-expressions (2) -------------------------------------
        Builtin::SubFlags(a, b, c) => {
            Builtin::SubFlags(Box::new(f(a)), Box::new(f(b)), Box::new(f(c)))
        }
        Builtin::GsubFlags(a, b, c) => {
            Builtin::GsubFlags(Box::new(f(a)), Box::new(f(b)), Box::new(f(c)))
        }
    }
}

/// The mapping twin of [`any_subexpr`].
///
/// Generalizes [`map_builtin_subexprs`] one level up the tree (#2095):
/// rebuilds `expr` with each of its direct `Expr`-typed children replaced by
/// `f`'s answer for it.
///
/// Before this existed, `eval.rs` had three separate ~40-arm matches over
/// every `Expr` variant -- `install_def_calls`, `substitute_func_param` and
/// `substitute_var_impl` -- structurally identical except at a handful of
/// binder/leaf/opaque arms, so adding a new `Expr` variant meant three
/// synchronized hand-edits. Missing one next to a wildcard would compile
/// cleanly and silently drop that variant from whichever pass forgot it --
/// the same failure mode [`builtin_kids`]'s own doc comment describes, one
/// level up.
///
/// **Not every variant below is a shared, unconditional shape.** Several
/// carry per-caller logic -- a shadow check that must skip recursing into a
/// bound-scope child, opacity, frame-accounting specific to one caller --
/// that this function does not and cannot reproduce generically. Every
/// `eval.rs` caller that needs one matches that variant explicitly, with its
/// own condition, *before* ever falling through to this function for
/// whatever remains uniform -- mirroring how each already special-cases
/// `Expr::Builtin` ahead of its own `_in_builtin` sibling rather than
/// somehow folding builtin dispatch in here too. Concretely, verified by
/// reading all three functions' arms side by side (#2095 review):
///
/// - `Expr::As`/`Reduce`/`Foreach`/`AsPattern`/`Label`: `install_def_calls`
///   has no shadow concept for these (a `def`-name substitution is never
///   shadowed by a `$var`/pattern binder) and recurses into every child
///   unconditionally -- exactly this function's own arm below. Both
///   `substitute_var_impl` and `substitute_func_param` must *not* recurse
///   into the bound-scope child when it's shadowed, so both intercept these
///   variants with their own guarded arm first and never reach this
///   function for them -- but the two mean something different by
///   "shadowed" (#2141): `substitute_var_impl`'s `var_name` is always
///   `$`-bound, so a same-named `$`-binder genuinely shadows it, stopping
///   *all* substitution into that child. `substitute_func_param`'s `param`
///   is always a *bare* parameter name -- a same-named `$`-binder can only
///   ever shadow a `$param` *reference* that parameter's own body might
///   contain (the one binding mechanism a `$`-style def parameter has,
///   since the parser discards its `$` at parse time), never a bare
///   `param` reference, which lives in a wholly separate namespace and is
///   substituted into that same child regardless. See `substitute_func_param`'s
///   own doc comment (`src/jq/eval.rs`) for the live jq 1.7.1 confirmation.
/// - `Expr::Var`/`Expr::FuncCall`: `install_def_calls` (for `Var`) has no
///   special case at all -- exactly this function's leaf-clone arm.
///   `substitute_var_impl`/`substitute_func_param` (for `Var`) and
///   `install_def_calls`/`substitute_func_param` (for `FuncCall`) intercept
///   the name/arity match explicitly and fall through to this function only
///   for the non-matching case -- `substitute_func_param` intercepts `Var`
///   too, per the previous bullet, gated the same way.
/// - `Expr::DefCall`: shared verbatim by `substitute_var_impl` and
///   `substitute_func_param` (`def` opaque, `frames` unchanged, `args`
///   walked, `bound` reset -- see the arm below). `install_def_calls` needs a
///   *different* `frames` policy (the larger of its own stale count and the
///   ambient depth this pass is walking at) and keeps its own explicit arm.
/// - `Expr::Shared`: opaque (no recursion at all) in all three, and in
///   `eval::SpineInstaller::walk` (#3307), the def-spine twin of
///   `install_def_calls`, for the architectural reasons #1371/#2077/#2096
///   give -- descending would redo
///   already-finished substitution and could recapture a caller's variable.
///   Kept explicit in all three rather than folded here, despite being
///   identical across them, because each function's own comment on this arm
///   documents a different concrete hazard worth reading in place.
/// - `Expr::Error`: **no longer** kept explicit in any of the three (#2727)
///   -- it used to be, identically, an unconditional `msg.clone()` with no
///   recursion into the message, which meant `error($x)` referencing a
///   variable, parameter, or def-call the enclosing pass was substituting
///   never got substituted by any of the three. Unlike `Shared`'s opacity,
///   that was never a deliberate invariant (flagged as a likely latent gap
///   when this function was introduced), so all three now fall through to
///   this function's own arm below, which does recurse into the message.
/// - `Expr::Builtin`: always delegates to [`map_builtin_subexprs`], but
///   `install_def_calls_in_builtin` charges its own sub-expressions an extra
///   frame relative to every other structural descent (see its own doc
///   comment) -- so all three callers keep their existing explicit
///   `Expr::Builtin(b) => Expr::Builtin(..._in_builtin(b, ...))` arm rather
///   than reaching this function's own arm for it.
/// - `Expr::FuncDef`: genuinely different in all three, not just in
///   *whether* something is shadowed but in what "shadowed" even means
///   (`install_def_calls`: same name and arity, and the fully-shadowed
///   branch clones the whole node, preserving its cache;
///   `substitute_func_param`: since #2555, a per-namespace `SubstScope`
///   rather than a boolean -- a nested matching parameter of *either*
///   spelling shadows the bare name, a `$`-style one additionally shadows
///   `$name`, and a nested zero-arity `def` of the name shadows the bare
///   name in `then`, so a subtree can be shadowed in one namespace while
///   the other still substitutes; `substitute_var_impl`: shadowed exactly
///   when this def's own parameters bind `$name` (`params_bind_dollar`,
///   shared with the above since #2555), since a nested `def`'s *bare*
///   parameters live in a separate namespace from the `$`-bound name being
///   substituted (#2141, #2283) and can never shadow it) -- no shared
///   unconditional shape exists to fall back to, so all three keep their own
///   complete arm and never reach this function's own arm for it.
///
/// The four arms named above (`Shared`, `Builtin`, `FuncDef`, and
/// `install_def_calls`'s own `DefCall` policy) are therefore never actually
/// exercised by any of today's three callers -- but this function still
/// implements them, with a reasoned default, rather than reaching for a
/// wildcard: the whole point of matching exhaustively is that a *future*
/// `Expr` variant is a compile error here until it is categorized, and a
/// wildcard on these four would quietly extend to that future variant too,
/// recreating exactly the silent-drop risk this function exists to close.
/// `Expr::Error` no longer joins them (#2727): all three now genuinely reach
/// this function's own `Expr::Error` arm below, rather than shadowing it
/// with their own copy first.
///
/// **Deliberately has no wildcard arm**, for the same reason
/// [`map_builtin_subexprs`] doesn't.
///
/// `&mut dyn FnMut`, not a generic `F`, for the same reason
/// [`map_builtin_subexprs`] and [`any_subexpr`] both give: this recurses, so
/// a generic parameter would monomorphise the whole traversal per call site.
/// Apply `f` to every computed-key expression inside `pattern` (#2677),
/// rebuilding it with the same shape otherwise -- the `Pattern`-specific
/// half of [`map_subexprs`]'s own recursion, needed because `PatternEntry`
/// holds a real `Expr` since #2677's `ObjectKey::Expr` computed-key support
/// (`{(EXPR): P}`, `{"\(EXPR)": P}`); a bare/string-literal key or a `$name`
/// shorthand's own key carries no `Expr` and passes through unchanged, as
/// does everything about the pattern's own shape (`bind`, nesting).
pub fn map_pattern_subexprs(pattern: &Pattern, f: &mut dyn FnMut(&Expr) -> Expr) -> Pattern {
    match pattern {
        Pattern::Var(name) => Pattern::Var(name.clone()),
        Pattern::Object(entries) => Pattern::Object(
            entries
                .iter()
                .map(|entry| PatternEntry {
                    key: match &entry.key {
                        ObjectKey::Literal(s) => ObjectKey::Literal(s.clone()),
                        ObjectKey::Bare => ObjectKey::Bare,
                        ObjectKey::Expr(e) => ObjectKey::Expr(Box::new(f(e))),
                    },
                    bind: entry.bind.clone(),
                    pattern: map_pattern_subexprs(&entry.pattern, f),
                })
                .collect(),
        ),
        Pattern::Array(patterns) => Pattern::Array(
            patterns
                .iter()
                .map(|p| map_pattern_subexprs(p, f))
                .collect(),
        ),
    }
}

/// Whether any computed-key expression inside `pattern` satisfies `pred`.
///
/// The read-only sibling of [`map_pattern_subexprs`] (#2872). A pattern
/// holds no other `Expr`: a literal key, a `$name` shorthand and the
/// pattern's own shape carry nothing for `pred` to see.
pub fn any_pattern_key(pattern: &Pattern, pred: &mut dyn FnMut(&Expr) -> bool) -> bool {
    match pattern {
        Pattern::Var(_) => false,
        Pattern::Object(entries) => entries.iter().any(|entry| {
            matches!(&entry.key, ObjectKey::Expr(k) if pred(k))
                || any_pattern_key(&entry.pattern, pred)
        }),
        Pattern::Array(patterns) => patterns.iter().any(|p| any_pattern_key(p, pred)),
    }
}

/// `expr` with each yq wildcard step spelled as `E | .[]`, for a condition check.
///
/// The step `E[wildcard]` ([`Expr::is_yq_wildcard_key`]) reads node values, while its key's own
/// `select`s test the names of the keys, not the nodes (#9270, #9284).
#[must_use]
pub fn without_yq_wildcard_keys(expr: &Expr) -> Cow<'_, Expr> {
    fn replaced(expr: &Expr) -> Expr {
        match expr {
            Expr::IndexExpr { target, key } if key.is_yq_wildcard_key() => {
                Expr::pipe(vec![replaced(target), Expr::Iterate])
            }
            _ => map_subexprs(expr, &mut replaced),
        }
    }
    if any_subexpr(expr, &mut |e| e.is_yq_wildcard_key()) {
        Cow::Owned(replaced(expr))
    } else {
        Cow::Borrowed(expr)
    }
}

pub fn map_subexprs(expr: &Expr, mut f: &mut dyn FnMut(&Expr) -> Expr) -> Expr {
    match expr {
        // --- Leaves: no `Expr` child, nothing for `f` to see -----------------
        Expr::Identity => Expr::Identity,
        Expr::Field(name) => Expr::Field(name.clone()),
        Expr::Index { idx, key } => Expr::Index {
            idx: *idx,
            key: key.clone(),
        },
        Expr::Slice {
            start,
            end,
            start_key,
            end_key,
        } => Expr::Slice {
            start: *start,
            end: *end,
            start_key: start_key.clone(),
            end_key: end_key.clone(),
        },
        Expr::ArrayKey(key) => Expr::ArrayKey(key.clone()), // patchcov: coverage tolerate-line reason="unreachable: ArrayKey is only built from a resolved key at path-resolution time, never parsed, so no rewrite of parsed source meets it (#3506)"
        Expr::Iterate => Expr::Iterate,
        Expr::Literal(lit) => Expr::Literal(lit.clone()),
        Expr::RecursiveDescent => Expr::RecursiveDescent,
        Expr::RecursiveDescentWithKeys => Expr::RecursiveDescentWithKeys,
        Expr::Not => Expr::Not,
        Expr::Format(fmt) => Expr::Format(fmt.clone()),
        Expr::Var(name) => Expr::Var(name.clone()),
        // Genuinely reachable, not just a totality formality: `install_def_calls`
        // re-runs on every `Expr::FuncDef` *evaluation* (its own call site
        // inlines `def`s at the point they execute, not once at parse time),
        // and a `def`'s own body can already contain a `TrackedVar` from an
        // enclosing `as`-binding -- confirmed live, `. as $x | def f: $x |
        // .b; path(f)` reaches this arm. `substitute_func_param` reaches it
        // for the same underlying reason: it binds a `def`'s own
        // `$`-parameters at every call site, and the `def`'s body can
        // already contain a `TrackedVar` unrelated to the parameter being
        // bound. `v.clone()` is an O(1) `Rc` refcount bump, not a deep copy
        // of the frozen snapshot, so re-inlining a `def` that closes over a
        // large passthrough-bound value on every call stays cheap (#844).
        Expr::TrackedVar(v) => Expr::TrackedVar(v.clone()),
        // #3856: a leaf like `TrackedVar`; the `Rc` clone is a refcount bump.
        Expr::DeferredVar(v) => Expr::DeferredVar(v.clone()),
        Expr::Loc { line, file } => Expr::Loc {
            line: *line,
            file: file.clone(),
        },
        Expr::Env => Expr::Env,
        Expr::Break(name) => Expr::Break(name.clone()),

        // --- One `Expr` child -----------------------------------------------
        Expr::Optional(e) => Expr::Optional(Box::new(f(e))),
        Expr::Array(e) => Expr::Array(Box::new(f(e))),
        Expr::Paren(e) => Expr::Paren(Box::new(f(e))),
        Expr::Negate(e) => Expr::Negate(Box::new(f(e))),
        Expr::FirstExpr(e) => Expr::FirstExpr(Box::new(f(e))),
        Expr::LastExpr(e) => Expr::LastExpr(Box::new(f(e))),
        Expr::Repeat(e) => Expr::Repeat(Box::new(f(e))),

        // --- `Vec<Expr>` children ---------------------------------------------
        Expr::Pipe(exprs) => Expr::Pipe(exprs.iter().map(&mut f).collect()),
        Expr::Comma(exprs) => Expr::Comma(exprs.iter().map(&mut f).collect()),

        // --- Two unconditional `Expr` children --------------------------------
        Expr::IndexExpr { target, key } => Expr::IndexExpr {
            target: Box::new(f(target)),
            key: Box::new(f(key)),
        },
        Expr::Arithmetic {
            op, left, right, ..
        } => Expr::Arithmetic {
            op: *op,
            left: Box::new(f(left)),
            right: Box::new(f(right)),
            settle: ArithSettleMemo::default(),
        },
        Expr::Compare { op, left, right } => Expr::Compare {
            op: *op,
            left: Box::new(f(left)),
            right: Box::new(f(right)),
        },
        Expr::And(l, r) => Expr::And(Box::new(f(l)), Box::new(f(r))),
        Expr::Or(l, r) => Expr::Or(Box::new(f(l)), Box::new(f(r))),
        Expr::Alternative(l, r) => Expr::Alternative(Box::new(f(l)), Box::new(f(r))),
        Expr::Limit { n, expr } => Expr::Limit {
            n: Box::new(f(n)),
            expr: Box::new(f(expr)),
        },
        Expr::NthExpr { n, expr } => Expr::NthExpr {
            n: Box::new(f(n)),
            expr: Box::new(f(expr)),
        },
        Expr::Until { cond, update } => Expr::Until {
            cond: Box::new(f(cond)),
            update: Box::new(f(update)),
        },
        Expr::While { cond, update } => Expr::While {
            cond: Box::new(f(cond)),
            update: Box::new(f(update)),
        },
        Expr::Assign { path, value } => Expr::Assign {
            path: Box::new(f(path)),
            value: Box::new(f(value)),
        },
        Expr::Update { path, filter } => Expr::Update {
            path: Box::new(f(path)),
            filter: Box::new(f(filter)),
        },
        Expr::CompoundAssign { op, path, value } => Expr::CompoundAssign {
            op: *op,
            path: Box::new(f(path)),
            value: Box::new(f(value)),
        },
        Expr::AlternativeAssign { path, value } => Expr::AlternativeAssign {
            path: Box::new(f(path)),
            value: Box::new(f(value)),
        },
        Expr::MetaAssign {
            target,
            slot,
            value,
            is_update,
        } => Expr::MetaAssign {
            target: Box::new(f(target)),
            slot: *slot,
            value: Box::new(f(value)),
            is_update: *is_update,
        },

        // --- One required child plus optional siblings ------------------------
        Expr::SliceExpr { target, start, end } => Expr::SliceExpr {
            target: Box::new(f(target)),
            start: start.as_deref().map(|e| Box::new(f(e))),
            end: end.as_deref().map(|e| Box::new(f(e))),
        },
        Expr::Range { from, to, step } => Expr::Range {
            from: Box::new(f(from)),
            to: to.as_deref().map(|e| Box::new(f(e))),
            step: step.as_deref().map(|e| Box::new(f(e))),
        },
        Expr::Try { expr, catch } => Expr::Try {
            expr: Box::new(f(expr)),
            catch: catch.as_deref().map(|c| Box::new(f(c))),
        },

        // --- Three unconditional `Expr` children -------------------------------
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => Expr::If {
            cond: Box::new(f(cond)),
            then_branch: Box::new(f(then_branch)),
            else_branch: Box::new(f(else_branch)),
        },

        // --- Structured collections --------------------------------------------
        Expr::Object(entries) => Expr::Object(
            entries
                .iter()
                .map(|entry| {
                    let key = match &entry.key {
                        ObjectKey::Literal(s) => ObjectKey::Literal(s.clone()),
                        ObjectKey::Bare => ObjectKey::Bare,
                        ObjectKey::Expr(e) => ObjectKey::Expr(Box::new(f(e))),
                    };
                    ObjectEntry {
                        key,
                        value: f(&entry.value),
                    }
                })
                .collect(),
        ),
        Expr::StringInterpolation(parts) => Expr::StringInterpolation(
            parts
                .iter()
                .map(|part| match part {
                    StringPart::Literal(s) => StringPart::Literal(s.clone()),
                    StringPart::Expr(e) => StringPart::Expr(Box::new(f(e))),
                })
                .collect(),
        ),

        // --- Calls: clone the name, map every argument through `f` -------------
        // The shape a non-matching call already falls back to in every one of
        // the three `eval.rs` callers below -- each that needs to intercept a
        // *particular* name/arity (installing a `DefCall`, binding a
        // `$`-parameter reference) does so with its own guarded arm first and
        // reaches this one only once that guard has already failed.
        // `builtin_fallback` (#2036) is `None` by the time any of this
        // function's callers run for every `def` body `resolve.rs`'s
        // compile-time pass actually checked -- but #2740 means a body the
        // reachability pass found unreachable is skipped entirely, so it
        // can still carry a live, unresolved `builtin_fallback` (that body
        // is never evaluated either, so this is inert in practice).
        // Recursed into defensively either way, matching `args`, rather
        // than assumed away.
        Expr::FuncCall {
            name,
            args,
            builtin_fallback,
        } => Expr::FuncCall {
            name: name.clone(),
            args: args.iter().map(&mut f).collect(),
            builtin_fallback: builtin_fallback.as_deref().map(|b| Box::new(f(b))),
        },
        Expr::NamespacedCall {
            namespace,
            name,
            args,
        } => Expr::NamespacedCall {
            namespace: namespace.clone(),
            name: name.clone(),
            args: args.iter().map(&mut f).collect(),
        },

        // --- Binders: unconditional recursion into every child, including the
        // bound-scope one -- see this function's own doc comment for which
        // callers rely on this arm and which intercept the variant themselves
        // instead.
        Expr::As { expr, var, body } => Expr::As {
            expr: Box::new(f(expr)),
            var: var.clone(),
            body: Box::new(f(body)),
        },
        Expr::YqAsWithOuter(b) => Expr::YqAsWithOuter(Box::new(YqAsWithOuter {
            expr: f(&b.expr),
            var: b.var.clone(),
            body: f(&b.body),
            outer: f(&b.outer),
            outer_doc: b.outer_doc,
        })),
        Expr::Reduce {
            input,
            patterns,
            init,
            update,
        } => Expr::Reduce {
            input: Box::new(f(input)),
            patterns: patterns
                .iter()
                .map(|p| map_pattern_subexprs(p, f))
                .collect(),
            init: Box::new(f(init)),
            update: Box::new(f(update)),
        },
        Expr::Foreach {
            input,
            patterns,
            init,
            update,
            extract,
        } => Expr::Foreach {
            input: Box::new(f(input)),
            patterns: patterns
                .iter()
                .map(|p| map_pattern_subexprs(p, f))
                .collect(),
            init: Box::new(f(init)),
            update: Box::new(f(update)),
            extract: extract.as_deref().map(|e| Box::new(f(e))),
        },
        Expr::AsPattern {
            expr,
            patterns,
            body,
        } => Expr::AsPattern {
            expr: Box::new(f(expr)),
            patterns: patterns
                .iter()
                .map(|p| map_pattern_subexprs(p, f))
                .collect(),
            body: Box::new(f(body)),
        },
        Expr::Label { name, body } => Expr::Label {
            name: name.clone(),
            body: Box::new(f(body)),
        },

        // --- `DefCall`: the shape shared by `substitute_var_impl` and
        // `substitute_func_param` -- see this function's own doc comment.
        // `install_def_calls` needs a different `frames` policy and keeps its
        // own explicit arm instead of reaching this one.
        //
        // `args` are code in the *caller's* scope, not the resolved `def`'s
        // own, and can still mention a variable or parameter this pass is
        // substituting -- `def outer(n): inner(n);` binds `n` here, through
        // the inner call, whenever an outer definition was installed over a
        // body before this one's own binder had run (the ordinary case for
        // two sibling `def`s). `def` itself is not descended into: it was
        // captured with everything in its own scope already substituted.
        Expr::DefCall {
            def,
            args,
            frames,
            bound: _,
        } => Expr::DefCall {
            def: Rc::clone(def),
            args: args.iter().map(&mut f).collect(),
            frames: *frames,
            bound: BoundBody::default(),
        },

        // --- Never reached by any of today's three `eval.rs` callers -- see
        // this function's own doc comment for why each keeps its own
        // explicit arm instead. Implemented anyway, exhaustively, so a
        // hypothetical new caller gets a reasoned default instead of a
        // temptation to add a wildcard.
        Expr::Shared(inner) => Expr::shared(f(inner)),
        Expr::Error(msg) => Expr::Error(msg.as_deref().map(|m| Box::new(f(m)))),
        Expr::Builtin(b) => Expr::Builtin(map_builtin_subexprs(b, f)),
        Expr::FuncDef {
            name,
            params,
            body,
            then,
            bound: _,
        } => Expr::FuncDef {
            name: name.clone(),
            params: params.clone(),
            body: Box::new(f(body)),
            then: Box::new(f(then)),
            bound: FuncDefBound::default(),
        },
    }
}

/// Stamp every `Expr::Loc` reachable inside `expr` with `file`.
///
/// For a def body sourced from an `include`d module or `~/.jq` (#2774) --
/// the parser itself has no notion of which file it is reading, so every
/// `Loc` it builds starts with `file: None`, and `ModuleLoader` (in
/// `src/bin/succinctly/jq_runner/module_loader.rs`) calls this once per module-sourced def
/// body after parsing, with that module's own canonical path.
///
/// Built on [`map_subexprs`] rather than a dedicated match, so a future
/// `Expr` variant needs no update here: `map_subexprs`'s own exhaustive
/// match already knows how to reach every nested `Expr`, including one
/// inside a variant that doesn't exist yet.
pub fn stamp_loc_file(expr: &Expr, file: &Rc<str>) -> Expr {
    match expr {
        Expr::Loc { line, .. } => Expr::Loc {
            line: *line,
            file: Some(Rc::clone(file)),
        },
        _ => map_subexprs(expr, &mut |child| stamp_loc_file(child, file)),
    }
}

/// Whether `pred` holds for `expr` itself or for any expression nested
/// anywhere inside it.
///
/// Pre-order and short-circuiting: `pred` sees a node before its children, and
/// the walk stops at the first `true`. `pred` therefore does not have to be
/// pure, but it must not rely on visiting every node.
///
/// Nor every occurrence of one: a called def's body ([`Expr::DefCall`]) and a
/// substituted argument ([`Expr::Shared`]) are shared by pointer, and each is
/// walked the first time the walk reaches it only (#7786). A question about
/// whether something occurs is answered the same; one about how often it
/// occurs is `count_subexpr`'s.
///
/// Exhaustive at both levels — over `Expr` here and over `Builtin` via
/// [`builtin_kids`] — with no wildcard arm at either, so a new variant of
/// either enum is a compile error rather than a silent "no".
///
/// `&mut dyn FnMut` rather than a generic `F`: this recurses, so a generic
/// parameter would monomorphise the whole traversal per call site for a
/// predicate that is called once per node either way. Same reasoning
/// `eval_each`'s sink already uses.
pub fn any_subexpr(expr: &Expr, pred: &mut dyn FnMut(&Expr) -> bool) -> bool {
    search_subexpr(expr, &mut |e| {
        if pred(e) {
            Visit::Found
        } else {
            Visit::Descend
        }
    })
}

/// Whether `e` is a style/comment/anchor/alias metadata write targeting `.` directly (`1 | . style = "double"`),
/// which inside `omit(keys)` (#8266) modifies only a temporary key node rather than the document.
fn is_identity_omit_key_meta(e: &Expr) -> bool {
    let Expr::MetaAssign { target, slot, .. } = e else {
        return false;
    };
    if matches!(slot, MetaSlot::KeyName | MetaSlot::Tag) {
        return false;
    }
    let mut t = target.as_ref();
    while let Expr::Paren(inner) = t {
        t = inner.as_ref();
    }
    matches!(t, Expr::Identity)
}

/// Like [`any_subexpr`], skipping identity-targeted non-`tag`/non-`key` metadata writes inside
/// `omit(keys)` arguments (#8266).
///
/// Temporary key writes (`omit([(1 | . style = "double")])`) never touch the output document's
/// presentation tree, whereas document-mutating writes inside `omit(keys)`
/// (`omit([(.a style = "double" | "b")])`, `omit([(.a = 99 | "b")])`) are still visited.
pub fn any_subexpr_outside_omit_keys(expr: &Expr, pred: &mut dyn FnMut(&Expr) -> bool) -> bool {
    fn walk_in_omit(expr: &Expr, pred: &mut dyn FnMut(&Expr) -> bool) -> bool {
        search_subexpr(expr, &mut |e| {
            if is_identity_omit_key_meta(e) {
                Visit::Descend
            } else if pred(e) {
                Visit::Found
            } else {
                Visit::Descend
            }
        })
    }
    search_subexpr(expr, &mut |e| {
        if pred(e) {
            Visit::Found
        } else if let Expr::Builtin(Builtin::Omit(keys) | Builtin::Pick(keys)) = e {
            if walk_in_omit(keys, pred) {
                Visit::Found
            } else {
                Visit::Skip
            }
        } else {
            Visit::Descend
        }
    })
}

/// Count every sub-expression matching `pred`, skipping identity-targeted non-`tag`/non-`key`
/// metadata writes inside `omit(keys)` arguments (#8266).
pub fn count_subexpr_outside_omit_keys(expr: &Expr, pred: &mut dyn FnMut(&Expr) -> bool) -> usize {
    fn count_in_omit(expr: &Expr, pred: &mut dyn FnMut(&Expr) -> bool, count: &mut usize) {
        search_subexpr(expr, &mut |e| {
            if !is_identity_omit_key_meta(e) && pred(e) {
                *count += 1;
            }
            Visit::Descend
        });
    }
    let mut count = 0usize;
    search_subexpr(expr, &mut |e| {
        if pred(e) {
            count += 1;
        }
        if let Expr::Builtin(Builtin::Omit(keys) | Builtin::Pick(keys)) = e {
            count_in_omit(keys, pred, &mut count);
            Visit::Skip
        } else {
            Visit::Descend
        }
    });
    count
}

/// What [`search_subexpr`]'s visitor decides about one node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Visit {
    /// The node matches: the search answers `true`.
    Found,
    /// Neither the node nor anything inside it matches, so its children are
    /// not walked -- for a visitor that already knows the subtree's answer,
    /// such as a memo on an [`Expr::Shared`] argument (#3410).
    Skip,
    /// The node does not match; walk its children.
    Descend,
}

/// The children of one node for [`search_subexpr`]'s two walkers, so they
/// cannot disagree about which children a variant has: `$rec!(child)` walks a
/// child, `$shared!(node)` a shared node ([`Expr::Shared`], [`Expr::DefCall`]).
macro_rules! search_children {
    ($node:expr, $rec:ident, $shared:ident) => {
        match $node {
            // #1371: both variants only ever exist mid-evaluation, never in a
            // freshly parsed program -- but `search_subexpr` answers "does this
            // tree mention X anywhere" for callers that do run against
            // evaluation-time trees, so both descend. A `Shared` holds a real
            // argument expression, and a `DefCall` holds both the definition it
            // resolved to and that call's arguments; treating either as a leaf
            // would reintroduce exactly the "silently reported no match" bug
            // this module exists to prevent. How: `search_shared_in` (#7786).
            node @ (Expr::Shared(_) | Expr::DefCall { .. }) => $shared!(node),
            // Leaves: nothing nested to descend into.
            Expr::Identity
            | Expr::Field(_)
            | Expr::Index { .. }
            | Expr::Slice { .. }
            | Expr::ArrayKey(_)
            | Expr::Iterate
            | Expr::Literal(_)
            | Expr::RecursiveDescent
            | Expr::RecursiveDescentWithKeys
            | Expr::Not
            | Expr::Format(_)
            | Expr::Var(_)
            | Expr::TrackedVar(_)
            | Expr::DeferredVar(_)
            | Expr::Loc { .. }
            | Expr::Env
            | Expr::Break(_) => false,

            Expr::Optional(inner)
            | Expr::Array(inner)
            | Expr::Paren(inner)
            | Expr::Negate(inner)
            | Expr::FirstExpr(inner)
            | Expr::LastExpr(inner)
            | Expr::Repeat(inner)
            | Expr::Label { body: inner, .. } => $rec!(inner),

            Expr::Error(inner) => inner.as_deref().is_some_and(|e| $rec!(e)),

            Expr::Arithmetic { left, right, .. }
            | Expr::Compare { left, right, .. }
            | Expr::And(left, right)
            | Expr::Or(left, right)
            | Expr::Alternative(left, right)
            | Expr::IndexExpr {
                target: left,
                key: right,
            }
            | Expr::Limit {
                n: left,
                expr: right,
            }
            | Expr::NthExpr {
                n: left,
                expr: right,
            }
            | Expr::Until {
                cond: left,
                update: right,
            }
            | Expr::While {
                cond: left,
                update: right,
            }
            | Expr::As {
                expr: left,
                body: right,
                ..
            }
            | Expr::FuncDef {
                body: left,
                then: right,
                ..
            }
            | Expr::Assign {
                path: left,
                value: right,
            }
            | Expr::Update {
                path: left,
                filter: right,
            }
            | Expr::CompoundAssign {
                path: left,
                value: right,
                ..
            }
            | Expr::AlternativeAssign {
                path: left,
                value: right,
            }
            | Expr::MetaAssign {
                target: left,
                value: right,
                ..
            } => $rec!(left) || $rec!(right),

            Expr::YqAsWithOuter(b) => {
                $rec!(&b.expr) || $rec!(&b.body) || $rec!(&b.outer)
            }

            Expr::Try { expr, catch } => {
                $rec!(expr)
                    || catch.as_deref().is_some_and(|c| $rec!(c))
            }

            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                $rec!(cond)
                    || $rec!(then_branch)
                    || $rec!(else_branch)
            }

            Expr::SliceExpr { target, start, end } => {
                $rec!(target)
                    || start.as_deref().is_some_and(|e| $rec!(e))
                    || end.as_deref().is_some_and(|e| $rec!(e))
            }

            Expr::Range { from, to, step } => {
                $rec!(from)
                    || to.as_deref().is_some_and(|e| $rec!(e))
                    || step.as_deref().is_some_and(|e| $rec!(e))
            }

            // A computed key (`{(expr): $x}`, #2734) holds a real `Expr` that
            // `visit` must see, via `any_pattern_key` (#2872) -- re-entered with
            // `search_subexpr` itself, not `visit` bare, since `any_pattern_key`
            // only tests each key's root and a hit like `input` can be nested
            // under it (`(input | tostring)`). Stale before #3017: this arm used
            // to skip `patterns` on the claim that it "holds only destructuring
            // names, never an `Expr`."
            Expr::AsPattern {
                expr,
                patterns,
                body,
                ..
            } => {
                $rec!(expr)
                    || $rec!(body)
                    || patterns
                        .iter()
                        .any(|p| any_pattern_key(p, &mut |k| $rec!(k)))
            }

            Expr::Reduce {
                input,
                patterns,
                init,
                update,
            } => {
                $rec!(input)
                    || $rec!(init)
                    || $rec!(update)
                    || patterns
                        .iter()
                        .any(|p| any_pattern_key(p, &mut |k| $rec!(k)))
            }

            Expr::Foreach {
                input,
                patterns,
                init,
                update,
                extract,
            } => {
                $rec!(input)
                    || $rec!(init)
                    || $rec!(update)
                    || extract
                        .as_deref()
                        .is_some_and(|e| $rec!(e))
                    || patterns
                        .iter()
                        .any(|p| any_pattern_key(p, &mut |k| $rec!(k)))
            }

            Expr::Pipe(exprs) => exprs.iter().any(|e| $rec!(e)),
            Expr::Comma(exprs) => exprs.iter().any(|e| $rec!(e)),

            // Ignores `builtin_fallback` (unlike `map_subexprs`'s own `FuncCall`
            // arm, which recurses into it defensively) -- safe only because
            // every caller of this predicate runs after `resolve.rs`'s
            // compile-time pass, which leaves no live `builtin_fallback`
            // reachable from a `def` it actually checked (#2036 always resolves
            // it, one way or the other, before returning). #2740 means that no
            // longer holds for a `def` body the reachability pass skipped
            // entirely (it may still carry an untouched `builtin_fallback`),
            // but a skipped body is by definition never evaluated, so this
            // arm's blind spot is unreachable in practice, not merely unlikely.
            Expr::FuncCall { args, .. } | Expr::NamespacedCall { args, .. } => {
                args.iter().any(|e| $rec!(e))
            }

            Expr::Object(entries) => entries.iter().any(|entry| {
                matches!(&entry.key, ObjectKey::Expr(k) if $rec!(k))
                    || $rec!(&entry.value)
            }),

            Expr::StringInterpolation(parts) => parts
                .iter()
                .any(|part| matches!(part, StringPart::Expr(e) if $rec!(e))),

            Expr::Builtin(builtin) => match builtin_kids(builtin) {
                BuiltinKids::None => false,
                BuiltinKids::One(a) => $rec!(a),
                BuiltinKids::Two(a, b) => $rec!(a) || $rec!(b),
                BuiltinKids::Three(a, b, c) => {
                    $rec!(a) || $rec!(b) || $rec!(c)
                }
            },
        }
    };
}

/// [`any_subexpr`] with pruning.
///
/// `visit` sees each node before its children and may answer [`Visit::Skip`]
/// to leave a subtree out. The one traversal both share, so the two cannot
/// disagree about which children a variant has.
///
/// Generic over the visitor, unlike [`any_subexpr`]'s `dyn` predicate: it is
/// instantiated for `any_subexpr`'s own adapter and for each pruning caller,
/// so `any_subexpr` still makes one dynamic call per node, not two.
///
/// Two walkers from one `search_children!` (#7786): this one, for the tree
/// down to the first shared node, carries nothing, so a walk that meets none
/// (any parsed program, and the questions asked of one per input) costs what
/// it did before #7786; at a shared node [`search_shared`] takes over that
/// subtree with a [`SeenShared`].
pub(crate) fn search_subexpr<F: FnMut(&Expr) -> Visit + ?Sized>(
    expr: &Expr,
    visit: &mut F,
) -> bool {
    macro_rules! rec {
        ($e:expr) => {
            search_subexpr($e, visit)
        };
    }
    macro_rules! shared {
        ($n:expr) => {
            search_shared($n, visit)
        };
    }
    match visit(expr) {
        Visit::Found => return true,
        Visit::Skip => return false,
        Visit::Descend => {}
    }
    search_children!(expr, rec, shared)
}

/// A shared node met by [`search_subexpr`] and everything below it, with a
/// fresh [`SeenShared`] (#7786).
///
/// Out of line so that [`search_subexpr`]'s frame, one per level of nesting,
/// does not carry the set.
#[inline(never)]
fn search_shared<F: FnMut(&Expr) -> Visit + ?Sized>(node: &Expr, visit: &mut F) -> bool {
    search_shared_in(node, visit, &mut SeenShared::default())
}

/// A shared node's children, each shared node the first time `seen` meets it
/// only (#7786).
///
/// Both kinds are shared by pointer, so an evaluation-time tree is a DAG: a
/// chain of defs that each call the one below twice reaches the bottom def
/// 2^N times. A walk that already went through a shared node and is still
/// going found nothing there, and walking it again finds the same. A call's
/// arguments are its own and are walked at every call.
fn search_shared_in<F: FnMut(&Expr) -> Visit + ?Sized>(
    node: &Expr,
    visit: &mut F,
    seen: &mut SeenShared,
) -> bool {
    match node {
        Expr::Shared(inner) => {
            seen.first(Rc::as_ptr(inner).cast()) && search_seen(inner, visit, seen)
        }
        Expr::DefCall { def, args, .. } => {
            (seen.first(Rc::as_ptr(def).cast()) && search_seen(&def.body, visit, seen))
                || args.iter().any(|a| search_seen(a, visit, seen))
        }
        _ => unreachable!("search_children passes only shared nodes here"),
    }
}

/// [`search_subexpr`]'s walk below a shared node, with the shared nodes it has
/// walked into.
fn search_seen<F: FnMut(&Expr) -> Visit + ?Sized>(
    expr: &Expr,
    visit: &mut F,
    seen: &mut SeenShared,
) -> bool {
    macro_rules! rec {
        ($e:expr) => {
            search_seen($e, visit, seen)
        };
    }
    macro_rules! shared {
        ($n:expr) => {
            search_shared_in($n, visit, seen)
        };
    }
    match visit(expr) {
        Visit::Found => return true,
        Visit::Skip => return false,
        Visit::Descend => {}
    }
    search_children!(expr, rec, shared)
}

/// The shared nodes ([`Expr::DefCall`] bodies, [`Expr::Shared`] arguments) one
/// [`search_shared`] walk has walked into, by address (#7786).
///
/// Built only when a walk meets its first shared node: a walk of a tree with
/// none, such as a parsed program, never builds one. A walk that meets some
/// meets few, so the first few are kept inline and a set is built only past
/// them.
#[derive(Default)]
struct SeenShared {
    inline: [usize; SEEN_INLINE],
    len: usize,
    spill: alloc::collections::BTreeSet<usize>,
}

/// How many shared nodes a [`SeenShared`] keeps before it builds a set.
const SEEN_INLINE: usize = 8;

impl SeenShared {
    /// Records `at`; `true` the first time it is recorded.
    fn first(&mut self, at: *const ()) -> bool {
        let at = at as usize;
        if self.inline[..self.len].contains(&at) {
            return false;
        }
        if self.len < SEEN_INLINE {
            self.inline[self.len] = at;
            self.len += 1;
            return true;
        }
        self.spill.insert(at)
    }
}

/// How many nodes of `expr` satisfy `pred`, up to `cap`: each occurrence counted
/// as [`any_subexpr`] would visit it, a def's body once per call that reaches
/// it, an argument once per place it was substituted into (#7786).
///
/// [`search_subexpr`] walks a shared node once, which is enough for any
/// question about *whether* something occurs but not for one about *how
/// often*. This counts a shared node's subtree once and adds the count at every
/// occurrence, so it stays linear in the size of the tree where visiting every
/// occurrence is exponential in a chain of defs that each call the one below
/// twice. The walk stops once the count reaches `cap`, which it then answers.
/// `pred` must answer the same for the same node.
pub(crate) fn count_subexpr(expr: &Expr, pred: &mut dyn FnMut(&Expr) -> bool, cap: usize) -> usize {
    type Memo = alloc::collections::BTreeMap<usize, usize>;
    fn go(expr: &Expr, pred: &mut dyn FnMut(&Expr) -> bool, cap: usize, memo: &mut Memo) -> usize {
        let mut n = 0usize;
        search_subexpr(expr, &mut |e| {
            if pred(e) {
                n += 1;
            }
            let (at, inner, args): (*const (), &Expr, &[Expr]) = match e {
                Expr::DefCall { def, args, .. } => (Rc::as_ptr(def).cast(), &def.body, args),
                Expr::Shared(inner) => (Rc::as_ptr(inner).cast(), &***inner, &[]),
                _ if n >= cap => return Visit::Found,
                _ => return Visit::Descend,
            };
            // A count that stopped at `cap` is remembered as `cap`: it only ever meets `cap` again.
            let count = match memo.get(&(at as usize)) {
                Some(&count) => count,
                None => {
                    let count = go(inner, pred, cap, memo);
                    memo.insert(at as usize, count);
                    count
                }
            };
            n = n.saturating_add(count).min(cap);
            for arg in args {
                if n >= cap {
                    break;
                }
                n = n.saturating_add(go(arg, pred, cap, memo)).min(cap);
            }
            if n >= cap {
                Visit::Found
            } else {
                Visit::Skip
            }
        });
        n.min(cap)
    }
    go(expr, pred, cap, &mut Memo::new())
}

/// Whether every object `expr` builds with a computed key goes to the output as built (#8125).
///
/// Such an object is the filter's own answer, possibly through parentheses, unions, a collection,
/// an object value, a binding's body or a later pipe stage.
///
/// yq's `~` and container keys are nodes of their own, which a string key only prints like: a later
/// stage (`| keys`, `| .null`) can tell the two apart, the printer cannot. Anything not named above
/// answers `false` when it holds such an object.
pub fn yq_computed_keys_reach_output(expr: &Expr) -> bool {
    match expr {
        // A bare entry (#2783) collects its entries' objects into one, which merges them.
        Expr::Object(entries) if !entries.iter().any(|e| matches!(e.key, ObjectKey::Bare)) => {
            entries.iter().all(|entry| {
                let key_builds_none = match &entry.key {
                    ObjectKey::Expr(key) => !builds_computed_key(key),
                    ObjectKey::Literal(_) | ObjectKey::Bare => true,
                };
                key_builds_none && yq_computed_keys_reach_output(&entry.value)
            })
        }
        Expr::Paren(inner) | Expr::Array(inner) => yq_computed_keys_reach_output(inner),
        Expr::Comma(branches) => branches.iter().all(yq_computed_keys_reach_output),
        Expr::Pipe(stages) => match stages.split_last() {
            Some((last, before)) => {
                !before.iter().any(builds_computed_key) && yq_computed_keys_reach_output(last)
            }
            None => true, // patchcov: coverage tolerate-line reason="unreachable: the parser builds no empty pipe"
        },
        Expr::As { expr, body, .. } => {
            !builds_computed_key(expr) && yq_computed_keys_reach_output(body)
        }
        Expr::YqAsWithOuter(b) => {
            !builds_computed_key(&b.expr)
                && !builds_computed_key(&b.outer)
                && yq_computed_keys_reach_output(&b.body)
        }
        other => !builds_computed_key(other),
    }
}

/// Whether `expr` holds an object construction with a computed key anywhere.
fn builds_computed_key(expr: &Expr) -> bool {
    any_subexpr(expr, &mut |node| {
        matches!(node, Expr::Object(entries)
            if entries.iter().any(|e| matches!(e.key, ObjectKey::Expr(_))))
    })
}

/// Whether `expr` only reads its input and builds from it (#8125): `.`, field, index and `.[]`
/// steps, literals, variables, bindings, pipes, unions, parentheses, arrays and objects.
///
/// An allow-list, so it answers `false` for every write, builtin and operator. Any of them can
/// leave succinctly printing something yq does not around a `~` or container key: a write grows a
/// collection from a null, which keeps the null's text (`.z.a = 1 | {(.z): 1}` is `{"null": 1}`),
/// and adds members of its own; a builtin runs where yq refuses (`with_entries` over an alias), or
/// builds a collection where yq keeps the scalar (`.z | map(.)` over `z: null`).
pub fn yq_only_reads_and_builds(expr: &Expr) -> bool {
    !any_subexpr(expr, &mut |node| {
        !matches!(
            node,
            Expr::Identity
                | Expr::Field(_)
                | Expr::Index { .. }
                | Expr::Iterate
                | Expr::Literal(_)
                | Expr::Var(_)
                | Expr::As { .. }
                | Expr::YqAsWithOuter(_)
                | Expr::Pipe(_)
                | Expr::Comma(_)
                | Expr::Paren(_)
                | Expr::Array(_)
                | Expr::Object(_)
        )
    })
}

/// Whether yq prints the containers a filter that [only reads and builds](yq_only_reads_and_builds)
/// uses as object keys as `""` in JSON (#8125), with the same members around them. `false` for a
/// filter holding one of these:
///
/// - A `{}` literal: a mapping that grew from one keeps `{}` as its text there
///   (`{} as $m | {($m): 1}` is `{"{}": 1}`).
/// - An object with a computed key and a second entry: yq tells keys apart by their node, so two
///   `""` keys can be two members there (aliases), and one can replace a member spelled otherwise.
/// - A bare entry (`{.a}`), which merges objects.
pub fn yq_container_keys_print_empty(expr: &Expr) -> bool {
    !any_subexpr(expr, &mut |node| {
        matches!(node, Expr::Object(entries)
            if entries.is_empty()
                || entries.iter().any(|e| matches!(e.key, ObjectKey::Bare))
                || (entries.len() > 1
                    && entries.iter().any(|e| matches!(e.key, ObjectKey::Expr(_)))))
    })
}

/// Whether `expr` mentions a given builtin anywhere in the tree.
///
/// The common case of [`any_subexpr`]: `contains_builtin(e, |b| matches!(b,
/// Builtin::SplitDoc))`.
pub fn contains_builtin(expr: &Expr, mut want: impl FnMut(&Builtin) -> bool) -> bool {
    any_subexpr(expr, &mut |e| matches!(e, Expr::Builtin(b) if want(b)))
}

/// Whether `expr` references `input`, `inputs` or `input_line_number`
/// anywhere (#1309).
///
/// Must be applied to the **expanded** program — the `Expr` that
/// `ModuleLoader::process_program` returns, with every `-L`/`import`/`include`
/// module body already inlined — not to the filter's source text. A call that
/// exists only inside an imported module's own function never appears in the
/// text the user typed, and the CLI's decision hangs on getting that right:
/// the path chosen when this returns `false` never seeds the input queue, so
/// an undetected call reports spurious exhaustion on every document rather
/// than reading the stream.
pub fn uses_input_builtins(expr: &Expr) -> bool {
    contains_builtin(expr, |b| {
        matches!(
            b,
            Builtin::Input | Builtin::Inputs | Builtin::InputLineNumber
        )
    })
}

/// Whether `expr` calls `input` or `inputs` anywhere (#6464).
///
/// The part of [`uses_input_builtins`] that makes jq open a file: `input_line_number` reads the
/// position of whatever was read, so under `-n` it asks for nothing, and jq runs it without
/// touching the files. Same expanded-program requirement as [`uses_input_builtins`].
pub fn pulls_inputs(expr: &Expr) -> bool {
    contains_builtin(expr, |b| matches!(b, Builtin::Input | Builtin::Inputs))
}

/// Whether `expr` calls `halt` or `halt_error` anywhere (#7775): a main loop that can stop before its
/// last input, as jq's then reads no further. Same expanded-program requirement as
/// [`uses_input_builtins`].
pub fn can_halt(expr: &Expr) -> bool {
    contains_builtin(expr, |b| {
        matches!(
            b,
            Builtin::Halt | Builtin::HaltError | Builtin::HaltErrorCode(_)
        )
    })
}

/// Whether `expr` references a builtin whose answer comes from the *cursor*
/// rather than from the value, anywhere (#1504).
///
/// These eight are the ones `eval_generic.rs` answers from `Option<V::Cursor>`
/// and `eval.rs` cannot answer at all: `line`/`column`/`document_index`/
/// `anchor`/`style`/`line_comment` are fixed-default stubs there, and
/// `at_offset`/`at_position` are unconditional "requires document cursor
/// context" errors. Any bridge from `eval_generic.rs` into `eval.rs` therefore
/// silently downgrades or breaks them, which is what this predicate exists to
/// let a caller avoid.
///
/// Re-indexing cannot rescue them: `eval_each_owned` rebuilds its index from
/// `to_json_for_reindex`'s *re-serialized* text, so byte offsets and
/// line/column on that document describe the re-serialization, not the file
/// the user passed. A cursor-aware `eval.rs` would answer confidently and
/// wrongly; declining the bridge is the only answer that stays true.
///
/// Same expanded-program requirement as [`uses_input_builtins`] — a call
/// reachable only through an imported module body still counts.
pub fn uses_cursor_metadata_builtins(expr: &Expr) -> bool {
    contains_builtin(expr, is_cursor_metadata_builtin)
}

/// Whether evaluating `expr` could read `line` or `column` anywhere in its tree (#4646).
///
/// Same expanded-program requirement as [`uses_cursor_metadata_builtins`], of which this is the
/// subset the `--eval-all` source-position resolver answers.
pub fn uses_position_builtins(expr: &Expr) -> bool {
    contains_builtin(expr, |builtin| {
        matches!(builtin, Builtin::Line | Builtin::Column)
    })
}

/// Whether `builtin` reads a position, an anchor, a style or a comment off the
/// cursor it is evaluated at -- the set [`uses_cursor_metadata_builtins`] looks
/// for, and the set the generic evaluator hides a registered DOM document's
/// cursor from (#3479), so a builtin added here is covered in both places.
#[inline(always)]
pub(crate) fn is_cursor_metadata_builtin(builtin: &Builtin) -> bool {
    matches!(
        builtin,
        Builtin::Line
            | Builtin::Column
            | Builtin::DocumentIndex
            | Builtin::Anchor
            | Builtin::Alias
            | Builtin::Style
            | Builtin::LineComment
            | Builtin::HeadComment
            | Builtin::FootComment
            | Builtin::AtOffset(_)
            | Builtin::AtPosition(_, _)
    )
}

/// Whether evaluating `expr` could consult the **ambient input value** (`.`)
/// anywhere in its tree (#2173).
///
/// `false` means *closed term*: the expression's outputs are the same
/// whatever the input is, so a caller about to materialize the input purely
/// to have something to evaluate against can hand it `OwnedValue::Null`
/// instead. That is what `eval_generic::bridge_ambient_input` does,
/// and on a 16 MB document it is the difference between 443 MB of peak RSS
/// and 29 MB for `[1+1]`.
///
/// **Conservative in exactly one direction.** `node_reads_ambient` is
/// exhaustive over `Expr` with no wildcard arm, so a new variant is a compile
/// error rather than a silent "closed", and every node whose own semantics
/// could reach `.` answers `true` even when a child would not. The failure
/// mode of a wrong `true` is a materialization we could have skipped; the
/// failure mode of a wrong `false` is an expression silently evaluated
/// against `null`. Only the first is acceptable, so anything unclear is
/// `true`.
///
/// **Structure-aware for the three binders that rebind `.`** (#2699).
/// A pipe stage's ambient value is the *previous stage's output*, so
/// `Expr::Pipe` is closed when its first stage is closed — `1 | .`,
/// `[1,2,3] | length`, `"abc" | ascii_upcase` all read `1`/`[1,2,3]`/`"abc"`,
/// never the document. `Expr::Reduce`/`Expr::Foreach` rebind `.` the same
/// way in their `update`/`extract` arms, where `.` is the accumulator
/// (verified against jq 1.7.1: `reduce (1,2,3) as $x (0; . + $x + (.zz|length))`
/// fails with *Cannot index number*, naming the accumulator, not the
/// document).
///
/// Every other variant still takes the whole-tree
/// [`any_subexpr`] answer, so this widens what counts as closed and never
/// narrows it. In particular `Expr::As` is **not** one of these: `1 as $x | .`
/// binds `$x` but leaves `.` pointing at the *outer* ambient, so its body
/// must keep reading through to the document.
///
/// A later stage still reaches the document if it uses a channel that does
/// not flow through the ambient *value* — `input`, cursor metadata, `key`,
/// `parent`, path tracking, or an unresolved call whose body cannot be
/// inspected. `stage_escapes_own_input` is that gate, and any stage
/// tripping it forces the whole pipe back to `true`.
///
/// Same expanded-program requirement as [`uses_input_builtins`]: a call
/// reachable only through an imported module body still counts.
pub fn reads_ambient_value(expr: &Expr) -> bool {
    match expr {
        // `stages[0]` sees the document; every later stage sees the stage
        // before it. An empty `Pipe` is not something the parser produces,
        // but `false` would be the wrong way to guess if it ever did.
        Expr::Pipe(stages) => match stages.split_first() {
            Some((first, rest)) => {
                reads_ambient_value(first) || rest.iter().any(stage_escapes_own_input)
            }
            None => true,
        },

        // `input` and `init` are evaluated against the document; `update`
        // (and `foreach`'s `extract`) against the accumulator. A computed
        // key in `patterns` (#2677) runs against the *source element* -- the
        // pattern's own current node, a rebound `.`, never the document
        // (`{"k":"x","x":5} | {"k":"y","y":7} as {(.k):$q} | $q` is `7`) --
        // so, like `update`, it reaches the document only through a side
        // channel `stage_escapes_own_input` classifies (`input`,
        // `$__loc__`, a path-context builtin). #2872 closed this arm; the
        // `AsPattern` arm below falls through to `any_subexpr`, which now
        // descends `patterns` itself (#3017), so no separate `patterns`
        // check is needed there either.
        Expr::Reduce {
            input,
            patterns,
            init,
            update,
        } => {
            reads_ambient_value(input)
                || reads_ambient_value(init)
                || stage_escapes_own_input(update)
                || patterns
                    .iter()
                    .any(|p| any_pattern_key(p, &mut stage_escapes_own_input))
        }
        Expr::Foreach {
            input,
            patterns,
            init,
            update,
            extract,
        } => {
            reads_ambient_value(input)
                || reads_ambient_value(init)
                || stage_escapes_own_input(update)
                || extract.as_deref().is_some_and(stage_escapes_own_input)
                || patterns
                    .iter()
                    .any(|p| any_pattern_key(p, &mut stage_escapes_own_input))
        }

        // Ambient-transparent wrappers: each child is evaluated against the
        // very same `.` this node received, so the refinement above has to
        // survive being wrapped in one -- `[foreach (1,2) as $x (0; . + $x)]`
        // and `(1 | .) | .a` are closed for exactly the reasons their
        // unwrapped forms are.
        Expr::Paren(inner)
        | Expr::Array(inner)
        | Expr::Optional(inner)
        | Expr::Label { body: inner, .. } => reads_ambient_value(inner),
        Expr::Comma(branches) => branches.iter().any(reads_ambient_value),
        // #8514: `try body catch handler` runs `body` on the ambient `.`, and `handler` with `.`
        // rebound to the caught error value, so `handler`'s own `.` never reads the document.
        Expr::Try { expr: body, catch } => {
            reads_ambient_value(body) || catch.as_deref().is_some_and(stage_escapes_own_input)
        }

        // #2794: `any(gen; cond)`/`all(gen; cond)` evaluate `cond` with `.`
        // rebound to each output of `gen` -- real jq desugars both to
        // `generator | condition` (confirmed live: `any(1,2,3; .a > 1)` on
        // `{"a":99}` errors "Cannot index number with string \"a\"", naming
        // gen's own numeric output, not the document) -- the same rebinding
        // `Expr::Reduce`'s `update` and `Expr::Foreach`'s `extract` get
        // above. Without this arm, the flat fallback below finds `.` inside
        // `cond` (e.g. `any(range(3); . > 1)`) and blames the document for
        // a read that is actually gen's rebound value, which is *safe*
        // (over-materializes) but defeats the fix this issue is about --
        // `gen` itself is still ordinary ambient-reading, only `cond` is
        // rebound.
        Expr::Builtin(Builtin::AnyCond(gen, cond) | Builtin::AllCond(gen, cond)) => {
            reads_ambient_value(gen) || stage_escapes_own_input(cond)
        }

        // `isempty(f)`'s argument sees the true ambient `.`, not a rebound
        // value (unlike `cond` above), so a plain `reads_ambient_value(f)`
        // is sound -- and strictly more precise than falling through to the
        // flat allowlist entry below, which loses the recursive refinement
        // this function gives Pipe/Reduce/Foreach/Comma: `isempty(1 | .)`
        // is closed (the `.` reads the rebound `1` from the first pipe
        // stage, matching `1 | .`'s own row in this function's Pipe arm
        // above), but the flat `any_subexpr` walk cannot tell that nested
        // `.` apart from a real document read. Measured: fixing this arm
        // took `isempty(1 | .)` from 2.1 GB to the ~110 MB baseline on a
        // 96 MB document, the same class of gap #2794's `AnyCond`/`AllCond`
        // arm above closes for their own rebound stage.
        Expr::Builtin(Builtin::IsEmpty(f)) => reads_ambient_value(f),

        // Everything else keeps the flat whole-tree answer. That is still
        // sound -- `any_subexpr` reaches every descendant, so a `.` anywhere
        // reports `true` -- just less precise than it could be: a `Pipe`
        // nested under a variant not listed above is judged by its parts
        // rather than by its first stage. Widening this list is a further
        // refinement in the same safe direction, never a correction.
        _ => any_subexpr(expr, &mut node_reads_ambient),
    }
}

/// Whether a subtree evaluated against a *rebound* `.` (a later pipe stage, a
/// `reduce`/`foreach` update) could still reach the document (#2699).
///
/// Its own `.` is safe by construction — that is the previous stage's output.
/// What is not safe is a channel that bypasses the ambient value entirely, so
/// this lists those channels, and it is deliberately broader than "reads the
/// document": `1 | key` and `1 | path(.)` answer from cursor and
/// path-tracking context that [`reads_ambient_value`]'s caller
/// (`eval_generic::bridge_ambient_input`) is not deciding about, so they keep
/// their materialization rather than have this predicate reason about them.
///
/// Both the Expr and Builtin matches are exhaustive (#2791): adding a
/// variant forces an explicit decision here. A false answer can replace a
/// real document with null, so an unknown channel must never silently fall
/// into the non-escaping group. The existing classifications are unchanged.
///
/// In particular, the #2790 review's five initially missed siblings remain
/// escaping: no-argument path, paths(f), file_index, tag, and kind.
///
/// `needs_path_context` in `eval.rs` answers a related question and is
/// deliberately *not* reused: it is superlinear on recursive definitions, and
/// `bridge_ambient_input` runs per evaluation.
///
/// One walk, not four: the four separate whole-subtree scans this started as
/// measured 2.7-4.2x slower than the single walk it replaced, on a predicate
/// that runs per evaluation.
fn stage_escapes_own_input(expr: &Expr) -> bool {
    any_subexpr(expr, &mut node_escapes_own_input)
}

/// One node's own answer for [`stage_escapes_own_input`], ignoring its children.
pub(crate) fn node_escapes_own_input(e: &Expr) -> bool {
    match e {
        // An unresolved call carries no body to inspect. Resolved DefCall
        // bodies are visited by the shared traversal instead.
        Expr::FuncCall { .. } | Expr::NamespacedCall { .. } => true,
        // #3856: a deferred binding reads the document by node id, not through
        // the rebound value, so a bridge must keep the real document for it.
        Expr::DeferredVar(..) => true,
        Expr::Builtin(b) => match b {
            // Input-stream state, cursor metadata and path context can
            // bypass the rebound value. Preserve the conservative path
            // classification even when a particular invocation is local.
            Builtin::GetPath(_)
            | Builtin::Path(_)
            | Builtin::PathNoArg
            | Builtin::IsKey
            | Builtin::Parent
            | Builtin::ParentN(_)
            | Builtin::Paths
            | Builtin::PathsFilter(_)
            | Builtin::LeafPaths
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
            | Builtin::Input
            | Builtin::Inputs
            | Builtin::InputLineNumber
            | Builtin::InputFilename
            | Builtin::GetSearchList
            | Builtin::GetJqOrigin
            | Builtin::GetProgOrigin
            // #6081: an expression read from data may read anything, `.` and `$ENV` included.
            | Builtin::EvalExpr(..)
            | Builtin::AtOffset(_)
            | Builtin::AtPosition(_, _) => true,

            // These operate on the rebound value or expose their argument
            // expressions to any_subexpr. Updates (including sort_keys and
            // del) modify that rebound root; debug/stderr/halt_error emit it.
            // Environment, clock, randomness and load may consult external
            // state, but do not recover the original document. SplitDoc's
            // formatting signal does not change its identity-value behavior.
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
            | Builtin::Length
            | Builtin::Utf8ByteLength
            | Builtin::Keys
            | Builtin::KeysUnsorted
            | Builtin::Has(_)
            | Builtin::In(_)
            | Builtin::UpperIn(_)
            | Builtin::UpperInSrc(_, _)
            | Builtin::Select(_)
            | Builtin::Empty
            | Builtin::Map(_)
            | Builtin::Filter(_)
            | Builtin::MapValues(_)
            | Builtin::Add
            | Builtin::Any
            | Builtin::AnyF(_)
            | Builtin::AnyC(..)
            | Builtin::AnyCond(_, _)
            | Builtin::All
            | Builtin::AllF(_)
            | Builtin::AllC(..)
            | Builtin::AllCond(_, _)
            | Builtin::Min
            | Builtin::Max
            | Builtin::MinBy(_)
            | Builtin::MaxBy(_)
            | Builtin::AsciiDowncase
            | Builtin::AsciiUpcase
            | Builtin::Downcase
            | Builtin::Upcase
            | Builtin::Ltrimstr(_)
            | Builtin::Rtrimstr(_)
            | Builtin::Startswith(_)
            | Builtin::Endswith(_)
            | Builtin::Split(_)
            | Builtin::Join(_)
            | Builtin::Contains(_)
            | Builtin::Inside(_)
            | Builtin::First
            | Builtin::Last
            | Builtin::Nth(_)
            | Builtin::Reverse
            | Builtin::Flatten
            | Builtin::FlattenDepth(_)
            | Builtin::GroupBy(_)
            | Builtin::Unique
            | Builtin::UniqueBy(_)
            | Builtin::Sort
            | Builtin::SortBy(_)
            | Builtin::ToEntries
            | Builtin::FromEntries
            | Builtin::WithEntries(_)
            | Builtin::ToString
            | Builtin::ToNumber
            | Builtin::ToJson
            | Builtin::FromJson
            | Builtin::FromYaml
            | Builtin::TextCodec(_)
            | Builtin::Envsubst(_)
            | Builtin::Explode
            | Builtin::Implode
            | Builtin::Test(_)
            | Builtin::Indices(_)
            | Builtin::Index(_)
            | Builtin::Rindex(_)
            | Builtin::UpperIndex(_)
            | Builtin::UpperIndexStream(_, _)
            | Builtin::ToJsonStream
            | Builtin::FromJsonStream
            | Builtin::ToStream
            | Builtin::FromStream(_)
            | Builtin::TruncateStream(_)
            | Builtin::Recurse
            | Builtin::RecurseF(_)
            | Builtin::RecurseCond(_, _)
            | Builtin::Walk(_)
            | Builtin::IsValid(_)
            | Builtin::SetPath(_, _)
            | Builtin::DelPaths(_)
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
            | Builtin::Pow(_, _)
            | Builtin::Sin
            | Builtin::Cos
            | Builtin::Tan
            | Builtin::Asin
            | Builtin::Acos
            | Builtin::Atan
            | Builtin::Atan2(_, _)
            | Builtin::Sinh
            | Builtin::Cosh
            | Builtin::Tanh
            | Builtin::Asinh
            | Builtin::Acosh
            | Builtin::Atanh
            | Builtin::Libm1(_)
            | Builtin::Libm2(..)
            | Builtin::Libm3(..)
            | Builtin::Infinite
            | Builtin::Nan
            | Builtin::IsInfinite
            | Builtin::IsNan
            | Builtin::IsNormal
            | Builtin::IsFinite
            | Builtin::Debug
            | Builtin::DebugMsg(_)
            | Builtin::Halt
            | Builtin::Stderr
            | Builtin::HaltError
            | Builtin::HaltErrorCode(_)
            | Builtin::Env
            | Builtin::EnvVar(_)
            | Builtin::EnvObject(_)
            | Builtin::StrEnv(_)
            | Builtin::NullLit
            | Builtin::Trim
            | Builtin::Ltrim
            | Builtin::Rtrim
            | Builtin::Transpose
            | Builtin::BSearch(_)
            | Builtin::ModuleMeta
            | Builtin::Pick(_)
            | Builtin::Omit(_)
            | Builtin::Shuffle
            | Builtin::Pivot
            | Builtin::ArrayToMap
            | Builtin::SplitDoc
            | Builtin::SortKeys(_)
            | Builtin::SortKeysOneLevel
            | Builtin::Del(_)
            | Builtin::Now
            | Builtin::Abs
            | Builtin::Builtins
            | Builtin::Normals
            | Builtin::Finites
            | Builtin::Limit(_, _)
            | Builtin::FirstStream(_)
            | Builtin::LastStream(_)
            | Builtin::NthStream(_, _)
            | Builtin::IsEmpty(_)
            | Builtin::RecurseDown
            | Builtin::Gmtime
            | Builtin::Localtime
            | Builtin::Mktime
            | Builtin::Strftime(_)
            | Builtin::FormatNamed(_)
            | Builtin::Strflocaltime(_)
            | Builtin::Strptime(_)
            | Builtin::Todate
            | Builtin::Fromdate
            | Builtin::Todateiso8601
            | Builtin::Fromdateiso8601
            | Builtin::TestFlags(_, _)
            | Builtin::Match(_)
            | Builtin::MatchFlags(_, _)
            | Builtin::Capture(_)
            | Builtin::CaptureFlags(_, _)
            | Builtin::Sub(_, _)
            | Builtin::SubFlags(_, _, _)
            | Builtin::Gsub(_, _)
            | Builtin::GsubFlags(_, _, _)
            | Builtin::Scan(_)
            | Builtin::ScanFlags(_, _)
            | Builtin::SplitRegex(_, _)
            | Builtin::Splits(_)
            | Builtin::SplitsFlags(_, _)
            | Builtin::Combinations
            | Builtin::CombinationsN(_)
            | Builtin::Trunc
            | Builtin::ToBoolean
            | Builtin::Skip(_, _)
            | Builtin::FromUnix
            | Builtin::ToUnix
            | Builtin::Tz(_)
            | Builtin::FormatDatetime(_)
            | Builtin::WithDtf(_, _)
            | Builtin::System(..)
            | Builtin::Load(..) => false,
        },
        // Each node's own input is rebound. Child expressions are inspected
        // by this same any_subexpr walk, including resolved function bodies,
        // update expressions, and nested builtin arguments.
        Expr::Identity
        | Expr::Field(..)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::ArrayKey(_)
        | Expr::Iterate
        | Expr::IndexExpr { .. }
        | Expr::SliceExpr { .. }
        | Expr::Optional(..)
        | Expr::Pipe(..)
        | Expr::Comma(..)
        | Expr::Array(..)
        | Expr::Object(..)
        | Expr::Literal(..)
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys
        | Expr::Paren(..)
        | Expr::Arithmetic { .. }
        | Expr::Negate(..)
        | Expr::Compare { .. }
        | Expr::And(..)
        | Expr::Or(..)
        | Expr::Not
        | Expr::Alternative(..)
        | Expr::If { .. }
        | Expr::Try { .. }
        | Expr::Error(..)
        | Expr::StringInterpolation(..)
        | Expr::Format(..)
        | Expr::As { .. }
        | Expr::YqAsWithOuter(_)
        | Expr::Var(..)
        | Expr::TrackedVar(..)
        | Expr::Loc { .. }
        | Expr::Env
        | Expr::Reduce { .. }
        | Expr::Foreach { .. }
        | Expr::Limit { .. }
        | Expr::FirstExpr(..)
        | Expr::LastExpr(..)
        | Expr::NthExpr { .. }
        | Expr::Until { .. }
        | Expr::While { .. }
        | Expr::Repeat(..)
        | Expr::Range { .. }
        | Expr::Label { .. }
        | Expr::Break(..)
        | Expr::AsPattern { .. }
        | Expr::FuncDef { .. }
        | Expr::Shared(..)
        | Expr::DefCall { .. }
        | Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        | Expr::MetaAssign { .. } => false,
    }
}

/// One node's own answer for [`reads_ambient_value`], ignoring its children —
/// [`any_subexpr`] visits those separately.
///
/// Exhaustive on purpose: see [`reads_ambient_value`] for why a wildcard arm
/// here would be a correctness hazard rather than a convenience.
fn node_reads_ambient(node: &Expr) -> bool {
    match node {
        // Navigation and whole-value reads: these *are* the ambient value.
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::ArrayKey(_)
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys
        // `not` and `@base64` and friends all apply to `.`.
        | Expr::Not
        | Expr::Format(_)
        // #3856: resolves its node against the ambient *cursor*, so an
        // ambient replaced by `null` would leave it nothing to resolve from.
        | Expr::DeferredVar(_) => true,

        // Both emit `.` itself and test `cond` against it, and neither
        // emission is a child this walk would otherwise see.
        Expr::Until { .. } | Expr::While { .. } => true,

        // An unresolved call carries no body to descend into (a resolved
        // `Expr::DefCall` does, and `any_subexpr` follows it). Whatever the
        // body turns out to be, assume it reads.
        Expr::FuncCall { .. } | Expr::NamespacedCall { .. } => true,

        // The trap in this predicate: bare `error` raises `.` *as* the error
        // value, and `any_subexpr` gives `Error(None)` no child to catch it
        // on. `error(f)` is fine -- `f` is a child.
        Expr::Error(inner) => inner.is_none(),

        // An assignment's *output* is the input document with a
        // modification applied, so it reads `.` however closed its path
        // and value happen to be. `(1) = 5` on `{a: 1}` has two literal
        // children and must still answer `{a: 1}` -- yq's own no-op for an
        // untracked path (#1764) -- not `null`. Caught by
        // `test_yq_untracked_bare_noncomma_branch_noop_1764` when these
        // four fell through to the "children decide" group below; that is
        // the wrong-`false` direction this predicate exists to avoid, so
        // it is spelled out rather than inferred.
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        // yq's `PATH <slot> = value` (#798) is the same shape: it answers
        // with the document, metadata written, leaving the value alone.
        | Expr::MetaAssign { .. } => true,

        // #2973: reshaped into an exhaustive match (mirroring
        // stage_escapes_own_input's own Builtin match, #2791) so a new
        // Builtin variant fails to compile here until classified, instead
        // of silently inheriting a default through a wildcard-shaped
        // !matches!. The split itself is unchanged from before this
        // refactor: the same 13-entry allowlist below (builtins whose
        // whole answer comes from elsewhere -- the clock, the
        // environment, the language itself, or an
        // isempty(f)/any(gen; cond)/all(gen; cond) generator argument
        // any_subexpr already visits separately) answers `false`; every
        // other variant answers `true`, the same default the old
        // !matches! fell through to.
        //
        // Everything with an `Expr` argument still reads: `map(1)`,
        // `select(true)` and `add` all consult `.` however closed the
        // argument is, so the allowlist holds only builtins whose whole
        // answer comes from elsewhere. `EnvObject`/`StrEnv` carry a plain
        // `String` (the variable name), not an `Expr`, so there is no
        // child for `any_subexpr` to miss either.
        //
        // #2794: `IsEmpty`/`AnyCond`/`AllCond` (the 2-arg `isempty(f)`,
        // `any(gen; cond)`, `all(gen; cond)` forms) are on the allowlist
        // because they consume a *generator* argument rather than reading
        // `.` themselves, and `any_subexpr` already visits that argument
        // separately. Their arity-0/1 siblings (`Any`, `AnyF`, `All`,
        // `AllF` -- `any`, `all`, `any(cond)`, `all(cond)`) are
        // deliberately NOT on it: those desugar to an implicit `.[]`
        // generator (jq: "true if cond is truthy for any/every element of
        // `.[]`"), so they read `.` on their own account.
        Expr::Builtin(builtin) => match builtin {
            Builtin::Empty
            | Builtin::Now
            | Builtin::Nan
            | Builtin::Infinite
            | Builtin::NullLit
            | Builtin::Env
            | Builtin::EnvObject(_)
            | Builtin::StrEnv(_)
            | Builtin::Builtins
            | Builtin::Halt
            | Builtin::IsEmpty(_)
            | Builtin::AnyCond(_, _)
            | Builtin::AllCond(_, _) => false,

            // Every other variant: no judgement beyond "not on the
            // allowlist above", so this preserves exactly the default the
            // old !matches! fell through to.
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
            | Builtin::Length
            | Builtin::Utf8ByteLength
            | Builtin::Keys
            | Builtin::KeysUnsorted
            | Builtin::Has(_)
            | Builtin::In(_)
            | Builtin::UpperIn(_)
            | Builtin::UpperInSrc(_, _)
            | Builtin::Select(_)
            | Builtin::Map(_)
            | Builtin::Filter(_)
            | Builtin::MapValues(_)
            | Builtin::Add
            | Builtin::Any
            | Builtin::AnyF(_)
            | Builtin::AnyC(..)
            | Builtin::All
            | Builtin::AllF(_)
            | Builtin::AllC(..)
            | Builtin::Min
            | Builtin::Max
            | Builtin::MinBy(_)
            | Builtin::MaxBy(_)
            | Builtin::AsciiDowncase
            | Builtin::AsciiUpcase
            | Builtin::Downcase
            | Builtin::Upcase
            | Builtin::Ltrimstr(_)
            | Builtin::Rtrimstr(_)
            | Builtin::Startswith(_)
            | Builtin::Endswith(_)
            | Builtin::Split(_)
            | Builtin::Join(_)
            | Builtin::Contains(_)
            | Builtin::Inside(_)
            | Builtin::First
            | Builtin::Last
            | Builtin::Nth(_)
            | Builtin::Reverse
            | Builtin::Flatten
            | Builtin::FlattenDepth(_)
            | Builtin::GroupBy(_)
            | Builtin::Unique
            | Builtin::UniqueBy(_)
            | Builtin::Sort
            | Builtin::SortBy(_)
            | Builtin::ToEntries
            | Builtin::FromEntries
            | Builtin::WithEntries(_)
            | Builtin::ToString
            | Builtin::ToNumber
            | Builtin::ToJson
            | Builtin::FromJson
            | Builtin::FromYaml
            | Builtin::TextCodec(_)
            | Builtin::Envsubst(_)
            | Builtin::Explode
            | Builtin::Implode
            | Builtin::Test(_)
            | Builtin::Indices(_)
            | Builtin::Index(_)
            | Builtin::Rindex(_)
            | Builtin::UpperIndex(_)
            | Builtin::UpperIndexStream(_, _)
            | Builtin::ToJsonStream
            | Builtin::FromJsonStream
            | Builtin::ToStream
            | Builtin::FromStream(_)
            | Builtin::TruncateStream(_)
            | Builtin::GetPath(_)
            | Builtin::Recurse
            | Builtin::RecurseF(_)
            | Builtin::RecurseCond(_, _)
            | Builtin::Walk(_)
            | Builtin::IsValid(_)
            | Builtin::Path(_)
            | Builtin::PathNoArg
            | Builtin::IsKey
            | Builtin::Parent
            | Builtin::ParentN(_)
            | Builtin::Paths
            | Builtin::PathsFilter(_)
            | Builtin::LeafPaths
            | Builtin::SetPath(_, _)
            | Builtin::DelPaths(_)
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
            | Builtin::Pow(_, _)
            | Builtin::Sin
            | Builtin::Cos
            | Builtin::Tan
            | Builtin::Asin
            | Builtin::Acos
            | Builtin::Atan
            | Builtin::Atan2(_, _)
            | Builtin::Sinh
            | Builtin::Cosh
            | Builtin::Tanh
            | Builtin::Asinh
            | Builtin::Acosh
            | Builtin::Atanh
            | Builtin::Libm1(_)
            | Builtin::Libm2(..)
            | Builtin::Libm3(..)
            | Builtin::IsInfinite
            | Builtin::IsNan
            | Builtin::IsNormal
            | Builtin::IsFinite
            | Builtin::Debug
            | Builtin::DebugMsg(_)
            | Builtin::Stderr
            | Builtin::HaltError
            | Builtin::HaltErrorCode(_)
            | Builtin::EnvVar(_)
            | Builtin::Trim
            | Builtin::Ltrim
            | Builtin::Rtrim
            | Builtin::Transpose
            | Builtin::BSearch(_)
            | Builtin::ModuleMeta
            | Builtin::Pick(_)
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
            | Builtin::Del(_)
            | Builtin::Input
            | Builtin::Inputs
            | Builtin::InputLineNumber
            | Builtin::InputFilename
            | Builtin::GetSearchList
            | Builtin::GetJqOrigin
            | Builtin::GetProgOrigin
            | Builtin::Abs
            | Builtin::Normals
            | Builtin::Finites
            | Builtin::Limit(_, _)
            | Builtin::FirstStream(_)
            | Builtin::LastStream(_)
            | Builtin::NthStream(_, _)
            | Builtin::RecurseDown
            | Builtin::Gmtime
            | Builtin::Localtime
            | Builtin::Mktime
            | Builtin::Strftime(_)
            | Builtin::FormatNamed(_)
            | Builtin::Strflocaltime(_)
            | Builtin::Strptime(_)
            | Builtin::Todate
            | Builtin::Fromdate
            | Builtin::Todateiso8601
            | Builtin::Fromdateiso8601
            | Builtin::TestFlags(_, _)
            | Builtin::Match(_)
            | Builtin::MatchFlags(_, _)
            | Builtin::Capture(_)
            | Builtin::CaptureFlags(_, _)
            | Builtin::Sub(_, _)
            | Builtin::SubFlags(_, _, _)
            | Builtin::Gsub(_, _)
            | Builtin::GsubFlags(_, _, _)
            | Builtin::Scan(_)
            | Builtin::ScanFlags(_, _)
            | Builtin::SplitRegex(_, _)
            | Builtin::Splits(_)
            | Builtin::SplitsFlags(_, _)
            | Builtin::Combinations
            | Builtin::CombinationsN(_)
            | Builtin::Trunc
            | Builtin::ToBoolean
            | Builtin::Skip(_, _)
            | Builtin::FromUnix
            | Builtin::ToUnix
            | Builtin::Tz(_)
            | Builtin::FormatDatetime(_)
            | Builtin::WithDtf(_, _)
            | Builtin::EvalExpr(..)
            | Builtin::System(..)
            | Builtin::Load(..)
            | Builtin::AtOffset(_)
            | Builtin::AtPosition(_, _) => true,
        },

        // Everything below contributes nothing of its own: whether it reads
        // `.` is entirely a question about its children, which `any_subexpr`
        // visits. Spelled out rather than left to a `_` arm so that adding an
        // `Expr` variant forces a decision here.
        Expr::Literal(_)
        | Expr::Loc { .. }
        | Expr::Env
        | Expr::Var(_)
        | Expr::TrackedVar(_)
        | Expr::Break(_)
        | Expr::Paren(_)
        | Expr::Shared(_)
        | Expr::Optional(_)
        | Expr::Array(_)
        | Expr::Pipe(_)
        | Expr::Comma(_)
        | Expr::Object(_)
        | Expr::StringInterpolation(_)
        | Expr::Arithmetic { .. }
        | Expr::Negate(_)
        | Expr::Compare { .. }
        | Expr::And(..)
        | Expr::Or(..)
        | Expr::Alternative(..)
        | Expr::If { .. }
        | Expr::Try { .. }
        | Expr::IndexExpr { .. }
        | Expr::SliceExpr { .. }
        | Expr::Range { .. }
        | Expr::Reduce { .. }
        | Expr::Foreach { .. }
        | Expr::Limit { .. }
        | Expr::FirstExpr(_)
        | Expr::LastExpr(_)
        | Expr::NthExpr { .. }
        | Expr::Repeat(_)
        | Expr::As { .. }
        | Expr::YqAsWithOuter(_)
        | Expr::AsPattern { .. }
        | Expr::Label { .. }
        | Expr::FuncDef { .. }
        | Expr::DefCall { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jq::{parse, parse_program};

    fn uses_inputs(filter: &str) -> bool {
        uses_input_builtins(&parse(filter).expect("filter should parse"))
    }

    fn has_split_doc(filter: &str) -> bool {
        let expr = parse(filter).expect("filter should parse");
        contains_builtin(&expr, |b| matches!(b, Builtin::SplitDoc))
    }

    fn uses_cursor_meta(filter: &str) -> bool {
        uses_cursor_metadata_builtins(&parse(filter).expect("filter should parse"))
    }

    #[test]
    fn detects_a_bare_input_builtin() {
        assert!(uses_inputs("input"));
        assert!(uses_inputs("inputs"));
        assert!(uses_inputs("input_line_number"));
    }

    #[test]
    fn does_not_fire_on_a_field_or_string_that_merely_spells_input() {
        // The substring heuristic this replaced (#1309) said `true` to every
        // one of these, costing the fast path and forcing a real read
        // under `-n`.
        assert!(!uses_inputs(".input"));
        assert!(!uses_inputs(".inputs"));
        assert!(!uses_inputs(r#""input""#));
        assert!(!uses_inputs(r#".["input_line_number"]"#));
        assert!(!uses_inputs(".a.b.c"));
    }

    #[test]
    fn descends_through_every_builtin_arity_class() {
        assert!(uses_inputs("map(input)")); // One
        assert!(uses_inputs("limit(1; inputs)")); // Two
        assert!(uses_inputs(r#"sub("a"; "b"; input)"#)); // Three
    }

    #[test]
    fn descends_through_the_twelve_builtins_the_old_yq_walk_missed() {
        // `contains_split_doc`'s `_ => false` arm treated all of these as
        // leaves (#1309). Each spelling below constructs one of the twelve.
        for filter in [
            "any(inputs; . > 1)",        // AnyCond
            "all(inputs; . > 1)",        // AllCond
            "any(input)",                // AnyF
            "all(input)",                // AllF
            "IN(inputs)",                // UpperIn
            "IN(inputs; .)",             // UpperInSrc
            "INDEX(input)",              // UpperIndex
            "INDEX(inputs; .)",          // UpperIndexStream
            "fromstream(inputs)",        // FromStream
            "truncate_stream(inputs)",   // TruncateStream
            "at_offset(input)",          // AtOffset
            "at_position(input; input)", // AtPosition
        ] {
            assert!(uses_inputs(filter), "should detect input in {filter}");
        }
    }

    #[test]
    fn descends_through_indirect_expr_carriers() {
        assert!(uses_inputs("{a: input}"));
        assert!(uses_inputs("{(input | tostring): 1}")); // ObjectKey::Expr
        assert!(uses_inputs(r#""x\(input)y""#)); // StringPart::Expr
        assert!(uses_inputs("def f: input; f")); // FuncDef body
        assert!(uses_inputs("def f: 1; input")); // FuncDef then
        assert!(uses_inputs("reduce inputs as $x (0; . + $x)"));
        assert!(uses_inputs("foreach inputs as $x (0; . + $x; .)"));
        assert!(uses_inputs("label $out | input"));
        assert!(uses_inputs("try input catch ."));
        assert!(uses_inputs("try . catch input"));
        assert!(uses_inputs("if . then input else . end"));
        assert!(uses_inputs(".[input:2]")); // SliceExpr bound
        assert!(uses_inputs(".[input]")); // IndexExpr key
        assert!(uses_inputs("range(0; input; 1)"));
        assert!(uses_inputs(".a = input"));
        assert!(uses_inputs(".a |= input"));
        assert!(uses_inputs("input as $x | $x"));
    }

    #[test]
    fn sees_an_input_call_only_a_module_body_spells_out() {
        // The #1309 repro in AST form: `filter_str` itself never contains the
        // substring "input", so the check this replaced returned `false`.
        let program =
            parse_program(r#"import "mylib" as m; ., m::readNext"#).expect("program should parse");
        assert!(!uses_input_builtins(&program.expr));

        // What `ModuleLoader::process_program` builds once `mylib.jq`'s
        // `def readNext: input;` is inlined.
        let expanded = Expr::FuncDef {
            name: "m::readNext".to_string(),
            params: Vec::new(),
            body: Box::new(Expr::Builtin(Builtin::Input)),
            then: Box::new(program.expr),
            bound: FuncDefBound::default(),
        };
        assert!(uses_input_builtins(&expanded));
    }

    #[test]
    fn detects_every_cursor_metadata_builtin() {
        // The six `eval.rs` answers from a fixed default...
        assert!(uses_cursor_meta("line"));
        assert!(uses_cursor_meta("column"));
        assert!(uses_cursor_meta("document_index"));
        assert!(uses_cursor_meta("anchor"));
        assert!(uses_cursor_meta("style"));
        assert!(uses_cursor_meta("line_comment"));
        // ...and the two it rejects outright.
        assert!(uses_cursor_meta("at_offset(0)"));
        assert!(uses_cursor_meta("at_position(1; 1)"));
    }

    #[test]
    fn cursor_metadata_check_reaches_nested_and_argument_positions() {
        assert!(uses_cursor_meta("inputs | line"));
        assert!(uses_cursor_meta("(., at_offset(0))"));
        assert!(uses_cursor_meta("first(line)"));
        assert!(uses_cursor_meta("[at_position(1; 1)]"));
        assert!(uses_cursor_meta("def f: line; f"));
        assert!(uses_cursor_meta("at_offset(line)")); // nested in an argument
    }

    #[test]
    fn cursor_metadata_check_does_not_fire_on_lookalikes() {
        assert!(!uses_cursor_meta("."));
        assert!(!uses_cursor_meta(".line"));
        assert!(!uses_cursor_meta(".column"));
        assert!(!uses_cursor_meta("\"line\""));
        assert!(!uses_cursor_meta("inputs | input_line_number"));
        assert!(!uses_cursor_meta("{line: 1}"));
    }

    /// The two predicates are independent: #1504's carve-out is the
    /// *conjunction* of them, so neither may imply the other.
    #[test]
    fn input_and_cursor_metadata_checks_are_independent() {
        assert!(uses_inputs("inputs") && !uses_cursor_meta("inputs"));
        assert!(uses_cursor_meta("line") && !uses_inputs("line"));
        assert!(uses_inputs("inputs, line") && uses_cursor_meta("inputs, line"));
        assert!(!uses_inputs(".a") && !uses_cursor_meta(".a"));
    }

    #[test]
    fn contains_builtin_answers_for_other_builtins_too() {
        assert!(has_split_doc("split_doc"));
        assert!(has_split_doc("any(split_doc; .)"));
        assert!(!has_split_doc("."));
        assert!(!has_split_doc(".split_doc"));
    }

    #[test]
    fn any_subexpr_short_circuits_and_visits_the_root() {
        let expr = parse("1, 2, 3").expect("filter should parse");
        let mut seen = 0_usize;
        assert!(any_subexpr(&expr, &mut |_| {
            seen += 1;
            seen == 2
        }));
        // Root (`Comma`) then its first child, and no further.
        assert_eq!(seen, 2);
    }

    /// #1371: unlike `resolve::check` (which runs once on the freshly parsed
    /// program and so can never actually see an `Expr::DefCall`),
    /// `any_subexpr` answers callers -- `streams_unbounded`, `has_navigation`
    /// and others -- that run *during* evaluation, after `def` calls have
    /// been installed. Both halves of the arm's `||` need their own case: a
    /// predicate matching only inside the resolved definition's body, and one
    /// matching only inside the call's own (unsubstituted) arguments, so a
    /// regression that dropped either operand would still fail here even
    /// though the other made the whole expression true.
    #[test]
    fn any_subexpr_descends_into_defcall_body_and_args() {
        use alloc::rc::Rc;

        let marker = || Expr::Var("marker".into());
        let mut is_marker = |e: &Expr| matches!(e, Expr::Var(name) if name == "marker");

        let in_body = Expr::DefCall {
            def: Rc::new(crate::jq::FuncDefData::new(
                "f".into(),
                Vec::new(),
                marker(),
            )),
            args: vec![Expr::Identity],
            frames: 0,
            bound: crate::jq::BoundBody::default(),
        };
        assert!(any_subexpr(&in_body, &mut is_marker));

        let in_args = Expr::DefCall {
            def: Rc::new(crate::jq::FuncDefData::new(
                "f".into(),
                Vec::new(),
                Expr::Identity,
            )),
            args: vec![marker()],
            frames: 0,
            bound: crate::jq::BoundBody::default(),
        };
        assert!(any_subexpr(&in_args, &mut is_marker));

        let neither = Expr::DefCall {
            def: Rc::new(crate::jq::FuncDefData::new(
                "f".into(),
                Vec::new(),
                Expr::Identity,
            )),
            args: vec![Expr::Identity],
            frames: 0,
            bound: crate::jq::BoundBody::default(),
        };
        assert!(!any_subexpr(&neither, &mut is_marker));
    }

    fn find_builtin(filter: &str) -> Builtin {
        let expr = parse(filter).expect("filter should parse");
        let mut found = None;
        any_subexpr(&expr, &mut |e| {
            if let Expr::Builtin(b) = e {
                found = Some(b.clone());
                true
            } else {
                false
            }
        });
        found.unwrap_or_else(|| panic!("no Builtin found in {filter:?}"))
    }

    /// #1506 review: no test exercised `map_builtin_subexprs` directly, or
    /// cross-checked it for field *order* rather than just field *count* --
    /// a future two/three-field variant with its fields transcribed in the
    /// wrong order here would still compile (exhaustiveness only checks
    /// variant coverage, not per-arm argument order) and would misbehave
    /// identically across every one of `map_builtin_subexprs`'s three
    /// `eval.rs` callers at once, instead of being caught by one of three
    /// previously-independent hand-written matches disagreeing.
    ///
    /// Every case below is real filter syntax whose fields already hold
    /// distinct values (`pow(2; 3)`, not `pow(2; 2)`) -- so round-tripping
    /// through `map_builtin_subexprs` with an identity `f` (`|e| e.clone()`)
    /// and asserting full equality against the original genuinely catches a
    /// swap: a buggy `Pow(f(b), f(a))` on `pow(2; 3)` would reconstruct
    /// `Pow(3, 2)`, which fails `assert_eq!` against the original `Pow(2,
    /// 3)`. A marker that only encodes *call order* (tried first, reverted)
    /// does not: placement tracks call order too, so `f(b)` called first
    /// still lands wherever `f`'s first result is written, silently passing
    /// even when the fields themselves are transposed.
    #[test]
    fn map_builtin_subexprs_preserves_field_order() {
        let two_field_cases = [
            r#"sub("a"; "b")"#,   // Sub(re, repl)
            "pow(2; 3)",          // Pow(a, b)
            "atan2(2; 3)",        // Atan2(a, b)
            "at_position(1; 2)",  // AtPosition(line, col)
            r#"test("a"; "g")"#,  // TestFlags(re, flags)
            "any(inputs; . > 1)", // AnyCond(source, cond)
            "INDEX(inputs; .)",   // UpperIndexStream(source, key)
            "IN(inputs; .)",      // UpperInSrc(source, target)
            "setpath([0]; 1)",    // SetPath(path, value)
            "ldexp(2; 3)",        // Libm2(Ldexp, a, b) (#3042)
        ];
        for filter in two_field_cases {
            let builtin = find_builtin(filter);
            let mut calls = 0usize;
            let result = map_builtin_subexprs(&builtin, &mut |e| {
                calls += 1;
                e.clone()
            });
            assert_eq!(calls, 2, "expected exactly 2 sub-expressions in {filter:?}");
            assert_eq!(
                result, builtin,
                "field order/identity not preserved for {filter:?}"
            );
        }

        let three_field_cases = [
            r#"sub("a"; "b"; "g")"#,  // SubFlags(re, repl, flags)
            r#"gsub("a"; "b"; "g")"#, // GsubFlags(re, repl, flags)
            "fma(2; 3; 4)",           // Libm3(Fma, a, b, c) (#3042)
        ];
        for filter in three_field_cases {
            let builtin = find_builtin(filter);
            let mut calls = 0usize;
            let result = map_builtin_subexprs(&builtin, &mut |e| {
                calls += 1;
                e.clone()
            });
            assert_eq!(calls, 3, "expected exactly 3 sub-expressions in {filter:?}");
            assert_eq!(
                result, builtin,
                "field order/identity not preserved for {filter:?}"
            );
        }
    }

    /// #2095: exercises [`map_subexprs`]'s two-child arms with the same
    /// "identity closure, distinct field values, full equality against the
    /// original" technique [`map_builtin_subexprs_preserves_field_order`]
    /// uses -- a reconstruction that transposed two fields would still pass
    /// a same-value or "count only" check, but fails `assert_eq!` here
    /// because each case's two fields hold genuinely different values.
    #[test]
    fn map_subexprs_preserves_field_order_two_children() {
        let cases = [
            "1 + 2",       // Arithmetic(Add, 1, 2)
            "1 == 2",      // Compare(Eq, 1, 2)
            "1 and 2",     // And(1, 2)
            "1 or 2",      // Or(1, 2)
            "1 // 2",      // Alternative(1, 2)
            "limit(1; 2)", // Limit(n, expr)
            "nth(1; 2)",   // NthExpr(n, expr)
            "until(1; 2)", // Until(cond, update)
            "while(1; 2)", // While(cond, update)
            ".a[.b]",      // IndexExpr(target, key)
        ];
        for filter in cases {
            let expr = parse(filter).expect("filter should parse");
            let mut calls = 0usize;
            let result = map_subexprs(&expr, &mut |e| {
                calls += 1;
                e.clone()
            });
            assert_eq!(calls, 2, "expected exactly 2 sub-expressions in {filter:?}");
            assert_eq!(
                result, expr,
                "field order/identity not preserved for {filter:?}"
            );
        }
    }

    /// Three-and-more-child arms, plus the optional-sibling ones
    /// (`SliceExpr`/`Range`/`Try`) in both their fully-populated and
    /// partially-`None` shapes.
    #[test]
    fn map_subexprs_preserves_field_order_three_or_more_children() {
        let cases = [
            "if .a then .b else .c end", // If(cond, then, else)
            "range(.a; .b; .c)",         // Range(from, to, step) -- both present
            ".[.a:.b]",                  // SliceExpr(target, start, end) -- both present
        ];
        for filter in cases {
            let expr = parse(filter).expect("filter should parse");
            let mut calls = 0usize;
            let result = map_subexprs(&expr, &mut |e| {
                calls += 1;
                e.clone()
            });
            assert_eq!(calls, 3, "expected exactly 3 sub-expressions in {filter:?}");
            assert_eq!(
                result, expr,
                "field order/identity not preserved for {filter:?}"
            );
        }

        // `SliceExpr`/`Range` with only one optional sibling present -- the
        // `None` slot must round-trip as `None`, not be skipped or coerced.
        for (filter, expected_calls) in [
            (".[.a:]", 2),          // SliceExpr(target, Some(start), None)
            (".[:.a]", 2),          // SliceExpr(target, None, Some(end))
            ("range(.a)", 2), // Range(from=0 literal, Some(to), None) -- `range(n)` desugars to `range(0; n)`
            ("range(.a; .b)", 2), // Range(from, Some(to), None)
            ("try .a", 1),    // Try(expr, None)
            ("try .a catch .b", 2), // Try(expr, Some(catch))
        ] {
            let expr = parse(filter).expect("filter should parse");
            let mut calls = 0usize;
            let result = map_subexprs(&expr, &mut |e| {
                calls += 1;
                e.clone()
            });
            assert_eq!(calls, expected_calls, "call count mismatch for {filter:?}");
            assert_eq!(
                result, expr,
                "field order/identity not preserved for {filter:?}"
            );
        }
    }

    /// `Vec<Expr>` and structured-collection arms (`Pipe`/`Comma`/`Object`/
    /// `StringInterpolation`/`FuncCall`/`NamespacedCall`), confirming every
    /// element is visited (not just the first/last) and non-`Expr` payload
    /// (literal object keys, string literal parts) is left alone.
    #[test]
    fn map_subexprs_visits_every_element_of_a_collection() {
        for (filter, expected_calls) in [
            ("1,2,3", 3),             // Comma
            ("1|2|3", 3),             // Pipe
            ("{a: .b, (.c): .d}", 3), // Object: literal key (0) + expr key (1) + value (1)
            (r#""x\(.a)y""#, 1),      // StringInterpolation: one Expr part
            ("module::f(.a; .b)", 2), // NamespacedCall args
        ] {
            let expr = parse(filter).expect("filter should parse");
            let mut calls = 0usize;
            let result = map_subexprs(&expr, &mut |e| {
                calls += 1;
                e.clone()
            });
            assert_eq!(calls, expected_calls, "call count mismatch for {filter:?}");
            assert_eq!(result, expr, "identity round-trip failed for {filter:?}");
        }
    }

    /// The generic (unconditional-recursion) binder arms -- `As`/`Reduce`/
    /// `Foreach`/`AsPattern`/`Label` -- as reached directly through
    /// `map_subexprs` itself (no shadow check, since that lives in the three
    /// `eval.rs` callers, not here). `var.clone()`/`name.clone()` fields
    /// must also survive the round trip untouched; `patterns` itself now
    /// recurses too (#2677), tested separately below since none of these
    /// filters' own patterns carry a computed key to descend into.
    #[test]
    fn map_subexprs_binders_recurse_unconditionally() {
        for (filter, expected_calls) in [
            (".a as $x | .b", 2),                 // As
            ("reduce .a as $x (.b; .c)", 3),      // Reduce
            ("foreach .a as $x (.b; .c; .d)", 4), // Foreach
            (". as [$a] ?// {b:$b} | .c", 2),     // AsPattern
            ("label $out | .a", 1),               // Label
        ] {
            let expr = parse(filter).expect("filter should parse");
            let mut calls = 0usize;
            let result = map_subexprs(&expr, &mut |e| {
                calls += 1;
                e.clone()
            });
            assert_eq!(calls, expected_calls, "call count mismatch for {filter:?}");
            assert_eq!(result, expr, "identity round-trip failed for {filter:?}");
        }
    }

    /// #2677 review: `Reduce`/`Foreach`/`AsPattern`'s own `patterns` field
    /// now recurses into a computed key's `Expr` (`{(EXPR): P}`) too, not
    /// just `expr`/`body`/`init`/`update`/`extract` -- confirmed via a
    /// non-identity rewrite (uppercasing every `Expr::Field` name) so a
    /// no-op `f` couldn't hide a missed visit, and via the call count
    /// including the key expressions. Before this fix `patterns` was cloned
    /// verbatim, so a `def`-bound call or an outer `$var` reference inside
    /// a computed key was invisible to every caller built on `map_subexprs`
    /// (`install_def_calls`/`bind_def`, `substitute_var_impl`) -- a `def`'d
    /// function used as a pattern's own key wrongly reported "undefined
    /// function" even though it *was* defined (`tests/jq_cli_tests.rs`'s
    /// own CLI-level pin has the live-jq-confirmed accept case).
    #[test]
    fn map_subexprs_descends_into_pattern_computed_keys_2677() {
        for (filter, expected_calls) in [
            (". as {(.k):$q} | $q", 3),             // AsPattern: expr + key + body
            ("reduce .a as {(.k):$q} (.b; .c)", 4), // Reduce: input + key + init + update
            ("foreach .a as {(.k):$q} (.b; .c; .d)", 5), // Foreach: + extract
            (". as {a:{(.k):$q}} | $q", 3),         // expr + nested key + body
            (". as [{(.k):$q}] | $q", 3),           // expr + key-in-array-element + body
        ] {
            let expr = parse(filter).expect("filter should parse");
            let mut calls = 0usize;
            let uppercased = map_subexprs(&expr, &mut |e| {
                calls += 1;
                match e {
                    Expr::Field(name) => Expr::Field(name.to_uppercase()),
                    other => other.clone(),
                }
            });
            assert_eq!(calls, expected_calls, "call count mismatch for {filter:?}");
            // The rewrite actually reached inside the pattern: re-rendering
            // the rewritten tree's own Debug output names the uppercased
            // field, proving `f` was applied to the key expression itself
            // and the result was kept, not discarded.
            assert!(
                format!("{uppercased:?}").contains("\"K\""),
                "computed key's own .k field was not rewritten for {filter:?}: {uppercased:?}"
            );
        }
    }

    /// #3017: `AsPattern`/`Reduce`/`Foreach` used to skip `patterns` entirely
    /// in `any_subexpr`, under a comment claiming a pattern "holds only
    /// destructuring names, never an `Expr`" -- stale since #2734 gave
    /// object-pattern keys `ObjectKey::Expr`. The marker sits *nested* inside
    /// each key (`.k | tostring`, matched via `Builtin::ToString`), not at
    /// the key's own root, to pin that the fix re-enters each key with
    /// `any_subexpr` itself rather than calling the bare predicate once --
    /// `any_pattern_key` alone would miss it, since it only tests a key's
    /// root expression.
    #[test]
    fn any_subexpr_descends_into_pattern_computed_keys_3017() {
        let is_marker = |e: &Expr| matches!(e, Expr::Builtin(Builtin::ToString));
        for filter in [
            ". as {(.k|tostring):$q} | $q",                  // AsPattern
            "reduce .a as {(.k|tostring):$q} (.b; .c)",      // Reduce
            "foreach .a as {(.k|tostring):$q} (.b; .c; .d)", // Foreach
            ". as {a:{(.k|tostring):$q}} | $q",              // nested key in Object-in-Object
            ". as [{(.k|tostring):$q}] | $q",                // nested key in Object-in-Array
        ] {
            let expr = parse(filter).expect("filter should parse");
            let mut pred = is_marker;
            assert!(
                any_subexpr(&expr, &mut pred),
                "marker inside computed key not found for {filter:?}"
            );
        }

        // Negative control: no marker anywhere, so the descent must not
        // manufacture a false positive.
        let expr = parse(". as {(.k):$q} | $q").expect("filter should parse");
        let mut pred = is_marker;
        assert!(
            !any_subexpr(&expr, &mut pred),
            "false positive with no marker present"
        );
    }

    /// Assignment-family arms (`Assign`/`Update`/`CompoundAssign`/
    /// `AlternativeAssign`), which all share the same "path + value/filter"
    /// two-child shape.
    #[test]
    fn map_subexprs_assignment_family() {
        for filter in [".a = .b", ".a |= .b", ".a += .b", ".a //= .b"] {
            let expr = parse(filter).expect("filter should parse");
            let mut calls = 0usize;
            let result = map_subexprs(&expr, &mut |e| {
                calls += 1;
                e.clone()
            });
            assert_eq!(calls, 2, "expected exactly 2 sub-expressions in {filter:?}");
            assert_eq!(
                result, expr,
                "field order/identity not preserved for {filter:?}"
            );
        }
    }

    /// `Expr::Builtin` still delegates to [`map_builtin_subexprs`] when
    /// reached through `map_subexprs` directly (dead code from the three
    /// `eval.rs` callers today, which all special-case `Builtin` themselves
    /// -- see `map_subexprs`'s own doc comment -- but this function must
    /// still behave sensibly if something else ever does reach it here).
    #[test]
    fn map_subexprs_builtin_delegates_to_map_builtin_subexprs() {
        let expr = parse("map(.a)").expect("filter should parse");
        let mut calls = 0usize;
        let result = map_subexprs(&expr, &mut |e| {
            calls += 1;
            e.clone()
        });
        assert_eq!(calls, 1);
        assert_eq!(result, expr);
    }

    /// `Expr::Error`'s arm recurses into the message -- since #2727, all
    /// three `eval.rs` callers now actually reach this one instead of
    /// shadowing it with their own non-recursing copy (see this function's
    /// own doc comment for the pre-#2727 history). Confirms both the `Some`
    /// and `None` message shapes.
    #[test]
    fn map_subexprs_error_default_recurses_into_message() {
        let with_msg = parse("error(.a)").expect("filter should parse");
        let mut calls = 0usize;
        let result = map_subexprs(&with_msg, &mut |e| {
            calls += 1;
            e.clone()
        });
        assert_eq!(calls, 1);
        assert_eq!(result, with_msg);

        let bare = Expr::Error(None);
        let mut calls = 0usize;
        let result = map_subexprs(&bare, &mut |e| {
            calls += 1;
            e.clone()
        });
        assert_eq!(calls, 0);
        assert_eq!(result, bare);
    }

    /// `Expr::Shared`'s default arm recurses into the wrapped expression
    /// (dead code from the three `eval.rs` callers today, which all keep
    /// `Shared` opaque -- see this function's own doc comment).
    #[test]
    fn map_subexprs_shared_default_recurses() {
        let inner = Expr::Builtin(Builtin::Length);
        let shared = Expr::shared(inner.clone());
        let mut calls = 0usize;
        let result = map_subexprs(&shared, &mut |e| {
            calls += 1;
            e.clone()
        });
        assert_eq!(calls, 1);
        assert_eq!(result, shared);
    }

    /// `Expr::DefCall`'s default arm -- the shape shared by
    /// `substitute_var_impl` and `substitute_func_param` (`def` opaque via
    /// `Rc::clone`, `args` mapped through `f`, `frames` unchanged, `bound`
    /// reset). `install_def_calls` never reaches this arm (it keeps its own
    /// explicit one with a different `frames` policy), so this test
    /// exercises the arm directly.
    #[test]
    fn map_subexprs_defcall_default_maps_args_and_resets_bound() {
        let def = Rc::new(FuncDefData::new(
            "f".into(),
            vec![Param::Bare("x".to_string())],
            Expr::Identity,
        ));
        let original = Expr::DefCall {
            def: Rc::clone(&def),
            args: vec![Expr::Field("a".into()), Expr::Field("b".into())],
            frames: 7,
            bound: BoundBody::default(),
        };
        let mut calls = 0usize;
        let result = map_subexprs(&original, &mut |e| {
            calls += 1;
            e.clone()
        });
        assert_eq!(calls, 2, "expected exactly one call per arg");
        match result {
            Expr::DefCall {
                def: result_def,
                args,
                frames,
                bound: _,
            } => {
                assert!(
                    Rc::ptr_eq(&result_def, &def),
                    "`def` must stay opaque (Rc::clone)"
                );
                assert_eq!(
                    args,
                    vec![Expr::Field("a".into()), Expr::Field("b".into())],
                    "args must be mapped in order"
                );
                assert_eq!(
                    frames, 7,
                    "frames must be unchanged (install_def_calls-only policy)"
                );
            }
            other => panic!("expected DefCall, got {other:?}"),
        }
    }

    /// `Expr::FuncDef`'s default arm (unconditional recursion into both
    /// `body` and `then`, bound reset) -- dead code from all three
    /// `eval.rs` callers today, each of which keeps its own complete,
    /// genuinely different arm (see this function's own doc comment).
    #[test]
    fn map_subexprs_funcdef_default_recurses_body_and_then() {
        let expr = parse("def f: .a; .b").expect("filter should parse");
        let mut calls = 0usize;
        let result = map_subexprs(&expr, &mut |e| {
            calls += 1;
            e.clone()
        });
        assert_eq!(calls, 2, "expected exactly one call each for body and then");
        assert_eq!(result, expr);
    }

    /// #2774: `stamp_loc_file` must reach every `Expr::Loc` no matter how
    /// deeply nested, including through `map_subexprs`'s own `FuncDef`
    /// clone arm -- the one arm the issue itself flagged as the likeliest
    /// place to silently drop the new field, since it would still compile
    /// fine (`{ .. }` covers a new field with no error) while quietly
    /// losing it.
    #[test]
    fn stamp_loc_file_reaches_every_loc_including_through_a_nested_funcdef() {
        let expr = parse_program("def f: [$__loc__, (def g: $__loc__; g)]; f")
            .expect("filter should parse")
            .expr;
        let file: Rc<str> = Rc::from("/mod/path.jq");
        let stamped = stamp_loc_file(&expr, &file);

        let mut locs_seen = 0usize;
        any_subexpr(&stamped, &mut |e| {
            if let Expr::Loc { file: f, .. } = e {
                locs_seen += 1;
                assert_eq!(f.as_deref(), Some("/mod/path.jq"));
            }
            false
        });
        assert_eq!(locs_seen, 2, "expected both $__loc__ occurrences stamped");

        // The un-stamped original is untouched (stamp_loc_file takes &Expr).
        any_subexpr(&expr, &mut |e| {
            if let Expr::Loc { file: f, .. } = e {
                assert_eq!(f, &None);
            }
            false
        });
    }

    /// #3856: a deferred binding resolves its node against the ambient
    /// *cursor*, so a bridge may neither replace the ambient with `null` for it
    /// (`reads_ambient_value`) nor treat its stage as closed over its own input
    /// (`stage_escapes_own_input`). Both are what keep `bridge_ambient_input`
    /// from handing it a document it cannot resolve from.
    #[test]
    fn deferred_variable_reads_the_ambient_cursor_3856() {
        use crate::jq::expr::BindOrigin;
        let deferred = Expr::DeferredVar(Rc::new(BindOrigin::Node {
            node: 0,
            document: 0,
        }));
        assert!(reads_ambient_value(&deferred));
        // Wrapped in a construction that otherwise reads nothing.
        assert!(reads_ambient_value(&Expr::Array(Box::new(
            deferred.clone()
        ))));
        assert!(stage_escapes_own_input(&deferred));
        assert!(stage_escapes_own_input(&Expr::Pipe(
            vec![
                Expr::Literal(crate::jq::expr::Literal::Null),
                deferred.clone()
            ]
            .into()
        )));
        // The snapshot it replaces holds its value, so it is neither.
        let tracked = Expr::TrackedVar(crate::jq::expr::Tracked::snapshot(
            crate::jq::value::OwnedValue::Null,
        ));
        assert!(!reads_ambient_value(&tracked));
        assert!(!stage_escapes_own_input(&tracked));
        // And the traversals treat it as a leaf: nothing to descend into, and a
        // rebuild keeps the same shared node.
        assert!(!any_subexpr(&deferred, &mut |e| matches!(
            e,
            Expr::Var(_) | Expr::TrackedVar(_)
        )));
        assert_eq!(map_subexprs(&deferred, &mut |e| e.clone()), deferred);
    }

    /// A call to `def` with `args`.
    fn call_7786(def: &Rc<FuncDefData>, args: Vec<Expr>) -> Expr {
        Expr::DefCall {
            def: Rc::clone(def),
            args,
            frames: 0,
            bound: crate::jq::BoundBody::default(),
        }
    }

    /// `def g0: 1; def g_k: g_{k-1} + g_{k-1};`, the top call.
    fn doubling_chain_7786(levels: usize) -> Expr {
        let mut def = Rc::new(FuncDefData::new(
            "g0".into(),
            Vec::new(),
            Expr::Literal(crate::jq::Literal::Int(1)),
        ));
        for k in 1..=levels {
            let body = Expr::arithmetic(
                crate::jq::ArithOp::Add,
                call_7786(&def, Vec::new()),
                call_7786(&def, Vec::new()),
            );
            def = Rc::new(FuncDefData::new(format!("g{k}"), Vec::new(), body));
        }
        call_7786(&def, Vec::new())
    }

    /// The walk before #7786, for the cross-checks: every occurrence of a shared node walked again.
    fn search_every_7786(expr: &Expr, pred: &mut dyn FnMut(&Expr) -> bool) -> bool {
        search_subexpr(expr, &mut |e| {
            if pred(e) {
                return Visit::Found;
            }
            let found = match e {
                Expr::DefCall { def, args, .. } => {
                    search_every_7786(&def.body, pred)
                        || args.iter().any(|a| search_every_7786(a, pred))
                }
                Expr::Shared(inner) => search_every_7786(inner, pred),
                _ => return Visit::Descend,
            };
            if found {
                Visit::Found
            } else {
                Visit::Skip
            }
        })
    }

    /// [`search_every_7786`]'s count of the nodes `pred` holds for.
    fn count_every_7786(expr: &Expr, pred: &mut dyn FnMut(&Expr) -> bool) -> usize {
        let mut n = 0;
        search_every_7786(expr, &mut |e| {
            n += usize::from(pred(e));
            false
        });
        n
    }

    #[test]
    fn a_def_body_reached_by_many_calls_is_walked_once_7786() {
        // 60 levels: 2^60 visits if each call walked its def's body again.
        let top = doubling_chain_7786(60);
        let mut visits = 0usize;
        assert!(!any_subexpr(&top, &mut |_| {
            visits += 1;
            false
        }));
        // The top call, then per level one body (`+`) and its two calls; the bottom literal.
        assert_eq!(visits, 1 + 60 * 3 + 1);
        assert!(any_subexpr(&top, &mut |e| matches!(e, Expr::Literal(_))));
        // Counting still answers per occurrence, without the walk that took.
        assert_eq!(
            count_subexpr(&top, &mut |e| matches!(e, Expr::Literal(_)), usize::MAX),
            1 << 60
        );
        assert_eq!(count_subexpr(&top, &mut |_| true, 1000), 1000);
    }

    #[test]
    fn a_call_argument_is_walked_at_every_call_7786() {
        // `def f(a): 1;` called as `f(1)` and `f($x)`: one body, two different arguments.
        let def = Rc::new(FuncDefData::new(
            "f".into(),
            vec![Param::Bare("a".into())],
            Expr::Literal(crate::jq::Literal::Int(1)),
        ));
        let expr = Expr::Comma(vec![
            call_7786(&def, vec![Expr::Literal(crate::jq::Literal::Int(1))]),
            call_7786(&def, vec![Expr::Var("x".into())]),
        ]);
        assert!(any_subexpr(&expr, &mut |e| matches!(e, Expr::Var(_))));
        assert_eq!(
            count_subexpr(&expr, &mut |e| matches!(e, Expr::Literal(_)), usize::MAX),
            3
        );
    }

    /// A small DAG of calls and shared arguments from `seed`: the cross-check's input.
    fn random_dag_7786(seed: u64) -> Expr {
        let mut state = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let mut next = |bound: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) as usize) % bound
        };
        let leaf = |n: usize| match n % 4 {
            0 => Expr::Literal(crate::jq::Literal::Int(n as i64)),
            1 => Expr::Var(format!("v{}", n % 3)),
            2 => Expr::Identity,
            _ => Expr::Builtin(Builtin::Empty),
        };
        let mut defs: Vec<Rc<FuncDefData>> = Vec::new();
        let mut shared: Vec<Expr> = Vec::new();
        for k in 0..(3 + next(8)) {
            let mut parts = Vec::new();
            for _ in 0..=next(4) {
                let part = match next(5) {
                    0 | 1 if !defs.is_empty() => {
                        let def = &defs[defs.len() - 1 - next(defs.len().min(3))];
                        let args = (0..next(3)).map(|_| leaf(next(12))).collect();
                        call_7786(def, args)
                    }
                    2 if !shared.is_empty() => shared[next(shared.len())].clone(),
                    _ => leaf(next(12)),
                };
                parts.push(part);
            }
            let body = if next(2) == 0 {
                Expr::Comma(parts)
            } else {
                Expr::Pipe(parts.into())
            };
            if next(3) == 0 {
                shared.push(Expr::shared(body.clone()));
            }
            defs.push(Rc::new(FuncDefData::new(format!("g{k}"), Vec::new(), body)));
        }
        let top = defs.last().expect("at least three defs");
        Expr::Comma(vec![
            call_7786(top, Vec::new()),
            call_7786(top, vec![leaf(next(12))]),
        ])
    }

    /// The cross-check the memo needs: on small DAGs the walk that visits each shared node once
    /// answers what the walk that visits every occurrence answers, for searches and for counts.
    #[test]
    fn walking_shared_nodes_once_answers_as_walking_every_occurrence_7786() {
        let preds: [fn(&Expr) -> bool; 5] = [
            |e| matches!(e, Expr::Var(name) if name == "v2"),
            |e| matches!(e, Expr::Literal(_)),
            |e| matches!(e, Expr::Builtin(Builtin::Empty)),
            |e| matches!(e, Expr::Pipe(_)),
            |e| matches!(e, Expr::Shared(_)),
        ];
        for seed in 0..500 {
            let expr = random_dag_7786(seed);
            for pred in preds {
                assert_eq!(
                    any_subexpr(&expr, &mut |e| pred(e)),
                    search_every_7786(&expr, &mut |e| pred(e)),
                    "seed {seed}"
                );
                let every = count_every_7786(&expr, &mut |e| pred(e));
                assert_eq!(
                    count_subexpr(&expr, &mut |e| pred(e), usize::MAX),
                    every,
                    "seed {seed}"
                );
                assert_eq!(
                    count_subexpr(&expr, &mut |e| pred(e), 3),
                    every.min(3),
                    "seed {seed}"
                );
            }
        }
    }

    /// #8514: `label $a | body` preserves `reads_ambient_value(body)`'s recursive refinement, and
    /// `try body catch handler` treats `handler`'s `.` as rebound to the caught error payload.
    #[test]
    fn reads_ambient_value_refines_label_and_try_8514() {
        for closed in [
            "label $a | 1, break $a",
            "[label $a | reduce (1, break $a) as $x (0; . + $x)]",
            "[label $a | foreach (1, break $a) as $x (0; . + $x)]",
            "try error(\"a\") catch (if . == \"a\" then \"yes\" else \"no\" end)",
            "try (reduce (1, 2) as $x (0; error(\"r\"))) catch .",
        ] {
            let expr = parse(closed).unwrap();
            assert!(!reads_ambient_value(&expr), "{closed} should be closed");
        }
        for reading in [
            "label $a | ., break $a",
            "try .a catch .",
            "try error(\"a\") catch path(.)",
        ] {
            let expr = parse(reading).unwrap();
            assert!(reads_ambient_value(&expr), "{reading} should read ambient");
        }
    }
}
