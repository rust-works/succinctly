//! The call machine's compiler (#7977): the taken subset of [`Expr`], and the prelude bodies
//! the machine runs itself, compile once per program into one flat instruction vector, in the
//! shape of jq 1.7.1's `compile.c` (gojq's `compiler.go` is the same model):
//!
//! - every expression takes its input from the top of the data stack and leaves one output
//!   there, or backtracks; a generator leaves a fork point that yields the next output when
//!   resumed;
//! - a function (the main program, a `def` body, a closure argument) is a [`Func`] with slots
//!   for its parameters and locals; a variable, closure parameter or label is addressed by
//!   `(level, index)`, the level counting lexical frames out along static links
//!   (`frame_get_level`), resolved once here through a scope stack ([`Entry`]);
//! - a call names its callee as a closure (code, frame), and passes each closure parameter as a
//!   new closure over the current frame (a lambda) or a copy of one the caller holds (jq's
//!   `CLOSURE_REF`), so `def f(g): ... f(g)` stays a tail call;
//! - a `$` parameter whose bare name the body never calls is evaluated by the caller and
//!   passed as a value (it is `a as $a | body`, run at the call site), so such a call holds no
//!   closure over the caller's frame and can be a tail call;
//! - a call followed by `RET` that closes over nothing of the current frame is a tail call
//!   (`tail_call_analyze`);
//! - a read of a variable that nothing later in its scope reads is a [`Insn::LoadLast`], and a
//!   variable whose last reads sit where the order is not known is dropped after them
//!   ([`Insn::Kill`]): [`LastUse`]. jq moves only fold accumulators (`LOADVN`); moving every
//!   last read is what keeps a container uniquely held when `setpath` writes it (#7803).
//!
//! The compiler is also the router's decliner: a program it returns `Err` for runs on the
//! shipped routes, so what the machine runs has one definition.

use super::super::super::eval::expr_is_inert_on_obj_or_null;
use super::super::super::expr::{AssignOp, ObjectEntry};
use super::super::*;
use super::rules::Rules;
use alloc::collections::BTreeSet;

/// The level of a prelude definition: it closes over no frame.
pub(super) const NO_LEVEL: u16 = u16::MAX;

/// The function a [`Insn::Call`] calls.
#[derive(Clone, Copy, Debug)]
pub(super) enum Callee {
    /// A `def`, closing over the frame `level` lexical frames out ([`NO_LEVEL`]: a prelude one).
    Def { func: u32, level: u16 },
    /// A closure parameter held in a slot.
    Param { level: u16, idx: u16 },
}

/// How a [`Insn::Call`] passes one argument.
#[derive(Clone, Copy, Debug)]
pub(super) enum ArgSpec {
    /// A value the caller pushed (a `$` parameter in value mode).
    Value,
    /// `range/3`'s `$from`, a value the caller pushed, passed as the shipped route's `range`
    /// emits its first output ([`super::range_by_start`]).
    RangeStart,
    /// A new closure: this code over the current frame.
    Lambda(u32),
    /// A copy of a closure the caller holds in a slot (jq's `CLOSURE_REF`).
    Ref { level: u16, idx: u16 },
}

/// Whether a [`Insn::Call`] is followed by `RET`, and what becomes of the caller's frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tail {
    /// An ordinary call: its `RET` returns to the instruction after it.
    No,
    /// `TAIL_CALL_JQ`: nothing the callee holds refers to the caller's frame, which goes first.
    Pop,
    /// A call followed by `RET` whose callee closes over the caller's frame (a `def` declared in
    /// it, or a closure argument made here): the frame stays while the callee runs, and the
    /// callee's `RET` returns where the caller's would have.
    Keep,
}

/// One instruction. Stack effects are written `[in] -> [out]`, top last.
#[derive(Debug)]
pub(super) enum Insn {
    /// `[v] -> [v, v]`.
    Dup,
    /// `DUPN`: as `Dup`, but a protected copy below is left `null` (jq's `stack_popn`).
    DupN,
    /// `[v] -> []`.
    Pop,
    /// `[a, b] -> [b, a]`.
    Swap,
    /// `LOADK`: `[v] -> [k]`.
    Const(u32),
    /// A call-free node run by `Interp::eval`: `[v] -> [out]`, more outputs as a fork.
    Leaf(u32),
    /// `EACH` / `EACH_OPT`: `[c] -> [elem]`, one per resumption.
    Each(bool),
    /// `RANGE`: `[start, end] -> [n]`, one per resumption.
    Range,
    /// `input`: `[v] -> [doc]`, the next document of the input queue; a parse error there, or
    /// jq's `break` error at its end, is raised (#7977 step 7).
    Input,
    /// `inputs`: `[v] -> [doc]`, one document of the input queue per resumption, each read only
    /// when asked for; a parse error is raised, and the end of the queue backtracks.
    Inputs,
    /// `input_line_number`: `[v] -> [n]`, the line of the last document read.
    InputLineNumber,
    /// `FORK`: resume at the target when backtracked into without an error.
    Fork(usize),
    Jump(usize),
    /// `[v] -> []`, jumping when `v` is false or null.
    JumpF(usize),
    /// Jump when the local slot holds a truthy value (`//`'s `found`).
    JumpIfSet(u16, usize),
    /// `[v] -> [v]`, one of jq's type filters (`numbers`, `iterables`, ... : [`type_filter`])
    /// over an owned `v`: `v` stays when its type is one of the [`kinds`] bits, and the
    /// instruction backtracks otherwise. A node of the document jumps to the target, the
    /// prelude's definition, which reads it as before.
    Kinds(u8, usize),
    /// `..` over an owned value (#7946's review): the value, and a fork point that hands out the
    /// rest of its nodes in jq's order ([`super::Descent`]). A node of the document, or a run
    /// whose register tracks a path, jumps to the target, the prelude's `recurse(.[]?)`.
    Descend(usize),
    /// Set a local slot to a boolean.
    SetSlot(u16, bool),
    Backtrack,
    /// `TRY_BEGIN`: the handler's address (`None`: `try` without `catch`, or `?`).
    TryBegin(Option<usize>),
    /// `TRY_END`.
    TryEnd,
    /// `GENLABEL` into the slot, then a label's `TRY_BEGIN`; `true` for a label of the prelude's
    /// (`first`, `limit`, `nth`), a consumer that can stop a `repeat`.
    Label(u16, bool),
    /// `break $label`: raise the label held at `(level, index)`.
    Break(u16, u16),
    /// `STOREV` into a local slot: `[v] -> []`.
    Store(u16),
    /// `STOREVN`, an alternative's store before the last of a `?//`: [`Insn::Store`], and a fork
    /// point that sets the slot back to `null` when a backtrack passes it, error or not.
    StoreN(u16),
    /// `DESTRUCTURE_ALT`: a fork point an error raised after it (in the alternative's pattern,
    /// the body or downstream, a `break` and an error a `try` wrapped included) resumes at the
    /// next alternative, the error dropped and the bound value back on top; a backtrack with no
    /// error passes it.
    DestructureAlt(usize),
    /// `LOADV`: `[x] -> [$v]`.
    Load(u16, u16),
    /// `LOADVN`: `[x] -> [$v]`, leaving `null` in the slot.
    LoadMove(u16, u16),
    /// The last read of a variable: `[x] -> [$v]`, moved out of a slot no live fork point
    /// reaches (above the slots watermark), copied otherwise.
    LoadLast(u16, u16),
    /// A variable no later code reads (its last reads were inside a call's arguments or a
    /// leaf): drop its value if no live fork point reaches the slot.
    Kill(u16),
    /// A fresh accumulator for `[...]` in a local slot.
    NewAcc(u16),
    /// `APPEND`: `[v] -> []`.
    Append(u16),
    /// `[x] -> [array]`, moving the accumulator out.
    LoadAcc(u16),
    /// `[v] -> []`, one more in the count the local slot holds, an integer (`map(f) | length`
    /// as a fold, #8377).
    Count(u16),
    /// `[v] -> []`, fold `v` into the running `+` accumulator in slot `.0`, recording the first
    /// catchable `+` error in slot `.1` so `f` still runs on every element before it is raised
    /// (`map(f) | add` as a fold, #8571).
    FoldAdd(u16, u16),
    /// `[v] -> []`, keep output index `.2` (0-based) in slot `.0` using the output counter in
    /// slot `.1` (`map(f) | .[k]` for constant `k > 0`, #8571).
    FoldNth(u16, u16, i64),
    /// `[v] -> []`, push `v` into the bounded ring buffer of size `.1` in slot `.0`
    /// (`map(f) | .[-n]` for `2 <= n <= MAP_FOLD_NEG_MAX`, #8571).
    FoldLastNth(u16, u16),
    /// `[x] -> [out]`, move the oldest entry out of slot `.0`'s ring buffer when it holds `.1`
    /// entries, or `null` otherwise (`map(f) | .[-n]`, #8571).
    LoadLastNth(u16, u16),
    /// `[r, l] -> [l op r]`.
    Bin(ArithOp),
    /// `[r, l] -> [l op r]`.
    Cmp(CompareOp),
    /// `[l] -> [l op k]`: [`Insn::Bin`] of a constant right operand.
    BinK(ArithOp, u32),
    /// `[l] -> [l op k]`: [`Insn::Cmp`] of a constant right operand.
    CmpK(CompareOp, u32),
    /// `[v] -> [truthy(v)]`.
    ToBool,
    /// `[v] -> [not truthy(v)]`.
    Not,
    /// `[v] -> [-v]`.
    Negate,
    /// `[v] -> [v]`, a node of the document as its value (#8314): emitted only in a program that
    /// reads one of succinctly's extensions, where the shipped route holds a value as its value
    /// rather than as the node it came from ([`Compiler::detach`]).
    Own,
    /// [`Insn::Own`] of the variable in slot `.1` of the frame `.0` levels out, in its slot
    /// (#8314): a variable read again and again is materialized once, as a leaf's variables are.
    OwnSlot(u16, u16),
    /// `[c, k] -> [c[k]]`.
    Index,
    /// `[c] -> [c[k]]`.
    IndexK(u32),
    /// `INSERT`: `[obj, k, v, in] -> [obj', in]`, the object with `k` set to `v`; a key that is
    /// not a string raises `Cannot use <type> (<v>) as object key` (`gen_dictpair`).
    Insert,
    /// `[v] -> raise error(v)`.
    Raise,
    /// `CALL_BUILTIN` of `setpath`: `[value, path, in] -> [in']`, the input moved in, so a
    /// uniquely held container is written in place.
    SetPath,
    /// Walk a static linear path chain ([`Chain`], [`Code::chains`]) lazily against the value in
    /// local slot `.1` (#8248, #8358): pops a placeholder slot from the data stack, then yields
    /// each path of the chain one at a time via a [`super::Kind::Chain`] fork point without
    /// pinning any container or tracking a path register. When `.2 != NO_SLOT`, stores the path
    /// array in local slot `.2` and pushes the leaf value at that path; when `.2 == NO_SLOT`,
    /// pushes the path array itself.
    ChainWalk(u32, u16, u16),
    /// `CALL_BUILTIN` of `getpath` outside a tracked path: `[path, in] -> [in's value at path]`,
    /// `null` where the path runs out of the value (#8248, [`Compiler::modify`]).
    GetPath,
    /// `CALL_BUILTIN` of `_match_impl`, the C function the prelude's regex builtins call:
    /// `[test, mode, re, in] -> [out]`, `test(re; mode)`'s boolean when `test` is true, the array
    /// of every match otherwise (`f_match`, #7977 step 7).
    MatchImpl,
    /// `CALL_BUILTIN` of a C function of one argument the prelude's sort builtins and `indices`
    /// call (`_sort_by_impl`, `_group_by_impl`, `_min_by_impl`, `_max_by_impl`, `_strindices`):
    /// `[a, in] -> [out]`, its argument's value computed on the machine first (#8311).
    Hook(Hook),
    /// `CALL_JQ` / `TAIL_CALL_JQ`: `[v1 .. vn, in] -> [out]`. `crossing`: whether the call
    /// crosses a stage on its way from its function's entry ([`Compiler::crossing`], #8060).
    Call {
        callee: Callee,
        args: Box<[ArgSpec]>,
        tail: Tail,
        crossing: bool,
    },
    /// A self tail call of a definition whose parameters (if any) are all passed by value and
    /// that makes no closure over its frame (gojq's `opjump` case of `optimizeTailRec`, #7977
    /// step 4, #8349): `[v1 .. vn, in] -> [out]`. It is the `Tail::Pop` call of
    /// `Callee::Def { func, level }` with `nargs` [`ArgSpec::Value`] arguments in every respect
    /// but one: where no fork point protects the frame, the next round reuses it, back at the
    /// function's entry ([`super::Vm::tail_jump`]).
    TailJump {
        func: u32,
        level: u16,
        nargs: u16,
        crossing: bool,
    },
    /// `RET`.
    Ret,
    // The path register (#7977 step 8), emitted only in code that tracks paths
    // ([`Code::tracks`]).
    /// `SUBEXP_BEGIN`'s register half: the subexpression that follows moves no path
    /// (`subexp_nest` up one). Its stack half, `DUP`, is the [`Insn::Dup`] before it.
    SubexpBegin,
    /// `SUBEXP_END`'s register half (`subexp_nest` down one); its stack half, `SWAP`, is the
    /// [`Insn::Swap`] or [`Insn::Store`] after it.
    SubexpEnd,
    /// `PATH_BEGIN`: `[v] -> [v]`, the register a new one at `v` with an empty path, the one it
    /// replaces kept in the local slot.
    PathBegin(u16),
    /// `PATH_END`: `[v] -> [path]`, `v` checked against the register (`path_intact`), the
    /// register the one [`Insn::PathBegin`] kept in the slot.
    PathEnd(u16),
    /// `INDEX_OPT`: `[c, k] -> [c[k]]`, or a backtrack when the get raises; `path_intact`'s error
    /// is raised all the same.
    IndexOpt,
    /// `type == "<lit>"` / `type != "<lit>"` (#8643): `[v] -> [bool]`, testing `v`'s type bit
    /// against `mask` (inverted when `negate` is true) without allocating a type-name `String`.
    IsType(u8, bool),
}

impl Insn {
    /// Whether the code after this instruction is on the same tail spine as the code before it
    /// (#8060): it pushes no fork point, binds nothing, calls nothing and runs no leaf, so a
    /// loop round whose path holds only these crosses no stage ([`Compiler::flat`]). Listed
    /// without a wildcard, so a new instruction is a compile error here rather than a round
    /// that does not start a new segment.
    fn keeps_spine(&self) -> bool {
        match self {
            Self::Dup
            | Self::Swap
            | Self::Const(_)
            | Self::Load(..)
            | Self::LoadLast(..)
            | Self::Bin(_)
            | Self::Cmp(_)
            | Self::BinK(..)
            | Self::CmpK(..)
            | Self::IsType(..)
            | Self::ToBool
            | Self::Not
            | Self::Negate
            | Self::Own
            | Self::OwnSlot(..)
            | Self::Jump(_)
            | Self::JumpF(_)
            | Self::Kill(_) => true,
            Self::DupN
            | Self::Pop
            | Self::Leaf(_)
            | Self::Each(_)
            | Self::Range
            | Self::Input
            | Self::Inputs
            | Self::InputLineNumber
            | Self::Fork(_)
            | Self::JumpIfSet(..)
            | Self::Kinds(..)
            | Self::Descend(_)
            | Self::SetSlot(..)
            | Self::Backtrack
            | Self::TryBegin(_)
            | Self::TryEnd
            | Self::Label(..)
            | Self::Break(..)
            | Self::Store(_)
            | Self::StoreN(_)
            | Self::DestructureAlt(_)
            | Self::LoadMove(..)
            | Self::NewAcc(_)
            | Self::Append(_)
            | Self::LoadAcc(_)
            | Self::Count(_)
            | Self::FoldAdd(..)
            | Self::FoldNth(..)
            | Self::FoldLastNth(..)
            | Self::LoadLastNth(..)
            | Self::Index
            | Self::IndexK(_)
            | Self::Insert
            | Self::Raise
            | Self::SetPath
            | Self::GetPath
            | Self::ChainWalk(..)
            | Self::MatchImpl
            | Self::Hook(_)
            | Self::Call { .. }
            | Self::TailJump { .. }
            | Self::Ret
            | Self::PathBegin(_)
            | Self::PathEnd(_)
            | Self::IndexOpt => false,
            // The register's nesting alone: no fork point, binding or call.
            Self::SubexpBegin | Self::SubexpEnd => true,
        }
    }
}

/// Every instruction's name, by an exhaustive match: a new variant does not compile until it is
/// named here, and the instruction test then fails until a row runs it.
#[cfg(test)]
pub(super) fn insn_name(insn: &Insn) -> &'static str {
    match insn {
        Insn::Dup => "Dup",
        Insn::DupN => "DupN",
        Insn::Pop => "Pop",
        Insn::Swap => "Swap",
        Insn::Const(_) => "Const",
        Insn::Leaf(_) => "Leaf",
        Insn::Each(_) => "Each",
        Insn::Range => "Range",
        Insn::Input => "Input",
        Insn::Inputs => "Inputs",
        Insn::InputLineNumber => "InputLineNumber",
        Insn::Fork(_) => "Fork",
        Insn::Jump(_) => "Jump",
        Insn::JumpF(_) => "JumpF",
        Insn::JumpIfSet(..) => "JumpIfSet",
        Insn::Kinds(..) => "Kinds",
        Insn::Descend(_) => "Descend",
        Insn::SetSlot(..) => "SetSlot",
        Insn::Backtrack => "Backtrack",
        Insn::TryBegin(_) => "TryBegin",
        Insn::TryEnd => "TryEnd",
        Insn::Label(..) => "Label",
        Insn::Break(..) => "Break",
        Insn::Store(_) => "Store",
        Insn::StoreN(_) => "StoreN",
        Insn::DestructureAlt(_) => "DestructureAlt",
        Insn::Load(..) => "Load",
        Insn::LoadMove(..) => "LoadMove",
        Insn::LoadLast(..) => "LoadLast",
        Insn::Kill(_) => "Kill",
        Insn::NewAcc(_) => "NewAcc",
        Insn::Append(_) => "Append",
        Insn::LoadAcc(_) => "LoadAcc",
        Insn::Count(_) => "Count",
        Insn::FoldAdd(..) => "FoldAdd",
        Insn::FoldNth(..) => "FoldNth",
        Insn::FoldLastNth(..) => "FoldLastNth",
        Insn::LoadLastNth(..) => "LoadLastNth",
        Insn::Bin(_) => "Bin",
        Insn::Cmp(_) => "Cmp",
        Insn::BinK(..) => "BinK",
        Insn::CmpK(..) => "CmpK",
        Insn::ToBool => "ToBool",
        Insn::Not => "Not",
        Insn::Own => "Own",
        Insn::OwnSlot(..) => "OwnSlot",
        Insn::Negate => "Negate",
        Insn::Index => "Index",
        Insn::IndexK(_) => "IndexK",
        Insn::Insert => "Insert",
        Insn::Raise => "Raise",
        Insn::SetPath => "SetPath",
        Insn::GetPath => "GetPath",
        Insn::ChainWalk(..) => "ChainWalk",
        Insn::MatchImpl => "MatchImpl",
        Insn::Hook(_) => "Hook",
        Insn::Call { .. } => "Call",
        Insn::TailJump { .. } => "TailJump",
        Insn::Ret => "Ret",
        Insn::SubexpBegin => "SubexpBegin",
        Insn::SubexpEnd => "SubexpEnd",
        Insn::PathBegin(_) => "PathBegin",
        Insn::PathEnd(_) => "PathEnd",
        Insn::IndexOpt => "IndexOpt",
        Insn::IsType(..) => "IsType",
    }
}

/// A compiled function: the main program, a `def` body, a closure argument or a prelude body.
pub(super) struct Func {
    /// The definition's name (empty for the main program and for closure arguments).
    pub name: Box<str>,
    pub arity: usize,
    /// The address of its first instruction.
    pub entry: usize,
    /// Its slots: parameters first, then locals.
    pub nslots: u16,
    /// Its lexical depth, from which a reference's level is the difference.
    depth: u16,
    /// Per parameter: whether the caller passes it as a value.
    value_params: Vec<bool>,
    /// Whether it is a prelude definition, or defined or passed inside one.
    pub prelude: bool,
    /// The loop the prelude's `until`, `while`, `repeat` or `range/3` runs as this function
    /// (`_until`, `_while`, `_repeat`): what a refusal past the loop cap names
    /// (`until: maximum iterations exceeded`, as the shipped loops say).
    pub loop_name: Option<&'static str>,
    /// For a prelude body: the loop name its nested definitions take ([`prelude_loop`]).
    nested_loop: Option<&'static str>,
    /// Whether its body declares definitions of its own: a loop round into it is charged
    /// `BOUND_ROUND_WEIGHT`, as the shipped tail loop charges a round that binds a body.
    pub binds: bool,
    /// Whether its code passes a closure argument (a new closure over its own frame). With
    /// [`Func::binds`] this is every way a closure over its frame is made, so a function with
    /// neither has its self tail calls compiled to [`Insn::TailJump`].
    lends: bool,
}

impl Func {
    /// Whether its tail loop's outputs are bounded (`MAX_LOOP_OUTPUTS`): a user's `def` with
    /// no parameters, the loops the shipped tail loop bounds (#5379).
    pub fn bounds_outputs(&self) -> bool {
        self.arity == 0 && !self.prelude && !self.name.is_empty()
    }
}

/// The loop a definition nested in the prelude's `name` runs: the shipped loops' own names. The
/// `while` that `range/3` runs is compiled apart and named `range` (#7977).
fn prelude_loop(name: &str) -> Option<&'static str> {
    match name {
        "_sp_until" => Some("until"),
        "_sp_while" => Some("while"),
        "_sp_repeat" => Some("repeat"),
        _ => None,
    }
}

/// A leaf: a call-free subtree `Interp::eval` runs, and where its free variables live.
///
/// The subtree is a copy, so that [`Code`] borrows neither the program nor the prelude and can be
/// kept for every document of a run (#7977 step 5). `Interp` keys its constant sites by node
/// address, which the copy keeps stable for as long as the code lives.
pub(super) struct LeafCode {
    pub expr: Expr,
    /// When `Some`, an equivalent `Interp::eval`-runnable lowering of [`Self::expr`] used when
    /// this leaf runs over an owned value (`map`/`select`/`first`/`last` lowered to `[.[] | ...]`,
    /// `if ... then . else empty end`, `.[0]`, `.[-1]`), while [`Self::expr`] keeps the original
    /// builtins so `doc_leaf` over a document node stays on the shipped evaluator's `LazySeq`
    /// fast paths (#8377, #8408).
    pub owned_expr: Option<Expr>,
    /// The free variables the leaf reads: name and `(level, index)`.
    pub vars: Vec<(Box<str>, u16, u16)>,
    /// A regex or path builtin the existing evaluator runs whole, its free variables bound
    /// around it ([`native_regex`], [`native_path`]), rather than `Interp::eval`.
    pub native: bool,
    /// Whether it never reads its input ([`is_input_free`]), so that on a run over a document a
    /// node input need not be read for it (#7977 step 9).
    pub input_free: bool,
    /// Whether it slices: on a run over a document, a node input is then promoted (once,
    /// shared) and sliced as an owned array is, a copy of the elements' handles, rather than
    /// each call decoding the range afresh through the index (#7977 step 9).
    pub slices: bool,
    /// Whether it is a field `.k`, an index `.[n]`, `type` or `length` alone: on a run over a
    /// document, a node input is read for it in one step ([`super::DocNodes::single`]), not
    /// through the shipped evaluator's streaming entry (#8288).
    pub single: bool,
    /// Whether the shipped evaluator runs it in the code's mode, over the node itself when its
    /// input is a node of the document and over the value otherwise (#7977 step 10, yq mode:
    /// [`Code::keeps_nodes`]), never `Interp::eval`, whose rules are jq's.
    pub shipped: bool,
    /// Whether it is a native path builtin that runs over a node ([`over_node`], #8296): on a run
    /// over a document, a node input is handed to the shipped evaluator as the node, which reads
    /// and builds it as the shipped route does, nothing of it remembered by the run
    /// ([`super::DocNodes::eval_alone`]), rather than promoted and written out for the bridge to
    /// index again.
    pub path: bool,
    /// Whether this leaf is a fused lazy `[...]` or `map(f)` chain over a potential document node
    /// (#8377, #8408): over a document node before a memo switch, it enters `doc_leaf` ahead of
    /// [`Self::slices`] and runs `doc.eval` (with `path = false`, keeping `doc_memo` active so
    /// materialized containers preserve #8251 sharing and #8360 switching), while over an owned
    /// value it runs [`Self::owned_expr`] on `Interp::eval`.
    pub lazy_chain: bool,
    /// A native sort builtin alone ([`native_sort`], #8311): over a node of the document it runs
    /// as [`Self::path`] says, and over a value as [`SortLeaf`] says, where the existing evaluator
    /// would write the value out and index it again first (the bridge).
    pub sorts: Option<SortLeaf>,
    /// Whether it reads one of succinctly's extensions ([`is_extension`], #8314): it runs on the
    /// shipped evaluator over its input, a node of the document, as the shipped route
    /// runs it, its variables bound by value. Over a value the run gives the document back
    /// (`Vm::give_back`): the shipped route gives a value a position (`key`, `path`, `line`) by
    /// where it was built and how it reached the builtin, which the machine's values do not carry.
    pub ext: bool,
    /// For an [`Self::ext`] leaf, per entry of [`Self::vars`]: whether the leaf can read where the
    /// variable's value stands ([`var_reads_position`]), which gives the document back
    /// (`Vm::ext_leaf`): the shipped route binds some sources at their position and others at none.
    pub positional: Vec<bool>,
    /// A leaf whose whole body is one of a few cheap shapes ([`FastLeaf`], #8221): over a value it
    /// runs as the shape says, without `Interp::eval`, and gives the general path anything it
    /// does not answer itself.
    pub fast: Option<FastLeaf>,
    /// `paths` or `leaf_paths` alone, its outputs not collected (#8357, #8533): over a value the
    /// machine walks it itself, one path per resume ([`super::PathWalk`]), where the prelude's
    /// `path(..)` bodies cost 2.3x the shipped route's instructions (and set [`Code::identities`])
    /// and a native leaf would build every path before the first was used (`first(paths)`).
    pub walks: Option<WalkPaths>,
}

/// The largest `|k|` for negative `.[k]` that [`Compiler::map_fold`] keeps in a bounded ring
/// buffer instead of materializing the array (#8571).
const MAP_FOLD_NEG_MAX: usize = 64;

/// What the stage after a `map(f)` keeps of the array, when it is one the machine folds without
/// building it ([`Compiler::map_fold`], #8377, #8571): its length, its `+` sum (`add`), its first
/// element (`first`, `.[0]`), its last (`last`, `.[-1]`), a constant non-negative index `.[k]`,
/// or a bounded negative index `.[-n]` (`2 <= n <= MAP_FOLD_NEG_MAX`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MapFold {
    Count,
    Add,
    First,
    Last,
    Nth(i64),
    LastNth(usize),
}

/// Which paths a walking leaf yields ([`LeafCode::walks`], #8357, #8533).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WalkPaths {
    /// Every non-root path (`paths`).
    All,
    /// Only childless nodes, including the root when childless (`leaf_paths`).
    Leaves,
}

/// A leaf shape that answers over values without `Interp::eval` (#8221). Every case answers one
/// output; what it cannot answer (an operand that is no string, a slice of a number, a variable
/// the view does not hold as a value) it leaves to the general path, which raises the error and
/// builds the identities.
///
/// A recursive call inside a builtin's argument or an interpolation runs on the machine into a
/// slot, and then the node runs as one leaf over those slots ([`Compiler::over_values`]), so each
/// level of such a recursion costs a leaf per interpolation and per builtin. What a leaf costs is
/// its body on the interpreter: `ltrimstr` alone was 11,000 instructions, through the shipped
/// evaluator and back, where the work is one `starts_with`.
pub(super) enum FastLeaf {
    /// `"a\($x)b"`, every slot a variable: the text with each slot's `tostring`, as
    /// `Interp::interpolate` builds it.
    Interpolation(Vec<FastPart>),
    /// `ltrimstr($v)` (`suffix: false`) or `rtrimstr($v)`, `$v` entry `var` of the leaf's
    /// variables: over a string input and a string `$v` that it matches, the string without it. A
    /// miss hands the input back, which the general path answers (`c_builtin_identity::kept`).
    Trim { suffix: bool, var: usize },
    /// `.[a:b]` with integer-spelled or absent bounds, over a string or an array.
    Slice {
        start: Option<i64>,
        end: Option<i64>,
    },
    /// `add`, `reverse` or `flatten` alone, over an owned array (#8336): a native fold leaf would
    /// otherwise write the array out and index it again for the shipped evaluator, about 8,000
    /// instructions a call, so `add` of a two-element array in a million-iteration `reduce` ran
    /// 1.6x slower than the prelude's `reduce` did; and that bridge walks a value by recursion,
    /// which refused one past about 250,000 levels where the prelude's fold, which never walks it,
    /// answered. `add` runs the machine's own `+`, `reverse` reverses and `flatten` flattens on a
    /// heap stack, over an array of at most [`FOLD_FAST_ELEMENTS`] elements (a longer one is the
    /// shipped fold's, which `add` needs to be linear where a repeated `+` of strings or arrays is
    /// not, and which keeps a large array's cost as it was); `reverse` has no bound. What it does
    /// not answer (a non-array, an error) is the general path's.
    Fold(Fold),
    /// `transpose` alone (#8355), over an owned value, by the shipped builtin's own
    /// `transpose_owned`, errors included: the prelude's
    /// `[range(0; map(length) | max // 0) as $i | [.[][$i]]]` cost 8x the shipped route's
    /// instructions, and the bridge writes the value out and indexes it again.
    Transpose,
    /// `contains(N)` (#8356), `N` a constant or one of the leaf's variables, over an owned input
    /// of `N`'s kind: the shipped `owned_contains`, where `Interp::eval` hands the input to the
    /// bridge, which wrote it out and indexed it again (3.4x the shipped route's instructions on
    /// 300,000 numbers). A kind mismatch (the error) and a needle nested past
    /// [`CONTAINS_FAST_DEPTH`] levels are the general path's.
    Contains(Needle),
    /// `length` alone (#8363), over an owned value in jq mode: avoids entering `Interp::eval` ->
    /// `emit_c_builtin` on every output of a stream such as `paths | length`.
    Length,
}

/// The needle of a [`FastLeaf::Contains`].
pub(super) enum Needle {
    Const(OwnedValue),
    /// The leaf's variable at this index.
    Var(usize),
}

/// The deepest needle [`FastLeaf::Contains`] takes: `owned_contains` recurses once per level of
/// the needle and asserts [`MAX_VALUE_TREE_DEPTH`](crate::jq::value::MAX_VALUE_TREE_DEPTH).
pub(super) const CONTAINS_FAST_DEPTH: usize = 64;

/// Which builtin (or short chain) a [`FastLeaf::Fold`] is.
#[derive(Clone, Copy)]
pub(super) enum Fold {
    Add,
    Reverse,
    /// `reverse | length` over an owned array (#8364): reversing an array keeps its length, so
    /// the chain answers without copying the array or calling `Interp::eval`.
    ReverseLength,
    Flatten,
}

/// The most elements `add` and `flatten` take on [`FastLeaf::Fold`] themselves.
pub(super) const FOLD_FAST_ELEMENTS: usize = 32;

/// One part of a [`FastLeaf::Interpolation`].
pub(super) enum FastPart {
    Text(Box<str>),
    /// The leaf's variable at this index.
    Var(usize),
}

/// The type bits of [`Insn::Kinds`], one per jq type.
pub(super) mod kinds {
    pub(in super::super) const NULL: u8 = 1;
    pub(in super::super) const BOOLEAN: u8 = 1 << 1;
    pub(in super::super) const NUMBER: u8 = 1 << 2;
    pub(in super::super) const STRING: u8 = 1 << 3;
    pub(in super::super) const ARRAY: u8 = 1 << 4;
    pub(in super::super) const OBJECT: u8 = 1 << 5;
    pub(in super::super) const SCALAR: u8 = NULL | BOOLEAN | NUMBER | STRING;
    pub(in super::super) const ITERABLE: u8 = ARRAY | OBJECT;
}

/// The bit of `v`'s type ([`kinds`]).
#[inline]
pub(super) fn kind_bit(v: &OwnedValue) -> u8 {
    type_name_bit(v.type_name())
}

/// The [`kinds`] bit for jq type name `name`, or `0` for any other string (#8643).
#[inline]
pub(crate) fn type_name_bit(name: &str) -> u8 {
    match name {
        "null" => kinds::NULL,
        "boolean" => kinds::BOOLEAN,
        "number" => kinds::NUMBER,
        "string" => kinds::STRING,
        "array" => kinds::ARRAY,
        "object" => kinds::OBJECT,
        _ => 0,
    }
}

/// The types jq's type filter `b` keeps (its definition in jq 1.7.1's `builtin.jq`: `numbers`
/// is `select(type == "number")`, `nulls` `select(. == null)`, `values` `select(. != null)`,
/// `iterables` and `scalars` `select` arrays and objects or neither), or `None` for any other
/// builtin. `normals` and `finites` test the number itself, so they are not among them.
fn type_filter(b: &Builtin) -> Option<u8> {
    use Builtin as B;
    Some(match b {
        B::Nulls => kinds::NULL,
        B::Values => !kinds::NULL & (kinds::SCALAR | kinds::ITERABLE),
        B::Booleans => kinds::BOOLEAN,
        B::Numbers => kinds::NUMBER,
        B::Strings => kinds::STRING,
        B::Arrays => kinds::ARRAY,
        B::Objects => kinds::OBJECT,
        B::Iterables => kinds::ITERABLE,
        B::Scalars => kinds::SCALAR,
        _ => return None,
    })
}

/// Whether `e` is the two-stage chain `reverse | length` (#8364).
fn is_reverse_length(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Pipe(stages)
            if matches!(
                stages.as_slice(),
                [
                    Expr::Builtin(Builtin::Reverse),
                    Expr::Builtin(Builtin::Length)
                ]
            )
    )
}

/// The [`FastLeaf`] of leaf body `e`, whose free variables are `vars`, in `mode`.
fn fast_leaf(e: &Expr, vars: &[(Box<str>, u16, u16)], mode: EvalTag) -> Option<FastLeaf> {
    #[cfg(test)]
    if super::NO_FAST_LEAVES.with(core::cell::Cell::get) {
        return None;
    }
    let var_of = |e: &Expr| match e {
        Expr::Var(name) if !name.starts_with(LOADVN) => {
            vars.iter().position(|(n, ..)| **n == **name)
        }
        _ => None,
    };
    match e {
        Expr::StringInterpolation(parts) => {
            let mut fast = Vec::with_capacity(parts.len());
            for part in parts {
                fast.push(match part {
                    StringPart::Literal(text) => FastPart::Text(text.as_str().into()),
                    StringPart::Expr(slot) => FastPart::Var(var_of(slot)?),
                });
            }
            Some(FastLeaf::Interpolation(fast))
        }
        Expr::Builtin(Builtin::Ltrimstr(arg)) => Some(FastLeaf::Trim {
            suffix: false,
            var: var_of(arg)?,
        }),
        Expr::Builtin(Builtin::Rtrimstr(arg)) => Some(FastLeaf::Trim {
            suffix: true,
            var: var_of(arg)?,
        }),
        Expr::Slice {
            start,
            end,
            start_key: None,
            end_key: None,
        } => Some(FastLeaf::Slice {
            start: *start,
            end: *end,
        }),
        Expr::Builtin(Builtin::Add) => Some(FastLeaf::Fold(Fold::Add)),
        Expr::Builtin(Builtin::Reverse) => Some(FastLeaf::Fold(Fold::Reverse)),
        e if is_reverse_length(e) => Some(FastLeaf::Fold(Fold::ReverseLength)),
        Expr::Builtin(Builtin::Flatten) => Some(FastLeaf::Fold(Fold::Flatten)),
        // The machine runs jq mode only; the shipped `transpose`, `contains`, and `length` have yq
        // rules of their own.
        Expr::Builtin(Builtin::Length) if mode == EvalTag::Jq => Some(FastLeaf::Length),
        Expr::Builtin(Builtin::Transpose) if mode == EvalTag::Jq => Some(FastLeaf::Transpose),
        Expr::Builtin(Builtin::Contains(arg)) if mode == EvalTag::Jq => {
            let needle = match var_of(arg) {
                Some(i) => Needle::Var(i),
                None => {
                    let value = constant_value(mode, arg)?;
                    if !super::nests_at_most(&value, CONTAINS_FAST_DEPTH) {
                        return None;
                    }
                    Needle::Const(value)
                }
            };
            Some(FastLeaf::Contains(needle))
        }
        _ => None,
    }
}

/// How a native sort or reverse leaf runs over a value ([`LeafCode::sorts`]): `unique` of an
/// array is `path_mode::unique_of`, `reverse` of an array reverses its elements without the bridge
/// (#8364), and a closure builtin computes its keys, `[.[] | [f]]`, on `Interp::eval` (one leaf:
/// no call, no prelude builtin) and runs its helper on them ([`Insn::Hook`]'s), `unique_by`
/// keeping each group's first element; a chain ([`Compiler::chain_len`]) then runs its later
/// stages on `Interp::eval` too.
pub(super) enum SortKind {
    Unique,
    Reverse,
    By {
        keys: Expr,
        hook: Hook,
        /// `unique_by`: the first element of each group.
        firsts: bool,
    },
}

pub(super) struct SortLeaf {
    pub kind: SortKind,
    /// A chain's stages after the head, one leaf.
    pub rest: Option<Expr>,
}

/// A compiled program. It owns everything it holds and nothing in it changes while it runs (a
/// run's state is the [`super::Vm`]'s), so one compilation serves every document of a run.
pub(super) struct Code {
    pub insns: Vec<Insn>,
    pub funcs: Vec<Func>,
    pub consts: Vec<OwnedValue>,
    pub leaves: Vec<LeafCode>,
    /// The main program's function.
    pub main: u32,
    /// The functions compiled from prelude bodies, for tests that look at the program's own code.
    #[cfg(test)]
    pub prelude_funcs: Vec<u32>,
    /// The resume addresses of the fork points of `[...]`, `reduce` and `last`, in ascending
    /// order: the consumers that take every output of what they run, as the shipped evaluators' eager
    /// `repeat` does (`Vm::repeat_is_eager`).
    pub collects: Vec<usize>,
    /// Whether the code can track a path (#7977 step 8): it holds a [`Insn::PathBegin`], so its
    /// subexpressions are marked ([`Insn::SubexpBegin`]) and its fork points save the register.
    pub tracks: bool,
    /// Whether a run of the code can ask a value's identity (`jv_identical`): it tracks paths,
    /// or a leaf runs a path form on `Interp::eval`, which tracks inside the leaf. A document
    /// is promoted for code that can (#8248).
    pub identities: bool,
    /// The static chains [`Insn::ChainWalk`] resolves.
    pub chains: Vec<Chain>,
    /// Whether the program reaches a path form ([`is_path_form`]) the machine runs, in its own
    /// text or in a prelude body it runs: one that can ask a value's identity, so a run over a
    /// document materializes it (`Compiled::reads_documents`, #7977 step 9). In jq mode a path
    /// form a native leaf runs does not count: the shipped evaluator runs it over the node or the
    /// value it is handed, identities and all, as the shipped route does (#8296).
    pub paths: bool,
    /// Whether the program reaches a builtin with an effect beyond its outputs (`input`,
    /// `debug`, `stderr`, `halt`, ...: [`repeats_effect`]), in its own text or a body it compiles: a
    /// run over a document that has output nothing yet is run again over the materialized
    /// document only when it has none (#8251's review).
    pub effects: bool,
    /// The mode the code was compiled in (#7977 step 10): which per-mode helper an operator, a
    /// comparison, `setpath` or a leaf reaches (`compare_in` and the rest of the mode bridge).
    /// The compiler read the mode's control-flow rules ([`Rules`]) when it emitted the code, so
    /// the step loop never asks it.
    pub mode: EvalTag,
    /// Whether the program holds one of succinctly's extensions (#8314): a leaf that reads one runs
    /// on the shipped evaluator over a node of the document ([`LeafCode::ext`]), so a run reads its
    /// document through the index whatever its size and however much of it the run reads, and
    /// gives the document back to the shipped route where a value would stand at a position the
    /// machine does not carry (`Vm::give_back`).
    pub extensions: bool,
    /// Whether a node of the document stays a node (#7977 step 10, yq mode): the mode's shipped
    /// route reads a node otherwise than the value it materializes to (yq's tags, a node's YAML
    /// text, the wording of an error about it), so where the machine would turn a node into an
    /// owned value it gives the document back to the shipped route (`Vm::node_owned`). Every
    /// leaf is then [`LeafCode::shipped`].
    pub keeps_nodes: bool,
    /// Whether every output of `main` in jq mode is guaranteed to be an owned value on the
    /// shipped evaluator too ([`expr_always_owns`], #8643): an array/object constructor, literal,
    /// interpolation, format, comparison, or verified always-owned builtin. `eval_lenient` uses
    /// this to skip its second run even when an intermediate constructor promoted document nodes.
    pub owns_output: bool,
    /// Labels bound outside `main` (#8533): `main`'s slots `0..outer_labels` are pre-seeded with
    /// label ids `0..outer_labels` and no `Handler::Label` catches them, so a `break` to one
    /// unwinds out of `vm::run` with `Raise::Break(id)` for the bridge to map back to
    /// `Control::Break(name)`. Zero on every routed run.
    pub outer_labels: u16,
}

/// Sentinel for [`Insn::ChainWalk`]'s third operand: push the path array itself rather than
/// storing it in a slot and pushing the leaf value.
pub(super) const NO_SLOT: u16 = u16::MAX;

/// One step of a static linear path chain ([`Chain`], #8358): constant field/index navigation or
/// iteration, with optional `?`.
pub(super) enum ChainStep {
    Key { key: OwnedValue, optional: bool },
    Each { optional: bool },
}

/// A static linear path chain ([`static_chain`], #8248, #8358): constant field/index steps and
/// `.[]`/`.[]?` iterations in any order (e.g. `.users[].score`, `.a[].b[].c`, `.a[]?.b?`).
pub(super) struct Chain {
    pub steps: Vec<ChainStep>,
}

/// A name in scope at compile time, with the function that owns its slot.
#[derive(Clone)]
enum Entry<'e> {
    /// `$name`: a value in slot `.2` of function `.1`.
    Var(&'e str, u32, u16),
    /// A closure parameter: a closure in slot `.2` of function `.1`.
    Param(&'e str, u32, u16),
    /// `def name/arity`, compiled as function `.2`, closing over function `.3` (`None`: a
    /// prelude definition, which closes over nothing).
    Def(&'e str, usize, u32, Option<u32>),
    /// `label $name`: the label's id in slot `.2` of function `.1`.
    Label(&'e str, u32, u16),
}

/// Where [`Compiler::pattern`] stores a pattern's variables.
#[derive(Clone, Copy)]
enum Stores<'s, 'e> {
    /// A new slot per store, as one pattern binds.
    Own,
    /// The slots every alternative of a `?//` shares, by name ([`Compiler::bind_patterns`]);
    /// `undo` for an alternative but the last, whose stores are `STOREVN`.
    Shared {
        slots: &'s [(&'e str, u16)],
        undo: bool,
    },
}

/// What a pending function compiles.
enum Body<'e> {
    Main(&'e Expr),
    Def(&'e [Param], &'e Expr),
    Lambda(&'e Expr),
}

/// A compile step: `Err` says why the machine declines the program.
type C = Result<(), String>;

struct Compiler<'e> {
    prelude_defs: &'e Prelude,
    code: Code,
    /// Functions still to compile, with the scope each sees.
    pending: Vec<(u32, Body<'e>, Vec<Entry<'e>>)>,
    /// The program's `def`s no call has reached yet, by function, with the scope each sees: one
    /// moves to [`Self::pending`] when the first call resolves to it ([`Self::reach`]), so a
    /// `def` nothing calls is never compiled, as jq compiles only the definitions a binding
    /// references (`block_bind_referenced`). The loader leaves such bodies behind (#8313): each
    /// def of a module that depends on another carries forwarding stubs to the linked defs it
    /// names (`def g: <NUL>link:<id>::g;`), and the link run keeps only the defs some reached
    /// body names, so the stubs of a def the program never calls name nothing.
    deferred: Vec<(u32, Body<'e>, Vec<Entry<'e>>)>,
    /// The prelude definitions compiled so far, by name, arity and the loop name their nested
    /// definitions take when it is not their own (`range/3`'s `while`).
    prelude: BTreeMap<(&'e str, usize, Option<&'static str>), u32>,
    /// The function being compiled.
    cur: u32,
    scope: Vec<Entry<'e>>,
    /// Whether the code being compiled is inside a pattern of a `?//` chain but its last (#8309):
    /// jq rewrites every `STOREV` of such a pattern's block to `STOREVN`, the pattern's own
    /// stores and those of a `//`, `reduce`, `foreach` or `?//` in one of its computed keys
    /// (`gen_destructure_alt`). A closure or a `def` body is a block of its own there, which the
    /// rewrite does not reach, so [`Self::func`] clears it.
    undo: bool,
    /// The slots the current function has used so far.
    nslots: u16,
    /// `Var` nodes, by address, that are their binding's last read, with that binding's local slot.
    last: BTreeMap<usize, u16>,
    /// Nodes, by address, after which these local slots are dead.
    kills: BTreeMap<usize, Vec<u16>>,
    /// Whether last reads move ([`LastUse`]); off only in a test.
    moves: bool,
    /// The calls, by address, of a zero-argument definition from its own body, in ascending
    /// order: the candidates for [`Insn::TailJump`].
    self_calls: Vec<usize>,
    /// Whether those become [`Insn::TailJump`]s; off only in a test.
    jumps: bool,
    /// Whether a leaf may hold the generators it collects ([`blocked_in_leaf`]); off only in a
    /// test.
    wide: bool,
    /// Whether every path from the current function's entry to the code emitted next runs only
    /// instructions that keep the tail spine ([`Insn::keeps_spine`]), #8060: a call emitted while
    /// it is not crosses a stage ([`Compiler::crossing`]).
    flat: bool,
    /// Whether this pass marks subexpressions and keeps the register in fork points
    /// ([`Code::tracks`]).
    tracks: bool,
    /// Whether this pass runs no builtin as a native leaf ([`native_regex`], [`native_path`]):
    /// the program holds a path expression that can ask the identity of a value it did not
    /// navigate to ([`asks_identity`]), and a native leaf's outputs do not have jq's; or it can
    /// see jq's label numbering ([`counts_labels`]), which a native leaf does not advance. Its
    /// `|=` is then the prelude's `_modify`.
    paths: bool,
    /// Whether the program holds such a path expression ([`asks_identity`]).
    saw_paths: bool,
    /// Whether the program reaches a path form ([`is_path_form`]) the machine runs, in its own
    /// text or a body it compiles ([`Code::paths`]).
    saw_path_forms: bool,
    /// Whether the program reaches an effect ([`Code::effects`]).
    saw_effects: bool,
    /// Whether the program can see jq's label numbering ([`counts_labels`]): it then runs
    /// [`PRELUDE`]'s definitions as jq writes them, not [`MACHINE_PRELUDE`]'s spellings, whose
    /// `sub` enters no label where jq's `+=` enters one per edit (#8248).
    labels: bool,
    /// Whether the program holds a `?//` (`DESTRUCTURE_ALT`): an error or a `break` raised after
    /// one of its alternatives has output runs the next alternative again, and with it whatever
    /// follows it, so a `|=` whose update reaches one runs `_sp_modify`'s body, whose
    /// `$__lvn_` moves that rerun reads ([`Compiler::modify`]).
    alternatives: bool,
    /// Whether this pass emitted a [`Insn::PathBegin`].
    saw_tracking: bool,
    /// The control-flow rules of the program's mode (#7977 step 10), read from its
    /// `EvalSemantics` constants ([`Rules::of_mode`]).
    rules: &'static Rules,
    /// Whether the program holds one of succinctly's extensions ([`Code::extensions`], #8314).
    extensions: bool,
    /// Whether the value on top of the data stack is known, along the straight line of code just
    /// emitted, to be a value and not a node of the document (#8314): one an instruction built,
    /// or navigated from such a value. Cleared where code is reached by a jump.
    owned_top: bool,
    /// [`Self::owned_top`] after the leaf being emitted.
    leaf_top: bool,
    /// Whether a leaf that reads an extension is handed a value [`Self::owned_top`] knows is
    /// one, or reads a variable's position (#8314): a run that reaches it gives its document back
    /// every time, so the machine declines the program and it goes to the shipped route at once.
    hands_back: bool,
    /// Whether the mode's operators, generators and consumers follow rules the machine's own code
    /// for them does not ([`Rules::native_operators`], [`Rules::depth_first`]): yq's. Every
    /// call-free subtree is then one leaf the shipped evaluator runs in the mode, and of the
    /// nodes that hold a call the machine runs only those whose code is every mode's
    /// ([`Compiler::staged_leaf`]); it declines the rest.
    staged: bool,
    /// Compiling for the re-index bridge's shared-value run ([`super::compile_for_value`], #8391):
    /// no builtin compiles as a native leaf that delegates back to the shipped evaluator (which
    /// would write the shared value out as JSON with no budget), and `Expr::TrackedVar` compiles
    /// directly as an owned constant without copying shared subtrees.
    shared: bool,
    /// Enclosing labels outside `program` (#8533), pre-bound in `main`'s first slots.
    outer_labels: &'e [String],
}

/// Facts the router's single walk of `program` already gathered (#8643), so unpinned library
/// compilation does not repeat those AST walks.
#[derive(Clone, Copy)]
pub(in super::super) struct CompileHints {
    pub extensions: bool,
    pub dynamic: bool,
    pub alternatives: bool,
    pub labels: bool,
}

/// Compile `program`, or say why the machine declines it.
pub(super) fn compile<'e>(it: &Interp<'e>, program: &'e Expr) -> Result<Code, String> {
    super::note(super::super::CallMachineEvent::Compiled);
    compile_with(
        it.prelude,
        it.mode,
        program,
        true,
        true,
        true,
        false,
        &[],
        true,
        None,
    )
}

/// [`compile`] with facts the router's walk already gathered (#8643), taking `prelude` and `mode`
/// directly without building an [`Interp`] (avoids allocating `Rc<Frame::Prelude>` per compile).
pub(super) fn compile_noted<'e>(
    prelude: &'e Prelude,
    mode: EvalTag,
    program: &'e Expr,
    hints: CompileHints,
) -> Result<Code, String> {
    super::note(super::super::CallMachineEvent::Compiled);
    compile_with(
        prelude,
        mode,
        program,
        true,
        true,
        true,
        false,
        &[],
        true,
        Some(hints),
    )
}

/// Compile `program` as a bridge stage over a shared value as it is held (#7946, #8391, #8533):
/// every prelude builtin runs on the machine's own bytecode instead of delegating back to the
/// shipped evaluator, `outer_labels` are pre-bound in `main`'s first slots, and label counting is
/// off (the caller has already verified `program` does not observe jq's label numbering).
#[cfg_attr(not(feature = "std"), allow(dead_code))]
pub(super) fn compile_for_value<'e>(
    it: &Interp<'e>,
    program: &'e Expr,
    outer_labels: &'e [String],
) -> Result<Code, String> {
    compile_with(
        it.prelude,
        it.mode,
        program,
        true,
        true,
        true,
        true,
        outer_labels,
        false,
        None,
    )
}

/// [`compile`] with or without last-use moves (`moves: false`: every read a `Load`, no `Kill`),
/// tail jumps (`jumps: false`: every self tail call a `Tail::Pop` call) and collecting leaves
/// (`leaves: false`: step 1's leaf rule, every `.[]` and `range` run by the machine), for the
/// differential tests that they change no answer and no bound.
#[cfg(test)]
pub(super) fn compile_built<'e>(
    it: &Interp<'e>,
    program: &'e Expr,
    moves: bool,
    jumps: bool,
    leaves: bool,
) -> Result<Code, String> {
    compile_with(
        it.prelude,
        it.mode,
        program,
        moves,
        jumps,
        leaves,
        false,
        &[],
        true,
        None,
    )
}

#[allow(clippy::fn_params_excessive_bools, clippy::too_many_arguments)]
fn compile_with<'e>(
    prelude: &'e Prelude,
    mode: EvalTag,
    program: &'e Expr,
    moves: bool,
    jumps: bool,
    leaves: bool,
    shared: bool,
    outer_labels: &'e [String],
    count_labels: bool,
    hints: Option<CompileHints>,
) -> Result<Code, String> {
    if hints.is_none() && any_subexpr(program, &mut declined_anywhere) {
        return Err(String::from("a form the machine does not run"));
    }
    let extensions =
        hints.map_or_else(|| any_subexpr(program, &mut is_extension), |h| h.extensions);
    if extensions {
        extension_gates(mode, program)?;
    }
    // A mode whose pipes collect a stage before the next one runs (yq) runs an effect at another
    // moment than the machine's depth-first code, and its consumers that stop early drive the
    // body otherwise: such a program keeps the shipped route.
    if !Rules::of_mode(mode).depth_first() && any_subexpr(program, &mut repeats_effect) {
        return Err(String::from("an effect in a mode that collects each stage"));
    }
    // A first pass compiles as if no path were tracked, which is all a program without a path
    // form needs (#7977 step 8). One that emits a `PATH_BEGIN` compiles again with every
    // subexpression marked, since any of its code can run inside the path expression; one whose
    // own text holds a path expression that can ask the identity of a value it did not navigate
    // to ([`asks_identity`]) compiles again without native leaves (#8248). A pass that changes
    // nothing more is the last.
    let labels = count_labels && hints.map_or_else(|| counts_labels(program, mode), |h| h.labels);
    let (mut tracks, mut paths) = (false, labels);
    loop {
        let (code, saw_paths, saw_tracking) = compile_pass(
            prelude,
            mode,
            program,
            moves,
            jumps,
            leaves,
            tracks,
            paths,
            extensions,
            shared,
            labels,
            outer_labels,
            hints,
        )?;
        if (paths || !saw_paths) && (tracks || !saw_tracking) {
            // A leaf reads an extension on the shipped evaluator over a node of the document
            // (#8314), so the run reads its document through the index whatever it holds: a path
            // form the machine runs, which would have the document materialized, declines.
            if code.extensions && code.paths {
                return Err(String::from(
                    "an extension in a program whose path forms the machine runs",
                ));
            }
            return Ok(code);
        }
        tracks |= saw_tracking;
        paths |= saw_paths;
    }
}

/// Why the machine declines `program`, which holds one of succinctly's extensions (#8314), if it
/// does. A leaf that reads an extension runs on the shipped evaluator over a node of the document,
/// and where the shipped route would give the value a position the machine does not carry (a value
/// the program built, a node the shipped route holds as its value) the run gives the document back
/// to the shipped route (`Vm::give_back`), which runs it again from the start and skips the outputs
/// the machine already gave. So the machine takes only a program that run again answers the same:
/// - not in a mode that collects each stage (yq): its runs hold every output already, and its
///   extensions read yq's node metadata, which the machine leaves to the shipped route;
/// - not one with an effect a second run would repeat ([`repeats_effect`]: `input`, `debug`,
///   `stderr`, `halt`, ...);
/// - not one that can see jq's label numbering (`LabelHints::observes_label_values`), which the
///   shipped route counts otherwise than the machine;
/// - not one that reads both a path-context extension ([`path_context_name`]: `key`, `path`,
///   `parent`, `file_index`, `filename`) and a cursor-metadata one ([`cursor_metadata_name`]:
///   `line`, `column`, `document_index`, `at_offset`, `at_position`, the YAML metadata), anywhere
///   in its text, its definitions and closure arguments included. Where a stage reads the
///   first kind, the shipped route reads the second for the position its path-context walk gives
///   the value (`.[] | f(0) | (key, line)` and `(key, [line])` read `line` as `0`, as does a `line`
///   in a later stage after one that can hand on a value), and no rule narrower than the whole
///   program was found to follow it exactly.
fn extension_gates(mode: EvalTag, program: &Expr) -> C {
    if !Rules::of_mode(mode).depth_first() || !Rules::of_mode(mode).native_operators() {
        return Err(String::from(
            "an extension in a mode that collects each stage",
        ));
    }
    if any_subexpr(program, &mut repeats_effect) {
        return Err(String::from("an extension in a program with an effect"));
    }
    // The machine numbers labels as jq does, so a computed raise into one (#8271) runs right
    // here; only the shapes the shipped route answers otherwise than the machine decline.
    let mut hints = LabelHints::spelled_only();
    any_subexpr(program, &mut |e| {
        hints.note(e);
        false
    });
    if hints.observes_label_values(program) {
        return Err(String::from(
            "an extension in a program that can see jq's label numbering",
        ));
    }
    let reads = |pick: fn(&Builtin) -> Option<&'static str>| {
        any_subexpr(
            program,
            &mut |e| matches!(e, Expr::Builtin(b) if pick(b).is_some()),
        )
    };
    if reads(path_context_name) && reads(cursor_metadata_name) {
        return Err(String::from(
            "an extension that reads a node's parent beside one that reads its text",
        ));
    }
    Ok(())
}

/// Whether the shipped route hands on the outputs of the prelude builtin `b`, called with `args`,
/// at positions other than the nodes the machine's code for it hands on (#8314), so that a program
/// with an extension detaches its input ([`Compiler::detach`]): every one but those measured to
/// hand on the machine's nodes against the shipped route, with call-free arguments,
/// followed by a leaf that reads an extension both at once and after a call (`select`, `..`,
/// `recurse` and `recurse(.[]?)`, `first(f)`, `last(f)`, `limit`, `nth(n)`, `map`, `to_entries`,
/// `reverse`, `flatten`). The type filters (`objects`, `values`, ...), `first`, `last`,
/// `nth(n; f)`, `recurse(f)`, `recurse(f; cond)` and `abs` hand on a value at its node's position
/// there (`line` reads `0`), or at a root of its own.
fn detaches(b: &Builtin, args: &[&Expr]) -> bool {
    use Builtin as B;
    let kept = match b {
        B::Select(_)
        | B::Recurse
        | B::FirstStream(_)
        | B::LastStream(_)
        | B::Limit(..)
        | B::Nth(_)
        | B::Map(_)
        | B::ToEntries
        | B::Reverse
        | B::Flatten
        | B::FlattenDepth(_) => true,
        B::RecurseF(f) => matches!(&**f, Expr::Optional(inner) if matches!(**inner, Expr::Iterate)),
        _ => false,
    };
    !kept
        || args
            .iter()
            .any(|arg| any_subexpr(arg, &mut needs_the_machine))
}

/// Whether the shipped route hands on the outputs of the call-free leaf `e` as the nodes it reads,
/// as the shipped evaluator over a node answers them, in a pipe after a call too (#8314): navigation,
/// a slice, `select` and the shapes measured against the shipped route (`if`, `try`, `?`,
/// a comma, a `label`, an index by a computed key, `first(f)`, `last(f)`, `limit`). After one that is not (`//`, an `as`, a type
/// filter, `first`, a sort builtin), a program with an extension detaches what it answers.
fn leaf_keeps_nodes(e: &Expr) -> bool {
    use Builtin as B;
    match e {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Iterate
        | Expr::Slice { .. }
        | Expr::Literal(_) => true,
        Expr::Paren(inner)
        | Expr::Optional(inner)
        | Expr::Label { body: inner, .. }
        | Expr::FirstExpr(inner)
        | Expr::LastExpr(inner)
        | Expr::Limit { expr: inner, .. } => leaf_keeps_nodes(inner),
        Expr::Pipe(stages) => stages.iter().all(leaf_keeps_nodes),
        Expr::Comma(items) => items.iter().all(leaf_keeps_nodes),
        Expr::IndexExpr { target, .. } => leaf_keeps_nodes(target),
        Expr::If {
            then_branch,
            else_branch,
            ..
        } => leaf_keeps_nodes(then_branch) && leaf_keeps_nodes(else_branch),
        Expr::Try { expr, catch } => {
            leaf_keeps_nodes(expr) && catch.as_deref().map_or(true, leaf_keeps_nodes)
        }
        Expr::Builtin(B::Select(_) | B::Recurse) => true,
        Expr::Builtin(B::RecurseF(f)) => {
            matches!(&**f, Expr::Optional(inner) if matches!(**inner, Expr::Iterate))
        }
        // What it builds is a value, which a following leaf reads as one.
        e => leaf_outputs_values(e, false),
    }
}

/// Whether the leaf `e` answers values and not nodes of the document, judged by its form, given
/// whether its input is known to be a value (`into`), for [`Compiler::owned_top`] (#8314): a
/// constructor, a literal, an operator or a builtin that computes does, navigation answers what its
/// input is (a value's member is a value), and anything else may answer a node.
fn leaf_outputs_values(e: &Expr, into: bool) -> bool {
    use Builtin as B;
    match e {
        Expr::Paren(inner) | Expr::Optional(inner) => leaf_outputs_values(inner, into),
        Expr::Pipe(stages) => stages
            .iter()
            .fold(into, |into, stage| leaf_outputs_values(stage, into)),
        Expr::Identity | Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => into,
        Expr::Slice { .. }
        | Expr::Array(_)
        | Expr::Object(_)
        | Expr::Literal(_)
        | Expr::StringInterpolation(_)
        | Expr::Arithmetic { .. }
        | Expr::Compare { .. }
        | Expr::And(..)
        | Expr::Or(..)
        | Expr::Not
        | Expr::Negate(_)
        | Expr::Format(_) => true,
        Expr::Builtin(
            B::Length | B::Type | B::ToJson | B::ToString | B::Keys | B::KeysUnsorted | B::Add,
        ) => true,
        Expr::Builtin(
            B::Select(_)
            | B::Nulls
            | B::Booleans
            | B::Numbers
            | B::Strings
            | B::Arrays
            | B::Objects
            | B::Iterables
            | B::Scalars
            | B::Values,
        ) => into,
        _ => false,
    }
}

/// Whether the leaf `e` can read where `$name`'s value stands (#8314): `$name` appears other than
/// as a value an operator, a constructor, an interpolation, an index or a position builtin's
/// argument consumes, where only the value counts (`$n + 1`, `[$x]`, `"\($x)"`, `.[$k]`,
/// `parent($n)`). Anywhere else (`$x | key`, `$x.a | path`, `if c then $x else . end | line`)
/// the value goes on to be the input of what follows, whose `key` or `path` the shipped route
/// answers by the position it gives the variable.
fn var_reads_position(e: &Expr, name: &str) -> bool {
    let is_var = |e: &Expr| matches!(e, Expr::Var(v) if v == name);
    let mut all = 0usize;
    let mut values = 0usize;
    any_subexpr(e, &mut |n| {
        all += usize::from(is_var(n));
        values += match n {
            Expr::Array(inner) => match &**inner {
                Expr::Comma(items) => items.iter().filter(|i| is_var(i)).count(),
                inner => usize::from(is_var(inner)),
            },
            Expr::Arithmetic { left, right, .. } | Expr::Compare { left, right, .. } => {
                usize::from(is_var(left)) + usize::from(is_var(right))
            }
            Expr::Object(entries) => entries
                .iter()
                .map(|entry| {
                    usize::from(is_var(&entry.value))
                        + usize::from(matches!(&entry.key, ObjectKey::Expr(k) if is_var(k)))
                })
                .sum(),
            Expr::StringInterpolation(parts) => parts
                .iter()
                .filter(|part| matches!(part, StringPart::Expr(p) if is_var(p)))
                .count(),
            Expr::IndexExpr { key, .. } => usize::from(is_var(key)),
            Expr::Builtin(Builtin::ParentN(n) | Builtin::AtOffset(n)) => usize::from(is_var(n)),
            Expr::Builtin(Builtin::AtPosition(line, column)) => {
                usize::from(is_var(line)) + usize::from(is_var(column))
            }
            _ => 0,
        };
        false
    });
    all > values
}

/// Whether every output of `e` in jq mode is guaranteed to be an owned (never borrowed) value on
/// the shipped evaluator too (#8643): an array/object constructor, literal, string interpolation,
/// format, comparison, or verified always-owned builtin (`length`, `type`, `tostring`, `tojson`,
/// `keys`, `keys_unsorted`, `utf8bytelength`).
///
/// Shadowed builtins are parsed as `Expr::FuncCall` (with `builtin_fallback`), never bare
/// `Expr::Builtin`, so a user `def length: .;` returns `false` here.
fn expr_always_owns(e: &Expr) -> bool {
    match e {
        Expr::Paren(inner) | Expr::Optional(inner) => expr_always_owns(inner),
        Expr::FuncDef { then, .. } => expr_always_owns(then),
        Expr::As { body, .. } | Expr::AsPattern { body, .. } | Expr::Label { body, .. } => {
            expr_always_owns(body)
        }
        Expr::Pipe(stages) => stages.last().is_some_and(expr_always_owns),
        Expr::Comma(items) => !items.is_empty() && items.iter().all(expr_always_owns),
        Expr::If {
            then_branch,
            else_branch,
            ..
        } => expr_always_owns(then_branch) && expr_always_owns(else_branch),
        Expr::Try { expr, catch } => {
            expr_always_owns(expr) && catch.as_deref().map_or(true, expr_always_owns)
        }
        Expr::Array(_)
        | Expr::Object(_)
        | Expr::Literal(_)
        | Expr::StringInterpolation(_)
        | Expr::Format(_)
        | Expr::Compare { .. } => true,
        Expr::Builtin(
            Builtin::Length
            | Builtin::Type
            | Builtin::ToString
            | Builtin::ToJson
            | Builtin::Keys
            | Builtin::KeysUnsorted
            | Builtin::Utf8ByteLength,
        ) => true,
        _ => false,
    }
}

/// One pass of [`compile_moving`]: the code, whether it reaches a path form, and whether it
/// emitted a [`Insn::PathBegin`].
#[allow(clippy::fn_params_excessive_bools, clippy::too_many_arguments)]
fn compile_pass<'e>(
    prelude_defs: &'e Prelude,
    mode: EvalTag,
    program: &'e Expr,
    moves: bool,
    jumps: bool,
    leaves: bool,
    tracks: bool,
    paths: bool,
    extensions: bool,
    shared: bool,
    labels: bool,
    outer_labels: &'e [String],
    hints: Option<CompileHints>,
) -> Result<(Code, bool, bool), String> {
    let outer_label_count =
        u16::try_from(outer_labels.len()).map_err(|_| String::from("too many labels"))?;
    let rules = Rules::of_mode(mode);
    let staged = !rules.native_operators() || !rules.depth_first();
    let mut c = Compiler {
        prelude_defs,
        code: Code {
            insns: Vec::with_capacity(32),
            funcs: Vec::with_capacity(4),
            consts: Vec::new(),
            leaves: Vec::new(),
            main: 0,
            #[cfg(test)]
            prelude_funcs: Vec::new(),
            collects: Vec::new(),
            tracks,
            identities: tracks,
            chains: Vec::new(),
            paths: false,
            effects: false,
            mode,
            extensions,
            keeps_nodes: staged,
            owns_output: mode == EvalTag::Jq && expr_always_owns(program),
            outer_labels: outer_label_count,
        },
        pending: Vec::new(),
        deferred: Vec::new(),
        prelude: BTreeMap::new(),
        cur: 0,
        scope: Vec::new(),
        undo: false,
        nslots: 0,
        last: BTreeMap::new(),
        kills: BTreeMap::new(),
        moves,
        self_calls: Vec::new(),
        jumps,
        wide: leaves,
        flat: true,
        tracks,
        paths,
        saw_paths: hints.is_some_and(|h| h.dynamic),
        saw_path_forms: false,
        saw_effects: false,
        labels,
        alternatives: hints.map_or_else(
            || {
                any_subexpr(program, &mut |e| {
                    matches!(
                        e,
                        Expr::AsPattern { patterns, .. }
                            | Expr::Reduce { patterns, .. }
                            | Expr::Foreach { patterns, .. }
                            if patterns.len() > 1
                    )
                })
            },
            |h| h.alternatives,
        ),
        saw_tracking: false,
        rules,
        extensions,
        owned_top: false,
        leaf_top: false,
        hands_back: false,
        staged,
        shared,
        outer_labels,
    };
    let main = c.new_func("", 0, 0, Vec::new());
    c.pending.push((main, Body::Main(program), Vec::new()));
    let hints_given = hints.is_some();
    while let Some((f, body, scope)) = c.pending.pop() {
        c.func(f, body, scope, hints_given)?;
    }
    if c.code.funcs.len() >= 1 << super::ENTRY_BITS {
        // A frame names its loop's entry in that many bits.
        return Err(String::from("too many functions"));
    }
    if c.code.insns.len() >= u32::MAX as usize {
        // A frame holds its return address in a `u32`.
        return Err(String::from("too many instructions"));
    }
    c.mark_tails();
    c.code.main = main;
    if c.extensions && c.hands_back {
        return Err(String::from(
            "an extension read over a value the program built, or a variable's position",
        ));
    }
    c.code.paths = c.saw_path_forms;
    c.code.effects = c.saw_effects;
    c.code.identities |= c
        .code
        .leaves
        .iter()
        .any(|leaf| !leaf.native && !leaf.single && any_subexpr(&leaf.expr, &mut is_path_form));
    Ok((c.code, c.saw_paths, c.saw_tracking))
}

/// What the machine declines anywhere in a program, prelude bodies included: what the path-mode
/// interpreter declines (`declined_construct`: the shipped evaluator's own rewrites), but for
/// succinctly's extensions (#8314), which a leaf runs on the shipped evaluator over a node of the
/// document ([`LeafCode::ext`]). Since #7977 step 8 it runs every other form the interpreter runs.
fn declined_anywhere(e: &Expr) -> bool {
    matches!(declined_construct(e), Some(Declined::ShippedOnly))
}

/// Whether `e` is one of succinctly's extensions (#8314): a builtin that reads where a node stands
/// in its document (`key`, `parent`, bare `path`, `line`, `at_offset`, ...), which the shipped
/// route answers from the node's cursor, or from the position it gives a value otherwise.
pub(super) fn is_extension(e: &Expr) -> bool {
    matches!(declined_construct(e), Some(Declined::Extension(_)))
}

/// An assignment: `=`, `|=`, an arithmetic update-assignment or `//=`.
fn is_assignment(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Assign { .. }
            | Expr::Update { .. }
            | Expr::CompoundAssign { .. }
            | Expr::AlternativeAssign { .. }
    )
}

/// Whether `e` holds an assignment.
fn writes(e: &Expr) -> bool {
    any_subexpr(e, &mut is_assignment)
}

/// Whether the operands of `e` are in the same block as `e` in jq's own parse (#8309): what
/// `gen_destructure_alt` rewrites (the `STOREV`s of a pattern's block, its computed keys among
/// them) reaches a `//`, `reduce` or `foreach` under these and not under an operand of an
/// operator (`gen_binop` makes a closure of each, a string interpolation's parts included), a
/// call's argument (`limit`, `first`, `last`, `error(msg)`, a `def`'s own call) or the path of an
/// assignment.
fn stores_in_block(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Identity
            | Expr::Paren(_)
            | Expr::Pipe(_)
            | Expr::Comma(_)
            | Expr::Array(_)
            | Expr::Object(_)
            | Expr::And(..)
            | Expr::Or(..)
            | Expr::Alternative(..)
            | Expr::If { .. }
            | Expr::Try { .. }
            | Expr::Optional(_)
            | Expr::IndexExpr { .. }
            | Expr::SliceExpr { .. }
            | Expr::Negate(_)
            | Expr::Reduce { .. }
            | Expr::Foreach { .. }
            | Expr::AsPattern { .. }
            | Expr::As { .. }
            | Expr::Label { .. }
            // The text after a `def` is in the block, its body is not; `+=` and `//=` keep their
            // value in the block (`gen_update` stores it inline), their path is a closure.
            | Expr::FuncDef { .. }
            | Expr::CompoundAssign { .. }
            | Expr::AlternativeAssign { .. }
    )
}

/// Whether `e` is a node whose store jq rewrites to `STOREVN` in a pattern but the last of a
/// `?//` chain (#8309): no leaf holds one there.
fn stores_as_storevn(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Alternative(..) | Expr::Reduce { .. } | Expr::Foreach { .. }
    )
}

/// What a leaf may hold, besides a call and the control the machine runs itself
/// ([`blocks_leaf`]).
#[derive(Clone, Copy)]
struct Rule {
    /// Step 3's rule: a leaf holds the generators it collects ([`blocked_in_leaf`]); `false` is
    /// step 1's, which a test compares.
    wide: bool,
    /// The code tracks paths ([`Code::tracks`]), so a leaf may run while the register tracks
    /// one, and then holds no assignment: `Interp` runs an assignment inside a path expression
    /// from the prelude's `_modify` and `_assign`, through its own calls, which a routed program
    /// never reaches (#7977 step 8). The machine runs those bodies itself.
    tracks: bool,
    /// The code is inside a pattern but the last of a `?//` chain ([`Compiler::undo`], #8309),
    /// where jq's `STOREVN`s change what a `//`, `reduce` or `foreach` answers, so the machine
    /// runs each itself and none is in a leaf.
    undo: bool,
    /// Compiling for [`compile_for_value`] (#8391): `Expr::TrackedVar` is kept out of `Interp`
    /// leaves so it compiles to [`Insn::Const`] without promoting identities.
    shared: bool,
    /// Static-chain compound arithmetic and alternative updates (`+=`, `-=`, `*=`, `/=`, `%=`,
    /// `//=`) compile inline via [`Insn::ChainWalk`] instead of entering `Interp` leaves (#8572).
    inline_compound: bool,
}

/// The path forms (#7977 step 8): `path(f)` and the builtins jq defines over it (`paths`,
/// `leaf_paths`, `del`, `pick`, `tostream`), `getpath`, and the assignments, whose bodies are
/// `path(f)` folds. A leaf holding one asks the identities of the values it tracks
/// ([`Code::identities`]).
/// The builtins whose run has an effect a run of the program again would repeat: reading the
/// input queue, writing to stderr, ending the process, running another program, and `shuffle`'s
/// state ([`Code::effects`]). Wider than [`is_effect`], which a leaf's timing alone decides.
fn repeats_effect(e: &Expr) -> bool {
    use Builtin as B;
    matches!(
        e,
        Expr::Builtin(
            B::Input
                | B::Inputs
                | B::InputLineNumber
                | B::Debug
                | B::DebugMsg(_)
                | B::Stderr
                | B::Halt
                | B::HaltError
                | B::HaltErrorCode(_)
                | B::System(..)
                | B::EvalExpr(..)
                | B::Load(..)
                | B::ModuleMeta
                | B::Shuffle
        )
    )
}

fn is_path_form(e: &Expr) -> bool {
    use Builtin as B;
    match e {
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. } => true,
        Expr::Builtin(b) => matches!(
            b,
            B::Path(_)
                | B::Paths
                | B::PathsFilter(_)
                | B::LeafPaths
                | B::Del(_)
                | B::Pick(_)
                | B::ToStream
                | B::GetPath(_)
        ),
        _ => false,
    }
}

/// Whether `program` can see jq's label numbering (#8248): it holds a `label` of its own, or can
/// tell jq's label values from the shipped evaluator's otherwise (`LabelHints`, #7719). jq numbers
/// every label instance from one counter, the labels its own definitions enter (`first`,
/// `limit`, `_modify`) included, so a `try (break $f) catch .` after a `map_values` reads how
/// many paths `_modify` folded over. A native leaf runs the existing evaluator's code, which
/// enters no label, so such a program runs none: it compiles as one whose path targets ask an
/// identity ([`Compiler::paths`]). The machine's own code enters each label jq's does, the in-place
/// `|=` included ([`Compiler::modify`]).
fn counts_labels(program: &Expr, mode: EvalTag) -> bool {
    let mut hints = LabelHints::in_mode(mode);
    any_subexpr(program, &mut |e| {
        hints.note(e);
        false
    });
    hints.label || hints.observes_label_values(program)
}

/// Whether `e` is a path expression that can ask the identity (`jv_identical`) of a value it did
/// not navigate to (#8248): a path target that is not static (`is_dynamic_path_target`). jq asks
/// a value's identity only while it tracks a path, at `INDEX`/`EACH`, `getpath` and `PATH_END`,
/// and a static target only navigates: each value it asks about is the one the register stored
/// when it navigated there, from the expression's own input, whatever made that input. So a
/// program whose own path targets are all static never asks about a value a native leaf built,
/// and the machine may run its builtins natively ([`Compiler::paths`]), their outputs given
/// identities of their own in code that tracks ([`super::Vm::native_leaf`]). The prelude's own
/// path expressions are static, or take their target from the call (`path`, `del`, `pick` and
/// the assignments), which this judges in the program's text; `paths(f)`'s `f` is a `select`
/// condition, a subexpression, which tracks nothing.
fn asks_identity(e: &Expr) -> bool {
    is_dynamic_path_target(e)
}

/// What a leaf may not hold: a call (jq-defined builtins included), the control the machine runs
/// itself, the input builtins, which it runs itself too (#7977 step 7: a leaf runs to its end
/// before its first output is used, so a read in one would take a document before the consumer of
/// an earlier output had run), or (unless collected, [`blocked_in_leaf`]) `.[]` and `range`.
fn blocks_leaf(e: &Expr, tracks: bool) -> bool {
    match e {
        Expr::FuncCall { .. }
        | Expr::FuncDef { .. }
        | Expr::Iterate
        | Expr::Range { .. }
        | Expr::Label { .. }
        | Expr::Break(_)
        | Expr::Limit { .. }
        | Expr::FirstExpr(_)
        | Expr::NthExpr { .. }
        | Expr::Until { .. }
        | Expr::While { .. }
        | Expr::Repeat(_)
        | Expr::RecursiveDescent => true,
        Expr::Var(name) => name.starts_with(LOADVN),
        Expr::Builtin(Builtin::Input | Builtin::Inputs | Builtin::InputLineNumber) => true,
        // In a leaf, an assignment `Interp` would run while the register tracks a path: in code
        // that can track one, or under a path expression of the leaf's own (#7977 step 8).
        e if is_assignment(e) => tracks || assigned_path(e).is_some_and(writes),
        Expr::Builtin(Builtin::Path(f)) => writes(f),
        Expr::Builtin(b) => prelude_call(b).is_some(),
        other => declined_anywhere(other),
    }
}

/// `map(f)` as jq defines it, `[.[] | f]` (#8352).
fn map_as_collect(f: &Expr) -> Expr {
    Expr::array(Expr::pipe(alloc::vec![Expr::Iterate, f.clone()]))
}

/// Lower a lazy-chain expression (`map(f)`, `select(f)`, `first`, `last`) into an equivalent
/// `Interp::eval`-runnable expression for the owned-value path (#8377, #8408), keeping
/// [`LeafCode::expr`] unlowered so `doc_leaf` over a document node stays on the shipped
/// evaluator's `LazySeq` fast paths.
fn lower_for_owned(e: &Expr) -> Expr {
    match e {
        Expr::Paren(inner) => Expr::Paren(Box::new(lower_for_owned(inner))),
        Expr::Pipe(stages) => Expr::Pipe(stages.iter().map(lower_for_owned).collect()),
        Expr::Array(inner) => Expr::Array(Box::new(lower_for_owned(inner))),
        Expr::Builtin(Builtin::Map(f)) => map_as_collect(&lower_for_owned(f)),
        Expr::Builtin(Builtin::Select(f)) => Expr::If {
            cond: Box::new(lower_for_owned(f)),
            then_branch: Box::new(Expr::Identity),
            else_branch: Box::new(Expr::Builtin(Builtin::Empty)),
        },
        Expr::Builtin(Builtin::First) => Expr::Index { idx: 0, key: None },
        Expr::Builtin(Builtin::Last) => Expr::Index { idx: -1, key: None },
        other => other.clone(),
    }
}

/// The path expression of an assignment.
fn assigned_path(e: &Expr) -> Option<&Expr> {
    match e {
        Expr::Assign { path, .. }
        | Expr::Update { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::AlternativeAssign { path, .. } => Some(path),
        _ => None,
    }
}

/// The regex builtins (#7977 step 7): jq definitions in the prelude, over `_match_impl`.
fn is_regex(b: &Builtin) -> bool {
    use Builtin as B;
    matches!(
        b,
        B::Test(_)
            | B::TestFlags(..)
            | B::Match(_)
            | B::MatchFlags(..)
            | B::Capture(_)
            | B::CaptureFlags(..)
            | B::Scan(_)
            | B::ScanFlags(..)
            | B::Splits(_)
            | B::SplitsFlags(..)
            | B::SplitRegex(..)
            | B::Sub(..)
            | B::SubFlags(..)
            | B::Gsub(..)
            | B::GsubFlags(..)
    )
}

/// Whether the regex builtin `b` runs as one native leaf, on the existing evaluator's own
/// implementation, as the shipped route runs it (#7977 step 7): when no argument holds
/// what only the machine can run ([`needs_the_machine`]). Such a builtin answers what jq's
/// definition answers, with every output computed before the first is used, as jq's
/// `_match_impl` computes every match first and its `sub` collects each match's replacements;
/// its jq definition, which the machine runs otherwise, costs a fold over the matches in machine
/// code where the existing evaluator's is native.
fn native_regex(b: &Builtin) -> bool {
    is_regex(b)
        && builtin_args(b)
            .into_iter()
            .all(|arg| !any_subexpr(arg, &mut needs_the_machine))
}

/// Whether `e` answers at most once on any input, judged by its form alone (#8248): no
/// generator, and only builtins that answer once of arguments that do. Anything it does not know
/// counts as more, so `walk(f)` with such an `f` is a generator ([`path_builtin`]), a native leaf
/// only where every output is taken: a leaf runs to its end, and `first(walk(., range(1e9)))`
/// stops jq's after one.
fn at_most_once(e: &Expr) -> bool {
    use Builtin as B;
    match e {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::Literal(_)
        | Expr::Var(_)
        | Expr::Not
        | Expr::Array(_) => true,
        Expr::Paren(inner) | Expr::Optional(inner) | Expr::Negate(inner) => at_most_once(inner),
        Expr::Pipe(stages) => stages.iter().all(at_most_once),
        Expr::Arithmetic { left, right, .. } | Expr::Compare { left, right, .. } => {
            at_most_once(left) && at_most_once(right)
        }
        Expr::And(a, b) | Expr::Or(a, b) | Expr::Alternative(a, b) => {
            at_most_once(a) && at_most_once(b)
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => at_most_once(cond) && at_most_once(then_branch) && at_most_once(else_branch),
        Expr::Builtin(B::Map(_)) => true,
        Expr::Builtin(b) => {
            matches!(
                b,
                B::Type
                    | B::Length
                    | B::Utf8ByteLength
                    | B::Keys
                    | B::KeysUnsorted
                    | B::Has(_)
                    | B::Select(_)
                    | B::Empty
                    | B::First
                    | B::Last
                    | B::MapValues(_)
                    | B::Add
                    | B::AsciiDowncase
                    | B::AsciiUpcase
                    | B::Ltrimstr(_)
                    | B::Rtrimstr(_)
                    | B::Startswith(_)
                    | B::Endswith(_)
                    | B::Split(_)
                    | B::Join(_)
                    | B::Contains(_)
                    | B::Reverse
                    | B::Sort
                    | B::Unique
                    | B::ToEntries
                    | B::FromEntries
                    | B::WithEntries(_)
                    | B::ToString
                    | B::ToNumber
                    | B::ToJson
                    | B::FromJson
                    | B::Explode
                    | B::Implode
                    | B::Floor
                    | B::Sqrt
                    | B::Abs
                    | B::Del(_)
                    | B::Pick(_)
                    | B::IsNan
                    | B::IsInfinite
                    | B::IsNormal
            ) && builtin_args(b).into_iter().all(at_most_once)
        }
        _ => false,
    }
}

/// What a regex or path builtin's argument may not hold for the builtin to run as one native
/// leaf ([`native_regex`], [`native_path`]), the one definition for both: a call (the existing
/// evaluator runs the leaf alone, where no `def` of the program is in scope), a `break` (to a
/// label outside it) or a `label`, a variable read as `LOADVN`, a form the machine declines, a
/// side effect ([`is_effect`]) or a read of the input queue, whose order against the consumer's
/// the machine keeps (a leaf runs to its end before its first output is used), and a path target
/// that is not static, which only `path(f)`'s register answers (#8248), or a `?//` chain whose
/// keys read its own variables, which only the machine's slots answer as jq does (#8213). A
/// prelude builtin or a generator is no reason: the existing evaluator runs them as it runs them
/// with the switch off.
fn needs_the_machine(e: &Expr) -> bool {
    match e {
        Expr::FuncCall { .. } | Expr::FuncDef { .. } | Expr::Break(_) | Expr::Label { .. } => true,
        Expr::Var(name) => name.starts_with(LOADVN),
        Expr::Builtin(Builtin::Input | Builtin::Inputs | Builtin::InputLineNumber) => true,
        _ => {
            declined_anywhere(e)
                || is_effect(e)
                || is_dynamic_path_target(e)
                || super::needs_alternation_slots(e)
        }
    }
}

/// Whether `e` can exit a `reduce` before its source finishes (`break`, `error`, `halt*`, or a
/// call whose body may do so) (#8533): a `reduce` whose patterns or update can exit early must
/// stream its source rather than running `collects_native(source)` eagerly to completion.
fn exits_early(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Break(_)
            | Expr::Error(_)
            | Expr::FuncCall { .. }
            | Expr::Builtin(Builtin::Halt | Builtin::HaltError | Builtin::HaltErrorCode(_))
    )
}

/// Whether `p` holds a computed key that can exit a `reduce` early ([`exits_early`], #8533).
fn pattern_exits_early(p: &Pattern) -> bool {
    match p {
        Pattern::Var(_) => false,
        Pattern::Array(items) => items.iter().any(pattern_exits_early),
        Pattern::Object(entries) => entries.iter().any(|entry| {
            matches!(&entry.key, ObjectKey::Expr(k) if any_subexpr(k, &mut exits_early))
                || pattern_exits_early(&entry.pattern)
        }),
    }
}

/// Whether `inner`, the operand of a `[...]`, is a builtin that runs as one native leaf
/// ([`native_regex`], [`native_path`] with its generators), so that `[splits(",")]` and
/// `[paths]` are collected by the existing evaluator.
fn collects_native(inner: &Expr) -> bool {
    match inner {
        Expr::Paren(inner) => collects_native(inner),
        Expr::Builtin(b) => native_regex(b) || native_path(b, true) || native_sort(b, true),
        _ => false,
    }
}

/// Whether the sort builtin `b` (#8311) runs as one native leaf, on the existing evaluator's own
/// implementation, as the shipped route runs it: `unique` always, and `sort_by`,
/// `group_by`, `unique_by`, `min_by`, `max_by`, `indices`, `index` and `rindex` when their argument
/// holds nothing only the machine runs ([`needs_the_machine`]). The first five collect their
/// closure (jq's `map([f])`), so each answers once or raises, every key computed first. The last
/// three take a `$` argument, one run of the builtin per output of it, so they do only where the
/// argument answers at most once by its form ([`at_most_once`]) or every output is taken
/// (`collected`), as a leaf runs to its end before its first output is used. Otherwise the prelude
/// body runs, its C function an [`Insn::Hook`] over the key array the machine computed.
fn native_sort(b: &Builtin, collected: bool) -> bool {
    use Builtin as B;
    let free = |arg: &Expr| !any_subexpr(arg, &mut needs_the_machine);
    match b {
        B::Unique => true,
        B::SortBy(f) | B::GroupBy(f) | B::UniqueBy(f) | B::MinBy(f) | B::MaxBy(f) => free(f),
        B::Indices(i) | B::Index(i) | B::Rindex(i) => (collected || at_most_once(i)) && free(i),
        _ => false,
    }
}

/// Whether the builtin `b` that jq defines as a `reduce` over its input runs as one native leaf, on
/// the existing evaluator's own implementation, as the shipped route runs it (#8336): `add`,
/// `join`, `flatten` and `reverse`. The machine otherwise compiles the prelude's body, which cost
/// 5x the native `add` on an array of numbers, 2.6x `flatten`, 1.5x `reverse`, and made `join`
/// quadratic (its fold copies the growing string at each element: 148x the native `join` on
/// 300,000 numbers). Each answers once or raises, so a leaf running to its end loses nothing; the
/// separator of `join` and the depth of `flatten` are an argument that holds nothing only the
/// machine runs ([`needs_the_machine`]) and answers at most once by its form ([`at_most_once`]);
/// any other argument is bound to a variable first (`%arg`), so each of its outputs is one run of
/// the leaf, and a consumer that stops early stops the runs, not one leaf.
fn native_fold(b: &Builtin) -> bool {
    use Builtin as B;
    let once = |arg: &Expr| at_most_once(arg) && !any_subexpr(arg, &mut needs_the_machine);
    match b {
        B::Add | B::Reverse | B::Flatten | B::Transpose => true,
        B::Join(arg) | B::FlattenDepth(arg) => once(arg),
        _ => false,
    }
}

/// How the native leaf `e` runs over a value when it is a sort builtin alone or a sort/reverse
/// chain ([`SortLeaf`]): `unique`, `reverse` in a chain (#8364), or a closure builtin whose keys
/// are one leaf under `rule`, with the chain's later stages one leaf too.
fn sort_leaf(e: &Expr, rule: Rule) -> Option<SortLeaf> {
    use Builtin as B;
    let (f, hook, firsts) = match e {
        Expr::Builtin(B::Unique) => {
            return Some(SortLeaf {
                kind: SortKind::Unique,
                rest: None,
            })
        }
        // A sort or reverse chain: the head, then its later stages when they are one leaf.
        Expr::Pipe(stages) => {
            let (head, rest) = stages.split_first()?;
            let rest = Expr::pipe(rest.to_vec());
            if !is_leaf(&rest, rule) {
                return None;
            }
            let kind = match head {
                Expr::Builtin(B::Reverse) => SortKind::Reverse,
                other => sort_leaf(other, rule)?.kind,
            };
            return Some(SortLeaf {
                kind,
                rest: Some(rest),
            });
        }
        Expr::Builtin(B::SortBy(f)) => (f, Hook::SortBy, false),
        Expr::Builtin(B::GroupBy(f)) => (f, Hook::GroupBy, false),
        Expr::Builtin(B::UniqueBy(f)) => (f, Hook::GroupBy, true),
        Expr::Builtin(B::MinBy(f)) => (f, Hook::MinBy, false),
        Expr::Builtin(B::MaxBy(f)) => (f, Hook::MaxBy, false),
        _ => return None,
    };
    let keys = keys_of(f);
    is_leaf(&keys, rule).then_some(SortLeaf {
        kind: SortKind::By { keys, hook, firsts },
        rest: None,
    })
}

/// `map([f])` as jq defines `map` (`[.[] | f]`), the keys jq's `sort_by(f)` and `group_by(f)` hand
/// their C helpers (#8311).
fn keys_of(f: &Expr) -> Expr {
    Expr::Array(Box::new(Expr::pipe(alloc::vec![
        Expr::Iterate,
        Expr::Array(Box::new(f.clone())),
    ])))
}

/// Whether `e`, a native leaf's expression, runs over a node on a run over a document (#8296):
/// a path builtin that builds its outputs from its input (`walk`, `tostream`, `pick`,
/// `map_values` and the `*_entries`), alone or collected, or a `reduce` over a path generator.
/// The shipped evaluator over the node is the work the shipped route does, where the
/// value promoted for the bridge was written out and indexed again (12-35% of `walk`'s and
/// `[tostream]`'s run). A path generator alone and `del` keep the materialized document and the
/// bridge: there the owned evaluator over the reindexed copy beat the shipped one over the
/// document, and the machine's run was the faster one.
fn over_node(e: &Expr) -> bool {
    use Builtin as B;
    match e {
        Expr::Paren(inner) => over_node(inner),
        // `[paths]` and `[leaf_paths]` (#8358, #8363): the shipped evaluator over the node runs
        // `collect_paths_generic` directly over the cursor without materializing the document root
        // or writing it out through the reindex bridge. Bare `paths`/`leaf_paths` stay off
        // `over_node` so they stream via `DocPathWalk` (`LeafCode::walks`).
        Expr::Array(inner) => {
            matches!(strip(inner), Expr::Builtin(B::Paths | B::LeafPaths)) || over_node(inner)
        }
        // A sort or reverse chain ([`Compiler::chain_len`]): the shipped evaluator over the node
        // runs it whole, the stages after the head over its cursors, as the shipped route does.
        Expr::Pipe(stages) => stages.first().is_some_and(over_node),
        Expr::Reduce { input, .. } => matches!(
            strip(input),
            Expr::Builtin(B::Paths | B::PathsFilter(_) | B::LeafPaths)
        ),
        Expr::Builtin(b) => matches!(
            b,
            B::Walk(_)
                | B::ToStream
                | B::Pick(_)
                | B::MapValues(_)
                | B::ToEntries
                | B::FromEntries
                | B::WithEntries(_)
                // The sort builtins (#8311), which build from their input's elements, and
                // `indices`, `index` and `rindex`, which read it.
                | B::SortBy(_)
                | B::GroupBy(_)
                | B::Unique
                | B::UniqueBy(_)
                | B::MinBy(_)
                | B::MaxBy(_)
                | B::Indices(_)
                | B::Index(_)
                | B::Rindex(_)
                // `add` and `reverse` (#8336), which the shipped evaluator runs from the node's
                // cursor: `add` folds element by element (no vector of the array, and no owned
                // copy of it first: 31 MB for 3,000,000 numbers, where the copy took 336 MB),
                // and `reverse` builds its answer without the copy (about 20% less peak memory
                // and 35% fewer instructions). `flatten` and `join` measured no better there.
                | B::Add
                | B::Reverse
                // `transpose` (#8355): the shipped evaluator decodes the node once and transposes
                // it, where a node promoted for the leaf was materialized into the run's document.
                | B::Transpose
        ),
        _ => false,
    }
}

/// `e` without the parentheses around it.
fn strip(e: &Expr) -> &Expr {
    match e {
        Expr::Paren(inner) => strip(inner),
        other => other,
    }
}

/// The path builtins jq defines over `path(f)`, `_modify` and `to_entries` (#8248), which the
/// machine otherwise runs as their prelude bodies, a fold of interpreted steps per element where
/// the existing evaluator has native code: `Some(true)` for a generator, which can answer once
/// per node of its input, or (`walk`) as often as its closure does on the input's root.
fn path_builtin(b: &Builtin) -> Option<bool> {
    use Builtin as B;
    match b {
        B::Walk(f) => Some(!at_most_once(f)),
        B::MapValues(_)
        | B::ToEntries
        | B::FromEntries
        | B::WithEntries(_)
        | B::Pick(_)
        | B::Del(_) => Some(false),
        B::Paths | B::PathsFilter(_) | B::LeafPaths | B::ToStream => Some(true),
        _ => None,
    }
}

/// Whether the path builtin `b` ([`path_builtin`]) runs as one native leaf, on the existing
/// evaluator's own implementation, as the shipped route runs it in a program whose
/// path targets are all static (#8248): when no argument holds what only the machine can run
/// ([`needs_the_machine`]) and its own target, if it takes one, is static. A generator
/// does only where every output is taken (`collected`: under a `[...]` or as a `reduce`'s
/// source), since a leaf runs to its end before its first output is used, and `first(paths)`
/// stops jq's after one path. Its outputs are what jq's definition answers.
fn native_path(b: &Builtin, collected: bool) -> bool {
    path_builtin(b).is_some_and(|generator| collected || !generator)
        && !matches!(b, Builtin::Del(t) | Builtin::Pick(t) if !is_static_target(t))
        && builtin_args(b)
            .into_iter()
            .all(|arg| !any_subexpr(arg, &mut needs_the_machine))
}

/// Whether `e` runs as one [`Insn::Leaf`]. A leaf runs to its end before its first output is
/// used, so it may not hold a side effect ([`is_effect`]) unless it is that builtin alone, with
/// none in its arguments: in a leaf that can answer more than once, the effect of a later output
/// would fire before the consumer had seen the earlier one, and past a consumer that stops.
///
/// For the same reason a leaf holds a generator that can run long (`.[]`, `range`) only where
/// no consumer can stop it within the leaf's own outputs ([`blocked_in_leaf`], #7977 step 3):
/// under a `[...]`, or in a `reduce`'s source or update, inside the leaf. There every output is
/// taken, so running the subtree to its end on `Interp::eval` is the work jq does, where
/// buffering the outputs of `first(range(1e9))` would not be.
/// The [`MapFold`] a single stripped stage represents, when it is a foldable `map(f)` consumer
/// (#8377, #8571).
fn fold_of_stage(stage: &Expr) -> Option<MapFold> {
    match strip(stage) {
        Expr::Builtin(Builtin::Length) => Some(MapFold::Count),
        Expr::Builtin(Builtin::Add) => Some(MapFold::Add),
        Expr::Builtin(Builtin::First) | Expr::Index { idx: 0, key: None } => Some(MapFold::First),
        Expr::Builtin(Builtin::Last) | Expr::Index { idx: -1, key: None } => Some(MapFold::Last),
        Expr::Index { idx, key: None } if *idx > 0 => Some(MapFold::Nth(*idx)),
        Expr::Index { idx, key: None } if *idx < -1 && *idx >= -(MAP_FOLD_NEG_MAX as i64) => {
            Some(MapFold::LastNth((-*idx) as usize))
        }
        _ => None,
    }
}

/// Peel a leading foldable consumer (`length`, `add`, `first`, `last`, `.[k]`) off `stage`,
/// unwrapping parentheses and compound `Expr::Pipe` stages (such as `.[0].x` or `.[2].x.y`),
/// returning the fold and any trailing stages to run on its result in order (#8571).
fn peel_map_fold(stage: &Expr) -> Option<(MapFold, Vec<&Expr>)> {
    fn go<'e>(e: &'e Expr, tail: &mut Vec<&'e Expr>) -> Option<MapFold> {
        if let Some(fold) = fold_of_stage(e) {
            return Some(fold);
        }
        let Expr::Pipe(stages) = strip(e) else {
            return None;
        };
        let (first, rest) = stages.split_first()?;
        let fold = go(first, tail)?;
        tail.extend(rest.iter());
        Some(fold)
    }
    let mut tail = Vec::new();
    let fold = go(stage, &mut tail)?;
    Some((fold, tail))
}

fn is_leaf(e: &Expr, rule: Rule) -> bool {
    if blocked_in_leaf(e, false, rule) {
        return false;
    }
    let mut effects = 0;
    any_subexpr(e, &mut |n| {
        effects += usize::from(is_effect(n));
        false
    });
    effects == 0 || (effects == 1 && is_effect(e))
}

/// Whether `e` holds what a leaf may not ([`blocks_leaf`]). A `.[]` or `range(n)` counts only when
/// it is not `collected`: when a consumer outside `e`, or one inside it that can stop early,
/// could take fewer than all of its outputs. Inside `e`, a `[...]` collects its operand, a
/// `reduce` its source and update (it takes every output of each, keeping the update's last),
/// and `last` its operand, as the `reduce` it is; a `reduce`'s init is not collected by it, as
/// each of its outputs starts a fold that is one of the `reduce`'s outputs. `first`, `limit` and
/// a label, which can stop what they run, are blocked outright, and so is a `?//`
/// (`DESTRUCTURE_ALT`): an error raised after a leaf's output, outside it, has to be able to retry
/// the alternatives inside it, so the machine runs them.
///
/// `wide: false` is step 1's rule, in which `.[]` and `range` always count; a test compares the
/// two.
fn blocked_in_leaf(e: &Expr, collected: bool, rule: Rule) -> bool {
    let wide = rule.wide;
    search_subexpr(e, &mut |n| match n {
        // Under a pattern but the last of a `?//` chain these store as jq's `STOREVN` does
        // (#8309), which no leaf does.
        Expr::Alternative(..) | Expr::Reduce { .. } | Expr::Foreach { .. } if rule.undo => {
            Visit::Found
        }
        // #8391: in `compile_for_value`, `Expr::TrackedVar` compiles directly to `Insn::Const`
        // rather than entering `Interp::eval`, whose `promote_identities` would copy shared DAGs.
        Expr::TrackedVar(_) if rule.shared => Visit::Found,
        // #8391: in `compile_for_value`, keep `getpath` and static-chain assignments out of
        // `Interp` leaves (`is_path_form` in a non-native leaf would set `code.identities` and
        // cause `shared_value_code` to decline the program).
        Expr::Builtin(Builtin::GetPath(_)) if rule.shared && !rule.tracks => Visit::Found,
        e if rule.shared
            && !rule.tracks
            && is_assignment(e)
            && assigned_path(e).is_some_and(|p| static_chain(p).is_some()) =>
        {
            Visit::Found
        }
        // #8572: keep static-chain compound and alternative assignments out of `Interp` leaves so
        // they lower to `ChainWalk` without setting `code.identities`.
        Expr::CompoundAssign { path, .. } | Expr::AlternativeAssign { path, .. }
            if rule.inline_compound && !rule.tracks && static_chain(path).is_some() =>
        {
            Visit::Found
        }
        Expr::Iterate => {
            if collected {
                Visit::Descend
            } else {
                Visit::Found
            }
        }
        // `range/1` alone: `Interp::eval` starts it at the spelling-less `0` jq's `range(0; $x)`
        // has, as the machine's `RANGE` does. A `range/2` it starts at its first bound as
        // written, so `[range(0; 2) | -.]` would be `[0,-1]` in a leaf, where jq and the machine
        // answer `[-0,-1]`; `range/3` is the prelude's.
        Expr::Range {
            from,
            to: Some(_),
            step: None,
        } if collected && matches!(**from, Expr::Literal(Literal::Int(0))) => Visit::Descend,
        Expr::Array(inner) | Expr::LastExpr(inner) if wide => {
            found(blocked_in_leaf(inner, true, rule))
        }
        Expr::AsPattern { patterns, .. }
        | Expr::Reduce { patterns, .. }
        | Expr::Foreach { patterns, .. }
            if patterns.len() > 1 =>
        {
            Visit::Found
        }
        Expr::Reduce {
            input: source,
            patterns,
            init,
            update,
        } if wide => found(
            patterns.iter().any(differs_in_interp)
                || blocked_in_leaf(source, true, rule)
                || blocked_in_leaf(update, true, rule)
                || blocked_in_leaf(init, collected, rule)
                || patterns.iter().any(|p| {
                    super::super::super::walk::any_pattern_key(p, &mut |k| {
                        blocked_in_leaf(k, collected, rule)
                    })
                }),
        ),
        // An assignment folds over every path its path expression has, so it collects that
        // expression; `|=` takes its update's first output for each, so a leaf answers once for
        // each input whatever the update yields, and `Interp` stops the update itself. The
        // value of `=` and of an update-assignment is another matter: each of its outputs is
        // an output of the assignment (#7977 step 8).
        Expr::Update { path, filter } if wide && !rule.tracks => found(
            writes(path)
                || blocked_in_leaf(path, true, rule)
                || blocked_in_leaf(filter, true, rule),
        ),
        Expr::Assign { path, value }
        | Expr::CompoundAssign { path, value, .. }
        | Expr::AlternativeAssign { path, value }
            if wide && !rule.tracks =>
        {
            found(
                writes(path)
                    || blocked_in_leaf(path, true, rule)
                    || blocked_in_leaf(value, collected, rule),
            )
        }
        Expr::AsPattern { patterns, .. } | Expr::Foreach { patterns, .. }
            if wide && patterns.iter().any(differs_in_interp) =>
        {
            Visit::Found
        }
        n if blocks_leaf(n, rule.tracks) => Visit::Found,
        _ => Visit::Descend,
    })
}

/// A destructuring pattern `Interp::eval` binds otherwise than jq 1.7.1, which the machine's own
/// matcher follows: one that binds a name twice (jq keeps the first store that runs, the last
/// element of an array pattern; `Interp` the last, so `[1,2] as [$a, $a] | $a` is `1` there and
/// `2` in jq) or computes a key (`Interp` evaluates `{a: $x, ($x): $y}`'s key with the pattern's
/// own `$x` in scope, which jq does not). A leaf holding one would answer as `Interp` does.
fn differs_in_interp(p: &Pattern) -> bool {
    fn stores<'p>(p: &'p Pattern, out: &mut Vec<&'p str>) {
        match p {
            Pattern::Var(name) => out.push(name),
            Pattern::Array(elems) => elems.iter().for_each(|e| stores(e, out)),
            Pattern::Object(entries) => {
                for entry in entries {
                    out.extend(entry.bind.as_deref());
                    stores(&entry.pattern, out);
                }
            }
        }
    }
    let mut names = Vec::new();
    stores(p, &mut names);
    let mut seen = BTreeSet::new();
    names.iter().any(|n| !seen.insert(*n))
        || super::super::super::walk::any_pattern_key(p, &mut |_| true)
}

/// Whether a stage of a pipe cannot raise after one of its outputs (#7977 step 10): a `[...]`,
/// which outputs once its body has run whole, or a call-free stage that answers at most once by its
/// form ([`at_most_once`]). In a mode whose pipes collect a stage before the next one runs, the
/// machine's depth-first pipe then raises the error such a model raises first.
fn answers_before_raising_late(stage: &Expr) -> bool {
    match stage {
        Expr::Paren(inner) => answers_before_raising_late(inner),
        Expr::Array(_) => true,
        other => at_most_once(other) && !any_subexpr(other, &mut needs_the_machine),
    }
}

/// A search's answer for a node whose children were searched apart.
fn found(blocked: bool) -> Visit {
    if blocked {
        Visit::Found
    } else {
        Visit::Skip
    }
}

/// A C builtin that touches the outside world at the moment it runs: `debug` and `stderr`
/// write, `halt_error/1` writes its message before it raises, and `modulemeta` reports a module
/// it cannot load; yq's `load`, `system` and `eval` are here should they ever reach a jq-mode
/// program; `debug(msg)` and `halt_error/0`, the prelude's, write too, and a native leaf's
/// argument may hold a prelude call (#8248). `halt` only raises, and a leaf's raise waits for
/// its earlier outputs; `input`, `inputs` and `input_line_number` are the
/// machine's own instructions ([`blocks_leaf`]). `input_filename` reads where the last of those
/// reads left the input (#7977 step 7), so it is here too: alone it is a leaf that runs at its
/// moment, and one that answered twice would answer for a read the consumer of its first output
/// had not made yet. The rest read only the process's own state (`env`, `$ENV`, `now`,
/// `get_search_list`), so it does not matter when in a leaf they run.
fn is_effect(e: &Expr) -> bool {
    use Builtin as B;
    matches!(
        e,
        Expr::Builtin(
            B::Debug
                | B::DebugMsg(_)
                | B::Stderr
                | B::HaltError
                | B::HaltErrorCode(_)
                | B::InputFilename
                | B::ModuleMeta
                | B::Load(..)
                | B::System(..)
                | B::EvalExpr(..)
        )
    )
}

/// Whether an object constructor, a string interpolation, an index, a slice or a C builtin runs
/// as jq's code for it, its operands on the machine (#7977 step 7): when it is no leaf even
/// under step 3's rule ([`is_leaf`] with `wide`), so that a node that can be one leaf always is,
/// and step 1's narrower leaves (a test's build) decline what step 3's take.
fn constructs(e: &Expr, rule: Rule) -> bool {
    !is_leaf(e, Rule { wide: true, ..rule })
}

/// Whether an operand of a C function call must run on the machine before the call runs as a
/// leaf ([`Compiler::over_values`]): it holds what a leaf may not ([`blocked_in_leaf`]), or a side
/// effect, which the call's leaf would hold beside its own work.
fn runs_on_machine(operand: &Expr, rule: Rule) -> bool {
    blocked_in_leaf(operand, false, rule) || any_subexpr(operand, &mut is_effect)
}

/// The variable a leaf reads operand `i` of a C function call from ([`Compiler::over_values`]).
/// It starts with `%`, which no jq variable name can, so it never meets a program's own.
fn operand_var(i: usize) -> String {
    format!("%operand{i}")
}

/// A static linear path chain as a [`Chain`]: constant field and integer-index steps and `.[]` /
/// `.[]?` iterations in any order (#8248, #8358). Walked lazily by [`Insn::ChainWalk`] so errors
/// fire in jq's lazy element order, containers stay uniquely owned for in-place `SetPath`, and no
/// path register or value identity (`jv_identical`) is ever needed.
///
/// Only single-step `?` (`.a?`, `.[0]?`, `.[]?`, `.?`, or nested `?` / `(...)` around one) is
/// folded into a step's `optional` flag; `(.a.b)?` is `try (.a.b)`, which stops an enclosing
/// iteration on error rather than skipping one element, so it is declined here.
fn static_chain(p: &Expr) -> Option<Chain> {
    fn collect_optional(e: &Expr, steps: &mut Vec<ChainStep>) -> bool {
        match e {
            Expr::Identity => true,
            Expr::Field(k) => {
                steps.push(ChainStep::Key {
                    key: string(k),
                    optional: true,
                });
                true
            }
            Expr::Index { idx, key: None } => {
                steps.push(ChainStep::Key {
                    key: OwnedValue::Int(*idx),
                    optional: true,
                });
                true
            }
            Expr::Iterate => {
                steps.push(ChainStep::Each { optional: true });
                true
            }
            Expr::Paren(inner) | Expr::Optional(inner) => collect_optional(inner, steps),
            _ => false,
        }
    }
    fn collect(e: &Expr, steps: &mut Vec<ChainStep>) -> bool {
        match e {
            Expr::Identity => true,
            Expr::Field(k) => {
                steps.push(ChainStep::Key {
                    key: string(k),
                    optional: false,
                });
                true
            }
            Expr::Index { idx, key: None } => {
                steps.push(ChainStep::Key {
                    key: OwnedValue::Int(*idx),
                    optional: false,
                });
                true
            }
            Expr::Iterate => {
                steps.push(ChainStep::Each { optional: false });
                true
            }
            Expr::Optional(inner) => collect_optional(inner, steps),
            Expr::Paren(inner) => collect(inner, steps),
            Expr::Pipe(stages) => stages.iter().all(|stage| collect(stage, steps)),
            _ => false,
        }
    }
    let mut steps = Vec::new();
    collect(p, &mut steps).then_some(Chain { steps })
}

/// A single static path chain or a comma of static path chains (e.g. `.a, .b`), for `del`/`pick`
/// in [`compile_for_value`] (#8391).
fn static_chains(p: &Expr) -> Option<Vec<Chain>> {
    fn collect(e: &Expr, out: &mut Vec<Chain>) -> bool {
        match e {
            Expr::Paren(inner) => collect(inner, out),
            Expr::Comma(items) => !items.is_empty() && items.iter().all(|item| collect(item, out)),
            other => match static_chain(other) {
                Some(chain) => {
                    out.push(chain);
                    true
                }
                None => false,
            },
        }
    }
    let mut out = Vec::new();
    collect(p, &mut out).then_some(out)
}

/// Names a leaf binds inside itself, and the names it reads.
fn leaf_names(e: &Expr) -> (Vec<String>, Vec<String>) {
    let mut inside: Vec<String> = Vec::new();
    let mut read: Vec<String> = Vec::new();
    any_subexpr(e, &mut |n| {
        let mut bound = Vec::new();
        match n {
            Expr::As { var, .. } => bound.push(var.as_str()),
            Expr::AsPattern { patterns, .. }
            | Expr::Reduce { patterns, .. }
            | Expr::Foreach { patterns, .. } => {
                for p in patterns {
                    pattern_vars(p, &mut bound);
                }
            }
            Expr::Var(name) if !read.iter().any(|r| r == name) => read.push(name.clone()),
            _ => {}
        }
        inside.extend(bound.into_iter().map(String::from));
        false
    });
    (inside, read)
}

impl<'e> Compiler<'e> {
    /// A new function, to be given its entry and slots when it is compiled.
    fn new_func(
        &mut self,
        name: &'e str,
        arity: usize,
        depth: u16,
        value_params: Vec<bool>,
    ) -> u32 {
        // A function made while a prelude body compiles belongs to the prelude.
        let outer = self.code.funcs.get(self.cur as usize);
        let prelude = outer.is_some_and(|f| f.prelude);
        let loop_name = outer.filter(|f| f.prelude).and_then(|f| f.nested_loop);
        self.code.funcs.push(Func {
            name: name.into(),
            arity,
            entry: 0,
            nslots: 0,
            depth,
            value_params,
            prelude,
            loop_name: loop_name.filter(|_| arity == 0 && !name.is_empty()),
            nested_loop: None,
            binds: false,
            lends: false,
        });
        (self.code.funcs.len() - 1) as u32
    }

    fn emit(&mut self, insn: Insn) -> usize {
        self.flat &= insn.keeps_spine();
        self.owned_top = match &insn {
            // A value the instruction builds.
            Insn::Const(_)
            | Insn::LoadAcc(_)
            | Insn::Insert
            | Insn::Bin(_)
            | Insn::Cmp(_)
            | Insn::BinK(..)
            | Insn::CmpK(..)
            | Insn::IsType(..)
            | Insn::ToBool
            | Insn::Not
            | Insn::Negate
            | Insn::Own
            | Insn::Hook(_)
            | Insn::MatchImpl
            | Insn::SetPath
            | Insn::Range => true,
            // The value on top, or one navigated from it (a value's member is a value).
            Insn::IndexK(_)
            | Insn::Each(_)
            | Insn::Dup
            | Insn::Fork(_)
            | Insn::OwnSlot(..)
            | Insn::Kill(_)
            | Insn::SubexpBegin
            | Insn::SubexpEnd => self.owned_top,
            Insn::Leaf(_) => self.leaf_top,
            _ => false,
        };
        self.code.insns.push(insn);
        self.code.insns.len() - 1
    }

    fn here(&self) -> usize {
        self.code.insns.len()
    }

    /// The leaf rule this pass compiles by.
    fn rule(&self) -> Rule {
        Rule {
            wide: self.wide,
            tracks: self.tracks,
            undo: self.undo,
            shared: self.shared,
            inline_compound: !self.staged && !self.paths && !self.alternatives,
        }
    }

    /// `SUBEXP_BEGIN`'s register half, in code that tracks paths.
    fn subexp_begin(&mut self) {
        if self.tracks {
            self.emit(Insn::SubexpBegin);
        }
    }

    /// `SUBEXP_END`'s register half, in code that tracks paths.
    fn subexp_end(&mut self) {
        if self.tracks {
            self.emit(Insn::SubexpEnd);
        }
    }

    /// `e` as a subexpression (`gen_subexp`): its navigation moves no path. The caller emits the
    /// stack halves, the `DUP` before and the `SWAP` (or store) after.
    fn subexp(&mut self, e: &'e Expr) -> C {
        self.subexp_begin();
        self.expr(e)?;
        self.subexp_end();
        Ok(())
    }

    /// Point the jump at `at` here.
    fn patch(&mut self, at: usize) {
        // Code reached by a jump starts with a top the straight line does not know.
        self.owned_top = false;
        let here = self.here();
        match &mut self.code.insns[at] {
            Insn::Fork(t)
            | Insn::Jump(t)
            | Insn::JumpF(t)
            | Insn::JumpIfSet(_, t)
            | Insn::Kinds(_, t)
            | Insn::Descend(t)
            | Insn::DestructureAlt(t)
            | Insn::TryBegin(Some(t)) => *t = here,
            other => unreachable!("patching {other:?}"),
        }
    }

    /// A new local slot of the current function.
    fn slot(&mut self) -> Result<u16, String> {
        let s = self.nslots;
        self.nslots = self
            .nslots
            .checked_add(1)
            .ok_or_else(|| String::from("too many locals"))?;
        Ok(s)
    }

    fn konst(&mut self, value: OwnedValue) -> u32 {
        self.code.consts.push(value);
        (self.code.consts.len() - 1) as u32
    }

    fn depth(&self, f: u32) -> u16 {
        self.code.funcs[f as usize].depth
    }

    /// How many static links out from the current function `owner`'s frame is.
    fn level(&self, owner: u32) -> u16 {
        self.depth(self.cur) - self.depth(owner)
    }

    /// Compile function `f`'s body, ending in `RET`.
    fn func(&mut self, f: u32, body: Body<'e>, scope: Vec<Entry<'e>>, hints_given: bool) -> C {
        self.cur = f;
        self.scope = scope;
        self.undo = false;
        self.nslots = 0;
        self.flat = true;
        self.code.funcs[f as usize].entry = self.here();
        self.owned_top = false;
        match body {
            Body::Main(e) => {
                for name in self.outer_labels {
                    let s = self.slot()?;
                    self.scope.push(Entry::Label(name.as_str(), f, s));
                }
                if !hints_given {
                    self.saw_paths |= any_subexpr(e, &mut asks_identity);
                }
                // In jq mode its path forms count as the machine compiles them ([`Self::expr`],
                // [`Self::leaf_code_over`]): one inside a native leaf does not (#8296). A staged
                // mode's count every one in its text, as before.
                if self.staged {
                    self.saw_path_forms |= any_subexpr(e, &mut is_path_form);
                }
                self.saw_effects |= any_subexpr(e, &mut repeats_effect);
                self.expr(e)?;
            }
            // A closure argument is part of a body already looked at.
            Body::Lambda(e) => self.expr(e)?,
            Body::Def(params, body) => {
                if self.code.funcs[f as usize].prelude {
                    if any_subexpr(body, &mut declined_anywhere) {
                        return Err(String::from("a prelude body holding a declined form"));
                    }
                    self.saw_effects |= any_subexpr(body, &mut repeats_effect);
                }
                let mut binds = false;
                let mut has_path = false;
                any_subexpr(body, &mut |e| {
                    binds |= matches!(e, Expr::FuncDef { .. });
                    has_path |= is_path_form(e);
                    binds && has_path
                });
                self.saw_path_forms |= has_path;
                self.code.funcs[f as usize].binds = binds;
                self.nslots = u16::try_from(params.len()).map_err(|_| "too many parameters")?;
                let value = self.code.funcs[f as usize].value_params.clone();
                let mut binds = Vec::new();
                for (i, p) in params.iter().enumerate() {
                    let i = i as u16;
                    match p {
                        Param::Bare(n) => self.scope.push(Entry::Param(n, f, i)),
                        Param::Dollar(n) if value[i as usize] => {
                            self.scope.push(Entry::Var(n, f, i));
                        }
                        Param::Dollar(n) => {
                            self.scope.push(Entry::Param(n, f, i));
                            binds.push((n.as_str(), i));
                        }
                    }
                }
                // `def f($a): body` is `def f(a): a as $a | body`.
                for (i, p) in params.iter().enumerate() {
                    if let Param::Dollar(n) = p {
                        if value[i] {
                            self.last_uses(n, i as u16, body);
                        }
                    }
                }
                if self.staged && !binds.is_empty() {
                    // As for a value argument ([`Self::call_func`]): yq's binding of an empty
                    // source runs the body once.
                    return Err(String::from(
                        "a `$` parameter bound in the body, in a mode that binds none",
                    ));
                }
                for (n, i) in binds {
                    let s = self.slot()?;
                    self.last_uses(n, s, body);
                    self.emit(Insn::Dup);
                    // `a as $a`: the source a subexpression (`gen_destructure`).
                    self.subexp_begin();
                    self.emit(Insn::Call {
                        callee: Callee::Param { level: 0, idx: i },
                        args: Box::new([]),
                        tail: Tail::No,
                        crossing: true,
                    });
                    self.subexp_end();
                    self.emit(Insn::Store(s));
                    self.scope.push(Entry::Var(n, f, s));
                }
                self.expr(body)?;
            }
        }
        self.emit(Insn::Ret);
        self.code.funcs[f as usize].nslots = self.nslots;
        Ok(())
    }

    fn find_var(&self, name: &str) -> Option<(u16, u16)> {
        self.scope.iter().rev().find_map(|e| match e {
            Entry::Var(n, f, s) if *n == name => Some((self.level(*f), *s)),
            _ => None,
        })
    }

    fn find_var_named(&self, name: &str) -> Option<(&'e str, u16, u16)> {
        self.scope.iter().rev().find_map(|e| match e {
            Entry::Var(n, f, s) if *n == name => Some((*n, self.level(*f), *s)),
            _ => None,
        })
    }

    fn find_label(&self, name: &str) -> Option<(u16, u16)> {
        self.scope.iter().rev().find_map(|e| match e {
            Entry::Label(n, f, s) if *n == name => Some((self.level(*f), *s)),
            _ => None,
        })
    }

    /// Queue the program's `def` `func` for compiling, if no call has reached it before
    /// ([`Self::deferred`]).
    fn reach(&mut self, func: u32) {
        if let Some(pos) = self.deferred.iter().rposition(|(f, _, _)| *f == func) {
            let (f, body, scope) = self.deferred.swap_remove(pos);
            self.pending.push((f, body, scope));
        }
    }

    fn find_func(&self, name: &str, arity: usize) -> Option<Entry<'e>> {
        self.scope
            .iter()
            .rev()
            .find(|e| match e {
                Entry::Def(n, a, ..) => *n == name && *a == arity,
                Entry::Param(n, ..) => *n == name && arity == 0,
                _ => false,
            })
            .cloned()
    }

    /// A closure parameter passed on as it is.
    fn param_ref(&self, arg: &Expr) -> Option<(u16, u16)> {
        match arg {
            Expr::Paren(inner) => self.param_ref(inner),
            Expr::FuncCall { name, args, .. } if args.is_empty() => {
                match self.find_func(name, 0)? {
                    Entry::Param(_, f, s) => Some((self.level(f), s)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// A closure argument: a function over the current frame, compiled later.
    fn lambda(&mut self, arg: &'e Expr) -> Result<u32, String> {
        let depth = self.inner_depth()?;
        let f = self.new_func("", 0, depth, Vec::new());
        self.pending
            .push((f, Body::Lambda(arg), self.scope.clone()));
        Ok(f)
    }

    /// The lexical depth of a function nested in the current one.
    fn inner_depth(&self) -> Result<u16, String> {
        self.depth(self.cur)
            .checked_add(1)
            .ok_or_else(|| String::from("definitions nested too deep"))
    }

    /// A call: value arguments evaluated here, the first outermost (`def f($a; $b)` binds as
    /// `a as $a | b as $b | ...`), closure arguments passed as lambdas or references.
    fn call_func(&mut self, callee: Callee, func: u32, args: &[&'e Expr]) -> C {
        let modes = self.code.funcs[func as usize].value_params.clone();
        if modes.len() != args.len() {
            return Err(String::from("arity mismatch"));
        }
        let mut specs = Vec::with_capacity(args.len());
        for (&arg, value) in args.iter().zip(modes) {
            if value && self.staged && !self.answers_once(arg) {
                // yq runs a body once with nothing bound when the source of its binding yields
                // nothing (`variableLoopSingleChild`: `def f($a): 1; f(empty)` is `1`), which the
                // machine's call does not: it takes only an argument that answers once.
                return Err(String::from(
                    "a value argument that may answer otherwise than once, in a mode that binds none",
                ));
            }
            if value {
                // `arg as $a`, run here: a subexpression.
                self.emit(Insn::Dup);
                self.subexp(arg)?;
                self.emit(Insn::Swap);
                specs.push(ArgSpec::Value);
            } else if let Some((level, idx)) = self.param_ref(arg) {
                specs.push(ArgSpec::Ref { level, idx });
            } else {
                let l = self.lambda(arg)?;
                self.code.funcs[self.cur as usize].lends = true;
                specs.push(ArgSpec::Lambda(l));
            }
        }
        let crossing = self.crossing(specs.len());
        self.emit(Insn::Call {
            callee,
            args: specs.into_boxed_slice(),
            tail: Tail::No,
            crossing,
        });
        Ok(())
    }

    /// Whether a call with `args` arguments emitted now crosses a stage on its way from its
    /// function's entry (#8060): a `try` or `?`, a label, a `reduce` or `foreach`, a collector,
    /// `//`, a generator, a leaf, another call, a destructuring or a binding of anything else,
    /// or any instruction that does not keep the tail spine ([`Insn::keeps_spine`]) on some
    /// path to it, or arguments of its own. Such a round starts its loop's round count again, as
    /// the shipped tail loop nests at it: that loop follows a round only through what this
    /// leaves out (an `if`, a pipe stage, a binding, each over code that keeps the spine, a
    /// comma's last branch, a `def`), and nests at a call with arguments
    /// (`tail_call::tail_def`). The machine may count a crossing where the shipped loop goes on
    /// (`.a | f`, which it settles), never the other way: code that keeps the spine is code the
    /// shipped loop settles, which a property test checks. The prelude's own loops (`until`,
    /// `while`, `repeat`, `range/3`) keep their caps whole, so nothing in a prelude body
    /// crosses.
    /// Leave the spine after `e`, a condition, a pipe stage before the last or a bound source,
    /// when it holds more than [`SPINE_STAGE_NODES`] nodes (#8060): the shipped tail loop asks
    /// each of those whether it settles, and its question gives up past
    /// `tail_call::SETTLE_BUDGET` visits and nests there, however simple the code.
    fn settle_bounded(&mut self, e: &Expr) {
        if self.flat {
            let mut nodes = 0usize;
            self.flat = !any_subexpr(e, &mut |_| {
                nodes += 1;
                nodes > SPINE_STAGE_NODES
            });
        }
    }

    fn crossing(&self, args: usize) -> bool {
        !self.code.funcs[self.cur as usize].prelude && (!self.flat || args > 0)
    }

    /// Per parameter, whether it is passed by value: a `$` parameter, unless the body calls
    /// one of the `$` parameters by its bare name (then all keep closures, as jq binds them).
    fn value_modes(params: &[Param], body: &Expr) -> Vec<bool> {
        let dollars: Vec<&str> = params
            .iter()
            .filter_map(|p| match p {
                Param::Dollar(n) => Some(n.as_str()),
                Param::Bare(_) => None,
            })
            .collect();
        let bare_use = !dollars.is_empty()
            && any_subexpr(body, &mut |e| {
                matches!(e, Expr::FuncCall { name, args, .. }
                    if args.is_empty() && dollars.contains(&name.as_str()))
            });
        params
            .iter()
            .map(|p| matches!(p, Param::Dollar(_)) && !bare_use)
            .collect()
    }

    /// The function of the prelude definition `name/arity`, queued for compiling on first use.
    /// `tag` names the loop its nested definitions run, when it is not the definition's own.
    fn prelude_func(
        &mut self,
        name: &str,
        arity: usize,
        tag: Option<&'static str>,
    ) -> Result<u32, String> {
        let prelude: &'e Prelude = self.prelude_defs;
        let def = if self.labels {
            prelude.find(name, arity)
        } else {
            prelude.machine_find(name, arity)
        }
        .ok_or_else(|| format!("no definition of {name}/{arity}"))?;
        if let Some(&f) = self.prelude.get(&(def.name, arity, tag)) {
            return Ok(f);
        }
        let Expr::FuncDef {
            name, params, body, ..
        } = def.expr()
        else {
            return Err(String::from("a prelude definition that is not a def"));
        };
        let f = self.new_func(name, arity, 0, Self::value_modes(params, body));
        let func = &mut self.code.funcs[f as usize];
        func.prelude = true;
        func.loop_name = None;
        func.nested_loop = tag.or_else(|| prelude_loop(def.name));
        self.prelude.insert((def.name, arity, tag), f);
        #[cfg(test)]
        self.code.prelude_funcs.push(f);
        self.pending.push((f, Body::Def(params, body), Vec::new()));
        Ok(f)
    }

    fn prelude_call(&mut self, name: &str, args: &[&'e Expr]) -> C {
        self.prelude_call_tagged(name, args, None)
    }

    /// [`Compiler::prelude_call`] of an instance whose nested loop is named `tag`.
    fn prelude_call_tagged(
        &mut self,
        name: &str,
        args: &[&'e Expr],
        tag: Option<&'static str>,
    ) -> C {
        let f = self.prelude_func(name, args.len(), tag)?;
        self.call_func(
            Callee::Def {
                func: f,
                level: NO_LEVEL,
            },
            f,
            args,
        )
    }

    /// In a program that reads one of succinctly's extensions (#8314), and outside the prelude's
    /// own bodies, [`Insn::Own`]: where the shipped route holds a value as its value, or at a
    /// position other than its node's, where the machine would hold the node. A leaf that reads an
    /// extension over a value then gives the document back to the shipped route.
    fn detach(&mut self) {
        if self.detaches_here() {
            self.emit(Insn::Own);
        }
    }

    /// Whether [`Self::detach`] emits here: in a program with an extension, outside the prelude.
    fn detaches_here(&self) -> bool {
        self.extensions && !self.code.funcs[self.cur as usize].prelude
    }

    /// `b`, a type filter ([`type_filter`]): [`Insn::Kinds`] over an owned value, and the
    /// prelude's `select(type == ...)` over a node of the document, whose read of the node is the
    /// shipped evaluator's. jq's own definition of each is `select` of its type (`nulls` and
    /// `values` compare `.` with `null`), which keeps or drops `.` and its path and raises nothing,
    /// so over a value the answer is its type alone. The prelude spent two calls, a leaf and a
    /// type name built as a string on each value, about 3,800 instructions, which made
    /// `[.. | numbers]` over a shared value 2.8x the instructions of writing it out and walking
    /// the text on the shipped route (#7946's review).
    fn type_filter(&mut self, b: &'e Builtin) -> C {
        let (Some(kinds), Some((name, args))) = (type_filter(b), prelude_call(b)) else {
            // patchcov: coverage tolerate-line reason="unreachable: the caller matched a type filter"
            return Err(String::from("not a type filter"));
        };
        let at = self.emit(Insn::Kinds(kinds, 0));
        let kept = self.emit(Insn::Jump(0));
        self.patch(at);
        self.prelude_call(name, &args)?;
        self.patch(kept);
        Ok(())
    }

    /// `..` (and `recurse`): [`Insn::Descend`] over an owned value, and the prelude's
    /// `recurse(.[]?)` over a node of the document or where the register can track a path. The
    /// prelude ran a call, a fork point, an `EACH_OPT` and a backtrack for each node, which made
    /// `[..] | length` over a shared value 1.15-1.4x the instructions of writing it out and
    /// walking the text on the shipped route (#7946's review). Not in a pass that runs no native
    /// leaf ([`Self::paths`]: its program can ask an identity a native walk does not keep), nor in
    /// a program with an extension, whose values the shipped route positions.
    fn descend(&mut self) -> C {
        if self.code.mode != EvalTag::Jq || self.paths || self.extensions {
            return self.prelude_call("_sp_recurse", &[]);
        }
        let at = self.emit(Insn::Descend(0));
        let done = self.emit(Insn::Jump(0));
        self.patch(at);
        self.prelude_call("_sp_recurse", &[])?;
        self.patch(done);
        Ok(())
    }

    /// `e` as a [`Insn::Leaf`], its free variables resolved to slots.
    fn leaf(&mut self, e: &'e Expr) -> C {
        self.leaf_over(e.clone(), &[])
    }

    /// `e`, a copy that may read the operand variables `operands` ([`operand_var`]'s names, each
    /// with the local slot holding its value), as a [`Insn::Leaf`], its other free variables
    /// resolved to slots.
    fn leaf_over(&mut self, e: Expr, operands: &[(String, u16)]) -> C {
        if !is_leaf(&e, self.rule()) {
            return Err(format!(
                "a call, a generator the machine runs, or a side effect inside {}",
                variant_name(&e)
            ));
        }
        self.leaf_code_over(e, operands, false)
    }

    /// `e` as a [`Insn::Leaf`] that `Interp::eval` runs, or the existing evaluator (`native`,
    /// [`native_regex`]), its free variables resolved to slots.
    fn leaf_code(&mut self, e: &'e Expr, native: bool) -> C {
        self.leaf_code_over(e.clone(), &[], native)
    }

    /// [`Self::leaf_code`] of `e`, a copy that may read the operand variables `operands`
    /// ([`Self::leaf_over`]).
    fn leaf_code_over(&mut self, e: Expr, operands: &[(String, u16)], native: bool) -> C {
        self.leaf_code_with(e, operands, native, None)
    }

    /// [`Self::leaf_code_over`] with an optional streaming path-walk kind (`paths` / `leaf_paths`,
    /// #8357, #8363).
    fn leaf_code_with(
        &mut self,
        e: Expr,
        operands: &[(String, u16)],
        native: bool,
        walks: Option<WalkPaths>,
    ) -> C {
        // Fast path for bare single-node leaves (`.field`, `.[i]`, `type`, `length`, #8643):
        // none holds an extension, path form, variable, slice, or sort, so skip all 6 AST walks.
        if !native
            && !self.staged
            && walks.is_none()
            && matches!(
                e,
                Expr::Field(_)
                    | Expr::Index { key: None, .. }
                    | Expr::Builtin(Builtin::Type | Builtin::Length)
            )
        {
            #[cfg(test)]
            let fast_allowed = !super::NO_FAST_LEAVES.with(core::cell::Cell::get);
            #[cfg(not(test))]
            let fast_allowed = true;
            let is_type_or_len = matches!(e, Expr::Builtin(Builtin::Type | Builtin::Length));
            let fast = (fast_allowed && matches!(e, Expr::Builtin(Builtin::Length)))
                .then_some(FastLeaf::Length);
            self.leaf_top = if is_type_or_len { true } else { self.owned_top };
            self.code.leaves.push(LeafCode {
                expr: e,
                owned_expr: None,
                vars: Vec::new(),
                native: false,
                input_free: false,
                slices: false,
                single: true,
                shipped: false,
                path: false,
                lazy_chain: false,
                sorts: None,
                positional: Vec::new(),
                ext: false,
                fast,
                walks: None,
            });
            let k = (self.code.leaves.len() - 1) as u32;
            self.emit(Insn::Leaf(k));
            if is_type_or_len {
                self.detach();
            }
            return Ok(());
        }
        let ext = !self.staged && any_subexpr(&e, &mut is_extension);
        // A path form in a leaf counts ([`Code::paths`]) unless the leaf runs it over a node
        // (`path`) or streams paths directly over the node (`walks`, #8363): in a program with an
        // extension every native leaf runs over the node (#8314), as the run never materializes
        // its document.
        let path = native && !self.staged && walks.is_none() && (over_node(&e) || self.extensions);
        if !path && walks.is_none() {
            self.saw_path_forms |= any_subexpr(&e, &mut is_path_form);
        }
        let (inside, read) = leaf_names(&e);
        let mut vars = Vec::new();
        for name in &read {
            if let Some((name, s)) = operands.iter().find(|(n, _)| n == name) {
                vars.push((name.as_str().into(), 0, *s));
                continue;
            }
            match self.find_var_named(name) {
                Some((name, level, idx)) => vars.push((name.into(), level, idx)),
                None if inside.contains(name) => {}
                None => return Err(format!("${name} is not bound")),
            }
        }
        let input_free = is_input_free(&e);
        let slices = any_subexpr(&e, &mut |e| {
            matches!(e, Expr::Slice { .. } | Expr::SliceExpr { .. })
        });
        let single = !native
            && !self.staged
            && !ext
            && vars.is_empty()
            && matches!(
                e,
                Expr::Field(_)
                    | Expr::Index { key: None, .. }
                    | Expr::Builtin(Builtin::Type | Builtin::Length)
            );
        let sorting = if native && !self.staged && !ext {
            sort_leaf(&e, self.rule())
        } else {
            None
        };
        let positional: Vec<bool> = if ext {
            vars.iter()
                .map(|var: &(Box<str>, u16, u16)| var_reads_position(&e, &var.0))
                .collect()
        } else {
            Vec::new()
        };
        // A native leaf has none but the folds (#8336), `transpose` (#8355), and a
        // `reverse | length` chain (#8364): the rest read their operands as values.
        let fast = if self.staged
            || ext
            || (native
                && !matches!(
                    e,
                    Expr::Builtin(
                        Builtin::Add | Builtin::Reverse | Builtin::Flatten | Builtin::Transpose
                    )
                )
                && !is_reverse_length(&e))
        {
            None
        } else {
            fast_leaf(&e, &vars, self.code.mode)
        };
        self.hands_back |= ext && (self.owned_top || positional.iter().any(|p| *p));
        self.leaf_top = leaf_outputs_values(&e, self.owned_top);
        self.code.leaves.push(LeafCode {
            expr: e,
            owned_expr: None,
            vars,
            native,
            input_free,
            slices,
            single,
            shipped: self.staged,
            path,
            lazy_chain: false,
            sorts: sorting,
            positional,
            ext,
            fast,
            walks,
        });
        let k = (self.code.leaves.len() - 1) as u32;
        let keeps = ext || leaf_keeps_nodes(&self.code.leaves[k as usize].expr);
        self.emit(Insn::Leaf(k));
        if !keeps {
            self.detach();
        }
        Ok(())
    }

    /// A node jq runs as a C function over subexps (`CALL_BUILTIN`, #7977 step 7), when one of
    /// its `operands` is what no leaf may hold ([`runs_on_machine`]): from the outermost loop
    /// in, each operand down to the innermost such one runs on the machine as a subexp into a
    /// new slot, and then the node runs as one leaf, `template`, reading those operands from
    /// their slots (`place(template, i, var)` puts operand `i`'s variable where it was). It is
    /// the parser's `bind_value_args` rewrite, `b as $b | a as $a | B($a; $b)`: an operand
    /// inside the innermost bound one stays in the leaf, which runs it once per combination of
    /// the bound ones, as jq does.
    fn over_values(
        &mut self,
        operands: &[&'e Expr],
        mut template: Expr,
        place: impl Fn(&mut Expr, usize, Expr),
    ) -> C {
        let rule = self.rule();
        let Some(innermost) = operands.iter().rposition(|o| runs_on_machine(o, rule)) else {
            return self.leaf_over(template, &[]);
        };
        let mut bound = Vec::new();
        for (i, operand) in operands[..=innermost].iter().enumerate() {
            self.emit(Insn::Dup);
            // The shipped route runs an interpolation's slot and a C builtin's argument over the
            // value of the input, at its root (`.a | "\(.b | f(1) | path)"` is `["b"]` there), in a
            // program with an extension (#8314).
            self.detach();
            self.subexp(operand)?;
            let s = self.slot()?;
            self.emit(Insn::Store(s));
            let name = operand_var(i);
            place(&mut template, i, Expr::Var(name.clone()));
            bound.push((name, s));
        }
        self.leaf_over(template, &bound)?;
        for (_, s) in bound {
            self.emit(Insn::Kill(s));
        }
        Ok(())
    }

    /// A C builtin whose value arguments ([`Builtin::value_args_mut`], in jq's nesting order)
    /// hold what no leaf may: [`Self::over_values`] over them.
    fn c_call(&mut self, b: &'e Builtin) -> C {
        let mut copy = b.clone();
        // The arguments of `b` itself at the positions `value_args_mut` names in the copy: the
        // machine compiles the program's own nodes, whose addresses its last-use marks key.
        let order: Vec<*const Expr> = copy
            .value_args_mut()
            .into_iter()
            .map(|arg| core::ptr::addr_of!(*arg))
            .collect();
        let copied = builtin_args(&copy);
        let originals = builtin_args(b);
        let operands: Vec<&'e Expr> = order
            .iter()
            .filter_map(|&at| copied.iter().position(|arg| core::ptr::eq(*arg, at)))
            .map(|i| originals[i])
            .collect();
        if operands.len() != order.len() {
            return Err(String::from("a builtin argument out of place"));
        }
        self.over_values(&operands, Expr::Builtin(copy), |t, i, var| {
            if let Expr::Builtin(b) = t {
                if let Some(arg) = b.value_args_mut().into_iter().nth(i) {
                    *arg = var;
                }
            }
        })
    }

    /// String interpolation, `"a\(E)b"`: jq's parser builds it as `_plus` of each slot's
    /// `format` (the prefix's format, which the parser already put in each slot) onto the text
    /// before it, so the last slot is the outermost loop ([`Self::over_values`]).
    fn interpolation(&mut self, parts: &'e [StringPart]) -> C {
        let slots: Vec<(usize, &'e Expr)> = parts
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(at, part)| match part {
                StringPart::Expr(slot) => Some((at, &**slot)),
                StringPart::Literal(_) => None,
            })
            .collect();
        let operands: Vec<&'e Expr> = slots.iter().map(|&(_, slot)| slot).collect();
        let template = Expr::StringInterpolation(parts.to_vec());
        self.over_values(&operands, template, |t, i, var| {
            if let Expr::StringInterpolation(parts) = t {
                parts[slots[i].0] = StringPart::Expr(Box::new(var));
            }
        })
    }

    /// `{}` as a subexp below the input: `[in] -> [{}, in]`, where `INSERT` builds on it.
    fn empty_object(&mut self) {
        let empty = self.konst(OwnedValue::Object(FieldMap::new().into()));
        self.emit(Insn::Dup);
        self.emit(Insn::Const(empty));
        self.emit(Insn::Swap);
    }

    /// `gen_dictpair` per entry after a subexp of `{}`: the key and then the value, each a
    /// subexp, then `INSERT`, the earlier entries the outer loops; the input is popped at the end.
    fn object(&mut self, entries: &'e [ObjectEntry]) -> C {
        self.empty_object();
        for entry in entries {
            self.emit(Insn::Dup);
            match &entry.key {
                ObjectKey::Literal(name) => {
                    let k = self.konst(string(name));
                    self.emit(Insn::Const(k));
                }
                ObjectKey::Expr(key) => self.subexp(key)?,
                ObjectKey::Bare => return Err(String::from("a bare object entry (yq only)")),
            }
            self.emit(Insn::Swap);
            self.emit(Insn::Dup);
            self.subexp(&entry.value)?;
            self.emit(Insn::Swap);
            self.emit(Insn::Insert);
        }
        self.emit(Insn::Pop);
        Ok(())
    }

    /// `gen_index` (`gen_index_opt` with `opt`): the key a subexp, the outer loop, then the
    /// target, then `INDEX`.
    fn index_expr(&mut self, target: &'e Expr, key: &'e Expr, opt: bool) -> C {
        self.emit(Insn::Dup);
        self.subexp(key)?;
        self.emit(Insn::Swap);
        self.expr(target)?;
        self.emit(Insn::Swap);
        self.index_op(opt);
        Ok(())
    }

    /// `gen_slice_index`: the key `{"start": S, "end": T}` built by `INSERT` from two subexps
    /// (the start the outer loop, an absent bound `null`), then the target, then `INDEX`.
    fn slice_expr(
        &mut self,
        target: &'e Expr,
        start: Option<&'e Expr>,
        end: Option<&'e Expr>,
        opt: bool,
    ) -> C {
        self.empty_object();
        for (name, bound) in [("start", start), ("end", end)] {
            self.emit(Insn::Dup);
            let k = self.konst(string(name));
            self.emit(Insn::Const(k));
            self.emit(Insn::Swap);
            self.emit(Insn::Dup);
            match bound {
                Some(bound) => self.subexp(bound)?,
                None => {
                    let null = self.konst(OwnedValue::Null);
                    self.emit(Insn::Const(null));
                }
            }
            self.emit(Insn::Swap);
            self.emit(Insn::Insert);
        }
        self.expr(target)?;
        self.emit(Insn::Swap);
        self.index_op(opt);
        Ok(())
    }

    /// `INDEX`, or `INDEX_OPT`, which drops the get's own error and none the key or the target
    /// raise.
    fn index_op(&mut self, opt: bool) {
        self.emit(if opt { Insn::IndexOpt } else { Insn::Index });
    }

    /// `STOREV` of the local slot `s` that jq compiles in the same block as a pattern's keys:
    /// [`Insn::StoreN`] inside a pattern but the last of a `?//` chain, whose `STOREV`s
    /// `gen_destructure_alt` rewrites to `STOREVN`, [`Insn::Store`] elsewhere (#8309).
    fn store_here(&mut self, s: u16) {
        self.emit(if self.undo {
            Insn::StoreN(s)
        } else {
            Insn::Store(s)
        });
    }

    /// A destructuring pattern (`gen_array_matcher`, `gen_object_matcher`): `[v] -> []`,
    /// storing its variables where `stores` says. In new slots, they come into scope only once
    /// the whole pattern is compiled ([`Self::bind_pattern`]): a key expression
    /// (`{a: $x, ($x): $y}`) sees the scope outside the pattern, as in jq, where `$x` there is not
    /// the pattern's own. The slots a `?//` shares are in scope already ([`Self::bind_patterns`]).
    fn pattern(
        &mut self,
        p: &'e Pattern,
        pending: &mut Vec<(&'e str, u16)>,
        stores: Stores<'_, 'e>,
    ) -> C {
        match p {
            Pattern::Var(name) => self.store_var(name, pending, stores)?,
            Pattern::Array(elems) => {
                // `gen_array_matcher`: the last element first.
                for (i, sub) in elems.iter().enumerate().rev() {
                    self.emit(Insn::Dup);
                    let k = self.konst(OwnedValue::Int(i as i64));
                    self.emit(Insn::IndexK(k));
                    self.pattern(sub, pending, stores)?;
                }
                self.emit(Insn::Pop);
            }
            Pattern::Object(entries) => {
                for entry in entries {
                    self.emit(Insn::Dup);
                    match &entry.key {
                        ObjectKey::Literal(s) => {
                            let k = self.konst(string(s));
                            self.emit(Insn::IndexK(k));
                        }
                        ObjectKey::Expr(key) => {
                            self.emit(Insn::Dup);
                            self.subexp(key)?;
                            self.emit(Insn::Index);
                        }
                        ObjectKey::Bare => return Err(String::from("a bare pattern key")),
                    }
                    if let Some(name) = &entry.bind {
                        self.emit(Insn::Dup);
                        self.store_var(name, pending, stores)?;
                    }
                    self.pattern(&entry.pattern, pending, stores)?;
                }
                self.emit(Insn::Pop);
            }
        }
        Ok(())
    }

    /// Note `$name`, stored in slot `s`, for [`Self::bind_pattern`], unless the pattern has
    /// stored it already. A name bound twice in one pattern is the first store that runs, as in
    /// jq: the last element of an array pattern runs first, an object pattern's entries in order
    /// (`[1,2] as [$a, $a] | $a` is `2`, `{"a":1,"b":2} as {a: $x, b: $x} | $x` is `1`). The
    /// later stores still run, for their errors.
    fn pend_pattern_var(pending: &mut Vec<(&'e str, u16)>, name: &'e str, s: u16) {
        if !pending.iter().any(|(n, _)| *n == name) {
            pending.push((name, s));
        }
    }

    /// `STOREV` of a pattern's `$name`: `[v] -> []`.
    fn store_var(
        &mut self,
        name: &'e str,
        pending: &mut Vec<(&'e str, u16)>,
        stores: Stores<'_, 'e>,
    ) -> C {
        match stores {
            Stores::Own => {
                let s = self.slot()?;
                self.emit(Insn::Store(s));
                Self::pend_pattern_var(pending, name, s);
            }
            Stores::Shared { slots, undo } => {
                let (_, s) = *slots
                    .iter()
                    .find(|(n, _)| *n == name)
                    .ok_or_else(|| format!("${name} has no shared slot"))?;
                self.emit(if undo || self.undo {
                    Insn::StoreN(s)
                } else {
                    Insn::Store(s)
                });
            }
        }
        Ok(())
    }

    /// Compile pattern `p` and bring its variables into scope.
    fn bind_pattern(&mut self, p: &'e Pattern) -> C {
        let mut pending = Vec::new();
        self.pattern(p, &mut pending, Stores::Own)?;
        for (name, s) in pending {
            self.scope.push(Entry::Var(name, self.cur, s));
        }
        Ok(())
    }

    /// Compile `patterns`, a pattern and its `?//` alternatives, over the value on top
    /// (`[v] -> []`), and bring their variables into scope: `bind_alternation_matchers`. One
    /// pattern binds as [`Self::bind_pattern`] does. With alternatives, every variable any of
    /// them names is one slot they all store into, set to `null` first, and in scope for every
    /// pattern's key expressions as for the body, as jq binds them: so a name stored twice is
    /// its last store, and a key sees what this pass stored before it (`{a: $x, ($x): $y} ?// $x`).
    /// Each alternative but the last runs under a [`Insn::DestructureAlt`], which an error raised
    /// after it resumes at the next alternative, and stores with [`Insn::StoreN`], whose fork
    /// point sets the variable back to `null` on the way back, so the next alternative sees
    /// `null` for every variable it does not bind itself; the last stores plainly, and an error
    /// after it propagates.
    fn bind_patterns(&mut self, patterns: &'e [Pattern]) -> C {
        let Some((last, alternatives)) = patterns.split_last() else {
            return Err(String::from("a destructuring without a pattern"));
        };
        if alternatives.is_empty() {
            return self.bind_pattern(last);
        }
        let mut names = Vec::new();
        for p in patterns {
            pattern_vars(p, &mut names);
        }
        let null = self.konst(OwnedValue::Null);
        let mut shared = Vec::with_capacity(names.len());
        for name in names {
            let s = self.slot()?;
            self.emit(Insn::Dup);
            self.emit(Insn::Const(null));
            self.store_here(s);
            shared.push((name, s));
            self.scope.push(Entry::Var(name, self.cur, s));
        }
        let mut ends = Vec::with_capacity(alternatives.len());
        let outer = self.undo;
        for p in alternatives {
            let alt = self.emit(Insn::DestructureAlt(0));
            let stores = Stores::Shared {
                slots: &shared,
                undo: true,
            };
            // `gen_destructure_alt`: every store of the pattern's block, its keys' too.
            self.undo = true;
            let done = self.pattern(p, &mut Vec::new(), stores);
            self.undo = outer;
            done?;
            ends.push(self.emit(Insn::Jump(0)));
            self.patch(alt);
        }
        let stores = Stores::Shared {
            slots: &shared,
            undo: false,
        };
        self.pattern(last, &mut Vec::new(), stores)?;
        for j in ends {
            self.patch(j);
        }
        Ok(())
    }

    /// A binary operator: the right operand runs first, as in jq (`gen_binop`). A constant right
    /// operand is read where it is kept ([`Insn::BinK`], [`Insn::CmpK`]): it has no effect, no
    /// error and one output, so running it first or not at all is the same, and its input is not
    /// copied for it.
    fn binop(&mut self, left: &'e Expr, right: &'e Expr, op: Insn) -> C {
        if let Some(value) = constant_value(self.code.mode, right) {
            let fused = match op {
                Insn::Bin(op) => Insn::BinK(op, self.konst(value)),
                Insn::Cmp(op) => Insn::CmpK(op, self.konst(value)),
                other => unreachable!("a binary operator: {other:?}"),
            };
            self.subexp(left)?;
            self.emit(fused);
            self.flat &= scalar_literal(right);
            return Ok(());
        }
        // A C function's arguments are subexpressions (`gen_binop`'s `CALL_BUILTIN`).
        self.emit(Insn::Dup);
        self.subexp(right)?;
        self.emit(Insn::Swap);
        self.subexp(left)?;
        self.emit(op);
        Ok(())
    }

    /// Whether the `reduce` `e`, its source a native path generator, is a leaf but for the source
    /// (#8296's review): the same `reduce` over `.` is one under the wide rule ([`is_leaf`]), so
    /// its patterns hold no `?//` (whose alternatives an error after the fold's output must be
    /// able to retry), its init no generator a consumer outside could stop (`first(reduce paths
    /// as $p (range(1e9); .))`, which a leaf would run to its end), and nothing in it has an effect.
    fn folds_in_a_leaf(&self, e: &Expr) -> bool {
        let Expr::Reduce {
            patterns,
            init,
            update,
            ..
        } = e
        else {
            return false;
        };
        let over_identity = Expr::Reduce {
            input: Box::new(Expr::Identity),
            patterns: patterns.clone(),
            init: init.clone(),
            update: update.clone(),
        };
        is_leaf(
            &over_identity,
            Rule {
                wide: true,
                ..self.rule()
            },
        )
    }

    /// Whether the builtin `b`, reached on its own (not collected), runs as one native leaf
    /// ([`native_regex`], [`native_path`], [`native_sort`]) in this pass.
    fn native_builtin(&self, b: &Builtin) -> bool {
        !self.paths
            && !self.shared
            && (native_regex(b) || native_path(b, false) || native_sort(b, false) || native_fold(b))
    }

    /// Compile `e`: `[in] -> [out]`, or a backtrack.
    fn expr(&mut self, e: &'e Expr) -> C {
        if self.undo && !stores_in_block(e) {
            // jq parses an operand of an operator, a call's argument and the rest of what it
            // makes a closure of as a block of its own, which `gen_destructure_alt`'s rewrite of
            // the pattern's `STOREV`s does not reach (#8309).
            self.undo = false;
            let done = self.expr_here(e);
            self.undo = true;
            return done;
        }
        self.expr_here(e)
    }

    /// [`Self::expr`], with [`Self::undo`] as it stands for `e`.
    fn expr_here(&mut self, e: &'e Expr) -> C {
        if let Some(value) = constant_value(self.code.mode, e) {
            let k = self.konst(value);
            self.emit(Insn::Const(k));
            self.flat &= scalar_literal(e);
            return Ok(());
        }
        // A path form the machine runs ([`Code::paths`]); one a native leaf runs is the shipped
        // evaluator's, over the node or the value it is handed, as the shipped route runs it
        // (#8296), and bare `paths`/`leaf_paths` walks the document cursor directly (#8363).
        if is_path_form(e)
            && !matches!(e, Expr::Builtin(b) if self.native_builtin(b))
            && !(!self.staged
                && !self.paths
                && !self.extensions
                && matches!(e, Expr::Builtin(Builtin::Paths | Builtin::LeafPaths)))
        {
            self.saw_path_forms = true;
        }
        match e {
            // A mode the machine's operator code does not follow (#7977 step 10): a call-free
            // subtree is one leaf, run by the shipped evaluator in the mode. `LastUse` walks
            // into pipes, operators and control forms inside it, so emit every death or last
            // read in the subtree once the leaf has run (#8580).
            _ if self.staged && self.staged_leaf(e)? => {
                self.leaf_code(e, false)?;
                self.kills_within(e);
                return Ok(());
            }
            Expr::Identity => {}
            Expr::Paren(inner) => self.expr(inner)?,
            Expr::TrackedVar(tracked) if self.shared => {
                let k = self.konst(tracked.value.clone());
                self.emit(Insn::Const(k));
            }
            Expr::Pipe(stages) => {
                let last = stages.len().saturating_sub(1);
                let mut i = 0;
                while i < stages.len() {
                    let s = &stages[i];
                    if i < last {
                        if let Some((f, fold, tail)) = self.map_fold(s, &stages[i + 1..]) {
                            self.map_fold_code(f, fold)?;
                            // Neither stage went through `expr_here`, whose end drops what a
                            // last read in it leaves dead (`$x` in `(map(. + $x[0]))`).
                            // `LastUse` walks through `Paren`, putting the kill on the inner
                            // `map(f)` node itself.
                            self.kills_after(strip(s));
                            self.settle_bounded(s);
                            if tail.is_empty() {
                                if i + 1 < last {
                                    self.settle_bounded(&stages[i + 1]);
                                }
                            } else {
                                let tail_last = tail.len() - 1;
                                for (j, t) in tail.iter().enumerate() {
                                    self.expr(t)?;
                                    if j < tail_last || i + 1 < last {
                                        self.settle_bounded(t);
                                    }
                                }
                            }
                            i += 2;
                            continue;
                        }
                        let len = self.chain_len(s, &stages[i + 1..]);
                        if len > 0 {
                            let chain = &stages[i..i + 1 + len];
                            if self.lazy_chain_head(s) {
                                self.lazy_chain_leaf(chain)?;
                            } else {
                                self.leaf_code_over(Expr::pipe(chain.to_vec()), &[], true)?;
                            }
                            // The chain is one leaf built from copies of its stages, none of which
                            // went through `expr_here` (#8580).
                            for stage in chain {
                                self.kills_within(stage);
                            }
                            i += 1 + len;
                            continue;
                        }
                    }
                    self.expr(s)?;
                    if i < last {
                        self.settle_bounded(s);
                    }
                    i += 1;
                }
            }
            Expr::Comma(items) => match items.split_last() {
                None => {
                    self.emit(Insn::Backtrack);
                }
                Some((last, init)) => {
                    let before = self.flat;
                    let mut ends = Vec::new();
                    for item in init {
                        let f = self.emit(Insn::Fork(0));
                        self.expr(item)?;
                        ends.push(self.emit(Insn::Jump(0)));
                        self.patch(f);
                    }
                    // The last branch runs once every branch before it has ended, their fork
                    // points spent, so it starts on the spine the comma started on (#8060), as
                    // the shipped tail loop runs the branches before it and goes on in it. What
                    // follows the comma is also reached from the earlier branches, with their
                    // fork points live.
                    self.flat = before;
                    self.expr(last)?;
                    self.flat &= init.is_empty();
                    for j in ends {
                        self.patch(j);
                    }
                }
            },
            Expr::Arithmetic {
                op, left, right, ..
            } => self.binop(left, right, Insn::Bin(*op))?,
            Expr::Compare { op, left, right } => {
                let type_lit = if !self.staged && matches!(op, CompareOp::Eq | CompareOp::Ne) {
                    match (strip(left), strip(right)) {
                        (Expr::Builtin(Builtin::Type), Expr::Literal(Literal::String(s)))
                        | (Expr::Literal(Literal::String(s)), Expr::Builtin(Builtin::Type)) => {
                            Some(s.as_str())
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(name) = type_lit {
                    self.emit(Insn::IsType(type_name_bit(name), *op == CompareOp::Ne));
                } else {
                    self.binop(left, right, Insn::Cmp(*op))?;
                }
            }
            Expr::And(lhs, rhs) => {
                self.emit(Insn::Dup);
                self.expr(lhs)?;
                let f = self.emit(Insn::JumpF(0));
                self.expr(rhs)?;
                self.emit(Insn::ToBool);
                let j = self.emit(Insn::Jump(0));
                self.patch(f);
                let k = self.konst(OwnedValue::Bool(false));
                self.emit(Insn::Const(k));
                self.patch(j);
            }
            Expr::Or(lhs, rhs) => {
                self.emit(Insn::Dup);
                self.expr(lhs)?;
                let f = self.emit(Insn::JumpF(0));
                let k = self.konst(OwnedValue::Bool(true));
                self.emit(Insn::Const(k));
                let j = self.emit(Insn::Jump(0));
                self.patch(f);
                self.expr(rhs)?;
                self.emit(Insn::ToBool);
                self.patch(j);
            }
            Expr::Not => {
                self.emit(Insn::Not);
            }
            Expr::Negate(inner) if !is_leaf(e, self.rule()) => {
                self.expr(inner)?;
                self.emit(Insn::Negate);
            }
            // `gen_definedor`.
            Expr::Alternative(a, b) => {
                let found = self.slot()?;
                self.emit(Insn::SetSlot(found, false));
                let f = self.emit(Insn::Fork(0));
                self.expr(a)?;
                self.emit(Insn::Dup);
                let back = self.emit(Insn::JumpF(0));
                if self.undo {
                    // Inside a pattern but the last of a `?//` chain (#8309): `STOREVN`, so a
                    // backtrack past an output of `a` clears the flag, and `b` runs after it.
                    let yes = self.konst(OwnedValue::Bool(true));
                    self.emit(Insn::Dup);
                    self.emit(Insn::Const(yes));
                    self.emit(Insn::StoreN(found));
                } else {
                    self.emit(Insn::SetSlot(found, true));
                }
                let out = self.emit(Insn::Jump(0));
                self.patch(back);
                let back_at = self.emit(Insn::Backtrack);
                self.patch(f);
                self.emit(Insn::JumpIfSet(found, back_at));
                self.expr(b)?;
                self.patch(out);
                // The shipped route hands on `//`'s outputs as values (#8314).
                self.detach();
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.emit(Insn::Dup);
                // `gen_cond`: the condition a subexpression.
                self.subexp(cond)?;
                self.settle_bounded(cond);
                let f = self.emit(Insn::JumpF(0));
                // Each branch starts where the condition left the spine (#8060).
                let settled = self.flat;
                self.expr(then_branch)?;
                let j = self.emit(Insn::Jump(0));
                let then_flat = self.flat;
                self.patch(f);
                self.flat = settled;
                self.expr(else_branch)?;
                self.flat &= then_flat;
                self.patch(j);
            }
            Expr::Try { expr: body, catch } => self.try_(body, catch.as_deref())?,
            Expr::Optional(inner) => match &**inner {
                Expr::Iterate => {
                    self.emit(Insn::Each(true));
                }
                _ if is_leaf(e, self.rule()) => {
                    self.leaf(e)?;
                    // The operand's own nodes ran in the leaf, not through `expr_here` (#8580).
                    self.kills_within(inner);
                }
                // `gen_index_opt`: only the get's own error is dropped.
                Expr::IndexExpr { target, key } if constructs(e, self.rule()) => {
                    self.index_expr(target, key, true)?;
                    self.kills_after(inner);
                }
                Expr::SliceExpr { target, start, end } if constructs(e, self.rule()) => {
                    self.slice_expr(target, start.as_deref(), end.as_deref(), true)?;
                    self.kills_after(inner);
                }
                _ => self.try_(inner, None)?,
            },
            Expr::Error(None) => {
                self.emit(Insn::Raise);
            }
            // A call-free `[...]`, `reduce` or `last` takes every output of the generators it
            // runs, so it is one leaf, `.[]` and `range` included (#7977 step 3): `Interp::eval`
            // builds `[range(1e6)]` in one pass, where the machine's own code takes a fork point
            // and a backtrack per element.
            Expr::Array(_) | Expr::Reduce { .. } | Expr::LastExpr(_)
                if self.wide
                    && is_leaf(
                        e,
                        Rule {
                            wide: true,
                            ..self.rule()
                        },
                    ) =>
            {
                self.leaf(e)?;
            }
            // `[R]` of a native regex builtin is one native leaf too, as the shipped evaluator
            // collects it, rather than a fork point and a backtrack per match (#7977 step 7), and
            // so is `[G]` of a path generator (`[paths]`, `[tostream]`, #8248).
            Expr::Array(inner)
                if self.wide && !self.paths && !self.shared && collects_native(inner) =>
            {
                self.leaf_code(e, true)?;
            }
            // A `reduce` over a native path generator whose patterns, init and update hold nothing
            // only the machine runs is one native leaf too (#8296): the existing evaluator folds
            // each path as `paths(f)` produces it (#987), where the machine took them collected.
            // The rest of the `reduce` must be what a leaf may hold ([`folds_in_a_leaf`]).
            Expr::Reduce { input: source, .. }
                if self.wide
                    && !self.staged
                    && !self.paths
                    && !self.shared
                    && collects_native(source)
                    && over_node(e)
                    && self.folds_in_a_leaf(e)
                    && !any_subexpr(e, &mut needs_the_machine) =>
            {
                self.leaf_code(e, true)?;
            }
            Expr::Error(Some(msg)) => {
                self.expr(msg)?;
                self.emit(Insn::Raise);
            }
            Expr::Iterate => {
                self.emit(Insn::Each(false));
            }
            // `gen_reduce`.
            Expr::Reduce {
                input: source,
                patterns,
                init,
                update,
            } => {
                let mark = self.scope.len();
                self.emit(Insn::Dup);
                self.expr(init)?;
                // The shipped route folds a value, not a node (#8314).
                self.detach();
                let acc = self.slot()?;
                self.emit(Insn::Store(acc));
                let f = self.emit(Insn::Fork(0));
                self.emit(Insn::DupN);
                // A `reduce` takes every output of its source, so a path generator there is one
                // native leaf, as under a `[...]` (#8248), unless compiling for a shared value
                // (#8391), its patterns or update can exit early, or `source` streams via
                // [`super::PathWalk`] (`paths`, `leaf_paths`, #8533).
                if self.wide
                    && !self.paths
                    && !self.shared
                    && collects_native(source)
                    && !matches!(
                        strip(source),
                        Expr::Builtin(Builtin::Paths | Builtin::LeafPaths)
                    )
                    && !patterns.iter().any(pattern_exits_early)
                    && !any_subexpr(update, &mut exits_early)
                {
                    self.leaf_code(source, true)?;
                } else {
                    self.expr(source)?;
                }
                self.bind_patterns(patterns)?;
                self.emit(Insn::LoadMove(0, acc));
                self.expr(update)?;
                self.store_here(acc);
                self.emit(Insn::Backtrack);
                self.code.collects.push(self.here());
                self.patch(f);
                self.emit(Insn::LoadMove(0, acc));
                // A fold over a value, its state detached, answers a value.
                self.owned_top = self.detaches_here();
                self.scope.truncate(mark);
            }
            // `gen_foreach`.
            Expr::Foreach {
                input: source,
                patterns,
                init,
                update,
                extract,
            } => {
                let mark = self.scope.len();
                self.emit(Insn::Dup);
                self.expr(init)?;
                self.detach();
                let state = self.slot()?;
                self.emit(Insn::Store(state));
                let f = self.emit(Insn::Fork(0));
                // jq 1.8's `DUP`, where 1.7.1 has `reduce`'s `DUPN`: every INIT output's SOURCE
                // reads the fold's own input, not a `null` left by the one before (#7519,
                // jqlang/jq#3266), as `succinctly jq` answers on its other routes.
                self.emit(Insn::Dup);
                self.expr(source)?;
                self.bind_patterns(patterns)?;
                self.emit(Insn::LoadMove(0, state));
                self.expr(update)?;
                self.emit(Insn::Dup);
                self.store_here(state);
                if let Some(x) = extract {
                    self.expr(x)?;
                }
                let out = self.emit(Insn::Jump(0));
                self.patch(f);
                self.emit(Insn::Backtrack);
                self.patch(out);
                self.scope.truncate(mark);
            }
            // `gen_collect`.
            Expr::Array(inner) => {
                let acc = self.slot()?;
                self.emit(Insn::NewAcc(acc));
                let f = self.emit(Insn::Fork(0));
                self.expr(inner)?;
                self.emit(Insn::Append(acc));
                self.emit(Insn::Backtrack);
                self.code.collects.push(self.here());
                self.patch(f);
                self.emit(Insn::LoadAcc(acc));
            }
            // `gen_label`: a `try` whose handler stops this label's break.
            Expr::Label { name, body } => {
                let s = self.slot()?;
                let stops = self.code.funcs[self.cur as usize].prelude;
                self.emit(Insn::Label(s, stops));
                // The shipped route runs a program's own `label` body over the value of its input
                // (#8314); the prelude's own labels (`limit`, `first`) are its native builtins.
                if !stops {
                    self.detach();
                }
                self.scope.push(Entry::Label(name, self.cur, s));
                self.expr(body)?;
                self.scope.pop();
                self.emit(Insn::TryEnd);
            }
            Expr::Break(name) => {
                let (level, idx) = self
                    .find_label(name)
                    .ok_or_else(|| format!("$*label-{name} is not defined"))?;
                self.emit(Insn::Break(level, idx));
            }
            Expr::FuncDef {
                name,
                params,
                body,
                then,
                ..
            } => {
                let depth = self.inner_depth()?;
                let f = self.new_func(name, params.len(), depth, Self::value_modes(params, body));
                self.scope
                    .push(Entry::Def(name, params.len(), f, Some(self.cur)));
                self.deferred
                    .push((f, Body::Def(params, body), self.scope.clone()));
                self.expr(then)?;
                self.scope.pop();
            }
            Expr::FuncCall {
                name,
                args,
                builtin_fallback,
            } => match self.find_func(name, args.len()) {
                Some(Entry::Def(_, _, func, owner)) => {
                    self.reach(func);
                    let level = owner.map_or(NO_LEVEL, |o| self.level(o));
                    let args: Vec<&'e Expr> = args.iter().collect();
                    self.call_func(Callee::Def { func, level }, func, &args)?;
                    if func == self.cur {
                        self.self_calls.push(self.here() - 1);
                    }
                }
                Some(Entry::Param(_, f, idx)) => {
                    let level = self.level(f);
                    let crossing = self.crossing(0);
                    self.emit(Insn::Call {
                        callee: Callee::Param { level, idx },
                        args: Box::new([]),
                        tail: Tail::No,
                        crossing,
                    });
                }
                _ => match builtin_fallback {
                    Some(fallback) => self.expr(fallback)?,
                    // Only a prelude body reaches the C function: a program's own call of it is
                    // jq's `not defined`, which the shipped route answers.
                    None if name == "_sp_hook_match_impl"
                        && args.len() == 3
                        && self.code.funcs[self.cur as usize].prelude =>
                    {
                        self.match_impl(args)?;
                    }
                    None if args.len() == 1 && self.code.funcs[self.cur as usize].prelude => {
                        match Hook::named(name) {
                            Some(hook) => self.hook(hook, &args[0])?,
                            None => self.prelude_call(name, &[&args[0]])?,
                        }
                    }
                    None => {
                        let args: Vec<&'e Expr> = args.iter().collect();
                        self.prelude_call(name, &args)?;
                    }
                },
            },
            // A `$name` no binding reaches yields nothing where the mode says so (yq,
            // `UNBOUND_VARIABLE_YIELDS_NOTHING`), as an `empty`.
            Expr::Var(name)
                if self.rules.unbound_variable_yields_nothing
                    && !name.starts_with(LOADVN)
                    && self.find_var(name).is_none() =>
            {
                self.emit(Insn::Backtrack);
            }
            Expr::Var(name) if !name.starts_with(LOADVN) => {
                let (level, idx) = self
                    .find_var(name)
                    .ok_or_else(|| format!("${name} is not bound"))?;
                // The shipped route reads a variable as a value, or at a position it gave the
                // binding by the source's form (#8314).
                if self.extensions && !self.code.funcs[self.cur as usize].prelude {
                    self.emit(Insn::OwnSlot(level, idx));
                }
                if level == 0 && self.last.contains_key(&(e as *const Expr as usize)) {
                    self.emit(Insn::LoadLast(level, idx));
                } else {
                    self.emit(Insn::Load(level, idx));
                }
                self.owned_top = self.detaches_here();
            }
            Expr::As {
                expr: source,
                var,
                body,
            } if !is_bound_inside(var, body) => {
                self.emit(Insn::Dup);
                // `gen_destructure`: the source a subexpression.
                self.subexp(source)?;
                self.settle_bounded(source);
                // A source that kept the spine has one value, which the shipped tail loop binds
                // and goes on in the body (#8060): the body is on the spine the source left.
                let settled = self.flat;
                let s = self.slot()?;
                self.emit(Insn::Store(s));
                // The shipped route runs an `as` body over the value of its input (#8314).
                self.detach();
                self.flat = settled;
                self.scope.push(Entry::Var(var, self.cur, s));
                self.last_uses(var, s, body);
                self.expr(body)?;
                self.scope.pop();
            }
            // `inside(xs)`, which the parser binds as `xs as $v | inside($v)` (#7474): jq's
            // definition takes a closure (`. as $x | xs | contains($x)`), as `Interp` runs it
            // (#7843). One that a leaf may hold is one; otherwise its prelude body runs, so an
            // `xs` that calls a `def` is taken too (#8311).
            Expr::As {
                expr: source,
                var,
                body,
            } if is_bound_inside(var, body) && !is_leaf(e, self.rule()) => {
                self.prelude_call("_sp_inside", &[source])?;
            }
            Expr::AsPattern {
                expr: source,
                patterns,
                body,
            } => {
                let mark = self.scope.len();
                self.emit(Insn::Dup);
                self.subexp(source)?;
                self.bind_patterns(patterns)?;
                self.detach();
                let bound: Vec<(&str, u16)> = self.scope[mark..]
                    .iter()
                    .filter_map(|entry| match entry {
                        Entry::Var(n, _, s) => Some((*n, *s)),
                        _ => None,
                    })
                    .collect();
                for (n, s) in bound {
                    self.last_uses(n, s, body);
                }
                self.expr(body)?;
                self.scope.truncate(mark);
            }
            Expr::Limit { n, expr: g } => self.prelude_call("_sp_limit", &[n, g])?,
            Expr::FirstExpr(g) => self.prelude_call("_sp_first", &[g])?,
            // `gen_last_1`: jq 1.8.2's `last(g)`, which `succinctly jq` follows (#7518). It is
            // 1.7.1's `reduce g as $item (null; $item)` but for a `g` with no output, which
            // backtracks instead of answering the seed `null`. `g` runs from the entry value the
            // fork point keeps, and its last output is answered in that value's place.
            Expr::LastExpr(g) => {
                let last = self.slot()?;
                let found = self.slot()?;
                self.emit(Insn::SetSlot(found, false));
                let f = self.emit(Insn::Fork(0));
                self.expr(g)?;
                self.emit(Insn::Store(last));
                self.emit(Insn::SetSlot(found, true));
                self.emit(Insn::Backtrack);
                self.code.collects.push(self.here());
                self.patch(f);
                let out = self.emit(Insn::JumpIfSet(found, 0));
                self.emit(Insn::Backtrack);
                self.patch(out);
                self.emit(Insn::LoadMove(0, last));
                // The shipped route hands on `last(g)` as a value when `g` calls (#8314).
                if any_subexpr(g, &mut needs_the_machine) {
                    self.detach();
                }
            }
            Expr::NthExpr { n, expr: g } => self.prelude_call("_sp_nth", &[n, g])?,
            Expr::Until { cond, update } => {
                self.detach();
                self.prelude_call("_sp_until", &[cond, update])?;
                self.owned_top = self.detaches_here();
            }
            Expr::While { cond, update } => {
                // `range/3` runs a `while` of its own, whose cap is `range`'s (#7977).
                let cur = &self.code.funcs[self.cur as usize];
                let tag = (cur.prelude && &*cur.name == "_sp_range").then_some("range");
                self.detach();
                self.prelude_call_tagged("_sp_while", &[cond, update], tag)?;
                self.owned_top = self.detaches_here();
            }
            Expr::Repeat(g) => {
                self.detach();
                self.prelude_call("_sp_repeat", &[g])?;
                self.owned_top = self.detaches_here();
            }
            Expr::RecursiveDescent => self.descend()?,
            // `def range($x): range(0; $x)` and the bytecoded `range/2`.
            Expr::Range {
                from,
                to: Some(to),
                step: None,
            } => {
                self.emit(Insn::Dup);
                self.expr(from)?;
                self.emit(Insn::Swap);
                // `def range($x): range(0; $x)`: range/1's bound is a `$` parameter, a
                // subexpression; range/2's are closures, tracked (`Interp::range`).
                if matches!(**from, Expr::Literal(Literal::Int(0))) {
                    self.subexp(to)?;
                } else {
                    self.expr(to)?;
                }
                self.emit(Insn::Range);
            }
            Expr::Range {
                from,
                to: Some(to),
                step: Some(step),
            } => {
                self.prelude_call("_sp_range", &[from, to, step])?;
                // `$from` is `range`'s first output: passed as the shipped route emits it.
                if let Some(Insn::Call { args, .. }) = self.code.insns.last_mut() {
                    if let Some(first @ ArgSpec::Value) = args.first_mut() {
                        *first = ArgSpec::RangeStart;
                    }
                }
            }
            // `CALL_BUILTIN`: the last argument is the outermost loop.
            Expr::Builtin(Builtin::SetPath(path, value)) => {
                self.emit(Insn::Dup);
                self.subexp(value)?;
                self.emit(Insn::Swap);
                self.emit(Insn::Dup);
                self.subexp(path)?;
                self.emit(Insn::Swap);
                self.emit(Insn::SetPath);
            }
            Expr::Builtin(Builtin::GetPath(path)) if self.shared && !self.tracks => {
                self.emit(Insn::Dup);
                self.subexp(path)?;
                self.emit(Insn::Swap);
                self.emit(Insn::GetPath);
            }
            // `PATH_BEGIN; f; PATH_END`, when `f` is not one leaf (#7977 step 8).
            Expr::Builtin(Builtin::Path(f)) if !is_leaf(e, self.rule()) => {
                let s = self.slot()?;
                self.emit(Insn::PathBegin(s));
                self.saw_tracking = true;
                self.expr(f)?;
                self.emit(Insn::PathEnd(s));
            }
            Expr::Builtin(Builtin::Empty) => {
                self.emit(Insn::Backtrack);
            }
            Expr::Builtin(Builtin::Length) if !self.staged => {
                self.leaf_code(e, false)?;
            }
            // The input builtins (#7977 step 7): the reads the shipped evaluators make, run at
            // the point jq runs them, never inside a leaf ([`blocks_leaf`]).
            Expr::Builtin(Builtin::Input) => {
                self.emit(Insn::Input);
            }
            Expr::Builtin(Builtin::Inputs) => {
                self.emit(Insn::Inputs);
            }
            Expr::Builtin(Builtin::InputLineNumber) => {
                self.emit(Insn::InputLineNumber);
            }
            // `sort_by(f)` and `group_by(f)` answer every element of their input: their keys,
            // `map([f])`, are one leaf, which reads a node of the document through its index, and
            // the helper sorts the input's own elements (#8311). As one native leaf over the node
            // the shipped evaluator sorted the node's cursors, and its output was then decoded
            // whole from them; over a value, written out and indexed again for the existing
            // evaluator (the bridge).
            Expr::Builtin(b @ (Builtin::SortBy(f) | Builtin::GroupBy(f)))
                if !self.paths && native_sort(b, false) && self.keys_leaf(f) =>
            {
                let hook = if matches!(b, Builtin::SortBy(_)) {
                    Hook::SortBy
                } else {
                    Hook::GroupBy
                };
                self.emit(Insn::Dup);
                self.subexp_begin();
                self.leaf_over(keys_of(f), &[])?;
                self.subexp_end();
                self.emit(Insn::Swap);
                self.emit(Insn::Hook(hook));
            }
            // `paths` and `leaf_paths` whose outputs are not collected (#8357, #8533): one native
            // leaf the machine walks over its input a path at a time ([`LeafCode::walks`]), as the
            // prelude's `path(..)` bodies stream them, without their interpreted steps. Not in a
            // program with an extension: every native leaf there runs on the shipped evaluator
            // over the node ([`LeafCode::path`], #8314), which would build every path before the
            // first is used (#8248), so there it runs the prelude's body, as before.
            Expr::Builtin(Builtin::Paths | Builtin::LeafPaths)
                if !self.staged && !self.paths && !self.extensions =>
            {
                let kind = if matches!(e, Expr::Builtin(Builtin::LeafPaths)) {
                    WalkPaths::Leaves
                } else {
                    WalkPaths::All
                };
                self.leaf_code_with(e.clone(), &[], true, Some(kind))?;
            }
            Expr::Builtin(b) if self.native_builtin(b) => {
                self.leaf_code(e, true)?;
            }
            // #8391: in `compile_for_value` (`self.shared`), `del(p)` and `pick(p)` over static
            // path chain(s) compile with `ChainWalk` directly instead of calling
            // `_sp_del`/`_sp_pick` (whose `path(f)` closure parameter would emit `PathBegin` and
            // set `code.identities`), so `shared_value_code` accepts them without delegating back
            // to the re-index bridge.
            Expr::Builtin(Builtin::Del(f))
                if self.shared && !self.paths && static_chains(f).is_some() =>
            {
                const DELETED: &str = "%del_paths";
                let chains = static_chains(f).expect("checked above");
                let input = self.slot()?;
                let acc = self.slot()?;
                let dels = self.slot()?;
                self.emit(Insn::Dup);
                self.emit(Insn::Store(input));
                self.emit(Insn::NewAcc(acc));
                for chain in chains {
                    self.code.chains.push(chain);
                    let k =
                        u32::try_from(self.code.chains.len() - 1).map_err(|_| "too many chains")?;
                    let next = self.emit(Insn::Fork(0));
                    self.emit(Insn::ChainWalk(k, input, NO_SLOT));
                    self.emit(Insn::Append(acc));
                    self.emit(Insn::Backtrack);
                    self.patch(next);
                }
                self.emit(Insn::LoadAcc(acc));
                self.emit(Insn::Dup);
                self.emit(Insn::Store(dels));
                self.emit(Insn::LoadMove(0, input));
                let delete = Expr::Builtin(Builtin::DelPaths(Box::new(Expr::Var(String::from(
                    DELETED,
                )))));
                self.leaf_code_over(delete, &[(String::from(DELETED), dels)], false)?;
                self.emit(Insn::Kill(dels));
            }
            Expr::Builtin(Builtin::Pick(f))
                if self.shared && !self.paths && static_chains(f).is_some() =>
            {
                let chains = static_chains(f).expect("checked above");
                let input = self.slot()?;
                let acc = self.slot()?;
                let at = self.slot()?;
                self.emit(Insn::Dup);
                self.emit(Insn::Store(input));
                self.emit(Insn::Dup);
                let null = self.konst(OwnedValue::Null);
                self.emit(Insn::Const(null));
                self.emit(Insn::Store(acc));
                for chain in chains {
                    self.code.chains.push(chain);
                    let k =
                        u32::try_from(self.code.chains.len() - 1).map_err(|_| "too many chains")?;
                    let done = self.emit(Insn::Fork(0));
                    self.emit(Insn::ChainWalk(k, input, at));
                    self.emit(Insn::Dup);
                    self.emit(Insn::Load(0, at));
                    self.emit(Insn::Dup);
                    self.emit(Insn::LoadMove(0, acc));
                    self.emit(Insn::SetPath);
                    self.emit(Insn::Store(acc));
                    self.emit(Insn::Backtrack);
                    self.patch(done);
                }
                self.emit(Insn::LoadMove(0, acc));
                self.emit(Insn::Kill(input));
                self.emit(Insn::Kill(at));
            }
            // `map(f)` whose `[.[] | f]` is one leaf (#8352): jq defines `map(f)` as
            // `[.[] | f]`, so it runs as that collect does when written out, one pass of
            // `Interp::eval`, where the prelude's body took a fork point, a backtrack and a call
            // of `f` per element on the machine (1.33x the shipped route's instructions for
            // `map(. + 1)`). An `f` that calls a `def`, or holds what no leaf may, keeps the body.
            // Only over an input known to be a value ([`Self::owned_top`]): over a node of the
            // document the leaf reads each element through the interpreter, where the body's
            // `Each` and `BinK` read it in place (the leaf was 1.16-1.20x the body's instructions
            // on `map(. + 1)` over a file of numbers).
            Expr::Builtin(Builtin::Map(f))
                if self.wide
                    && self.owned_top
                    && is_leaf(
                        &map_as_collect(f),
                        Rule {
                            wide: true,
                            ..self.rule()
                        },
                    ) =>
            {
                self.leaf_over(map_as_collect(f), &[])?;
            }
            // A type filter over an owned value, natively (#7946's review); a node of the
            // document still runs the prelude's definition.
            Expr::Builtin(b)
                if self.code.mode == EvalTag::Jq
                    && type_filter(b).is_some()
                    && !self.detaches_here() =>
            {
                self.type_filter(b)?;
            }
            // `recurse`, which is `..` (#7946's review).
            Expr::Builtin(Builtin::Recurse) => self.descend()?,
            Expr::Builtin(b) => match prelude_call(b) {
                Some((name, args)) => {
                    let detached = detaches(b, &args) && self.detaches_here();
                    if detached {
                        self.detach();
                    }
                    self.prelude_call(name, &args)?;
                    // What it answers over a value is a value.
                    self.owned_top = detached;
                }
                None if constructs(e, self.rule()) => self.c_call(b)?,
                None => self.leaf(e)?,
            },
            // A node holding what no leaf may (#7977 step 7) runs as jq's code for it, its
            // operands on the machine; a node that can be one leaf still is ([`constructs`]).
            Expr::Object(entries) if constructs(e, self.rule()) => self.object(entries)?,
            Expr::StringInterpolation(parts) if constructs(e, self.rule()) => {
                self.interpolation(parts)?;
            }
            Expr::IndexExpr { target, key } if constructs(e, self.rule()) => {
                self.index_expr(target, key, false)?;
            }
            Expr::SliceExpr { target, start, end } if constructs(e, self.rule()) => {
                self.slice_expr(target, start.as_deref(), end.as_deref(), false)?;
            }
            // The assignments (#7977 step 8), as jq's parser spells them: `p = v` is
            // `_assign(p; v)` and `p |= u` is `_modify(p; u)`, prelude bodies the machine runs;
            // one that can be a leaf is one.
            Expr::Assign { path, value }
                if self.shared && !self.paths && static_chain(path).is_some() =>
            {
                let chain = static_chain(path).expect("checked above");
                let val = self.slot()?;
                let acc = self.slot()?;
                self.emit(Insn::Dup);
                self.subexp(value)?;
                self.emit(Insn::Store(val));
                self.emit(Insn::Dup);
                self.emit(Insn::Store(acc));
                let null = self.konst(OwnedValue::Null);
                self.emit(Insn::Const(null));
                self.code.chains.push(chain);
                let k = u32::try_from(self.code.chains.len() - 1).map_err(|_| "too many chains")?;
                let done = self.emit(Insn::Fork(0));
                self.emit(Insn::ChainWalk(k, acc, NO_SLOT));
                self.emit(Insn::Dup);
                self.emit(Insn::Load(0, val));
                self.emit(Insn::Swap);
                self.emit(Insn::Dup);
                self.emit(Insn::LoadMove(0, acc));
                self.emit(Insn::SetPath);
                self.emit(Insn::Store(acc));
                self.emit(Insn::Backtrack);
                self.patch(done);
                self.emit(Insn::LoadMove(0, acc));
                self.emit(Insn::Kill(val));
            }
            Expr::Assign { path, value } if !is_leaf(e, self.rule()) => {
                self.prelude_call("_sp_assign", &[path, value])?;
            }
            // In a program that holds no path target but static ones, no `|=` runs while the
            // register tracks a path ([`asks_identity`]), so its fold is compiled in place
            // (#8248), unless a `?//` could rerun part of it; elsewhere it is the prelude's
            // `_modify`, register traffic and all.
            Expr::Update { path, filter }
                if !is_leaf(e, self.rule()) && !self.paths && !self.alternatives =>
            {
                self.modify(path, filter)?;
            }
            Expr::Update { path, filter } if !is_leaf(e, self.rule()) => {
                self.prelude_call("_sp_modify", &[path, filter])?;
            }
            Expr::CompoundAssign { op, path, value }
                if !self.paths && !self.alternatives && static_chain(path).is_some() =>
            {
                let chain = static_chain(path).expect("checked above");
                let arith_op = match op {
                    AssignOp::Add => ArithOp::Add,
                    AssignOp::Sub => ArithOp::Sub,
                    AssignOp::Mul(flags) => ArithOp::Mul(*flags),
                    AssignOp::Div => ArithOp::Div,
                    AssignOp::Mod => ArithOp::Mod,
                };
                self.compound_chain(chain, value, Some(arith_op))?;
            }
            Expr::CompoundAssign { op, path, value } if !is_leaf(e, self.rule()) => {
                let name = match op {
                    AssignOp::Add => "_sp_upd_add",
                    AssignOp::Sub => "_sp_upd_sub",
                    AssignOp::Mul(_) => "_sp_upd_mul",
                    AssignOp::Div => "_sp_upd_div",
                    AssignOp::Mod => "_sp_upd_mod",
                };
                self.update_with(name, path, value)?;
            }
            Expr::AlternativeAssign { path, value }
                if !self.paths && !self.alternatives && static_chain(path).is_some() =>
            {
                let chain = static_chain(path).expect("checked above");
                self.compound_chain(chain, value, None)?;
            }
            Expr::AlternativeAssign { path, value } if !is_leaf(e, self.rule()) => {
                self.update_with("_sp_upd_alt", path, value)?;
            }
            // jq's `LOADVN` (`$$$$v`), which only the prelude's `_modify` spells: the value
            // moved out, `null` left in its place.
            Expr::Var(name) if name.starts_with(LOADVN) => {
                let (level, idx) = self
                    .find_var(&name[LOADVN.len()..])
                    .ok_or_else(|| format!("${name} is not bound"))?;
                self.emit(Insn::LoadMove(level, idx));
            }
            Expr::Field(_) | Expr::Index { key: None, .. } if !self.staged => {
                self.leaf_code(e, false)?;
            }
            _ => self.leaf(e)?,
        }
        self.kills_after(e);
        Ok(())
    }

    /// Drop the variables whose last read is in `e` ([`LastUse`]), now that `e`'s code has run:
    /// at the end of [`Self::expr_here`], and after any node compiled without it (the
    /// [`Self::map_fold`] pair, #8377).
    fn kills_after(&mut self, e: &Expr) {
        if let Some(slots) = self.kills.get(&(e as *const Expr as usize)) {
            for s in slots.clone() {
                self.emit(Insn::Kill(s));
            }
        }
    }

    /// Whether `e` or any node inside it holds a last-use death ([`Self::kills`] or
    /// [`Self::last`]) that [`Self::kills_within`] will emit once the leaf ends (#8580).
    fn has_kills_within(&self, e: &Expr) -> bool {
        any_subexpr(e, &mut |n| {
            let at = n as *const Expr as usize;
            self.kills.contains_key(&at) || self.last.contains_key(&at)
        })
    }

    /// Prefix of `rest` before a stage that ignores the chain's output ([`is_input_free`]) once an
    /// earlier stage in the chain already finished a variable's last read (#8580): fusing that
    /// stage into the same leaf would hold the dead variable alive across it (e.g.
    /// `sort_by(. + $x[0]) | .[0] | [range(3000000)] | length`).
    fn kill_cut(&self, head: &Expr, rest: &[Expr]) -> usize {
        if self.kills.is_empty() && self.last.is_empty() {
            return rest.len();
        }
        let mut dead = self.has_kills_within(head);
        for (i, stage) in rest.iter().enumerate() {
            if dead && is_input_free(stage) {
                return i;
            }
            dead |= self.has_kills_within(stage);
        }
        rest.len()
    }

    /// [`Self::kills_after`] for `e` and every node inside it, after `e` ran as one leaf
    /// (#8580): [`LastUse`] walks into a pipe's stages, an `Optional`'s operand, and a staged
    /// leaf's subtrees, so it may have put a variable's death (`kills`) or last bare read
    /// (`last`) on a node inside a leaf, which no `expr_here` reaches. Every read in the leaf
    /// is done when it ends, and a leaf is call-free, so the only slots killed are those of
    /// variables bound outside it.
    fn kills_within(&mut self, e: &Expr) {
        if self.kills.is_empty() && self.last.is_empty() {
            return;
        }
        let mut slots = Vec::new();
        any_subexpr(e, &mut |n| {
            let at = n as *const Expr as usize;
            if let Some(dead) = self.kills.get(&at) {
                for &s in dead {
                    if !slots.contains(&s) {
                        slots.push(s);
                    }
                }
            }
            if let Some(&s) = self.last.get(&at) {
                if !slots.contains(&s) {
                    slots.push(s);
                }
            }
            false
        });
        for s in slots {
            self.emit(Insn::Kill(s));
        }
    }

    /// In a staged mode ([`Compiler::staged`]): whether `e` is one leaf on the shipped
    /// evaluator, `Ok(false)` when the machine runs it with the code every mode shares, and `Err`
    /// for a node that holds a call whose rule in the mode the machine's code does not follow.
    ///
    /// A leaf is a subtree that holds nothing the shipped evaluator cannot run alone
    /// ([`needs_the_machine`]: no call, no label, no input read), which then runs as
    /// the shipped route runs it, every value rule and every control rule of the mode
    /// included. Of the nodes that hold a call, the machine runs a pipe, a comma, `if`, a
    /// definition, a call of one, `as` and `[...]`, which no rule of [`Rules`] changes, and declines
    /// the rest: an operator, `//`, `select`, `error`, `reduce`, `foreach`, `try`, a label and the
    /// consumers that stop early (whose rules differ, [`Rules`]), and a builtin, a constructor, an
    /// index or a slice over an operand that calls, since the mode's builtins are the shipped
    /// evaluator's and not the prelude's (yq's `1 | map(.)` is `1`).
    fn staged_leaf(&self, e: &Expr) -> Result<bool, String> {
        match e {
            // Nothing to run, or a read the machine makes as every mode makes it.
            Expr::Identity | Expr::Var(_) => return Ok(false),
            _ => {}
        }
        if !any_subexpr(e, &mut needs_the_machine) {
            return Ok(true);
        }
        match e {
            // yq re-emits a context-free stage over an empty context (`empty | 1` is `1`,
            // `yq_empty_context_reemit`), by rules the machine's pipe does not have: a pipe that
            // holds a call is taken only when no stage after its first can re-emit.
            Expr::Pipe(stages)
                if stages
                    .iter()
                    .skip(1)
                    .any(super::super::super::eval::yq_stage_can_reemit) =>
            {
                Err(String::from(
                    "a pipe whose later stage re-emits over an empty context, in yq mode",
                ))
            }
            // `PIPE_EFFECTS_RUN_DEPTH_FIRST` is false (yq): yq collects a pipe's stage before the
            // next one runs, and the shipped yq route does so on some routes and streams the stages
            // depth-first on others, splicing calls and closure arguments in, by rules the machine
            // cannot predict from the program (#8293's reviews, #8294). The two models differ only
            // in which of two errors comes first, when a stage raises after an output while a
            // later one raises on that output. So the machine takes a pipe that holds a call only
            // when no stage before its last can raise after an output: each answers at most once
            // (a call-free stage that `at_most_once` admits) or is a `[...]`, which outputs once
            // its body has run whole. Then both models raise the same error first.
            Expr::Pipe(stages)
                if !self.rules.depth_first()
                    && !stages[..stages.len().saturating_sub(1)]
                        .iter()
                        .all(answers_before_raising_late) =>
            {
                Err(String::from(
                    "a pipe stage before the last that may raise after an output, in yq mode",
                ))
            }
            Expr::Paren(_)
            | Expr::Pipe(_)
            | Expr::Comma(_)
            | Expr::If { .. }
            | Expr::FuncDef { .. }
            | Expr::Array(_) => Ok(false),
            // yq runs the body once with nothing bound when the source yields nothing
            // (`variableLoopSingleChild`: `empty as $x | 1` is `1`): the machine's `as` runs a
            // source that answers once.
            Expr::As { expr: source, .. } if self.answers_once(source) => Ok(false),
            Expr::FuncCall { name, args, .. }
                if matches!(
                    self.find_func(name, args.len()),
                    Some(Entry::Def(_, _, _, Some(_)) | Entry::Param(..))
                ) =>
            {
                Ok(false)
            }
            other => Err(format!(
                "{} over a call, whose rule in this mode the machine does not run",
                variant_name(other)
            )),
        }
    }

    /// Whether `e` answers exactly once (or raises), by its form alone: a literal, `.`, a bound
    /// variable, and an arithmetic or a comparison of such operands. In a staged mode the machine
    /// binds only such a source ([`Self::staged_leaf`], [`Self::call_func`]).
    fn answers_once(&self, e: &Expr) -> bool {
        match e {
            Expr::Literal(_) | Expr::Identity => true,
            Expr::Var(name) => self.find_var(name).is_some(),
            Expr::Paren(inner) | Expr::Negate(inner) => self.answers_once(inner),
            Expr::Arithmetic { left, right, .. } | Expr::Compare { left, right, .. } => {
                self.answers_once(left) && self.answers_once(right)
            }
            _ => false,
        }
    }

    /// Mark the last reads of `$name` (bound to local slot `slot`) in `body`, its scope.
    fn last_uses(&mut self, name: &str, slot: u16, body: &Expr) {
        if !self.moves {
            return;
        }
        let mut live = LastUse {
            name,
            last: Vec::new(),
            kills: Vec::new(),
            excluded: false,
        };
        live.walk(body, false);
        if live.excluded {
            return;
        }
        for at in live.last {
            self.last.insert(at, slot);
        }
        for at in live.kills {
            self.kills.entry(at).or_default().push(slot);
        }
    }

    /// `_match_impl(re; mode; test)`, a C function (`CALL_BUILTIN`): each argument a subexp on
    /// the input, the last the outermost loop (`expand_call_arglist`, as `Interp::c_args` runs
    /// them), then [`Insn::MatchImpl`] over their values.
    fn match_impl(&mut self, args: &'e [Expr]) -> C {
        for arg in args.iter().rev() {
            self.emit(Insn::Dup);
            self.subexp(arg)?;
            self.emit(Insn::Swap);
        }
        self.emit(Insn::MatchImpl);
        Ok(())
    }

    /// How many stages of `rest` after `head` join `head` in one leaf (#8311, #8364, #8377,
    /// #8408): `head` is `sort_by(f)`, `group_by(f)` or `reverse` that runs natively
    /// ([`native_builtin`]), or an input-reading `[...]` collector (`Expr::Array`) or `map(f)`
    /// ([`Self::lazy_chain_head`]) over a potential document node (`!self.owned_top`), and each
    /// chained stage holds nothing only the machine runs ([`needs_the_machine`]) and no path form,
    /// and answers at most once by its form ([`at_most_once`]). Such a head produces a lazy cursor
    /// or mapped sequence over a document node, which the machine would materialize whole at the
    /// leaf boundary (or collect eagerly via `_sp_map`), where the shipped evaluator keeps the
    /// sequence lazy so the stages after it read only what they use (`sort_by(.age) | .[0].id`,
    /// `reverse | length`, `[.[]] | length`, `map(. + 1) | .[:5]`, `map(.) | .[0]`), as the
    /// shipped route runs them ([`over_node`]). `sort_by` and `group_by` join only the whole tail
    /// of the pipe (otherwise their keys run as one leaf and the helper as an [`Insn::Hook`]);
    /// `reverse` joins the longest prefix whose stages are also one leaf ([`is_leaf`]), so every
    /// fused `reverse` chain has a [`SortLeaf`] over an owned array; and `[...]` / `map(f)` join
    /// the longest prefix whose lowered stages ([`lower_for_owned`]) are one leaf, so over an
    /// owned value `Interp::eval` runs the chain directly without the re-index bridge. Each stage
    /// answers at most once, so running the chain to its end first changes nothing. Since #8570
    /// made the shipped evaluator drain non-inert `map` stages atomically before `first`/`.[0]`,
    /// `sort_by` tails and `map` chains no longer need a separate pull-truncation guard (#8650;
    /// [`Self::map_fold`] still runs ahead of `chain_len` for non-inert single-stage `map(f) |
    /// first` so it keeps the machine's fold). The stages are compiled
    /// as one leaf, so the deaths [`LastUse`] put inside them are emitted after it
    /// ([`Self::kills_within`], #8580).
    fn chain_len(&self, head: &Expr, rest: &[Expr]) -> usize {
        if self.staged {
            return 0;
        }
        let rest = &rest[..self.kill_cut(head, rest)];
        if rest.is_empty() {
            return 0;
        }
        match head {
            Expr::Builtin(b @ (Builtin::SortBy(_) | Builtin::GroupBy(_)))
                if self.native_builtin(b) =>
            {
                if rest.iter().all(|stage| self.chain_stage(stage)) {
                    rest.len()
                } else {
                    0
                }
            }
            Expr::Builtin(b @ Builtin::Reverse) if self.native_builtin(b) => {
                let rule = self.rule();
                rest.iter()
                    .take_while(|stage| self.chain_stage(stage) && is_leaf(stage, rule))
                    .count()
            }
            _ if self.lazy_chain_head(head) => {
                let rule = self.rule();
                // A stage that holds a `map` of its own is not read here (#8582).
                rest.iter()
                    .take_while(|stage| {
                        self.chain_stage(stage)
                            && is_leaf(&lower_for_owned(stage), rule)
                            && (matches!(strip(stage), Expr::Builtin(Builtin::Map(_)))
                                || !any_subexpr(stage, &mut |n| {
                                    matches!(n, Expr::Builtin(Builtin::Map(_)))
                                }))
                    })
                    .count()
            }
            _ => 0,
        }
    }

    /// Whether `head` may start a fused lazy `[...]` or `map(f)` chain over a potential document
    /// node ([`Self::chain_len`], #8377, #8408).
    fn lazy_chain_head(&self, head: &Expr) -> bool {
        if !self.wide
            || self.staged
            || self.paths
            || self.shared
            || self.extensions
            || self.owned_top
        {
            return false;
        }
        if self.undo && any_subexpr(head, &mut stores_as_storevn) {
            return false;
        }
        match head {
            Expr::Array(_) if !is_input_free(head) => {
                !any_subexpr(head, &mut needs_the_machine)
                    && !any_subexpr(head, &mut is_path_form)
                    && is_leaf(&lower_for_owned(head), self.rule())
            }
            Expr::Builtin(Builtin::Map(f)) => {
                !any_subexpr(f, &mut needs_the_machine)
                    && !any_subexpr(f, &mut is_path_form)
                    && is_leaf(&lower_for_owned(head), self.rule())
            }
            _ => false,
        }
    }

    /// Emit a fused lazy `[...]` / `map(f)` chain as one leaf (#8377, #8408): `lazy_chain = true`
    /// (with `path = false`) so over a document node `doc_leaf` runs `stages` on `doc.eval`
    /// (keeping `LazySeq` lazy while `doc_memo` stays active so materialized containers preserve
    /// #8251 sharing and #8360 switching), and `native = false` with `owned_expr` lowered so over
    /// an owned value `Interp::eval` runs it directly without the re-index bridge.
    fn lazy_chain_leaf(&mut self, stages: &[Expr]) -> C {
        let last_outputs_value = stages
            .last()
            .is_some_and(|stage| leaf_outputs_values(stage, false));
        let pipe = Expr::pipe(stages.to_vec());
        let lowered = lower_for_owned(&pipe);
        let owned_expr = (lowered != pipe).then_some(lowered);
        self.leaf_code_over(pipe, &[], false)?;
        let leaf = self
            .code
            .leaves
            .last_mut()
            .expect("leaf_code_over just pushed a leaf");
        leaf.lazy_chain = true;
        leaf.owned_expr = owned_expr;
        self.owned_top = last_outputs_value;
        Ok(())
    }

    /// `map(f)` (including parenthesized heads `(map(f))` and owned-value inputs) followed by
    /// `length`, `add`, `first`/`.[0]`, `last`/`.[-1]`, constant `.[k]` (`k > 0` or
    /// `-MAP_FOLD_NEG_MAX <= k < -1`), or a compound stage starting with one (such as `.[0].x` or
    /// `.[2].x.y`) (#8377, #8571): `f`, the fold, and any peeled trailing stages, when the
    /// machine runs the pair as a fold over `.[] | f` that keeps only what the stage reads of the
    /// array ([`Self::map_fold_code`]).
    ///
    /// jq builds the array (`[.[] | f]`) and then reads it, so running `f` on every element in
    /// order and keeping a count, sum, single element, or bounded trailing ring answers what jq
    /// answers, with every effect and error of `f` in jq's order: like jq (and unlike the shipped
    /// route's former lazy `first` under #725, since retired by #8570), no element is skipped, and
    /// for `add` the first catchable `+` error is
    /// deferred until the walk finishes so a later error, `break`, `halt` or effect in `f` takes
    /// precedence as in jq 1.7.1. Not where the register tracks a path or a `?//` pattern stores,
    /// not in `compile_for_value`, not in yq mode, and not in a program with an extension.
    /// `map(f) | first` (or `.[0]` / `.[0].x`) with an inert `f` ([`expr_is_inert`]) over a
    /// potential document node is left to the lazy chain, which reads one element (#8408):
    /// nothing the others would do is observable. The fold runs before [`Self::chain_len`] sees
    /// the pair (#8582), so a `first` after an `f` that can raise never takes the lazy route.
    fn map_fold(
        &self,
        head: &'e Expr,
        rest: &'e [Expr],
    ) -> Option<(&'e Expr, MapFold, Vec<&'e Expr>)> {
        if self.staged || self.tracks || self.shared || self.undo || self.extensions {
            return None;
        }
        let Expr::Builtin(Builtin::Map(f)) = strip(head) else {
            return None;
        };
        let (fold, tail) = peel_map_fold(rest.first()?)?;
        // An `f` that is inert (or inert on object-or-null elements, #8650): over a potential
        // document node the lazy chain ([`Self::chain_len`], #8408) checks the semi-index tags
        // and stops early when unobservable, or drains atomically in O(1) memory otherwise.
        if fold == MapFold::First
            && expr_is_inert_on_obj_or_null(f, false)
            && self.chain_len(head, rest) > 0
        {
            return None;
        }
        Some((f, fold, tail))
    }

    /// The fold [`Self::map_fold`] chose: `gen_collect`'s loop over `.[] | f` (a fork point,
    /// `Each`, `f` inline), each output counted ([`Insn::Count`]), summed ([`Insn::FoldAdd`]),
    /// kept in a slot or pushed into a bounded ring buffer ([`Insn::FoldLastNth`]) rather than
    /// appended to an accumulator, the folded value the answer: `[in] -> [out]`.
    fn map_fold_code(&mut self, f: &'e Expr, fold: MapFold) -> C {
        let acc = self.slot()?;
        let init = self.konst(match fold {
            MapFold::Count => OwnedValue::Int(0),
            MapFold::Add
            | MapFold::First
            | MapFold::Last
            | MapFold::Nth(_)
            | MapFold::LastNth(_) => OwnedValue::Null,
        });
        self.emit(Insn::Dup);
        self.emit(Insn::Const(init));
        self.emit(Insn::Store(acc));
        let aux = match fold {
            MapFold::First | MapFold::Add => {
                let s = self.slot()?;
                self.emit(Insn::SetSlot(s, false));
                Some(s)
            }
            MapFold::Nth(_) => {
                let s = self.slot()?;
                let zero = self.konst(OwnedValue::Int(0));
                self.emit(Insn::Dup);
                self.emit(Insn::Const(zero));
                self.emit(Insn::Store(s));
                Some(s)
            }
            MapFold::Count | MapFold::Last | MapFold::LastNth(_) => None,
        };
        let done = self.emit(Insn::Fork(0));
        self.emit(Insn::Each(false));
        self.expr(f)?;
        match (fold, aux) {
            (MapFold::Count, _) => {
                self.emit(Insn::Count(acc));
            }
            (MapFold::Add, Some(err)) => {
                self.emit(Insn::FoldAdd(acc, err));
            }
            (MapFold::First, Some(found)) => {
                let kept = self.emit(Insn::JumpIfSet(found, 0));
                self.emit(Insn::Store(acc));
                self.emit(Insn::SetSlot(found, true));
                self.emit(Insn::Backtrack);
                self.patch(kept);
                self.emit(Insn::Pop);
            }
            (MapFold::Nth(k), Some(count)) => {
                self.emit(Insn::FoldNth(acc, count, k));
            }
            (MapFold::LastNth(n), _) => {
                self.emit(Insn::FoldLastNth(acc, n as u16));
            }
            _ => {
                self.emit(Insn::Store(acc));
            }
        }
        self.emit(Insn::Backtrack);
        self.code.collects.push(self.here());
        self.patch(done);
        match (fold, aux) {
            (MapFold::Add, Some(err)) => {
                let failed = self.emit(Insn::JumpIfSet(err, 0));
                self.emit(Insn::LoadMove(0, acc));
                let end = self.emit(Insn::Jump(0));
                self.patch(failed);
                self.emit(Insn::LoadMove(0, err));
                self.emit(Insn::Raise);
                self.patch(end);
            }
            (MapFold::LastNth(n), _) => {
                self.emit(Insn::LoadLastNth(acc, n as u16));
            }
            _ => {
                self.emit(Insn::LoadMove(0, acc));
            }
        }
        Ok(())
    }

    /// Whether `stage` may join a native sort or reverse chain ([`Self::chain_len`]).
    fn chain_stage(&self, stage: &Expr) -> bool {
        // No leaf holds what a `?//` alternative's key stores as `STOREVN` (#8309).
        if self.undo && any_subexpr(stage, &mut stores_as_storevn) {
            return false;
        }
        at_most_once(stage)
            && !any_subexpr(stage, &mut needs_the_machine)
            && !any_subexpr(stage, &mut is_path_form)
    }

    /// Whether `map([f])`, the keys of `sort_by(f)` or `group_by(f)`, is one leaf ([`keys_of`]).
    fn keys_leaf(&self, f: &Expr) -> bool {
        is_leaf(&keys_of(f), self.rule())
    }

    /// A C function of one argument a prelude body calls ([`Insn::Hook`], #8311): its argument a
    /// subexp on the input, then the function over its value, as jq's `CALL_BUILTIN` runs
    /// `_sort_by_impl(map([f]))`: every key is computed, `f`'s effects and errors in element
    /// order, before the sort runs.
    fn hook(&mut self, hook: Hook, arg: &'e Expr) -> C {
        // The sort and selection helpers read every element of their input, which the hook
        // materializes whole once the keys are done: materialize it first, so that the keys read
        // owned values, not the document through its index and then the same nodes again (#8299).
        // A run over a value finds nothing to promote.
        if !matches!(hook, Hook::StrIndices) {
            self.emit(Insn::Own);
        }
        self.emit(Insn::Dup);
        self.subexp(arg)?;
        self.emit(Insn::Swap);
        self.emit(Insn::Hook(hook));
        Ok(())
    }

    /// An update-assignment (`gen_update`, `gen_definedor_assign`): `DUP; VALUE; STOREV tmp;
    /// _modify(path; . op $tmp)`. `VALUE` runs tracked, not as a subexpression, each of its
    /// outputs one run of the update from the register it left; `name`, the prelude's
    /// `_sp_upd_*`, is that `_modify` call, taking the value as its `$sp_t` (#7977 step 8).
    fn update_with(&mut self, name: &str, path: &'e Expr, value: &'e Expr) -> C {
        let f = self.prelude_func(name, 2, None)?;
        if self.code.funcs[f as usize].value_params != [false, true] {
            return Err(format!("{name} does not take its value as a value"));
        }
        self.emit(Insn::Dup);
        self.expr(value)?;
        self.emit(Insn::Swap);
        let path = match self.param_ref(path) {
            Some((level, idx)) => ArgSpec::Ref { level, idx },
            None => {
                let l = self.lambda(path)?;
                self.code.funcs[self.cur as usize].lends = true;
                ArgSpec::Lambda(l)
            }
        };
        let crossing = self.crossing(2);
        self.emit(Insn::Call {
            callee: Callee::Def {
                func: f,
                level: NO_LEVEL,
            },
            args: Box::new([path, ArgSpec::Value]),
            tail: Tail::No,
            crossing,
        });
        Ok(())
    }

    /// Static-chain compound arithmetic (`+=`, `-=`, `*=`, `/=`, `%=`) or alternative (`//=`)
    /// update (#8391, #8572): evaluate `value` once against the outer input (or inline a constant
    /// RHS without a slot), then walk `chain` lazily with [`Insn::ChainWalk`] without emitting
    /// `PathBegin`, setting [`Code::identities`], or allocating per-element `Label`/`Fork`/`Break`
    /// or deletion state (`leaf op rhs` and `leaf // rhs` always yield one value or raise).
    fn compound_chain(&mut self, chain: Chain, value: &'e Expr, op: Option<ArithOp>) -> C {
        let rhs_const = constant_value(self.code.mode, value).map(|v| self.konst(v));
        let rhs_slot = if rhs_const.is_some() {
            None
        } else {
            let s = self.slot()?;
            self.emit(Insn::Dup);
            self.subexp(value)?;
            self.emit(Insn::Store(s));
            Some(s)
        };
        let acc = self.slot()?;
        let at = self.slot()?;
        self.emit(Insn::Dup);
        self.emit(Insn::Store(acc));
        let null = self.konst(OwnedValue::Null);
        self.emit(Insn::Const(null));
        self.code.chains.push(chain);
        let k = u32::try_from(self.code.chains.len() - 1).map_err(|_| "too many chains")?;
        let done = self.emit(Insn::Fork(0));
        self.emit(Insn::ChainWalk(k, acc, at));
        match op {
            Some(arith_op) => {
                if let Some(rhs_k) = rhs_const {
                    self.emit(Insn::BinK(arith_op, rhs_k));
                } else {
                    let rhs = rhs_slot.expect("non-constant rhs stored in slot");
                    self.emit(Insn::Dup);
                    self.emit(Insn::Load(0, rhs));
                    self.emit(Insn::Swap);
                    self.emit(Insn::Bin(arith_op));
                }
            }
            None => {
                self.emit(Insn::Dup);
                let use_rhs = self.emit(Insn::JumpF(0));
                self.emit(Insn::Backtrack);
                self.patch(use_rhs);
                if let Some(rhs_k) = rhs_const {
                    self.emit(Insn::Const(rhs_k));
                } else {
                    let rhs = rhs_slot.expect("non-constant rhs stored in slot");
                    self.emit(Insn::Load(0, rhs));
                }
            }
        }
        self.emit(Insn::Dup);
        self.emit(Insn::Load(0, at));
        self.emit(Insn::Dup);
        self.emit(Insn::LoadMove(0, acc));
        self.emit(Insn::SetPath);
        self.emit(Insn::Store(acc));
        self.emit(Insn::Backtrack);
        self.patch(done);
        self.emit(Insn::LoadMove(0, acc));
        self.emit(Insn::Kill(at));
        if let Some(rhs) = rhs_slot {
            self.emit(Insn::Kill(rhs));
        }
        Ok(())
    }

    /// `path |= filter` as the prelude's `_sp_modify` answers it, compiled in place where no
    /// `|=` runs while the register tracks (#8248). `_sp_modify` folds over `path(path)` a pair
    /// `[value, deletions]`: for each path it reads the value there, runs `filter` on it under a
    /// label, writes the first output back (`setpath`) and breaks the label, or, when `filter`
    /// answers nothing, records the path; at the end it deletes what it recorded (`delpaths`).
    /// Here the value and the deletions are two slots, so a path costs about a dozen
    /// instructions where the prelude's body, which builds `[0] + $p`, indexes its pair and marks
    /// every subexpression, cost about fifty-five. The order of what runs, and so every output,
    /// error and label number, is the body's: the paths are generated from the input as `filter`
    /// runs, `getpath` raises before the label, and an error or a `break` out of `filter` leaves
    /// the fold. `[in] -> [out]`.
    fn modify(&mut self, path: &'e Expr, filter: &'e Expr) -> C {
        const DELETED: &str = "%modify_deleted";
        let value = self.slot()?;
        let deleted = self.slot()?;
        let at = self.slot()?;
        let label = self.slot()?;
        let reg = self.slot()?;
        let dels = self.slot()?;
        self.emit(Insn::Dup);
        self.emit(Insn::Store(value));
        self.emit(Insn::NewAcc(deleted));
        let done = if let Some(chain) = static_chain(path) {
            // Walk the chain lazily against `value` without holding an extra handle on the input
            // or any iterated container (#8358): `Const(null)` drops the stack's copy so `value`
            // stays uniquely owned for in-place `SetPath`, errors fire in jq's lazy element order,
            // and nothing tracks a path or asks an identity.
            let null = self.konst(OwnedValue::Null);
            self.emit(Insn::Const(null));
            self.code.chains.push(chain);
            let k = u32::try_from(self.code.chains.len() - 1).map_err(|_| "too many chains")?;
            let done = self.emit(Insn::Fork(0));
            self.emit(Insn::ChainWalk(k, value, at));
            done
        } else {
            let done = self.emit(Insn::Fork(0));
            // `reduce path(path) as $p (...)`: the paths, generated from the input one at a time.
            self.emit(Insn::DupN);
            self.emit(Insn::PathBegin(reg));
            self.saw_tracking = true;
            self.expr(path)?;
            self.emit(Insn::PathEnd(reg));
            self.emit(Insn::Store(at));
            self.emit(Insn::Load(0, at));
            // `getpath($p)` of the value so far.
            self.emit(Insn::Dup);
            self.emit(Insn::Load(0, value));
            self.emit(Insn::GetPath);
            done
        };
        // `label $out | (filter | ., break $out), ...`.
        // A prelude label, as `_sp_modify`'s is: it can stop a `repeat` in `filter`.
        self.emit(Insn::Label(label, true));
        let none = self.emit(Insn::Fork(0));
        self.expr(filter)?;
        // `setpath($p; $v)` on the value, moved out of its slot so a write reuses its storage.
        self.emit(Insn::Dup);
        self.emit(Insn::Load(0, at));
        self.emit(Insn::Dup);
        self.emit(Insn::LoadMove(0, value));
        self.emit(Insn::SetPath);
        self.emit(Insn::Store(value));
        self.emit(Insn::Break(0, label));
        // `filter` answered nothing: the path is deleted at the end.
        self.patch(none);
        self.emit(Insn::Load(0, at));
        self.emit(Insn::Append(deleted));
        self.emit(Insn::Backtrack);
        // `delpaths` of what was recorded, in the order it was. The fork point resumes at the
        // `LOAD_ACC` itself, as a `[...]`'s does, so that an error leaving the fold drops the
        // collector's charge (`Vm::drop_charge`, #8241).
        self.patch(done);
        self.emit(Insn::LoadAcc(deleted));
        self.emit(Insn::Dup);
        self.emit(Insn::Store(dels));
        self.emit(Insn::LoadMove(0, value));
        let delete = Expr::Builtin(Builtin::DelPaths(Box::new(Expr::Var(String::from(
            DELETED,
        )))));
        self.leaf_code_over(delete, &[(String::from(DELETED), dels)], false)?;
        self.emit(Insn::Kill(at));
        self.emit(Insn::Kill(dels));
        Ok(())
    }

    /// `gen_try`.
    fn try_(&mut self, body: &'e Expr, catch: Option<&'e Expr>) -> C {
        match catch {
            None => {
                self.emit(Insn::TryBegin(None));
                self.expr(body)?;
                self.emit(Insn::TryEnd);
            }
            Some(handler) => {
                let t = self.emit(Insn::TryBegin(Some(0)));
                self.expr(body)?;
                self.emit(Insn::TryEnd);
                let j = self.emit(Insn::Jump(0));
                self.patch(t);
                self.expr(handler)?;
                self.patch(j);
            }
        }
        Ok(())
    }

    /// `tail_call_analyze`: a call followed by `RET` (through jumps) that holds no closure over
    /// the current frame, callee included, becomes a tail call. A self tail call whose arguments
    /// (if any) are all passed by value, in a definition that makes no closure over its frame,
    /// neither a closure argument nor a `def` of its own, becomes a [`Insn::TailJump`] (gojq's
    /// `optimizeTailRec`, #8349): nothing a closure holds can then refer to the frame the next
    /// round reuses, and what a fork point holds the machine checks as it jumps.
    fn mark_tails(&mut self) {
        for pc in 0..self.code.insns.len() {
            let Insn::Call { callee, args, .. } = &self.code.insns[pc] else {
                continue;
            };
            let closes_here = matches!(callee, Callee::Def { level: 0, .. })
                || args.iter().any(|a| matches!(a, ArgSpec::Lambda(_)));
            let mut next = pc + 1;
            // Jumps nest one per enclosing `if` or `,`; the bound only keeps a jump chain from
            // being followed forever, and a call past it stays an ordinary call.
            let mut hops = 0;
            let ret = loop {
                match self.code.insns.get(next) {
                    Some(Insn::Jump(t)) if hops < 64 => {
                        next = *t;
                        hops += 1;
                    }
                    // A tail call drops the whole frame anyway.
                    Some(Insn::Kill(_)) => next += 1,
                    Some(Insn::Ret) => break true,
                    _ => break false,
                }
            };
            if !ret {
                continue;
            }
            let jump = match &self.code.insns[pc] {
                Insn::Call {
                    callee: Callee::Def { func, level },
                    args,
                    crossing,
                    ..
                } if self.jumps
                    && !closes_here
                    && self.self_calls.binary_search(&pc).is_ok()
                    && args.iter().all(|a| matches!(a, ArgSpec::Value)) =>
                {
                    let f = &self.code.funcs[*func as usize];
                    u16::try_from(args.len()).ok().and_then(|nargs| {
                        (!f.binds && !f.lends).then_some(Insn::TailJump {
                            func: *func,
                            level: *level,
                            nargs,
                            crossing: *crossing,
                        })
                    })
                }
                _ => None,
            };
            match (jump, &mut self.code.insns[pc]) {
                (Some(jump), insn) => *insn = jump,
                (None, Insn::Call { tail, .. }) => {
                    *tail = if closes_here { Tail::Keep } else { Tail::Pop };
                }
                (None, _) => {}
            }
        }
    }
}

/// The most nodes a condition, a pipe stage or a bound source may hold and keep the tail spine
/// ([`Compiler::settle_bounded`], #8060): a quarter of the visits the shipped loop's question
/// may make. That question visits a node at most once, a called definition's body and a
/// captured argument on budgets of their own, so a stage this size is always read whole.
const SPINE_STAGE_NODES: usize = crate::jq::tail_call::SETTLE_BUDGET as usize / 4;

/// Whether a constant site keeps the tail spine (#8060): a literal number, string, boolean or
/// `null` does. A constant the compiler folds from more (`[1, 2]`, `{"a": 1}`, `$__loc__`, `1 + 2`)
/// is read as a stage, as the shipped tail loop does not settle every such form.
fn scalar_literal(e: &Expr) -> bool {
    match e {
        Expr::Paren(inner) => scalar_literal(inner),
        Expr::Literal(_) => true,
        _ => false,
    }
}

/// The last-use analysis of one variable over its scope, in the order the compiled code runs
/// forward. Code reached again only by backtracking is not "later": a fork point that can
/// re-run a read is live while the read runs, so the slot is below the watermark and the read
/// copies at run time. Everything this cannot order (call arguments, leaves, folds) is opaque:
/// no read inside is a last one, and the slot dies after the node instead.
struct LastUse<'n> {
    name: &'n str,
    last: Vec<usize>,
    kills: Vec<usize>,
    /// A nested `def` reads the variable: whoever calls it later reads it too.
    excluded: bool,
}

impl LastUse<'_> {
    fn reads(&self, e: &Expr) -> bool {
        any_subexpr(e, &mut |n| matches!(n, Expr::Var(v) if self.is_read(v)))
    }

    /// Whether a read of `$v` reads the variable: by its name, or as `LOADVN` (`_modify`'s
    /// `$$$$v`), which moves it out.
    fn is_read(&self, v: &str) -> bool {
        v == self.name || v.strip_prefix(LOADVN) == Some(self.name)
    }

    /// `items` run one after another: each is followed by the ones after it.
    fn seq(&mut self, items: &[&Expr], live: bool) -> bool {
        let mut live = live;
        let mut any = false;
        for item in items.iter().rev() {
            let r = self.walk(item, live);
            live |= r;
            any |= r;
        }
        any
    }

    /// Whether `e` reads the variable; marks its last reads given whether later code does.
    fn walk(&mut self, e: &Expr, live: bool) -> bool {
        match e {
            Expr::Var(v) if self.is_read(v) => {
                if !live {
                    self.last.push(e as *const Expr as usize);
                }
                true
            }
            Expr::Paren(inner) | Expr::Optional(inner) => self.walk(inner, live),
            Expr::Label { body, .. } => self.walk(body, live),
            Expr::Pipe(stages) => {
                let stages: Vec<&Expr> = stages.iter().collect();
                self.seq(&stages, live)
            }
            // The right operand runs first.
            Expr::Arithmetic { left, right, .. } | Expr::Compare { left, right, .. } => {
                self.seq(&[right, left], live)
            }
            Expr::And(a, b) | Expr::Or(a, b) => self.seq(&[a, b], live),
            // Alternatives: each is reached from the one before only by backtracking.
            Expr::Comma(items) => {
                let mut any = false;
                for item in items {
                    any |= self.walk(item, live);
                }
                any
            }
            Expr::Alternative(a, b) => {
                let ra = self.walk(a, live);
                self.walk(b, live) | ra
            }
            Expr::Try { expr: body, catch } => {
                let rb = self.walk(body, live);
                let rc = catch.as_deref().is_some_and(|c| self.walk(c, live));
                rb | rc
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let rt = self.walk(then_branch, live);
                let re = self.walk(else_branch, live);
                self.walk(cond, live || rt || re) | rt | re
            }
            Expr::As {
                expr: source,
                var,
                body,
            } if !is_bound_inside(var, body) => {
                let rb = if var == self.name {
                    false
                } else {
                    self.walk(body, live)
                };
                self.walk(source, live || rb) | rb
            }
            Expr::AsPattern {
                expr: source,
                patterns,
                body,
            } => {
                let mut bound = Vec::new();
                for p in patterns {
                    pattern_vars(p, &mut bound);
                }
                let keys = patterns
                    .iter()
                    .any(|p| super::super::super::walk::any_pattern_key(p, &mut |k| self.reads(k)));
                let rb = if bound.contains(&self.name) {
                    false
                } else {
                    self.walk(body, live)
                };
                self.walk(source, live || rb || keys) | rb | keys
            }
            Expr::FuncDef { body, then, .. } => {
                if self.reads(body) {
                    self.excluded = true;
                }
                self.walk(then, live)
            }
            // Opaque: call arguments (closures, which may run any number of times), leaves,
            // folds, generators and everything else.
            other => {
                let r = self.reads(other);
                if r && !live {
                    self.kills.push(other as *const Expr as usize);
                }
                r
            }
        }
    }
}
