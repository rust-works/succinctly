//! Expression AST for jq-like queries.

#[cfg(not(test))]
use alloc::boxed::Box;
#[cfg(not(test))]
use alloc::rc::{Rc, Weak};
#[cfg(not(test))]
use alloc::string::String;
#[cfg(not(test))]
use alloc::vec;
#[cfg(not(test))]
use alloc::vec::Vec;
#[cfg(test)]
use std::rc::{Rc, Weak};

use core::cell::RefCell;

use super::value::{NumberRepr, OwnedValue, SharableString};

/// A `def`'s own parameter, carrying whether it was written with a
/// leading `$` (`def f($g): ...`) or bare (`def f(g): ...`).
///
/// #2283: the two shapes bind a call-site argument to the identical
/// value, but answer a different question when a nested `def`'s own
/// parameter of a matching name might shadow an *outer* `$var`
/// substitution: a bare parameter has no `$`-binding of its own (an
/// outer `$g` reaches through it), while a `$`-style one does (it must
/// not be pre-filled with the outer value before this def is ever
/// called). Storing this as a variant on the parameter itself, rather
/// than stripping the `$` at parse time (as the pre-#2283 parser did) or
/// as a parallel bitmask alongside a bare-only `Vec<String>` (an earlier
/// version of this fix, reverted after review): a `Vec<Param>` occupies
/// the identical 24 bytes `Vec<String>` did (`Vec<T>`'s own
/// representation -- pointer, length, capacity -- never depends on `T`'s
/// size), so `Expr::FuncDef` and `Expr`'s own pinned footprint (`#1401`)
/// are both unchanged by this type, unlike adding a same-purpose field
/// alongside `params` (which measurably cost `Expr` 8 bytes regardless
/// of the field's own size -- confirmed via `-Zprint-type-sizes` across
/// every shape tried, including a bare `u8`, and pushed
/// `MAX_EXPR_DEPTH`/`MAX_PATTERN_DEPTH`, `src/jq/parser.rs`, into a
/// genuine stack overflow on the CLI's own 8 MiB stack before this
/// design was chosen instead).
///
/// [`Param::name`] recovers the bare identifier every existing bare-name
/// consumer (call-site argument substitution, arity checks) already
/// expects, regardless of variant -- both spellings bind that same bare
/// name at the call site; only the shadow-check sites in
/// `substitute_var_impl`/`substitute_func_param_impl` (`src/jq/eval.rs`)
/// need to distinguish `Bare`/`Dollar` at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Param {
    /// `def f(g): ...` -- binds only the bare `g` call-site namespace.
    Bare(String),
    /// `def f($g): ...` -- binds the bare `g` namespace (identically to
    /// `Bare`) *and* makes `$g` available inside the body, with no other
    /// binding mechanism for that `$g` (confirmed live against jq 1.7.1:
    /// `def f(g): $g; f(1)` is a compile error, "$g is not defined" --
    /// bare alone never creates a `$`-binding).
    Dollar(String),
}

impl Param {
    /// The bare identifier, regardless of spelling -- what every existing
    /// bare-name consumer (call-site substitution, arity/name checks)
    /// already expects; only the two shadow-check sites need the
    /// `Bare`/`Dollar` distinction itself.
    pub fn name(&self) -> &str {
        match self {
            Self::Bare(name) | Self::Dollar(name) => name,
        }
    }

    /// Whether this parameter was written `$`-style (`$g`, not bare `g`).
    pub fn is_dollar(&self) -> bool {
        matches!(self, Self::Dollar(_))
    }
}

/// One concrete step of a bound variable's document slot for yq `del($v)` (#8454).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum YqBindStep {
    Field(String),
    Index(usize),
}

/// What a yq `as` binding recorded of its node, for a later write of the variable (#9039, #9051).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BindStamp {
    /// The number of writes the filter had made (`alias_identity::write_count`): while it is
    /// unchanged, nothing can have moved the slot (#9039).
    pub(crate) writes: u32,
    /// The node's alias link, which stays the variable's whatever is written after (#9051).
    pub(crate) link: BoundLink,
}

impl BindStamp {
    /// This stamp in a navigated scope, whose table names positions from the scope: the link,
    /// spelled from the outer table, is no longer known there.
    pub(crate) fn in_scope(&self) -> Self {
        Self {
            writes: self.writes,
            link: BoundLink::Unknown,
        }
    }
}

/// Alias or merge-key provenance inside a yq-bound node: `(rel_path, orig_anchor_key, is_merge)` (#9445).
pub(crate) type BoundAlias = (Vec<OwnedValue>, Vec<u8>, bool);

/// What the anchor of an alias a variable is bound to holds after the filter's last write, with
/// the `alias_identity::write_count` of that write (#9201). Empty until one runs, and for good
/// where the variable is no alias node itself.
#[cfg_attr(not(feature = "std"), allow(dead_code))]
#[derive(Debug, Clone, Default)]
pub(crate) struct LiveAlias(pub(crate) Rc<RefCell<Option<(u32, OwnedValue)>>>);

/// Two links to one anchor are the same link, whatever has been written since.
impl PartialEq for LiveAlias {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// A bound node's alias link as the alias table saw it at the binding (#9051, #9445).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum BoundLink {
    /// Not known: no table or no anchor in it, a node the table names no alias (its positions
    /// may be stale, so a miss proves nothing), an alias of an anchor outside the scope, an
    /// outer scope's table, or a slot the del walk rebuilt.
    Unknown,
    /// An alias of the anchor first read at this position (`alias_identity::position_key` of
    /// its pristine definition, which no rebase moves), and what that anchor holds now.
    #[cfg_attr(not(feature = "std"), allow(dead_code))]
    Alias(Vec<u8>, LiveAlias),
    #[cfg_attr(not(feature = "std"), allow(dead_code))]
    /// No alias itself, with these aliases and merged members inside it. With none, it is an
    /// anchor bound before the filter's first write (#9135).
    Subtree(Rc<[BoundAlias]>),
    /// None: the variable is a new scalar computed from the node there (`$v | length`), so no
    /// write reaches it, and a write of the variable alone replaces an alias as a literal does. An
    /// expression over it is still read by the node's own link, kept here (#9657).
    #[cfg_attr(not(feature = "std"), allow(dead_code))]
    Scalar(Box<Self>),
}

/// A bound variable's slot in the document for yq `del($v)` (#8454).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum YqBindSlot {
    /// Bound to a live node at this concrete path from the current root (empty = document root,
    /// which has no parent in yq and acts as parentless in `del`), with what the binding knew of
    /// the node when it was made.
    Live(Vec<YqBindStep>, BindStamp),
    /// Bound to a live node outside the current subtree (e.g. `.a.b as $v | .c | del($v)`):
    /// has a parent in yq, so it deletes nothing in this subtree and does not stop earlier
    /// deletions in a comma.
    Detached(Option<BindStamp>),
    /// Bound *inside* a yq plain-assignment (`=`) LHS (`(.a as $y | ...) = 5`, #2643): yq's
    /// Pass 2 (`DontAutoCreate: true`) re-binds `$y` fresh from the document, so stepping into a
    /// missing mapping key on `$y` yields zero results instead of `null`.
    PlainAssignInner,
    /// Bound to a value its source expression constructed (`{"d": 1} as $x`), so it is no node of
    /// the document: writing it over an alias replaces the alias (#9022).
    Built(Option<BindStamp>),
}

impl YqBindSlot {
    pub(crate) fn stamp(&self) -> Option<&BindStamp> {
        match self {
            Self::Live(_, s) | Self::Detached(Some(s)) | Self::Built(Some(s)) => Some(s),
            _ => None,
        }
    }

    /// Whether the bound node was an alias.
    pub(crate) fn is_alias(&self) -> bool {
        self.stamp()
            .is_some_and(|stamp| matches!(stamp.link, BoundLink::Alias(..)))
    }

    /// This slot for a scalar computed from the node there (#9657).
    pub(crate) fn scalar(mut self) -> Self {
        if let Self::Live(_, stamp) | Self::Detached(Some(stamp)) | Self::Built(Some(stamp)) =
            &mut self
        {
            if !matches!(stamp.link, BoundLink::Scalar(_)) {
                let of = core::mem::replace(&mut stamp.link, BoundLink::Unknown);
                stamp.link = BoundLink::Scalar(Box::new(of));
            }
        }
        self
    }

    /// This slot for a variable that does not follow the anchor of the node there: a value
    /// computed from the node (`$v[1:]`), or one read ahead of a write (#9201).
    pub(crate) fn computed(mut self) -> Self {
        if let Self::Live(_, stamp) = &mut self {
            if let BoundLink::Alias(_, live) = &mut stamp.link {
                *live = LiveAlias::default();
            }
        }
        self
    }
}

/// The payload of an [`Expr::TrackedVar`] marker: the frozen value and
/// where it was bound (#2042, #2072).
#[derive(Debug, Clone, PartialEq)]
pub struct Tracked {
    /// The bound value, frozen at bind time.
    pub value: OwnedValue,
    /// How `resolve_node` may certify this snapshot against the path
    /// register -- see [`Origin`].
    pub origin: Origin,
    /// The document node or owned-tree position the value was bound from,
    /// when the binding site could tell (#2072). Read by the cursor routes
    /// (`key`/`path`/`parent`/`line`/`column`/`file_index`, YAML anchor and
    /// style marks) so a bound variable answers them the way real yq's
    /// node-backed variables do -- never by `resolve_node`, which reads
    /// `origin` above instead. The two are independent: a binding can carry
    /// a `node` with no `Origin::At` at all, since only a bind made *inside*
    /// a `path()`/`del()`/assignment resolution has a resolver invocation to
    /// certify against (see [`Origin::Untracked`]).
    pub node: Option<BindOrigin>,
    /// The value is a fold's loop element handed on as itself, for jq's identity
    /// short-circuit alone (#5540, `LoopVarSplice::Shared`), so an in-place fold step may
    /// store it in the accumulator as one `Rc` clone, as jq's `reduce` stores the `jv`.
    /// The storage can be a node the #2889 embed table registered (an element of a bound
    /// document); the step is sound anyway because every write to the accumulator goes
    /// through `Rc::make_mut`, which copies a container with a second strong reference
    /// first, so neither the element nor the entry is ever written. The markers an `as`
    /// binding makes, and the path markers, are not this: an in-place step declines them
    /// (#3241, #4005).
    ///
    /// The same flag marks the right-hand side of an `op=` / `//=` (#5761): a by-value handle
    /// the write may store, so `null | . += $a` keeps `$a`'s storage. What the two uses share
    /// is the contract, not the fold.
    pub fold_share: bool,
    /// In yq mode, whether the bound value's origin was detached from its document (e.g. a slice
    /// of a document's root, #8495). `None` in jq mode or for non-`as` markers.
    pub detached_origin: Option<bool>,
    /// In yq mode, the document/file origin handle captured when this binding was created
    /// (ADR-0030 P3, #7154/#7180). `None` in jq mode, for non-`as` markers, or when the bound
    /// value had no document origin (e.g. a literal `5 as $x`).
    pub src: Option<Rc<super::NodeSource>>,
    /// In yq mode, whether the bound value stood at a document/container root (`Parent == nil` in
    /// real yq's `CandidateNode`, e.g. `. as $x` vs `.a as $x`), so `CreateReplacement` operators
    /// (`$x | length | fi`) know whether `$x` has a parent (ADR-0030 P3, #7154/#7180).
    pub at_doc_root: Option<bool>,
    /// In yq mode, the bound node's concrete slot for `del($v)` (#8454). `None` when parentless
    /// or in jq mode.
    pub(crate) yq_bind_slot: Option<YqBindSlot>,
    /// In yq mode, whether this value is a `$var` an `as` or a fold bound (#9161), as against a
    /// frozen read that substitution splices in the same shape (a `file_index`, `filename` or
    /// `path` in a write's right side, #7154, [`Tracked::snapshot`]). A variable is a value
    /// whatever the context holds, where such a read answers nothing over an empty one.
    pub(crate) yq_var: bool,
}

impl Tracked {
    /// Whether the binding stands at no slot: none was recorded, or the value was constructed.
    pub(crate) fn has_no_yq_slot(&self) -> bool {
        matches!(self.yq_bind_slot, None | Some(YqBindSlot::Built(_)))
    }
}

/// `--eval-all` document identity `(file, document)` carried when a yq `as` outer fallback holds
/// a single-document live delete slot (#8454, #8963).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YqOuterDoc {
    pub file: usize,
    pub document: Option<usize>,
}

/// Boxed payload for [`Expr::YqAsWithOuter`]: a yq-mode `expr as $var | body` carrying the
/// enclosing `$var` replacement stamped lexically at substitution time (#8963).
#[derive(Debug, Clone, PartialEq)]
pub struct YqAsWithOuter {
    /// Expression to evaluate and bind.
    pub expr: Expr,
    /// Variable name (without the `$`).
    pub var: String,
    /// Body expression where the variable is in scope.
    pub body: Expr,
    /// Enclosing `$var` replacement substituted into `body` only when `expr` yields zero outputs.
    pub outer: Expr,
    /// Optional `--eval-all` owner document identity when `outer` carries a live `del($var)` slot.
    pub outer_doc: Option<YqOuterDoc>,
}

/// How an [`Expr::TrackedVar`] snapshot may be recognised in path position
/// (#2042).
///
/// jq's own rule is `jv_identical`: a `$var` is usable where the path
/// register currently points exactly when its value *is* the very same
/// node the register holds. `OwnedValue` has no node identity, so the
/// resolver models it three ways:
///
/// - [`Origin::Snapshot`] -- the #844/#1466 witness: the value was frozen
///   from `.` itself (an identity-passthrough binding) or from a fold's
///   own source element, and is recognised by *value equality plus the
///   fact that it was never rebuilt*. Sound only while a value-equal
///   ambient is necessarily the same node, which a root snapshot against
///   its own proper descendants guarantees (a finite tree cannot contain
///   itself) -- unsound the moment a stage between the binding and the
///   resolver call *rebuilds* an equal-valued copy, closed by #2642's
///   `RootWitness`/`demote_rebuilt_markers` (`eval.rs`): every "funnel" call
///   site that hands an expression from the generic (cursor-based)
///   evaluator to the owned-value evaluator first demotes any `Snapshot`
///   marker whose recorded document node doesn't match that call's own root
///   to `Untracked`, so `Frame::certifies`'s unconditional `Snapshot => true`
///   never gets a chance to admit the rebuilt copy. Refuse-only by
///   construction: a marker with no recorded node (or one bound from an
///   already-owned/synthesized value, with nothing to compare) is always
///   demoted too -- which is why a handful of shapes jq keeps the same `jv`
///   through (`{k:.} | .k`, `. + {}`, a fold returning its accumulator
///   unchanged, `[.] | add`/`min`/`max` of one element, ...) used to refuse
///   instead of silently accepting a copy. #2889's `embed_table`
///   (`eval_generic`, std-only, jq mode only) now witnesses them by reusing
///   the bind's own `Rc` for a later materialization of the same node and
///   reading `RootWitness::of_owned` back at the funnel, on both the
///   generic evaluator's route and (Stage B) `eval.rs`'s own
///   `eval_as`/`each_as` bind sites (strings and number literals too since
///   #3191, promoted to shared storage at the bind). A value re-indexed
///   before the read (`sort`/`unique`/`reverse`/
///   `to_entries`/`getpath`/a slice), and a few Stage-B-only shapes on the
///   `-n 'input | ...'` route stay documented refuse-only residuals, not
///   new correctness gaps -- see `docs/compliance/jq/limitations.md`'s
///   #2642 and #3036 sections. #3036 closed the same
///   hole where the bind *and* the rebuild both run inside `eval.rs` (the
///   input-queue bridge, a fold's UPDATE, a `|=` right-hand side): every
///   owned-value re-entry there (`eval_each_owned` and its siblings) takes a
///   `Reentry` (#3122) saying what its value's root is: `Against(Owned)` for
///   a freshly re-indexed value no earlier binding could have been frozen
///   from, the funnel's own `RootWitness` at a funnel, `Proven` where an
///   enclosing funnel or re-entry already demoted for this document -- one
///   parameter and one derivation (`demote_for_reentry`) in place of the
///   demoting/non-demoting twins, so a new re-entry has to name its root
///   rather than pick a twin.
/// - [`Origin::SnapshotAt`] -- a [`Origin::Snapshot`] that also knows
///   *where* `.` was when it was frozen (#2978). Made only inside a
///   resolver invocation, while the branch is trackable and the frame's
///   own absolute position is provable: there, by #2042's `Frame::at`
///   invariant, the register *is* the ambient `.`, so the bound node's
///   position is exactly the frame's. It is certified by the very same
///   value-equality rule as `Snapshot` -- `Frame::certifies` does not
///   narrow it -- and is demoted wherever a `Snapshot` is (#2642's funnels
///   and #3036's owned re-entries alike); the position is read only by the
///   *positional* consumers (`getpath`'s result composition, the
///   register-preservation proof), which `Snapshot` alone gave nothing to
///   work from
///   (`path(. as $x | .a | $x | getpath(["a"]) | .b)` refused where jq
///   answers `["a","b"]`).
/// - [`Origin::At`] -- the #2042 witness for a binding whose source
///   *navigated*, made inside a `path()`/`del()`/assignment resolution: the
///   resolver invocation the binding happened in, and the absolute path
///   (within that invocation) the source resolved to. In a tree, two nodes
///   are the same node iff they sit at the same path, so the marker is
///   certified only where the register's own absolute path equals `path`
///   *and* the invocation matches -- a nested `path()` call is a second
///   invocation with its own root, and a path from one is meaningless in
///   the other.
/// - [`Origin::Untracked`] -- the #2072 witness for a binding whose source
///   navigated, made *outside* any resolver invocation (an ordinary `as`
///   binding, not one syntactically inside `path()`'s argument): there is
///   no invocation to certify against, so this marker refuses by node
///   identity, exactly as an un-wrapped literal did before #2072 gave every
///   `as` binding a `TrackedVar` wrapper so its `Tracked::node` could carry
///   cursor identity. `path(.a as $y | .c | $y)` on `{"a":{"b":1},"c":{"b":1}}`
///   still refuses, matching jq -- but jq's own `jv_identical` admits
///   `null`/`true`/`false` by value regardless of node (#3136), so the same
///   filter on `{"a":true,"c":true}` answers `["c"]` on both.
///
/// - [`Origin::Unproven`] -- a binding whose source can hand the register (or a
///   variable frozen at it) back *by pointer* through control flow no grammar
///   places (`(., 1) | .`, `if c then (., 1) else . end`, `label $l | $orig`: #3423).
///   It certifies exactly as [`Origin::Untracked`] does, but while its value equals
///   the register in hand a refusal of it is the resolver's guess (loud,
///   uncatchable) where an `Untracked` one is jq's own: the value cannot say whether
///   it is the very node, and a `try` catching the guess silently dropped a write jq
///   makes.
///
/// Above all five, and reading none of them, sits jq's rule itself (#3177):
/// when the resolver stands on the very `Rc` a marker's value holds
/// (`OwnedValue::shares_storage_with`), the marker certifies whatever its
/// origin -- `jv_identical` on an allocated `jv` is pointer equality, and a
/// container built inside a bind embeds the bind's own `Rc` (#2889), so
/// `. as $x | [.] | path(.[0] | $x)` is `[0]` on both. The resolver holds
/// that pointer only where an owned re-entry hands it the caller's own tree
/// (`eval::owned_path_door`); after a reindex bridge every node is a fresh
/// copy and the four rules above decide alone. jq mode only.
#[derive(Debug, Clone, PartialEq)]
pub enum Origin {
    /// Frozen from the ambient input itself; certified by value equality
    /// (the pre-#2042 rule, unchanged).
    Snapshot,
    /// Frozen from `.` itself (an identity passthrough) at a provable
    /// position (#2978). Certified exactly like [`Origin::Snapshot`] (value
    /// equality); additionally proves the bound node's absolute position,
    /// for positional readers only.
    SnapshotAt {
        /// The resolver invocation the binding was made in.
        invocation: u64,
        /// Where `.` sat, absolutely within that invocation, when frozen.
        path: super::eval::BindPath,
    },
    /// Frozen from a navigated position inside a resolver invocation;
    /// certified by node identity.
    At {
        /// The resolver invocation (one `path()`/`del()`/assignment target
        /// resolution) the binding was made in.
        invocation: u64,
        /// The bound node's absolute path within that invocation.
        path: super::eval::BindPath,
    },
    /// Frozen from a navigated position outside any resolver invocation
    /// (#2072); never certified by node identity, only by the null/bool
    /// value-identity carve-out (#3136) every other `Origin` also gets --
    /// and, like every other `Origin`, by storage identity where the
    /// resolver stands on the marker's own `Rc` (#3177, `marker_identical`).
    Untracked,
    /// Bound by value from a source that can hand the register (or a variable
    /// frozen at it) back by pointer through control flow no grammar places (#3423):
    /// `(., 1) | .`, `if c then (., 1) else . end`, `try (., 1) catch 2`. A
    /// pass-through of the register is jq's own node by pointer and a fresh copy
    /// equal to it is not, and the value cannot say which. It certifies exactly as
    /// [`Origin::Untracked`] does (nothing, bar the null/bool carve-out and storage
    /// identity), but while its value equals the register in hand a refusal off it
    /// is the resolver's *guess*, uncatchable, so a `try` cannot turn it into a
    /// silently dropped write. Made in jq mode only.
    Unproven,
}

impl Tracked {
    /// A marker certified by value equality -- the pre-#2042 shape every
    /// non-`as` construction site still uses.
    pub fn snapshot(value: OwnedValue) -> Rc<Self> {
        Rc::new(Self {
            value,
            origin: Origin::Snapshot,
            node: None,
            fold_share: false,
            detached_origin: None,
            src: None,
            at_doc_root: None,
            yq_bind_slot: None,
            yq_var: false,
        })
    }
}

/// Sparse tree of document node origins inside a yq constructed array or object (#8266).
///
/// Carries document node identity and tag/text across `as`-bound constructions (`[.i] as $l`,
/// `{"k": .i} as $m`, `[$k] as $l`, `.l[1:] as $k`) for `omit`/`pick`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YqConstructedNodes {
    /// A document node `(node_id, document_token)`.
    Node { node: usize, document: usize },
    /// A pre-resolved yq match node (tag + text, collection, or alias) carried across
    /// computed bindings (`from_yaml`, `.l[1:]`, `keys[1:]`, `$l + [...]`) and into `eval.rs`
    /// (#8262).
    Match(Box<super::eval::YqMatchNode<'static>>),
    /// A constructed sequence whose elements may carry document node origins.
    Seq(Vec<Option<Self>>),
    /// A constructed mapping whose entries may carry document node origins.
    Map(Vec<(String, Self)>),
}

/// Where an `as`-bound value came from, when the binding could tell (#2072).
///
/// Real yq's variables hold *nodes* -- parent pointers, anchors and style
/// included -- so a bare `$x` later in the pipe still knows where it came
/// from. succinctly substitutes the bound *value* into the body, and an
/// `Expr` outlives the document borrow, so a cursor cannot ride along: what
/// can is this `'static` description of the node, re-resolved to a live
/// cursor at the point of use (`DocumentCursor::at_node_id`) and applied
/// only to a cursor of the same document (`DocumentCursor::document_token`).
/// `'static` description of a single slot in a yq slice, collected sequence, or `to_entries` array
/// bound to an `as` variable (#8488), rehydrated against a cursor of the same document at point of
/// use.
#[derive(Debug, Clone, PartialEq)]
pub enum BindSliceSlot {
    /// A live document node cursor (`node_id`, `document_token`).
    Node { node: usize, document: usize },
    /// A nested slice or collected sequence (e.g. an element of `[.a[1:], .a[2:]]`).
    Nested(Box<BindSliceMembers>),
    /// A computed/owned element with no live document node.
    None,
}

/// `'static` source of a yq `to_entries` array bound to an `as` variable (#8488, #7062).
#[derive(Debug, Clone, PartialEq)]
pub enum BindEntriesSource {
    /// `to_entries` over an inner slice or document sequence.
    Seq(Box<BindSliceMembers>),
    /// `to_entries` over a document mapping: `(key_node, value_node)` pairs in `document`.
    Map {
        document: usize,
        pairs: Vec<(usize, usize)>,
    },
}

/// `'static` description of the element nodes held by a yq slice, collected sequence, or
/// `to_entries` array bound to an `as` variable (#8488, #7062).
#[derive(Debug, Clone, PartialEq)]
pub enum BindSliceMembers {
    /// Contiguous range `[start..start + len)` of the document sequence at `seq_node`.
    Range {
        seq_node: usize,
        document: usize,
        start: usize,
        len: usize,
    },
    /// Explicit per-slot nodes or nested slices (`[.a[1], .a[2]]`, `[.a[1:], .a[2:]]`).
    Items(Vec<BindSliceSlot>),
    /// `to_entries` over a slice, document sequence, or document mapping.
    ToEntries(BindEntriesSource),
    /// One `{"key": k, "value": v}` entry whose `.key` and `.value` are live slots.
    Entry {
        key: BindSliceSlot,
        value: BindSliceSlot,
    },
}

/// Children of a snapshotted YAML `(line, column)` tree node (#9484, #9462).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodePosChildren {
    None,
    /// Left out: the document is larger than the tree may be (#4712).
    Truncated,
    /// Moved, copied or rebuilt from the document; positions below are unknown (#9645).
    Lost,
    Seq(Vec<NodePos>),
    Map(Vec<(String, (usize, usize), NodePos)>),
}

/// Snapshotted YAML `(line, column)` tree node for placed yq update bodies (#9484, #9462).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodePos {
    pub pos: (usize, usize),
    pub children: NodePosChildren,
    /// On the root: the identity of the document that has each node where it was read, after only
    /// writes that keep them there (#4712). `0` for none.
    pub settled: u64,
}

/// Whether an owned position stands on a key emitted by `key` (#2471, #9467).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyNode {
    None,
    Placed,
    Unplaced,
}

impl KeyNode {
    pub const fn is_placed(self) -> bool {
        matches!(self, Self::Placed)
    }
    pub const fn is_unplaced(self) -> bool {
        matches!(self, Self::Unplaced)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum BindOrigin {
    /// A document node: its `DocumentCursor::node_id` and the
    /// `document_token` of the document it belongs to.
    Node { node: usize, document: usize },
    /// A yq constructed array/object holding document nodes inside it (#8266).
    Constructed(Box<YqConstructedNodes>),
    /// A value inside an owned tree (ADR-0021 decision 7): the document node
    /// whose position the owned root inherited, if any, and the chain of
    /// owned ancestors descended through to reach the value -- each with the
    /// component taken -- exactly as `OwnedIdentity` holds them.
    Owned {
        base: Option<(usize, usize)>,
        chain: Vec<(Rc<OwnedValue>, OwnedValue)>,
        /// The value *is* an emitted `key` (#2471): a second `key` on it
        /// emits nothing, so the flag has to survive the binding
        /// (`.a.b | key as $x | $x | key` prints nothing in yq v4.53.3).
        key_node: KeyNode,
        /// The owned root is `base`'s own value, unrebuilt (#3036) -- the
        /// identity pipe's `OwnedIdentity::exact`, carried so
        /// `marker_needs_demotion` (`eval.rs`) can prove a marker bound from
        /// an owned position *is* the document node that position names.
        /// `base`/`chain` alone cannot: they model yq position, which a
        /// rebuilt value (`sort`, a write) keeps.
        exact: bool,
        /// The identity pipe's own token for the owned root (#3036,
        /// `OwnedIdentity::root`): fresh for every root it starts and every
        /// value a stage rebuilds at a position, so a marker bound at a
        /// *detached* root (an `input`, a literal) still names that root
        /// and no other -- `base` is `None` there and `exact` cannot help.
        root: u64,
        /// The bind source is nothing but plain navigation steps
        /// (`.a.b`, `.a[0]`, `.a[]`), so `chain`'s last entry is the bound
        /// value's own container and the component it took to reach it
        /// (#3482). Every other source -- `max`, `.a | length`, `[.b]` --
        /// places a value the pipe *computed* at that position, which is
        /// not the node there, and `chain` alone cannot tell the two apart.
        navigated: bool,
        /// The value stands at no position at all (#8039, the identity pipe's
        /// `META_UNPLACED`): it is, or is inside, one yq builds with no
        /// position (`{"a":1} | .a as $v | $v | . |= path` is `["a"]`), so
        /// an update reached through the variable does not stand under the
        /// prefix an enclosing update installed.
        unplaced: bool,
        /// The identity pipe's `META_*` node-metadata mask (#4696, #6973),
        /// carried across yq `as` bindings so `$v | line`/`style`/`anchor`/
        /// comments answer from the bound node as yq does.
        meta: u8,
        /// In yq mode, the slice/collected-sequence/`to_entries` element descriptors carried by
        /// this owned container (`.a[1:] as $s`, #8488). `None` in jq mode and for ordinary owned
        /// values.
        slice_members: Option<Box<BindSliceMembers>>,
        /// In yq mode, when an owned value stands at a slice member's unmodified live document
        /// node (e.g. `.a[1:] | .[] | . as $x`), that node's `(node_id, document_token)` (#8488).
        meta_node: Option<(usize, usize)>,
        /// Snapshotted YAML `(line, column)` tree for variables materialized into placed yq update
        /// bodies (#9462), preserving slice-element and cross-document `--eval-all` positions.
        pos_tree: Option<Rc<NodePos>>,
    },
}

/// A jq expression representing a query path.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// Identity: `.`
    Identity,

    /// Field access: `.foo`
    Field(String),

    /// Array index access: `.[0]`, `.[-1]`, `.[2.0]`.
    ///
    /// `idx` is what every step that *navigates* — reading, `setpath`,
    /// `del` — actually uses (the truncation-toward-zero
    /// `numeric_key_to_index` applies). `key` carries the number the
    /// component reports itself as in `path()` output when that differs
    /// from `idx`'s own rendering, and is `None` otherwise.
    ///
    /// jq appends the resolved key **verbatim** as the path component, so a
    /// number that still carries its own spelling keeps it —
    /// `path(.[2.0])` is `[2.0]` and `path(.[1e10])` is `[1E+10]`, not
    /// `[2]`/`[10000000000]` (#1088). An integer-*spelled* key renders
    /// identically whether it goes out as `OwnedValue::Int` or as its own
    /// literal, so it carries no `key` at all and the hot `.foo.bar[0]`
    /// path is untouched. Nor does a negated one — see [`NumberKey`].
    ///
    /// **A key that needs preserving belongs in a field here, not in a
    /// sibling variant.** #1088 originally added an `Expr::IndexNumber`
    /// beside this one and #1326 repeated the shape for slices; every site
    /// asking "is this an index component" then had to spell out both
    /// members of the pair, and one that forgot got an `unreachable!()`
    /// instead of an answer — twice. #1401 folded them back in, which is
    /// what makes that failure mode unrepresentable rather than merely
    /// tested for.
    Index {
        /// The index every navigation step actually uses.
        idx: i64,
        /// The number the component is reported as, when it kept a spelling
        /// of its own that `idx` cannot render.
        key: Option<NumberKey>,
    },

    /// Array slice: `.[2:5]`, `.[2:]`, `.[:5]`, `.[1.5:3.5]`.
    ///
    /// `start`/`end` are what every step that *navigates* — reading,
    /// `setpath`, `del` — actually uses (`fold_slice_bound` folds each).
    /// `start_key`/`end_key` carry the number each bound reports itself as
    /// in `path()` output when that differs, independently: a slice with
    /// one float-spelled bound and one absent/plain bound (`.[1.5:]`,
    /// `.[1.5:3]`) carries a key for that bound only, never a synthesized
    /// one for the other.
    ///
    /// jq appends each resolved bound **verbatim** as the path component,
    /// so a bound that still carries its own spelling keeps it --
    /// `path(.[1.5:3.5])` is `[{"start":1.5,"end":3.5}]`, not
    /// `[{"start":1,"end":4}]` (#1326, following on from #1088). A slice
    /// whose bounds are both integer-spelled or absent carries no key at
    /// all, and the hot `.foo.bar[1:3]` path is untouched. Nor does a
    /// negated bound (`.[-1.5:]`) — see [`NumberKey`].
    ///
    /// See [`Expr::Index`] for why these keys live here rather than in a
    /// sibling `SliceNumber` variant (#1401).
    Slice {
        /// The start bound every navigation step actually uses.
        start: Option<i64>,
        /// The end bound every navigation step actually uses.
        end: Option<i64>,
        /// What the start bound is reported as: its own spelling if it kept
        /// one (#1326), or the raw value if jq never parsed it (#2853).
        start_key: Option<SliceBoundKey>,
        /// What the end bound is reported as: its own spelling if it kept
        /// one (#1326), or the raw value if jq never parsed it (#2853).
        end_key: Option<SliceBoundKey>,
    },

    /// An array-valued key as a path component: `path(.[[2]])` is `[[2]]`
    /// (#3506).
    ///
    /// jq appends the resolved key to the path exactly as given, so an array
    /// key over an array is the component *whole*, verbatim and whether or not
    /// it matches anything (`[1,2] | path(.[[9]])` is `[[9]]`). Reading
    /// through it answers the subarray search's positions, `[0,1,2,1,2] |
    /// getpath([[2]])` is `[2,4]`, and a path may continue into that array
    /// (`path(.[[1]] | .[0])` is `[[1],0]`). Writing through it raises `Cannot
    /// update field at array index of array`, deleting `Cannot delete array
    /// element of array`.
    ///
    /// A NaN index is the other key it carries (#5245): `nan as $v |
    /// path(.[$v])` is `[null]`, reading through it answers `null`, and a
    /// write raises `Cannot set array element at NaN index`, since jq refuses
    /// the NaN at `jv_array_set` rather than in the path.
    ///
    /// Only ever built from a resolved key over an array (or `null`) target
    /// (`key_to_path_component`); the parser never produces it, because a
    /// constant array key is an [`Expr::IndexExpr`] like any other computed
    /// one. `Box`ed to keep [`Expr`] at its pinned size (#1401).
    ArrayKey(Box<OwnedValue>),

    /// Iterate all elements: `.[]`
    Iterate,

    /// Index by a computed key: `.[$k]`, `.[.k]`, `.[1,2]`, `E[K]`.
    ///
    /// jq compiles `E[K]` as `K as $k | E | .[$k]`, so `K` is evaluated against
    /// the input to the *whole* postfix chain, not against the value at `E`. On
    /// `{"k":"x","a":{"k":"y","x":"HIT-x","y":"HIT-y"}}`, `.a[.k]` is `"HIT-x"`
    /// (the root's `.k`) while `.a | .[.k]` is `"HIT-y"`. [`Expr::Pipe`] cannot
    /// express that difference — both lower to the same flat chain — so this
    /// variant carries its own `target` and nests instead of flattening.
    ///
    /// Constant keys never reach here: the parser folds `.["a"]` to
    /// [`Expr::Field`] and `.[0]` to [`Expr::Index`], so the hot `.foo.bar[0]`
    /// path and every existing `Field`/`Index` match site are untouched.
    ///
    /// An array-valued key on an array is jq's indices-of-subarray search
    /// (`[10,20,30] | .[[20]]` → `[1]`) when read (#3453), and in `path()`
    /// position it resolves to [`Expr::ArrayKey`], kept whole (#3506). A NaN
    /// key, which reads as null in both, has no path component here — jq's
    /// `path(.[nan])` is `[null]`, a path its own `setpath` then rejects, so
    /// this errors at the source instead.
    ///
    /// A float key is *not* on that list any more: it keeps its own
    /// spelling in `path()` output, via [`Expr::Index`]'s own `key` field
    /// (#1088).
    IndexExpr {
        /// The value being indexed — the postfix chain so far.
        target: Box<Self>,
        /// The key expression, evaluated against this node's own input.
        key: Box<Self>,
    },

    /// Slice by a computed bound: `.[$a:$b]`, `.[.k:2]`, `E[S:T]` where at
    /// least one bound isn't an integer literal.
    ///
    /// jq compiles `E[S:T]` as `S as $s | T as $t | E | .[$s:$t]`, the same
    /// desugaring [`Expr::IndexExpr`] documents for `E[K]` — `S`/`T` are
    /// evaluated against *this node's* input, not `E`'s output, which is why
    /// this variant carries its own `target` instead of flattening into
    /// [`Expr::Pipe`]. `S` is evaluated outer, `T` middle, `E` inner.
    ///
    /// yq evaluates the bounds against `E`'s output instead (#8438), so the yq parser builds
    /// `E | .[S:T]`: this variant with an [`Expr::Identity`] target, as a stage of the chain.
    ///
    /// A bound that fully folds to a constant never reaches here: the parser
    /// keeps producing a static [`Expr::Slice`] whenever *both* present
    /// bounds are constant (#1326), so the existing fast paths are untouched.
    SliceExpr {
        /// The value being sliced — the postfix chain so far.
        target: Box<Self>,
        /// The start bound, evaluated against this node's own input.
        start: Option<Box<Self>>,
        /// The end bound, evaluated against this node's own input.
        end: Option<Box<Self>>,
    },

    /// Optional access: `.foo?` - returns null instead of error if missing
    Optional(Box<Self>),

    /// Chained expressions: `.foo.bar[0]`
    /// Each element is applied in sequence to the result of the previous.
    ///
    /// The stages are a [`PipeStages`], which reads as the `[Expr]` slice of
    /// its stages (its `Vec` to edit is [`PipeStages::make_mut`], #5488) and
    /// also remembers whether any stage needs path context (#3886).
    Pipe(PipeStages),

    /// Comma operator: `.foo, .bar` - outputs from both expressions
    Comma(Vec<Self>),

    /// Array construction: `[.foo, .bar]` or `[.items[]]`
    /// Collects all outputs from the inner expression into an array.
    Array(Box<Self>),

    /// Object construction: `{foo: .bar, baz: .qux}`
    /// Each entry is (key_expr, value_expr). Key can be literal or dynamic.
    Object(Vec<ObjectEntry>),

    /// Literal value (for object keys, constructed values, etc.)
    Literal(Literal),

    /// Recursive descent: `..`
    /// Recursively descends into all values.
    RecursiveDescent,

    /// yq's `...`: recursive descent that also visits the *key* nodes of every mapping
    /// (#2796, #8718). Handled directly across read, path-context, metadata-assignment,
    /// and write/`del` evaluators so mapping keys carry key provenance and alias nodes
    /// stop descent without expanding through their anchors.
    RecursiveDescentWithKeys,

    /// Parenthesized expression (for grouping)
    /// This is mostly handled by the parser, but we keep it for clarity.
    Paren(Box<Self>),

    /// Arithmetic operation: `.a + .b`, `.a - .b`, `.a * .b`, `.a / .b`, `.a % .b`
    Arithmetic {
        op: ArithOp,
        left: Box<Self>,
        right: Box<Self>,
        /// What `eval::single_valued_pure` found walking this node (#3997).
        /// Derived state: build with [`Expr::arithmetic`] or `default()`.
        settle: ArithSettleMemo,
    },

    /// Unary minus: `-expr` (#1100). A dedicated single-child variant,
    /// matching this AST's own convention for unary operations (`Paren`,
    /// `Optional`, etc. above) -- unlike the `ArithOp::Negate`
    /// approach it replaces, which reused `Expr::Arithmetic`'s binary shape
    /// with an always-unused dummy `left` operand purely to borrow its
    /// existing fan-out (cartesian-product) machinery. That reuse worked
    /// correctly but re-evaluated the dummy operand once per output the
    /// real operand produced (`map(-.)` over N elements: N wasted dummy
    /// evaluations); this variant evaluates its one real operand directly,
    /// mapping `arith_negate` over each output instead of routing through
    /// the binary fan-out path at all.
    Negate(Box<Self>),

    /// Comparison operation: `.a == .b`, `.a != .b`, `.a < .b`, etc.
    Compare {
        op: CompareOp,
        left: Box<Self>,
        right: Box<Self>,
    },

    /// Boolean AND: `.a and .b`
    And(Box<Self>, Box<Self>),

    /// Boolean OR: `.a or .b`
    Or(Box<Self>, Box<Self>),

    /// Boolean NOT: `not` (unary, applied via pipe)
    Not,

    /// Alternative operator: `.foo // "default"`
    /// Returns left if truthy, otherwise right.
    Alternative(Box<Self>, Box<Self>),

    /// If-then-else conditional: `if .foo then .bar else .baz end`
    /// elif is desugared to nested If during parsing.
    If {
        cond: Box<Self>,
        then_branch: Box<Self>,
        else_branch: Box<Self>,
    },

    /// Try-catch error handling: `try .foo catch "default"`
    /// If catch is None, errors are silently suppressed (outputs nothing).
    Try {
        expr: Box<Self>,
        catch: Option<Box<Self>>,
    },

    /// Error raising: `error` or `error("message")`
    /// Raises an error that can be caught by try-catch.
    Error(Option<Box<Self>>),

    /// Builtin function call: `type`, `length`, `keys`, etc.
    Builtin(Builtin),

    /// String interpolation: `"Hello \(.name)"`
    /// Contains a sequence of literal parts and expression parts.
    StringInterpolation(Vec<StringPart>),

    /// Format string: `@json`, `@text`, `@uri`, etc.
    Format(FormatType),

    // Phase 8: Variables and Advanced Control Flow
    /// Variable binding: `.foo as $x | .bar + $x`
    As {
        /// Expression to evaluate and bind
        expr: Box<Self>,
        /// Variable name (without the $)
        var: String,
        /// Body expression where the variable is in scope
        body: Box<Self>,
    },

    /// Yq-mode `as` binding carrying a lexically-stamped outer fallback for `$var` (#8963).
    ///
    /// Synthesized only during yq-mode variable substitution when an inner `as $var` shadows an
    /// outer `$var` with a potentially-empty source; never produced by the parser or in jq mode.
    /// Boxed so `size_of::<Expr>()` stays 96 bytes (#1401).
    YqAsWithOuter(Box<YqAsWithOuter>),

    /// Variable reference: `$x`
    Var(String),

    /// A frozen variable snapshot, synthesized only by variable
    /// substitution (`substitute_var_tracked`/`substitute_var_impl` in
    /// `eval.rs`) to replace an `Expr::Var` reference whose bind source
    /// was, at bind time, a pure passthrough of `.` -- never produced by
    /// the parser. `resolve_node`'s own arm for this variant decides
    /// path-trackability lazily, by comparing this snapshot against the
    /// ambient value it holds at the point of use (#844).
    ///
    /// `Rc`, not `Box`: a `$var` bound once outside a loop and referenced
    /// inside it gets re-embedded into a fresh substituted `Expr` tree on
    /// every loop iteration (`substitute_var_impl`'s ordinary AST-rebuild),
    /// and every one of those rebuilds clones this node. A `Box` clone
    /// deep-copies the whole snapshot -- O(document size) per iteration,
    /// measured as a genuine multi-second regression on a "bind the root
    /// once, loop, dereference it" filter (#844 review). `Rc::clone` is an
    /// O(1) refcount bump, so the snapshot is allocated once at the outer
    /// binding and shared, not repeatedly re-copied, by every inner
    /// iteration that re-embeds it.
    ///
    /// #2042: the snapshot also records where it was bound
    /// (`Tracked::origin`), so a variable bound from a *navigated*
    /// position (`.a as $y`) can be certified against the path register
    /// by node identity rather than by value alone -- two distinct nodes
    /// holding equal values must not be confused (`path(.a as $y | .c |
    /// $y)` refuses in jq). Still one `Rc` wide, so `size_of::<Expr>()`
    /// does not move.
    ///
    /// The payload also carries the document node or owned-tree position
    /// the value was bound from, when the binding site could tell
    /// (`Tracked::node`, #2072) -- read by the cursor routes, independent
    /// of whether `origin` certifies against `path()`'s register.
    TrackedVar(Rc<Tracked>),

    /// A bound variable whose value was never decoded (#3856, phase 3):
    /// `EXPR as $x | body` where `EXPR` named a node of the ambient
    /// document, and `body` reads `$x` only where the ambient input is
    /// provably a cursor of that same document
    /// (`deferred_bind::deferred_bind_is_sound`). The use site resolves the
    /// node through `DocumentCursor::at_node_id` and answers it as a
    /// cursor, so the value is validated and decoded only where something
    /// reads it -- and not at all when `$x` is never read.
    ///
    /// Synthesized only by `each_as_generic`, in jq mode, never by the
    /// parser. There is deliberately no fallback value: a read with no
    /// same-document cursor is a soundness bug in that predicate and raises
    /// an internal error rather than guessing one. `Rc` keeps this one
    /// pointer wide, so `size_of::<Expr>()` does not move.
    DeferredVar(Rc<BindOrigin>),

    /// Location reference: `$__loc__`
    /// Returns `{"file": F, "line": N}`, where `N` is the 1-based line number
    /// in the jq source where `$__loc__` appears, and `F` is `"<top-level>"`
    /// for the main filter (#2688) or a module's own canonical file path for
    /// a def sourced from an `include`d module or `~/.jq` (#2774) -- stamped
    /// onto every `Loc` in a module's parsed body by
    /// `ModuleLoader::ensure_module_loaded` and `ModuleLoader::new`
    /// (`src/bin/succinctly/jq_runner/module_loader.rs`), since the parser itself has no
    /// notion of which file it is reading.
    Loc {
        /// 1-based line number in the jq source
        line: usize,
        /// The source file's canonical path, for a `Loc` sourced from an
        /// `include`d module or `~/.jq`. `None` for the top-level filter
        /// (`Rc<str>` rather than `String`: bodies are cloned per inlining
        /// site, and every clone should share one allocation rather than
        /// deep-copy the path each time).
        file: Option<Rc<str>>,
    },

    /// Environment variables: `$ENV`
    /// Returns an object containing all environment variables.
    Env,

    /// Reduce: `reduce .[] as $x (0; . + $x)`, or `reduce .[] as {a: $a} (0; . + $a)`
    /// with a full destructuring pattern (#1201), or with `?//`-separated
    /// alternatives (`reduce .[] as [$a] ?// {a:$a} (0; . + $a)`, #1365) --
    /// always at least one pattern, `patterns.len() == 1` for the common
    /// non-`?//` case (mirroring `Expr::AsPattern`'s own always-a-`Vec`
    /// shape, since neither node has an analogous bare-`$var` fast path
    /// the way `Expr::As` is to `Expr::AsPattern`).
    Reduce {
        /// Input expression (what to iterate over)
        input: Box<Self>,
        /// Binding pattern alternatives for each element, tried in order
        /// (a bare `$var` is `Pattern::Var`)
        patterns: Vec<Pattern>,
        /// Initial accumulator value
        init: Box<Self>,
        /// Update expression (has access to accumulator via . and the pattern's bound variables)
        update: Box<Self>,
    },

    /// Foreach: `foreach .[] as $x (0; . + 1)` or `foreach .[] as $x (0; . + 1; .)`,
    /// or with a full destructuring pattern in place of `$x` (#1201), or
    /// `?//`-separated alternatives (#1365) -- same always-a-`Vec` shape
    /// as `Reduce` above.
    Foreach {
        /// Input expression
        input: Box<Self>,
        /// Binding pattern alternatives for each element, tried in order
        patterns: Vec<Pattern>,
        /// Initial accumulator value
        init: Box<Self>,
        /// Update expression
        update: Box<Self>,
        /// Extract expression (optional, defaults to identity)
        extract: Option<Box<Self>>,
    },

    /// Limit: `limit(n; expr)` - take first n outputs
    Limit {
        /// Number of outputs to take
        n: Box<Self>,
        /// Expression to limit
        expr: Box<Self>,
    },

    /// First with expression: `first(expr)` - first output of expr
    FirstExpr(Box<Self>),

    /// Last with expression: `last(expr)` - last output of expr
    LastExpr(Box<Self>),

    /// Nth with expression: `nth(n; expr)` - nth output of expr
    NthExpr { n: Box<Self>, expr: Box<Self> },

    /// Until: `until(cond; update)` - loop until condition is true
    Until { cond: Box<Self>, update: Box<Self> },

    /// While: `while(cond; update)` - loop while condition is true
    While { cond: Box<Self>, update: Box<Self> },

    /// Repeat: `repeat(expr)` - infinite repetition
    Repeat(Box<Self>),

    /// Range: `range(n)` or `range(a;b)` or `range(a;b;step)`
    Range {
        from: Box<Self>,
        to: Option<Box<Self>>,
        step: Option<Box<Self>>,
    },

    /// Label for non-local control flow: `label $name | expr`
    /// Establishes a scope that can be exited early with `break $name`
    Label {
        /// Label name (without the $)
        name: String,
        /// Body expression
        body: Box<Self>,
    },

    /// Break from a labeled scope: `break $name`
    /// Exits the nearest enclosing `label $name` scope
    Break(String),

    // Phase 9: Variables & Definitions
    /// Destructuring variable binding: `. as {name: $n, age: $a} | ...`
    /// or `. as [$first, $second] | ...`, optionally with `?//`-separated
    /// alternatives (`. as [$a] ?// {$a} | ...`): the first alternative
    /// whose pattern matches *and* whose body doesn't error is used: a
    /// pattern-match failure or a body-evaluation error (not `break`/
    /// `halt`/empty output) falls through to the next alternative, except
    /// on the last one, where either failure propagates normally. A single
    /// pattern (the common case) is just a one-element `patterns`.
    AsPattern {
        /// Expression to evaluate and destructure
        expr: Box<Self>,
        /// Pattern alternatives to try in order (`?//`-separated); usually
        /// just one
        patterns: Vec<Pattern>,
        /// Body expression where the variables are in scope
        body: Box<Self>,
    },

    /// Function definition: `def name: body;` or `def name(params): body;`
    /// The function is in scope for the `then` expression.
    FuncDef {
        /// Function name
        name: String,
        /// Parameters (empty for no-arg functions) -- see [`Param`]'s own
        /// doc comment for why each carries its bare-vs-`$`-style spelling
        /// instead of just a bare `String`.
        params: Vec<Param>,
        /// Function body
        body: Box<Self>,
        /// Expression where this function is in scope
        then: Box<Self>,
        /// `then`, with this def's own calls installed -- computed on first
        /// evaluation of this node and reused afterwards (#2094). For the
        /// head of a spine of defs (`then` is itself a def) this is the
        /// filter *below the whole spine*, with every spine def's calls
        /// installed (#3307): the inner spine nodes of the parsed tree are
        /// never reached by evaluation and keep an empty cache. See
        /// [`FuncDefBound`]'s own doc comment for why this needs a different
        /// cache shape than `DefCall`'s own `bound` field. Every
        /// substitution pass that rebuilds this node's `body`/`then`/`params`
        /// must reset this to `FuncDefBound::default()`; a pass that merely
        /// clones the node through unchanged (nothing here was substituted
        /// into) may carry the cached value along.
        bound: FuncDefBound,
    },

    /// Function call: `name` or `name(args)`
    FuncCall {
        /// Function name
        name: String,
        /// Arguments (empty for no-arg calls)
        args: Vec<Self>,
        /// #2036: the parse this exact call site would have produced had
        /// its name never been shadowable -- a builtin, or one of the
        /// fixed-arity special forms (`limit`, `until`, `while`, `repeat`,
        /// `range`, `first`, `last`, `not`) the parser normally lowers
        /// eagerly, before any `def` has been seen. `None` for an ordinary
        /// call whose name the parser's own lexical prescan never saw
        /// `def`'d anywhere in the program (the overwhelming majority of
        /// calls) -- those parse exactly as before, at no extra cost.
        ///
        /// `Some` only ever appears on a node built by the parser
        /// re-parsing the same source span twice (mirroring `#2110`'s
        /// existing wrong-arity rewind) once the prescan flags the name as
        /// possibly shadowed. [`crate::jq::resolve`]'s scope-tracking pass
        /// is the sole consumer: once it knows whether `name`/`args.len()`
        /// is genuinely a `def` in scope at this position, it either drops
        /// this field (a real shadowing call) or substitutes this field's
        /// value in place of the whole node (not shadowed after all,
        /// restoring the original builtin/special-form). By the time any
        /// other pass over the tree runs, this field is always `None` --
        /// see `resolve::check`'s own doc comment.
        ///
        /// **Library-API precondition (#2036 review, round 2):** while this
        /// field is still `Some`, `args` is deliberately left empty (see
        /// above), so evaluating the tree directly ([`crate::jq::eval`]/
        /// [`crate::jq::eval_lenient`]) *without* first calling
        /// [`crate::jq::resolve_func_calls`]/[`crate::jq::resolve_func_calls_all`]
        /// makes a node whose shadowing is genuinely declined -- a program
        /// with an unrelated-arity `def` of a builtin's name elsewhere,
        /// e.g. `def length(x): x; [1,2,3] | length` -- report `undefined
        /// function: length/0` instead of evaluating the real builtin
        /// (confirmed live via a direct call to `eval`). Both CLI runners
        /// (`jq_runner.rs`, `yq_runner.rs`) already call one of the resolve
        /// functions before evaluating, so this is unreachable from the
        /// `succinctly` binary; it only affects an external caller of this
        /// crate's own public `jq` API that evaluates a jq-mode-parsed
        /// `Expr` without resolving it first. Tracked as #2402.
        builtin_fallback: Option<Box<Self>>,
    },

    /// A sub-expression that has already had every enclosing substitution
    /// applied to it, and must therefore be treated as **opaque** by every
    /// later substitution pass (#1371).
    ///
    /// Created when a user-defined function call binds its arguments: the
    /// argument expression is captured as-is, behind an [`Rc`], instead of
    /// being cloned into the callee's body. Two properties follow, and both
    /// are load-bearing:
    ///
    /// - **No growth with recursion depth.** `def sum_to(n): … sum_to(n-1) …`
    ///   used to inline the caller's own argument tree at every level, so the
    ///   argument at depth `d` had `O(d)` nodes and the tree being walked kept
    ///   growing — `O(d²)` work and native stack. Sharing makes each level add
    ///   `O(1)` nodes over a pointer to the level before, so the same
    ///   recursion is linear.
    /// - **Hygiene.** A substitution that skips this node cannot reach inside
    ///   an argument, so a binder in the callee (`3 as $x`, a `reduce`
    ///   pattern) can never capture a caller variable the argument mentions
    ///   (#2077).
    ///
    /// The contents are always fully substituted at construction time: the
    /// node is built while *evaluating* a call, and everything that could
    /// substitute into it lexically encloses that call and has therefore
    /// already run. Evaluation is transparent — a `Shared` evaluates exactly
    /// as its inner expression does; the [`SharedArg`] around it only
    /// remembers whether that evaluation may be eager (#3287).
    Shared(Rc<SharedArg>),

    /// A call to a user-defined function, bound to its definition but **not
    /// yet substituted** (#1371).
    ///
    /// Installed in place of an [`Expr::FuncCall`] when the enclosing
    /// [`Expr::FuncDef`] is evaluated; the substitution of `args` into
    /// `def.body` happens later, when evaluation actually reaches this node.
    /// That split is the whole fix:
    ///
    /// - **Recursion terminates on its own.** Static substitution cannot see
    ///   that a runtime condition (`n == 0`) will eventually hold, so it
    ///   unrolls a self-recursive body forever and has to be cut off by a
    ///   guard. Substituting one level per evaluation instead lets the base
    ///   case simply not be evaluated — which is also why a branching body
    ///   (`fib`) works at all now, rather than exhausting a budget at every
    ///   depth including zero.
    /// - **`args` stay ordinary caller-scope code until the call runs.** They
    ///   are still reachable by an enclosing `as`-substitution, which an
    ///   argument captured at install time would not be — the call site can
    ///   sit inside a binder that has not been evaluated yet.
    DefCall {
        /// The definition this call resolves to, shared so that binding one
        /// more level of recursion costs a pointer clone, not a body clone.
        def: Rc<FuncDefData>,
        /// Argument expressions, in the caller's scope and unsubstituted.
        args: Vec<Self>,
        /// How many native evaluation frames are already live above this
        /// node, accumulated as the installer walks: one per structural level
        /// it descends, carried across each call so it sums over the whole
        /// live recursion. Carried in the node so the guard needs no ambient
        /// state and stays deterministic under `no_std`.
        ///
        /// A plain call *count* would not do. It is not the number of calls
        /// that exhausts the native stack but the frames each one holds live:
        /// measured at 256 MB, a body whose recursive call sits directly in a
        /// pipe survives ~57,500 levels, while one that wraps the same call in
        /// 40 array constructors — which stay live across it — dies between
        /// 4,000 and 8,000. Charging the structural nesting at each call site
        /// tracks that difference; a count cannot.
        frames: u32,
        /// The substituted body, remembered after the first evaluation of
        /// this node.
        bound: BoundBody,
    },

    /// Namespaced function call: `module::func` or `module::func(args)`
    NamespacedCall {
        /// Module namespace
        namespace: String,
        /// Function name
        name: String,
        /// Arguments (empty for no-arg calls)
        args: Vec<Self>,
    },

    // Assignment operators
    /// Simple assignment: `.a = value`
    /// Sets the path to the value and returns the modified input.
    Assign {
        /// Path expression (left side)
        path: Box<Self>,
        /// Value expression (right side)
        value: Box<Self>,
    },

    /// Update assignment: `.a |= f`
    /// Applies filter f to the value at path and updates it.
    Update {
        /// Path expression (left side)
        path: Box<Self>,
        /// Filter expression (right side)
        filter: Box<Self>,
    },

    /// Compound assignment: `.a += value`, `.a -= value`, etc.
    /// Equivalent to `.a |= . op value`
    CompoundAssign {
        /// Assignment operator type
        op: AssignOp,
        /// Path expression (left side)
        path: Box<Self>,
        /// Value expression (right side)
        value: Box<Self>,
    },

    /// Alternative assignment: `.a //= value`
    /// Sets path to value only if current value is null or false.
    AlternativeAssign {
        /// Path expression (left side)
        path: Box<Self>,
        /// Default value expression (right side)
        value: Box<Self>,
    },

    /// yq metadata assignment: `PATH <slot> = value` / `PATH <slot> |= filter`
    /// (#798), e.g. `.a line_comment = "hi"`, `.a style = "flow"`,
    /// `.a anchor = "z"`. Distinct grammar from `Assign`/`Update`: the target
    /// is a node's metadata slot (comment/style/anchor/...), not a value
    /// position, and the value itself is left unchanged.
    MetaAssign {
        /// The node whose metadata is being written (parsed like `Assign`'s
        /// `path`, but not a value-tree path — see [`MetaSlot`]).
        target: Box<Self>,
        /// Which metadata slot to write.
        slot: MetaSlot,
        /// Right-hand side. For `=`, evaluated once against the root input.
        /// For `|=` (`is_update`), evaluated with `.` bound to the target
        /// node's own value (matching real yq's measured behaviour, not the
        /// slot's prior value).
        value: Box<Self>,
        /// `false` for `=`, `true` for `|=`.
        is_update: bool,
    },
}

/// The metadata slot addressed by a yq `PATH <slot> = value` assignment (#798).
///
/// Mirrors the existing GET-form [`Builtin`] keywords
/// (`Tag`/`Anchor`/`Style`/`LineComment`) but is a distinct type: this
/// grammar recognizes `head_comment`/`foot_comment`/`comments` too, which
/// have no GET-form `Builtin` variant yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaSlot {
    /// `line_comment = ...` — the node's trailing same-line comment.
    LineComment,
    /// `style = ...` — the node's YAML style (flow/double/single/literal/folded/tagged).
    Style,
    /// `anchor = ...` — the node's `&anchor` declaration.
    Anchor,
    /// `explode(f)` (#5483, #8721) — clears anchors/aliases AND any folded `<<` merge records on
    /// the selected nodes and their descendants (distinct from plain `anchor = ""`, which keeps
    /// `<<` merges intact).
    Explode,
    /// `alias = ...` — turns the node into a `*alias` of the named anchor (yq mode only, #5483).
    Alias,
    /// `tag = ...` — the node's YAML type tag. Parses; not yet supported (#798 PR1).
    Tag,
    /// `head_comment = ...` — standalone comment lines above the node. Parses; not yet supported (#798 PR1).
    HeadComment,
    /// `foot_comment = ...` — standalone comment lines below the node. Parses; not yet supported (#798 PR1).
    FootComment,
    /// `comments = ...` — sets head/line/foot together. Parses; not yet supported (#798 PR1).
    Comments,
    /// `(PATH | key) = ...` / `(PATH | key) |= ...` (#6089): renames the mapping key of the member
    /// each node `PATH` selects, in place. Unlike the slots above it changes the value tree (a key is
    /// part of the document), so the evaluator does the write; the target keeps its trailing `| key`.
    KeyName,
}

/// A [`Expr::DefCall`]'s substituted body, computed on first evaluation and
/// reused afterwards (#1371).
///
/// Binding a call is a pure function of the node — substitute its `args` into
/// a copy of `def.body`, then install the definition over the result — so for
/// a given node the answer never changes and can be computed once. Without
/// this, moving substitution from "once, before evaluation" to "at the call"
/// charges it *per call*: a `def` used inside `.[]` over 200,000 elements
/// re-substituted its body 200,000 times, measured at +8% for one call per
/// element and +27% for three chained ones. With it, a repeated call site
/// pays once, and a recursion still substitutes per level because each level
/// installs its own fresh nodes.
///
/// Cloned along with the node it belongs to, which is safe wherever `args`
/// come along unchanged. **The two substitution passes rebuild `args` and so
/// must reset this** — they construct a fresh `BoundBody` rather than
/// carrying the old node's, since a cache keyed on arguments that just
/// changed is exactly a stale one.
///
/// **Kept only while it can be reused (#3148).** A bound body's own
/// `DefCall` nodes are fresh, so a cache that kept every body for its node's
/// lifetime kept one per call-site *path* evaluated: `fib(24)` held one body
/// for each of its 150,049 calls (349 MB on a 7950X, jq 2 MB). A body is
/// therefore kept in one of three ways:
///
/// - **Held**: bound for the first time while a `DefCall` is being
///   evaluated. The node keeps the body in a small holder that the
///   enclosing call's retention scope (`retention_scope`) empties when that
///   evaluation returns. A node that is reached once and never again --
///   every node of a `fib` -- is freed as soon as its caller returns, so what
///   is retained is the live call stack, not the call tree.
/// - **Hot**: evaluation reached the node a second time. The body is kept
///   for the node's lifetime, as before #3148 -- reused at no cost when its
///   holder still has it (siblings under `map(f)`), bound once more when it
///   does not. The body a hot call evaluates is hot all the way down: its
///   own calls keep their bodies on first use, because a subtree the program
///   evaluates twice is likely to be evaluated again (`[range(20) |
///   fib(18)]` re-bound its whole tree on every round without this). The
///   price is that a large tree evaluated twice -- the same `fib(24)` over a
///   second input -- is kept whole after its second evaluation, as it was
///   before #3148 after its first.
/// - **Cold**: bound with no scope open -- a call reached outside every
///   `DefCall` evaluation, which is a top-level call site not itself inside
///   a call's output -- and kept for the node's lifetime, exactly as before
///   #3148. Such nodes are bounded by the program's size; a cold body's own
///   calls are held, not kept.
///
/// What stays retained is therefore bounded by the live call stack plus the
/// call trees of the subtrees evaluated more than once.
///
/// **A `no_std` build has no scope stack** (`thread_local!`), so it places
/// every bind as a *held* one whose scope has already closed (#5422): the body
/// is not kept on a node's first reach, and is bound again and kept on its
/// second. The same bound on what stays retained holds, but a hot body's own
/// calls turn hot a reach at a time rather than at once, and a node reached
/// twice pays one more bind. Before this a `no_std` build kept every call's
/// body: `fib(24)` held 251 MB.
///
/// Only an **evaluation** reaches a node ([`Self::get_or_try_init`]). A
/// static probe that binds a body to look inside it before choosing a route
/// ([`Self::probe`]) shares the cache but not the count: counting it made the
/// evaluation that follows every probe a second reach, and kept the tree the
/// probe's route evaluated once (`[fib(12)] | .[0] | key? // .` kept all 465
/// bodies).
///
/// Re-binding gives the same body because binding is a pure function of the
/// node: `DefCall.frames` is a plain field, frozen once by whichever
/// `install_def_calls` pass built this specific node, and never re-read from
/// ambient state at call time. The one ambient input, ADR-0025's native-stack
/// floor, can refuse a re-bind that a cache would have answered -- but only
/// where the evaluator would refuse to enter the body anyway. [`Expr::FuncDef`]'s
/// own cache (#2094) needs a different shape for exactly that reason: see
/// [`FuncDefBound`]'s own doc comment.
#[derive(Clone, Default)]
pub struct BoundBody(core::cell::RefCell<BoundSlot>);

/// The states of a [`BoundBody`] (#3148).
#[derive(Clone, Default)]
enum BoundSlot {
    /// Never bound.
    #[default]
    Empty,
    /// Bound while a `DefCall` evaluation was live. The body stays in the
    /// holder until that evaluation's [`retention_scope`] closes; the node
    /// owns the holder, so a node dropped earlier frees the body with it.
    /// A `no_std` build binds every body into a holder that is already empty
    /// (#5422), so there `Held` means "released".
    /// Never [`Reach::Hot`]: a hot node's body is kept.
    Held {
        holder: Rc<retention_scope::Holder>,
        reach: Reach,
    },
    /// Kept for the node's lifetime.
    Kept { body: Rc<Expr>, reach: Reach },
}

/// How far evaluation has reached a [`BoundBody`]'s node (#3148).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Reach {
    /// Bound by a static probe only.
    Probed,
    /// Evaluated once.
    Once,
    /// Evaluated twice, or first bound under a hot call.
    Hot,
}

impl BoundBody {
    /// The bound body for an evaluation of this node, computing it with a
    /// fallible `bind` when nothing reusable is held -- see the struct's own
    /// doc comment for when that is. Counts as a reach of the node.
    ///
    /// A failure (the recursion-depth guard) is deliberately **not** cached:
    /// it depends on nothing this node owns that could change, but leaving it
    /// uncached keeps the cache holding only successful, reusable results and
    /// costs nothing -- a node that failed the guard is not evaluated again.
    ///
    /// Owned rather than borrowed: a held body may be released by its scope
    /// while the caller still runs it, and the caller's `Rc` is what keeps it
    /// alive until the caller is done.
    #[inline]
    pub fn get_or_try_init<E>(
        &self,
        bind: impl FnOnce() -> Result<Rc<Expr>, E>,
    ) -> Result<Rc<Expr>, E> {
        if let BoundSlot::Kept {
            body,
            reach: Reach::Hot,
        } = &*self.0.borrow()
        {
            return Ok(Rc::clone(body));
        }
        self.bind_slow(bind, true)
    }

    /// The bound body for a static probe that looks inside it without
    /// evaluating the node -- [`Self::get_or_try_init`], except that it does
    /// not count as a reach (see the struct's own doc comment).
    pub fn probe<E>(&self, bind: impl FnOnce() -> Result<Rc<Expr>, E>) -> Result<Rc<Expr>, E> {
        self.bind_slow(bind, false)
    }

    /// [`Self::get_or_try_init`] for every slot but a hot one, and
    /// [`Self::probe`]: out of line, so a hot call -- every call of a loop
    /// after its second round -- pays one borrow and one clone.
    #[inline(never)]
    fn bind_slow<E>(
        &self,
        bind: impl FnOnce() -> Result<Rc<Expr>, E>,
        evaluating: bool,
    ) -> Result<Rc<Expr>, E> {
        let (held, kept, reach) = match &*self.0.borrow() {
            BoundSlot::Empty => (None, None, None),
            BoundSlot::Held { holder, reach } => (Some(Rc::clone(holder)), None, Some(*reach)),
            BoundSlot::Kept { body, reach } => (None, Some(Rc::clone(body)), Some(*reach)),
        };
        let reach_after = match (reach, evaluating) {
            (None | Some(Reach::Probed), true) => Reach::Once,
            (Some(Reach::Once | Reach::Hot), true) => Reach::Hot,
            (None, false) => Reach::Probed,
            (Some(reach), false) => reach,
        };
        let available = kept.or_else(|| held.as_ref().and_then(|holder| holder.body()));
        let (slot, body) = match available {
            // Still here: reuse it, keeping it once the node is hot and
            // leaving it where it lives otherwise.
            Some(body) => {
                let slot = match held {
                    Some(holder) if reach_after != Reach::Hot => BoundSlot::Held {
                        holder,
                        reach: reach_after,
                    },
                    _ => BoundSlot::Kept {
                        body: Rc::clone(&body),
                        reach: reach_after,
                    },
                };
                (slot, body)
            }
            // Never bound, or released by its scope: bind, and place the
            // body by the innermost scope.
            None => {
                let before = self.state();
                let body = bind()?;
                // `bind` installs a body and never evaluates one, so nothing
                // it calls can reach this node: a change here means that
                // stopped being true, and the write below would discard it.
                assert!(
                    self.state() == before,
                    "BoundBody changed during bind(): bind() must not be reentrant"
                );
                let slot = match (reach_after, retention_scope::innermost()) {
                    (Reach::Hot, _) | (_, Some(retention_scope::Scope::Hot)) => BoundSlot::Kept {
                        body: Rc::clone(&body),
                        reach: Reach::Hot,
                    },
                    (_, Some(retention_scope::Scope::Cold)) => BoundSlot::Held {
                        holder: retention_scope::hold(&body),
                        reach: reach_after,
                    },
                    (_, None) => BoundSlot::Kept {
                        body: Rc::clone(&body),
                        reach: reach_after,
                    },
                };
                (slot, body)
            }
        };
        *self.0.borrow_mut() = slot;
        Ok(body)
    }

    /// The slot's variant and reach, for [`Self::bind_slow`]'s reentrancy
    /// check.
    fn state(&self) -> (u8, Option<Reach>) {
        match &*self.0.borrow() {
            BoundSlot::Empty => (0, None),
            BoundSlot::Held { reach, .. } => (1, Some(*reach)),
            BoundSlot::Kept { reach, .. } => (2, Some(*reach)),
        }
    }

    /// Whether evaluation has reached the node twice, or first under a hot
    /// call -- what the evaluator opens this call's own retention scope
    /// with.
    #[must_use]
    pub fn is_hot(&self) -> bool {
        matches!(
            *self.0.borrow(),
            BoundSlot::Kept {
                reach: Reach::Hot,
                ..
            }
        )
    }

    /// The body, if one is available without binding: kept, or still held
    /// by an open scope (#3148). [`PartialEq`] below ignores the cache, so a
    /// test pinning the retention rule reads this.
    #[cfg(test)]
    pub(crate) fn available(&self) -> Option<Rc<Expr>> {
        match &*self.0.borrow() {
            BoundSlot::Kept { body, .. } => Some(Rc::clone(body)),
            BoundSlot::Held { holder, .. } => holder.body(),
            BoundSlot::Empty => None,
        }
    }
}

/// Where a [`BoundBody`] bound during a `DefCall` evaluation is held until
/// that evaluation returns (#3148).
///
/// One scope per live `DefCall` evaluation, opened by the evaluator's
/// `enter_def_call` and closed when its guard drops. A body bound while a
/// scope is open is registered with the innermost one; closing the scope
/// empties every holder registered since it opened. Registration is by weak
/// reference, so a scope never keeps a body alive past its node: a node
/// rebuilt per iteration (an `as` body's substituted copy) frees its body
/// when it drops, and the dead entry is pruned the next time the list would
/// grow.
pub(crate) mod retention_scope {
    use super::Expr;

    #[cfg(not(feature = "std"))]
    use alloc::rc::Rc;
    #[cfg(feature = "std")]
    use std::rc::{Rc, Weak};

    /// A first-use body, until its scope closes.
    #[derive(Default)]
    pub struct Holder(core::cell::RefCell<Option<Rc<Expr>>>);

    impl Holder {
        /// The body, if its scope has not closed yet.
        pub(super) fn body(&self) -> Option<Rc<Expr>> {
            self.0.borrow().clone()
        }
    }

    /// The kind of `DefCall` evaluation a scope was opened for.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum Scope {
        /// A call not known to repeat: first-use bodies are held.
        Cold,
        /// A hot call ([`super::BoundBody::is_hot`]): first-use bodies are
        /// kept.
        Hot,
    }

    #[cfg(feature = "std")]
    mod imp {
        use super::{Expr, Holder, Rc, Scope, Weak};
        use std::cell::{Cell, RefCell};
        use std::vec::Vec;

        /// The part of the scope stack every `DefCall` reads and writes:
        /// plain `Copy` data in a destructor-free `Cell`, so opening and
        /// closing a scope is one thread-local access each, and `HELD` is
        /// touched only by a scope that held something. Measured on a 7950X
        /// with cachegrind, a loop of three chained calls paid 130
        /// instructions per call for the scope with two thread-locals and
        /// the release loop inline in the guard's drop, and 37 after.
        #[derive(Clone, Copy)]
        struct State {
            /// `HELD.len()`.
            held: usize,
            /// The innermost open scope: where its entries start in `HELD`,
            /// and its kind. `None` with no scope open.
            innermost: Option<(usize, Scope)>,
        }

        thread_local! {
            static STATE: Cell<State> = const {
                Cell::new(State {
                    held: 0,
                    innermost: None,
                })
            };
            /// Holders registered by every open scope, innermost last.
            static HELD: RefCell<Vec<Weak<Holder>>> = const { RefCell::new(Vec::new()) };
        }

        #[cfg(test)]
        thread_local! {
            /// Entries [`prune_from`] has examined on this thread.
            pub(crate) static SCANNED: Cell<usize> = const { Cell::new(0) };
        }

        pub(crate) fn innermost() -> Option<Scope> {
            STATE.with(Cell::get).innermost.map(|(_, scope)| scope)
        }

        /// Register `body` with the innermost scope. Only called with one
        /// open ([`innermost`] returned `Some`).
        pub(crate) fn hold(body: &Rc<Expr>) -> Rc<Holder> {
            let state = STATE.with(Cell::get);
            let base = state.innermost.map_or(0, |(base, _)| base);
            let holder = Rc::new(Holder(RefCell::new(Some(Rc::clone(body)))));
            let held = HELD.with(|held| {
                let mut held = held.borrow_mut();
                if held.len() == held.capacity() {
                    prune_from(&mut held, base);
                }
                held.push(Rc::downgrade(&holder));
                held.len()
            });
            STATE.with(|s| s.set(State { held, ..state }));
            holder
        }

        /// Drop the innermost scope's dead entries -- nodes freed before
        /// their scope closed -- from `base` on, before `held` grows. Only
        /// that segment is scanned, and every outer scope's start offset
        /// stays valid. When less than half is freed the list grows anyway,
        /// so the next prune is at least as many pushes away as the list is
        /// long: without that, a full list of live outer entries would
        /// rescan on every push of a loop whose nodes each die at once.
        fn prune_from(held: &mut Vec<Weak<Holder>>, base: usize) {
            #[cfg(test)]
            SCANNED.with(|scanned| scanned.set(scanned.get() + held.len() - base));
            let mut live = base;
            for index in base..held.len() {
                if held[index].strong_count() > 0 {
                    held.swap(live, index);
                    live += 1;
                }
            }
            held.truncate(live);
            if held.len() * 2 > held.capacity() {
                held.reserve(held.capacity());
            }
        }

        /// Restores the enclosing scope, emptying this one's holders, on drop.
        #[must_use]
        pub struct Guard(Option<(usize, Scope)>);

        /// How many holders the open scopes have registered, dead or alive.
        #[cfg(test)]
        pub(crate) fn registered() -> usize {
            HELD.with(|held| held.borrow().len())
        }

        pub(crate) fn enter(scope: Scope) -> Guard {
            Guard(STATE.with(|s| {
                let state = s.get();
                s.set(State {
                    innermost: Some((state.held, scope)),
                    ..state
                });
                state.innermost
            }))
        }

        impl Drop for Guard {
            #[inline]
            fn drop(&mut self) {
                let (start, held) = STATE.with(|s| {
                    let state = s.get();
                    let start = state.innermost.map_or(state.held, |(start, _)| start);
                    s.set(State {
                        held: start.min(state.held),
                        innermost: self.0,
                    });
                    (start, state.held)
                });
                if held > start {
                    release_from(start);
                }
            }
        }

        /// Empty every holder registered from `start` on. Out of line, so the
        /// common close -- nothing held -- stays a few instructions with no
        /// frame to set up.
        #[cold]
        #[inline(never)]
        fn release_from(start: usize) {
            // One entry at a time, each taken out of `HELD` before its body
            // drops, so no drop observes the list mid-borrow -- and, unlike
            // `split_off`, with no allocation per closing scope.
            while let Some(entry) = HELD.with(|held| {
                let mut held = held.borrow_mut();
                if held.len() > start {
                    held.pop()
                } else {
                    None
                }
            }) {
                if let Some(holder) = entry.upgrade() {
                    let body = holder.0.borrow_mut().take();
                    drop(body);
                }
            }
        }
    }

    /// `no_std` has no `thread_local!` to hang a scope stack on, so no scope
    /// ever opens -- and a body bound with none open would be kept for the
    /// node's lifetime, the whole call tree of a `fib` (#5422: 251 MB for
    /// `fib(24)`). Instead every bind is placed as if under a cold scope that
    /// has already closed: [`hold`] returns a holder that holds nothing, so a
    /// node reached once frees its body when its caller drops it, and the node
    /// is kept from its second reach on (`BoundBody::bind_slow`). What it costs
    /// is one extra bind of a node reached twice, and the "hot all the way
    /// down" rule: with no scope to say a call is hot, a hot body's own calls
    /// turn hot one reach each, a round at a time.
    #[cfg(not(feature = "std"))]
    mod imp {
        use super::{Expr, Holder, Rc, Scope};

        pub(crate) fn innermost() -> Option<Scope> {
            Some(Scope::Cold)
        }

        pub(crate) fn hold(_body: &Rc<Expr>) -> Rc<Holder> {
            Rc::new(Holder(core::cell::RefCell::new(None)))
        }

        #[must_use]
        pub struct Guard;

        pub(crate) fn enter(_scope: Scope) -> Guard {
            Guard
        }
    }

    pub use imp::Guard;
    pub(crate) use imp::{enter, hold, innermost};
    #[cfg(all(test, feature = "std"))]
    pub(crate) use imp::{registered, SCANNED};
}

/// Two `DefCall`s are equal when their definition, arguments and frame count
/// are — whether either has been evaluated yet is derived state, not identity.
impl PartialEq for BoundBody {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// Deliberately opaque: printing the cached body would make a node's `Debug`
/// output depend on whether it had been evaluated, which is the shape that
/// made `assert_eq!` on `{:?}` unreliable for YAML's own cursor cache.
impl core::fmt::Debug for BoundBody {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("BoundBody")
    }
}

/// The variable a wildcard key binds its mapping to, which marks the synthetic expression.
const YQ_WILDCARD_MAP: &str = "yq wildcard map";
/// [`YQ_WILDCARD_MAP`] for a pattern written in brackets.
const YQ_BRACKET_WILDCARD_MAP: &str = "yq wildcard bracket map";

impl Expr {
    /// An [`Expr::Shared`] capturing `expr`.
    pub fn shared(expr: Self) -> Self {
        Self::Shared(Rc::new(SharedArg::new(expr)))
    }
}

/// How a pure argument that may not be read eagerly is read (`eval::is_eager_arg`,
/// #7870): its output count is not known to be small.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PureArgRoute {
    /// One output at a time, as the consumer asks.
    Lazy,
    /// Ahead of the consumer while its outputs are few (`eval::settle_within`),
    /// and as [`Self::Lazy`] once it has yielded more.
    Probe,
}

/// What an [`Expr::Shared`] holds: the captured argument, and whether reading
/// it may be eager (#3287).
///
/// Dereferences to the argument, so an [`Expr::Shared`]'s contents read as an
/// [`Expr`] everywhere. The flag is derived state, computed by the evaluator on
/// the first read (`eval::is_eager_arg`) and remembered here, because the
/// question it answers -- is this argument pure and finite, *including every
/// argument it reads in turn* -- would otherwise walk a recursion's whole
/// argument chain on every read. Like [`BoundBody`] it takes no part in
/// equality or `Debug`.
///
/// It remembers `eval::needs_path_context` of its contents the same way: that
/// walk also descends into every `Shared`, and a pipe asks it of each stage on
/// every evaluation, so a pipe link over a recursion's chain (`f(n - 1 | .)`)
/// walked the whole chain per link, cubic in the depth. And
/// `eval::contains_retrying_pattern_bind`, for the same reason (#3410).
#[derive(Clone)]
pub struct SharedArg {
    expr: Expr,
    eager: core::cell::Cell<Option<bool>>,
    /// For an eager argument, a bound on how many outputs one read of it yields
    /// (`eval::is_eager_arg`, #7870): what the argument above it in a chain
    /// multiplies its own count by.
    eager_width: core::cell::Cell<u8>,
    /// For a pure argument that is not eager, how it is read (#7870).
    pure_route: core::cell::Cell<Option<PureArgRoute>>,
    needs_path_context: core::cell::Cell<Option<bool>>,
    /// `eval::needs_path_context_outside_errors` of the contents (#8080).
    needs_path_context_outside_errors: core::cell::Cell<Option<bool>>,
    retrying_bind: core::cell::Cell<Option<bool>>,
    /// Whether this argument answers at most once (`tail_call::settles`, #7787), remembered so a
    /// closure passed down a recursion is asked once, not at every level.
    settles: core::cell::Cell<Option<bool>>,
    /// Whether this is a run of a split tail ([`TailPlan::Split`]), or a link of
    /// the chain of a long pipe ([`PipeStages::chained_tail`], #5679), not an
    /// argument: stages of a pipe, kept as an `Expr::Pipe` of their own (#5441).
    /// What a reader may rely on is that it is evaluated as the stages it holds;
    /// a run holds only single-valued, stateless stages, a link any stages that
    /// hold no evaluation state, so nothing may assume the former of one.
    run: bool,
}

impl SharedArg {
    /// Capture `expr` as an argument, its eagerness not yet known.
    pub fn new(expr: Expr) -> Self {
        Self {
            expr,
            eager: core::cell::Cell::new(None),
            eager_width: core::cell::Cell::new(1),
            pure_route: core::cell::Cell::new(None),
            needs_path_context: core::cell::Cell::new(None),
            needs_path_context_outside_errors: core::cell::Cell::new(None),
            retrying_bind: core::cell::Cell::new(None),
            settles: core::cell::Cell::new(None),
            run: false,
        }
    }

    /// The captured argument.
    pub fn expr(&self) -> &Expr {
        &self.expr
    }

    /// The stages of the pipe this stands for when it is a run of a split tail
    /// ([`TailPlan::Split`], #5441); `None` for an argument.
    ///
    /// A split tail is built for each call, so a fact a pipe remembers about
    /// its stages (`eval::pipe_holds_resolver_node`, ...) is asked of it once
    /// per call: read off the run's own remembered answer, it is not walked
    /// again. A run is evaluated as the stages it holds, so its answer is
    /// theirs; an argument's is not, and is walked as before.
    /// A kept run of `stages` (#5441), as a tail plan builds one, for the tests that need a stage
    /// that is one.
    #[cfg(test)]
    pub(crate) fn kept_run(stages: PipeStages) -> Self {
        let mut arg = Self::new(Expr::Pipe(stages));
        arg.run = true;
        arg
    }

    pub(crate) fn run_stages(&self) -> Option<&PipeStages> {
        match &self.expr {
            Expr::Pipe(stages) if self.run => Some(stages),
            _ => None,
        }
    }

    /// The captured argument, for a pass that rewrites it in place. Forgets
    /// the eagerness already computed, which described the old contents.
    pub fn expr_mut(&mut self) -> &mut Expr {
        self.eager.set(None);
        self.pure_route.set(None);
        self.needs_path_context.set(None);
        self.needs_path_context_outside_errors.set(None);
        self.retrying_bind.set(None);
        self.settles.set(None);
        &mut self.expr
    }

    /// Whether reading this argument may be eager, computing it with
    /// `classify` on the first call.
    pub fn eager_or_init(&self, classify: impl FnOnce(&Expr) -> bool) -> bool {
        memo(&self.eager, || classify(&self.expr))
    }

    /// The bound on an eager argument's output count that its classification
    /// left here (#7870); `1` until one does.
    pub(crate) fn eager_width(&self) -> u8 {
        self.eager_width.get()
    }

    /// Remember `width` as the bound on this eager argument's output count.
    pub(crate) fn set_eager_width(&self, width: u8) {
        self.eager_width.set(width);
    }

    /// How this argument is read when it is pure and not eager (#7870); `None`
    /// for an eager argument, one that is not pure, and one not yet classified.
    pub(crate) fn pure_route(&self) -> Option<PureArgRoute> {
        self.pure_route.get()
    }

    /// Remember `route` for this pure argument.
    pub(crate) fn set_pure_route(&self, route: PureArgRoute) {
        self.pure_route.set(Some(route));
    }

    /// Whether this argument needs path context, computing it with `classify`
    /// on the first call.
    pub fn needs_path_context_or_init(&self, classify: impl FnOnce(&Expr) -> bool) -> bool {
        memo(&self.needs_path_context, || classify(&self.expr))
    }

    /// Whether this argument reads path context outside an `error` message
    /// (`eval::needs_path_context_outside_errors`, #8080), computing it with `classify` on the
    /// first call, for the reason [`Self::needs_path_context_or_init`] remembers its answer.
    pub fn needs_path_context_outside_errors_or_init(
        &self,
        classify: impl FnOnce(&Expr) -> bool,
    ) -> bool {
        memo(&self.needs_path_context_outside_errors, || {
            classify(&self.expr)
        })
    }

    /// Whether this argument holds a `?//` bind, computing it with
    /// `classify` on the first call (#3410): asked of every `[...]` body, it
    /// would otherwise re-walk a recursion's whole argument chain each time.
    pub fn retrying_bind_or_init(&self, classify: impl FnOnce(&Expr) -> bool) -> bool {
        memo(&self.retrying_bind, || classify(&self.expr))
    }

    /// Whether this argument answers at most once (#7787), computing it with `classify` on the
    /// first call: asked by the call-head question (jq mode only) of every call it captures.
    pub(crate) fn settles_or_init(&self, classify: impl FnOnce(&Expr) -> bool) -> bool {
        memo(&self.settles, || classify(&self.expr))
    }
}

/// `slot`'s answer, computing and remembering it on the first call.
fn memo(slot: &core::cell::Cell<Option<bool>>, compute: impl FnOnce() -> bool) -> bool {
    if let Some(known) = slot.get() {
        return known;
    }
    let answer = compute();
    slot.set(Some(answer));
    answer
}

impl core::ops::Deref for SharedArg {
    type Target = Expr;

    fn deref(&self) -> &Expr {
        &self.expr
    }
}

impl PartialEq for SharedArg {
    fn eq(&self, other: &Self) -> bool {
        self.expr == other.expr
    }
}

impl core::fmt::Debug for SharedArg {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.expr.fmt(f)
    }
}

/// An [`Expr::FuncDef`]'s "`then`, with this def's own calls installed" cache
/// (#2094).
///
/// Computed on first evaluation and reused afterwards -- unlike
/// [`BoundBody`], keyed additionally by the ambient frame depth
/// (`eval::ambient_frame_depth`, private to that module) it was computed
/// at, and recomputed (not just left stale) whenever that depth differs
/// from what produced the cached answer.
///
/// The naive `OnceCell`-style write-once cache `BoundBody` uses is unsound
/// here: installing a `def` bakes the *current* ambient depth into every
/// nested `DefCall`'s own `frames` field (`bind_def`'s doc comment covers
/// why that's normally safe to treat as constant across repeat evaluations
/// of one node). But `Expr::Shared` sharing an `Rc<Expr>` unchanged across
/// substitution passes (by design, for #1371/#2077/#2096 hygiene) means the
/// *same* `FuncDef` node -- same `Rc`, same cache cell -- can genuinely be
/// reached at two different real depths without ever being rebuilt: pass a
/// self-recursive `def` as a function-valued argument, evaluate it once
/// directly (shallow) and once inside a deeper recursive call (e.g. `def
/// each(n; f): if n <= 0 then empty else (f, each(n - 1; f)) end`). A
/// write-once cache would freeze the shallow reach's `frames` baseline and
/// silently reuse it for the deep reach too, undercounting how close that
/// deep call actually is to `MAX_EVAL_FRAMES` -- exactly the unbounded
/// native-recursion gap #1098/#1016 exist to close.
///
/// A spine of defs (`def f_1: ..; def f_2: ..; main`) is bound as one unit
/// (#3307), so it is the *head's* cache that holds the result, keyed on the
/// depth the head is reached at; the inner spine nodes' caches stay empty.
///
/// Falling back to recomputing whenever the depth moves keeps the *common*
/// case (a `def` inline in a loop body, reached repeatedly at one constant
/// depth) fully cached, and only pays install cost again in the rarer
/// cross-depth-reuse shape above -- trading a little of that shape's own
/// performance for keeping the recursion guard sound in all cases.
#[derive(Clone, Default)]
pub struct FuncDefBound(core::cell::RefCell<Option<(u32, Rc<Expr>)>>);

impl FuncDefBound {
    /// The installed body for the given ambient `depth`, computing it fresh
    /// via `bind` if nothing is cached yet or the cached answer was computed
    /// at a different depth.
    pub fn get_or_init_at(&self, depth: u32, bind: impl FnOnce() -> Rc<Expr>) -> Rc<Expr> {
        if let Some((cached_depth, tree)) = self.0.borrow().as_ref() {
            if *cached_depth == depth {
                return Rc::clone(tree);
            }
        }
        let tree = bind();
        *self.0.borrow_mut() = Some((depth, Rc::clone(&tree)));
        tree
    }
}

impl FuncDefBound {
    /// Whether a bound body is cached here (#2633 review).
    ///
    /// [`PartialEq`] below deliberately ignores this, so a structural
    /// comparison of two `Expr` trees cannot see it -- and #2094's rule is
    /// precisely that a pass which *rebuilds* a `FuncDef` must reset the
    /// cache, since the rebuilt body invalidates it. Exposed so a test
    /// asserting that rule has something to read.
    #[must_use]
    pub fn is_cached(&self) -> bool {
        self.0.borrow().is_some()
    }
}

/// Two `FuncDef`s are equal when their name/params/body/then are — whether
/// either has been evaluated yet, or at what depth, is derived state, not
/// identity (mirrors [`BoundBody`]'s own `PartialEq`).
impl PartialEq for FuncDefBound {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// Deliberately opaque, for the same reason as [`BoundBody`]'s own `Debug`.
impl core::fmt::Debug for FuncDefBound {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("FuncDefBound")
    }
}

/// The three parts of a `def` that [`Expr::DefCall`] carries from the
/// definition to each of its call sites (#1371).
///
/// Split out of [`Expr::FuncDef`]'s inline fields so one `Rc` can hold all
/// three: re-installing the definition over each newly substituted body is
/// the innermost step of every recursive call, and cloning the definition
/// there -- rather than bumping one refcount -- would put a per-level copy
/// back into the path this design exists to keep flat.
///
/// Build one with [`FuncDefData::new`]: it also holds the answer to
/// `eval::needs_path_context` of its body (#3455), which that walk would
/// otherwise recompute at every call site that reaches this definition.
#[derive(Clone, PartialEq)]
pub struct FuncDefData {
    /// Function name.
    pub name: String,
    /// Parameters, each still carrying its bare-vs-`$` spelling (empty for a
    /// no-argument definition) -- #2560: `bind_def_call`'s own call-time
    /// argument binding needs `Param`'s `Bare`/`Dollar` distinction to
    /// resolve a duplicate parameter name the same way jq's later-wins
    /// shadowing does, not just the bare identifier `param_names` used to
    /// reduce this to.
    pub params: Vec<Param>,
    /// Function body.
    ///
    /// Read it freely, but do not rewrite it in place once
    /// [`needs_path_context_or_init`](Self::needs_path_context_or_init) may
    /// have been asked (`Rc::get_mut(..).body = ..`): the remembered answer
    /// describes the old body. Build a new definition with
    /// [`FuncDefData::new`] instead, or clone first -- a clone starts with
    /// nothing remembered.
    pub body: Expr,
    /// Whether `body` needs path context, remembered on first ask.
    needs_path_context: PathContextMemo,
    /// What the tail-call loop (`tail_call`) asks of `body`, remembered on first ask (#5379).
    tail: TailMemo,
}

impl FuncDefData {
    /// A definition with nothing remembered about its body yet.
    pub fn new(name: String, params: Vec<Param>, body: Expr) -> Self {
        Self {
            name,
            params,
            body,
            needs_path_context: PathContextMemo::default(),
            tail: TailMemo::default(),
        }
    }

    /// Whether this definition's body needs path context, computing it with
    /// `classify` on the first call (#3455).
    ///
    /// A bound call's body is reachable from the call node itself, so a chain
    /// of defs that each call the one before (`def f1: f0 | . + 1;
    /// def f2: f1 | . + 1; ...`) walked every level beneath it on each
    /// level's own ask: quadratic in the chain's length. The body is never
    /// rewritten once the `Rc` holding it exists, so the answer is a property
    /// of the definition, not of any one call site -- the call's *arguments*
    /// are not part of it and stay the caller's to walk.
    pub fn needs_path_context_or_init(&self, classify: impl FnOnce(&Expr) -> bool) -> bool {
        memo(&self.needs_path_context.0, || classify(&self.body))
    }

    /// Whether this definition's body reads path context outside an `error` message
    /// (`eval::needs_path_context_outside_errors`, #8080), computing it with `classify` on the
    /// first call. Remembered for the reason the routing answer is (#3455): a definition is
    /// reached from every call to it, so an unremembered walk of a graph of definitions that each
    /// call the one before twice costs two to the depth per ask.
    pub fn needs_path_context_outside_errors_or_init(
        &self,
        classify: impl FnOnce(&Expr) -> bool,
    ) -> bool {
        memo(&self.needs_path_context.1, || classify(&self.body))
    }

    /// Whether a tail-call loop could pass through `body` to a call at its end,
    /// computing it with `classify` on the first call, for jq (`jq`) or yq mode
    /// (#5379). Asked on every call of every `def`, so it is a read of a cell.
    pub(crate) fn tail_reachable_or_init(
        &self,
        jq: bool,
        classify: impl FnOnce(&Expr) -> bool,
    ) -> bool {
        let slot = if jq { &self.tail.jq } else { &self.tail.yq };
        memo(slot, || classify(&self.body))
    }

    /// Whether a call to this definition, with no arguments, answers at most
    /// once and can be run to its one value ahead of the call that follows it,
    /// computing it with `classify` on the first call (#5379).
    pub(crate) fn settles_or_init(&self, jq: bool, classify: impl FnOnce(&Expr) -> bool) -> bool {
        let slot = if jq {
            &self.tail.settles_jq
        } else {
            &self.tail.settles_yq
        };
        memo(slot, || classify(&self.body))
    }

    /// Whether this definition's body settles when its own recursive calls and bare parameters are
    /// taken to, computing it with `classify` on the first call (#7460): the half of
    /// `tail_call::answers_once` that is a property of the definition, asked only in jq mode.
    pub(crate) fn call_settles_or_init(&self, classify: impl FnOnce(&Expr) -> bool) -> bool {
        memo(&self.tail.call_jq, || classify(&self.body))
    }

    /// Whether `body` reads any of the parameters by its bare name, computing it with `classify` on
    /// the first call (#7699): when it does not, binding a call substitutes nothing into it.
    /// Whether a call to this definition may recurse, computing it with `classify` on the first call
    /// (#7787): only such a call can hold deep native frames when its output is produced.
    #[inline]
    pub(crate) fn may_recurse_or_init(&self, classify: impl FnOnce(&Expr) -> bool) -> bool {
        memo(&self.tail.may_recurse, || classify(&self.body))
    }

    pub(crate) fn reads_bare_param_or_init(&self, classify: impl FnOnce(&Expr) -> bool) -> bool {
        memo(&self.tail.bare_param_read, || classify(&self.body))
    }
}

/// Deliberately leaves out the remembered answer (the trailing `..`), so a
/// definition prints the same whether or not it has been asked.
impl core::fmt::Debug for FuncDefData {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FuncDefData")
            .field("name", &self.name)
            .field("params", &self.params)
            .field("body", &self.body)
            .finish_non_exhaustive()
    }
}

/// A [`FuncDefData`]'s remembered `eval::needs_path_context` of its body.
///
/// Derived state, so like [`BoundBody`] it takes no part in equality. A clone
/// starts empty rather than inheriting the answer, so a body rewritten after
/// the copy is never read through an answer computed for the original.
#[derive(Default)]
struct PathContextMemo(
    core::cell::Cell<Option<bool>>,
    /// `eval::needs_path_context_outside_errors` of the body (#8080).
    core::cell::Cell<Option<bool>>,
);

/// A [`FuncDefData`]'s remembered answers about its body for the tail-call loop
/// (#5379): whether the loop can reach a call at the end of it (in jq and in yq
/// mode, which differ on `as`), and whether a call to it settles.
///
/// Derived state like [`PathContextMemo`]: no part of equality, and a clone
/// starts empty.
#[derive(Default)]
struct TailMemo {
    jq: core::cell::Cell<Option<bool>>,
    yq: core::cell::Cell<Option<bool>>,
    settles_jq: core::cell::Cell<Option<bool>>,
    settles_yq: core::cell::Cell<Option<bool>>,
    /// Whether the body settles with the definition's own calls and bare parameters taken to
    /// (`tail_call::answers_once`, #7460), which only jq mode asks.
    call_jq: core::cell::Cell<Option<bool>>,
    /// Whether a call to the definition may recurse (`tail_call::def_may_recurse`, #7787).
    may_recurse: core::cell::Cell<Option<bool>>,
    /// Whether the body reads a parameter by its bare name (`eval::bind_def_call_body`, #7699).
    bare_param_read: core::cell::Cell<Option<bool>>,
}

impl Clone for TailMemo {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for TailMemo {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Clone for PathContextMemo {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for PathContextMemo {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// What `eval::single_valued_pure` found walking an [`Expr::Arithmetic`] node
/// outside a definition body, and what the walk cost (#3997).
///
/// A left-nested chain (`f + f + ... + f`) asks the settle question of every
/// operator, and each answer is a walk of everything below it: N operators,
/// N walks of up to the analysis budget. The answer is a pure function of the
/// subtree, so the first walk leaves it here and the walks of the operators
/// below read it back instead of descending. It remembers the node **cost**
/// with the result, so a walk that reaches it charges the budget exactly what
/// descending would have, and which operands settle -- #3296's reach for
/// `fib(n)` and `sum_to(n)` -- does not move.
///
/// Derived state, like [`BoundBody`]: no part of equality or `Debug`, and a
/// clone starts empty, so a copy rewritten afterwards is never read through
/// the original's answer. The resolve passes rewrite operands in place and
/// forget it on the way down; nothing else does, once built.
#[derive(Default)]
pub struct ArithSettleMemo(core::cell::Cell<u16>);

impl ArithSettleMemo {
    /// The largest cost that fits beside the outcome.
    const MAX_COST: u32 = 0x0FFF;
    const KNOWN: u16 = 0x8000;
    const OUTCOME_SHIFT: u32 = 12;

    /// The walk's result (`None`: not recognised) and the nodes it visited,
    /// this node included.
    pub(crate) fn get(&self) -> Option<(Option<bool>, u32)> {
        let packed = self.0.get();
        if packed & Self::KNOWN == 0 {
            return None;
        }
        let result = match (packed >> Self::OUTCOME_SHIFT) & 0x3 {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        };
        Some((result, u32::from(packed) & Self::MAX_COST))
    }

    /// Forget what was remembered: for a pass about to rewrite the operands
    /// of the node that holds it in place.
    pub(crate) fn forget(&self) {
        self.0.set(0);
    }

    /// Remember a walk of `cost` nodes that ended in `result`. A cost that
    /// does not fit is left unremembered.
    pub(crate) fn set(&self, result: Option<bool>, cost: u32) {
        if cost > Self::MAX_COST {
            return;
        }
        let outcome: u16 = match result {
            Some(false) => 0,
            Some(true) => 1,
            None => 2,
        };
        // `cost` fits the low twelve bits (checked above).
        self.0
            .set(Self::KNOWN | outcome << Self::OUTCOME_SHIFT | cost as u16);
    }
}

impl Clone for ArithSettleMemo {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for ArithSettleMemo {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// Deliberately opaque, for the same reason as [`BoundBody`]'s own `Debug`.
impl core::fmt::Debug for ArithSettleMemo {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("ArithSettleMemo")
    }
}

/// An [`Expr::Pipe`]'s stages, whether any of them needs path context
/// (#3886), and whether a stage before the last may have an effect (#4293).
///
/// It also remembers three syntactic facts about the stages (#5404) and keeps
/// the owned copy of each tail the owned evaluator hands on
/// (`tail_plan`, #5404, #5421). A pipe a substitution rebuilt reads the
/// tails kept for the pipe it was rebuilt from (`share_tails_of`, #5424).
///
/// Reads as the slice of stages it holds (`Deref`), so a pipe's stages are
/// matched and indexed as before; [`Self::make_mut`] is the `Vec` to push to.
/// A copy of a tail (`tail_copy`) holds its stages in storage it can
/// share (#5488), and a tail of such a pipe is a view of that storage rather
/// than a copy of its stages, unless a stage holds evaluation state. The
/// remembered answer is `eval::needs_path_context`
/// over every stage: a pipe asks it on each dispatch to choose its route, and
/// the walk covers stages that may never run -- a `try` body failing at its
/// first stage paid it for the whole remainder, per error.
///
/// Derived state, like [`FuncDefData`]'s memo: it takes no part in equality or
/// `Debug`, a clone starts empty (and is a deep copy of the stages, never a
/// view: a view shares the stage nodes themselves, #3148), and
/// `DerefMut` forgets it, because any rewrite of a stage goes through
/// [`Self::make_mut`] and may change the answer
/// (or, for the tail copies, no longer be a copy of the stages). A tail copy
/// or a kept run starts with the `false`s its owner had settled, never a
/// `true` (`PipeStages::copy_of`, #5488): sound because a copy holds a
/// subset of the owner's stages and the stages change only through `DerefMut`
/// and `make_mut`, which forget the copy's cells as they do the owner's. A
/// tail copy or view also starts knowing where its last stateful stage is,
/// which is exact for a tail (`tail_copy`). A pipe built from
/// a chain block or a split tail (`PipeStages::build_chain`) starts empty.
/// Bit-packed `Option<bool>` memos on [`PipeStages`] (#8394).
///
/// Each flag occupies two bits: `known` (`1 << (slot * 2)`) and `value` (`1 << (slot * 2 + 1)`).
/// Up to 16 boolean memos fit in one `u32` (4 bytes), keeping `size_of::<Expr>()` pinned (#1401)
/// and letting [`PipeStages::inherit_settled`] copy every settled `false` in one bitwise step.
#[derive(Default)]
struct PipeFlags(core::cell::Cell<u32>);

impl PipeFlags {
    const NEEDS_PATH_CONTEXT: u32 = 0;
    const EFFECT_BEFORE_LAST: u32 = 1;
    const HOLDS_TRACKED_VAR: u32 = 2;
    const HOLDS_RESOLVER_NODE: u32 = 3;
    const HOLDS_BIND: u32 = 4;
    const HOLDS_VAR: u32 = 5;
    const HOLDS_RETRYING_PATTERN_BIND: u32 = 6;
    const REST_STREAMS_BEFORE_LAST: u32 = 7;
    const REST_STREAMS: u32 = 8;
    const JQ_POSITION_EXT: u32 = 9;
    const READS_NODE_METADATA: u32 = 10;

    /// Known-bit mask of every flag whose settled `false` holds for any contiguous sub-slice
    /// (and for [`PipeStages::split_state_tail`]'s `[Shared(prefix), ...]` split).
    const INHERITABLE_KNOWN_MASK: u32 = Self::known_bit(Self::NEEDS_PATH_CONTEXT)
        | Self::known_bit(Self::EFFECT_BEFORE_LAST)
        | Self::known_bit(Self::HOLDS_TRACKED_VAR)
        | Self::known_bit(Self::HOLDS_RESOLVER_NODE)
        | Self::known_bit(Self::HOLDS_BIND)
        | Self::known_bit(Self::HOLDS_VAR)
        | Self::known_bit(Self::HOLDS_RETRYING_PATTERN_BIND)
        | Self::known_bit(Self::REST_STREAMS_BEFORE_LAST)
        | Self::known_bit(Self::REST_STREAMS)
        | Self::known_bit(Self::JQ_POSITION_EXT)
        | Self::known_bit(Self::READS_NODE_METADATA);

    #[inline(always)]
    const fn known_bit(slot: u32) -> u32 {
        1u32 << (slot * 2)
    }

    #[inline(always)]
    const fn value_bit(slot: u32) -> u32 {
        1u32 << (slot * 2 + 1)
    }

    #[inline(always)]
    fn get(&self, slot: u32) -> Option<bool> {
        let bits = self.0.get();
        if bits & Self::known_bit(slot) != 0 {
            Some(bits & Self::value_bit(slot) != 0)
        } else {
            None
        }
    }

    #[inline(always)]
    fn set(&self, slot: u32, value: bool) {
        let mut bits = self.0.get() | Self::known_bit(slot);
        if value {
            bits |= Self::value_bit(slot);
        } else {
            bits &= !Self::value_bit(slot);
        }
        self.0.set(bits);
    }

    #[inline]
    fn get_or_init(&self, slot: u32, compute: impl FnOnce() -> bool) -> bool {
        if let Some(known) = self.get(slot) {
            return known;
        }
        let answer = compute();
        self.set(slot, answer);
        answer
    }

    /// Copies every settled `false` among the inheritable flags into a fresh `target`.
    #[inline(always)]
    fn inherit_false_into(&self, target: &Self) {
        debug_assert_eq!(target.0.get(), 0);
        let bits = self.0.get();
        let settled_false = (bits & Self::INHERITABLE_KNOWN_MASK) & !(bits >> 1);
        target.0.set(settled_false);
    }
}

#[derive(Default)]
pub struct PipeStages {
    storage: Storage,
    flags: PipeFlags,
    /// How many stages lead up to and include the last that holds evaluation
    /// state (#3148, #5488), 0 when none does: a tail starting at or past it
    /// holds none and is handed on as a view of its stages. A position rather
    /// than a yes or no, so that a tail of a pipe whose `def` comes late knows
    /// its answer without walking its stages again (review of #5830).
    state_end: core::cell::Cell<Option<u32>>,
    tails: TailState,
}

/// How many stages [`PipeStages`] has cloned into copies of its stages
/// (`copy_of`), per thread, for tests (#5488): a tail handed on as a view
/// clones none.
#[cfg(test)]
pub(crate) mod copied_stages {
    use core::cell::Cell;

    thread_local! {
        static COUNT: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn add(stages: usize) {
        COUNT.with(|c| c.set(c.get() + stages));
    }

    pub(crate) fn get() -> usize {
        COUNT.with(Cell::get)
    }
}

/// Where a [`PipeStages`] holds its stages (#5488).
///
/// A pipe of the program, or one a substitution rebuilt, owns a `Vec`: it pays
/// nothing for storage it never shares, which is every pipe whose tails are
/// never copied. A copy of a tail is made shareable, and a tail of it is a view
/// of the same storage. The same width as the `Vec` it replaced (the `Shared`
/// payload fits in the niche of the `Vec`'s capacity), so `size_of::<Expr>()`
/// holds (#1401).
enum Storage {
    Own(Vec<Expr>),
    /// The stages are `stages[start..]`.
    Shared {
        stages: Rc<Vec<Expr>>,
        start: u32,
    },
}

impl Default for Storage {
    fn default() -> Self {
        Self::Own(Vec::new())
    }
}

/// The longest pipe that keeps owned copies of its tails (#5404).
///
/// A pipe of `n` stages keeps up to `n - 2` copies, `n - 1` stages down to 2,
/// so the stage copies are quadratic in `n`: 8,127 at the limit, held for as
/// long as the program (and only for a pipe that went down twice, see
/// [`PipeStages::tail_plan`]). A longer pipe copies its tail per call, as it did
/// before the cache, and, in jq mode, as a bounded piece of the rest and a link to the
/// remainder since #5679 ([`CHAIN_BLOCK_STAGES`]).
pub(crate) const MAX_KEPT_TAIL_STAGES: usize = 128;

/// The stages in one block of the chain a pipe longer than
/// [`MAX_KEPT_TAIL_STAGES`] hands its tails on through (#5679).
///
/// A tail of such a pipe is the rest of its block plus one link to the blocks
/// after it, so what a call copies, and holds while the rest of the pipe runs,
/// is at most two blocks however long the pipe is. Copied whole it was `n - 1`,
/// `n - 2`, ... stages for the `n` calls that are nested at the deepest, which
/// is quadratic in memory: 3,000 stages of `. + 1` took 1.4 GB.
pub(crate) const CHAIN_BLOCK_STAGES: usize = 16;

/// What a pipe has settled about the tails it hands on (#5404).
///
/// Exactly one of two kinds of pipe uses each field. A pipe of the program (or
/// any pipe nothing else made) has `table`, `asked` and `rebuilt`, and, when it
/// reads a variable, `linked_table` (#5436) for the pipes rebuilt from it; a copy
/// it kept, a copy of a tail of a pipe that reaches a table, and a pipe rebuilt
/// from another by a substitution (#5424), have
/// `origin`, and reach their tails through the table of that pipe, so that the
/// copies of one pipe are one table of at most `n - 2` however many pipes are
/// rebuilt from it, and a copy never grows copies of its own.
#[derive(Default)]
struct TailState {
    /// Whether a tail of this pipe was asked for before: the first ask answers
    /// [`TailPlan::Copy`], so a pipe that only ever goes down once -- a body rebuilt for
    /// each value, one level of a recursion -- pays nothing for copies it
    /// would never reuse.
    asked: core::cell::Cell<bool>,
    /// Whether a pipe was rebuilt from this one before (#5424): the first
    /// rebuild is not linked to this pipe's tails, so a substitution that
    /// happens once pays nothing for a table it would never use.
    rebuilt: core::cell::Cell<bool>,
    /// The kept copies, built on the second ask.
    table: core::cell::OnceCell<Rc<TailTable>>,
    /// The table of a pipe that reads a variable, which pipes rebuilt from it
    /// reach their tails through (#5436): its runs stop at a stage that reads
    /// one, which a rebuilt pipe holds a different copy of for each value.
    linked_table: core::cell::OnceCell<Rc<TailTable>>,
    /// For a kept copy, or a pipe rebuilt from another (#5424): the table it
    /// reaches its tails through and the offset of its first stage there. A
    /// `Weak`, as the table holds the copy.
    origin: Option<(Weak<TailTable>, usize)>,
}

/// Slot `i` of `slots` holds the `Expr::Pipe` over `stages[i..]` of the pipe
/// that owns the table, once something asked for it; `None` marks a tail that
/// is not kept. Slot `i` of `runs` holds the one over `stages[i..stops[i]]`
/// (see [`StageClass`]).
struct TailTable {
    /// The offset after the last stage that reads a variable (#5436), `0` for a
    /// table that has none: a tail starting before it holds a stage that a
    /// rebuilt pipe has a copy of its own of, so it is not kept whole, but split
    /// around such stages as around one holding evaluation state (#5441).
    volatile_through: u32,
    slots: Box<[core::cell::OnceCell<Option<Rc<SharedArg>>>]>,
    /// For each offset, the first stage at or after it that is not a
    /// [`StageClass::Run`] stage (the pipe's length if none is).
    stops: Box<[u32]>,
    /// For each offset, the first [`StageClass::Stateful`] stage at or after it
    /// (the pipe's length if none is).
    states: Box<[u32]>,
    /// For each offset, whether a run of two or more stages starts at it or
    /// after it: whether splitting a tail from there shares anything.
    shares: Box<[bool]>,
    /// Empty for a pipe with no stateful stage and no stage that reads a
    /// variable, which is never split.
    runs: Box<[core::cell::OnceCell<Option<Rc<SharedArg>>>]>,
    /// For a pipe longer than [`MAX_KEPT_TAIL_STAGES`], built on its first
    /// chained tail: link `i` is the pipe over block `i` and the blocks after it
    /// up to the next block holding evaluation state, and `None` for a block
    /// that holds some (see [`PipeStages::chained_tail`], #5679, #5722).
    chain: core::cell::OnceCell<Box<[Option<Rc<SharedArg>>]>>,
    /// For the table of a pipe longer than [`MAX_KEPT_TAIL_STAGES`], which has
    /// only this and `chain`: for each block, whether a stage in it holds
    /// evaluation state. A kept link would carry what evaluation did to such a
    /// stage from one call to the next (#3148), so a block that holds one is
    /// cloned for each call instead of linked (#5722).
    block_stateful: Box<[bool]>,
    /// For each block, the first block at or after it that holds evaluation state
    /// (the number of blocks if none does): where a link that starts there ends,
    /// so a tail is built without walking the blocks of a run (#5722).
    run_ends: Box<[u32]>,
}

impl TailTable {
    /// The table of a pipe longer than [`MAX_KEPT_TAIL_STAGES`] (#5679): no
    /// tail of it is kept, only the chain it hands its tails on through, so
    /// none of the per-offset arrays a pipe of up to that length keeps.
    fn for_chain(block_stateful: Box<[bool]>) -> Rc<Self> {
        let mut run_ends = vec![block_stateful.len() as u32; block_stateful.len() + 1];
        for block in (0..block_stateful.len()).rev() {
            run_ends[block] = if block_stateful[block] {
                block as u32
            } else {
                run_ends[block + 1]
            };
        }
        Rc::new(Self {
            run_ends: run_ends.into(),
            volatile_through: 0,
            slots: Box::default(),
            stops: Box::default(),
            states: Box::default(),
            shares: Box::default(),
            runs: Box::default(),
            chain: core::cell::OnceCell::new(),
            block_stateful,
        })
    }

    /// Whether the pipe has a block after the first that shares: one with no
    /// stage holding evaluation state. Without it every call would clone the
    /// whole rest, as it does unchained.
    fn chainable(&self) -> bool {
        self.block_stateful.iter().skip(1).any(|stateful| !stateful)
    }
}

/// Which of a [`TailTable`]'s slots a copy is kept in (#5421).
#[derive(Clone, Copy)]
enum SlotKind {
    /// A whole tail: shares the table, so the copies of one pipe are one table.
    Tail,
    /// A run of a split tail: a pipe of its own, with tails of its own.
    Run,
}

/// What a stage of a pipe is to [`PipeStages::tail_plan`] (#5421).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StageClass {
    /// A stage that may be inside a copy the pipe shares across calls and
    /// handed on as one `Expr::Shared` node: single-valued, effect-free,
    /// holding no evaluation state, and not one of the shapes the owned
    /// evaluator's doors or the pipe routes look for at the head of a pipe.
    Run,
    /// A stage that must be a stage of the pipe handed on, in a copy of its own.
    Barrier,
    /// A [`Self::Barrier`] that remembers what evaluation did to it (#3148): a
    /// tail holding one is not kept whole.
    Stateful,
}

/// What a pipe hands on for the tail of its stages from some offset (#5421).
pub(crate) enum TailPlan {
    /// The owned `Expr::Pipe` over the whole tail, kept.
    Whole(Rc<SharedArg>),
    /// The tail holds a stage with evaluation state, which must start empty
    /// each call (#3148), or, in a pipe rebuilt for each value, a stage that
    /// reads the variable and so differs per value (#5441):
    /// [`PipeStages::split_tail`] has the stages that stand for it, the runs of
    /// [`StageClass::Run`] stages between its other stages as the copies the
    /// pipe keeps and each other stage as a copy of its own. Evaluated as a
    /// pipe, they are the tail.
    Split,
    /// The pipe keeps no copy of this tail: the caller copies it per call.
    Copy,
}

/// The shortest tail holding evaluation state (#5421), or a stage that reads
/// the variable a linked pipe was rebuilt for (#5441), that is
/// [split](TailPlan::Split) rather than copied whole.
///
/// A split replaces a copy of every stage with a few nodes, at the price of a
/// pipe the evaluator reads one level deeper for each run. A short tail costs a
/// copy of a few stages, which is less than that: the copy is only quadratic in
/// the length of the pipe.
pub(crate) const MIN_SPLIT_TAIL_STAGES: usize = 8;

/// The fewest stateless stages ahead of a tail's first stateful one for
/// [`PipeStages::tail_copy`] to hand them on as a link of their own (#5871): a lone stage gains
/// nothing from the nesting, and the copy it replaces is no longer than the stateful part.
pub(crate) const MIN_STATELESS_PREFIX: usize = 2;

/// How many blocks a pipe of `len` stages is chained in (#5679): the last holds
/// between [`CHAIN_BLOCK_STAGES`] and twice that less one, so none is a lone
/// stage.
fn chain_blocks(len: usize) -> usize {
    (len / CHAIN_BLOCK_STAGES).max(1)
}

/// The stages of block `block` of a pipe of `len` stages: the last block runs to the end.
fn chain_block_range(block: usize, len: usize) -> core::ops::Range<usize> {
    let end = if block + 1 == chain_blocks(len) {
        len
    } else {
        (block + 1) * CHAIN_BLOCK_STAGES
    };
    block * CHAIN_BLOCK_STAGES..end
}

/// The block stage `at` of a pipe of `len` stages is in.
fn chain_block_of(at: usize, len: usize) -> usize {
    (at / CHAIN_BLOCK_STAGES).min(chain_blocks(len) - 1)
}

impl PipeStages {
    /// The owned `Expr::Pipe` over `stages[from..]`, kept once a second value
    /// has gone down this pipe (#5404), or `None` when this pipe keeps no copy
    /// of that tail: it is the pipe's first ask, `may_keep` declined the tail,
    /// the tail is shorter than two stages (a lone stage is handed on as
    /// itself), or the pipe is longer than [`MAX_KEPT_TAIL_STAGES`] (which
    /// chains its tails instead, #5679). A tail
    /// holding evaluation state, or a stage that reads the variable a linked
    /// pipe was rebuilt for, is not kept whole either; see [`Self::tail_plan`].
    #[cfg(test)]
    pub(crate) fn kept_tail(
        &self,
        from: usize,
        may_keep: impl FnMut(&[Expr]) -> bool,
    ) -> Option<Rc<SharedArg>> {
        match self.tail_plan(from, |_| StageClass::Run, true, may_keep) {
            TailPlan::Whole(copy) => Some(copy),
            TailPlan::Split | TailPlan::Copy => None,
        }
    }

    /// What this pipe hands on for `stages[from..]` (#5404, #5421).
    ///
    /// Why a copy is wanted at all: the doors and the bridge of the owned
    /// evaluator are keyed on a whole `&Expr`, so a rest of several stages
    /// needs a pipe of its own to be handed on. Built per call it is `n - 1`,
    /// `n - 2`, ... stages for each value that goes down a pipe of `n`, and the
    /// copy starts with no memo, so the analyses a pipe asks of itself re-walk
    /// it too. Kept, both are paid once per program.
    ///
    /// `class` says what each stage is, and must say the same of a stage on
    /// every call for one pipe: the table is built from the first caller's
    /// answers. A [`StageClass::Stateful`] stage
    /// remembers what evaluation did to it (#3148): a copy of it carried from
    /// one call to the next would carry that too, so a tail holding one is not
    /// kept whole but, when `splittable`, handed on in pieces: each maximal run
    /// of [`StageClass::Run`] stages as a copy the pipe keeps, every other stage
    /// cloned afresh for the call. A linked pipe's tail that holds a stage
    /// reading the variable it was rebuilt for ([`Self::share_tails_of`]) is
    /// handed on the same way (#5441): that stage differs per value, and is
    /// cloned from this pipe like a stateful one. `may_keep` says whether a copy may be kept
    /// and is asked once per copy: one too large would hold the program's
    /// memory for little.
    ///
    /// Only a pipe's second ask is answered with anything but
    /// [`TailPlan::Copy`], for a pipe of at most [`MAX_KEPT_TAIL_STAGES`]
    /// stages: a pipe that goes down once -- a body rebuilt for each value, one
    /// level of a recursion -- pays nothing for copies it would never reuse.
    /// A longer pipe is the other way round (#5679): every copy of a tail is
    /// held while the rest runs, and a copy of a copy is a pipe that goes down
    /// once, so it is answered [`TailPlan::Split`], chained, from its first ask
    /// when `splittable` and no stage holds evaluation state, and
    /// [`TailPlan::Copy`] otherwise. A pipe with one stage that holds state
    /// stays copied whole, however far from the tail that stage is.
    pub(crate) fn tail_plan(
        &self,
        from: usize,
        class: impl Fn(&Expr) -> StageClass,
        splittable: bool,
        may_keep: impl FnMut(&[Expr]) -> bool,
    ) -> TailPlan {
        let len = self.len();
        if from == 0 || len < from + 2 {
            return TailPlan::Copy;
        }
        let (table, at, end) = match &self.tails.origin {
            Some((table, base)) => match table.upgrade() {
                Some(table) => (table, base + from, base + len),
                None => return TailPlan::Copy,
            },
            None => {
                if len > MAX_KEPT_TAIL_STAGES {
                    return self.chain_plan(from, class, splittable);
                }
                if !self.tails.asked.replace(true) {
                    return TailPlan::Copy;
                }
                (Rc::clone(self.tail_table(class)), from, len)
            }
        };
        // A tail holding a stage with state, or one that reads the variable a
        // linked pipe was rebuilt for (#5441): kept runs hold neither, so this
        // pipe is the program's own or linked.
        if at < table.volatile_through as usize || (table.states[at] as usize) < end {
            return if splittable && len - from >= MIN_SPLIT_TAIL_STAGES && table.shares[at] {
                TailPlan::Split
            } else {
                TailPlan::Copy
            };
        }
        match self.kept_run(&table, SlotKind::Tail, at, from, end, may_keep) {
            Some(copy) => TailPlan::Whole(copy),
            None => TailPlan::Copy,
        }
    }

    /// The stages that stand for `stages[from..]` of a pipe whose
    /// [`tail_plan`](Self::tail_plan) for `from` was [`TailPlan::Split`]
    /// (#5421): each run of [`StageClass::Run`] stages as the copy the pipe
    /// keeps for it, every other stage cloned.
    pub(crate) fn split_tail(
        &self,
        from: usize,
        mut may_keep: impl FnMut(&[Expr]) -> bool,
    ) -> Vec<Expr> {
        let len = self.len();
        if len > MAX_KEPT_TAIL_STAGES && self.tails.origin.is_none() {
            return self.chained_tail(from);
        }
        let (table, base) = self
            .table_and_base()
            .expect("a split tail follows the plan that found its table");
        // The runs collapse into a few stages: not one slot per stage.
        let mut segments = Vec::with_capacity((len - from).min(16));
        let mut i = from;
        while i < len {
            let stop = table.stops[base + i] as usize - base;
            if stop <= i + 1 {
                segments.push(self[i].clone());
                i += 1;
                continue;
            }
            match self.kept_run(
                &table,
                SlotKind::Run,
                base + i,
                i,
                base + stop,
                &mut may_keep,
            ) {
                Some(copy) => segments.push(Expr::Shared(copy)),
                None => segments.extend(self[i..stop].iter().cloned()),
            }
            i = stop;
        }
        segments
    }

    /// What a pipe longer than [`MAX_KEPT_TAIL_STAGES`] hands on for
    /// `stages[from..]` (#5679): [`TailPlan::Split`], whose stages are
    /// [`Self::chained_tail`], when the tail reaches past its block, and
    /// [`TailPlan::Copy`] when it is no longer than two blocks.
    ///
    /// Only jq mode chains a tail, as it only splits one (`splittable`), and
    /// only a pipe with a block after the first that holds no evaluation state:
    /// the chain is kept, so a stage in it would carry what evaluation did to it
    /// from one call to the next (#3148). A block that holds one is cloned for each
    /// call instead (#5722); a pipe whose every block does is copied whole.
    #[inline(never)]
    fn chain_plan(
        &self,
        from: usize,
        class: impl Fn(&Expr) -> StageClass,
        splittable: bool,
    ) -> TailPlan {
        let len = self.len();
        if !splittable || chain_block_of(from, len) + 1 >= chain_blocks(len) {
            return TailPlan::Copy;
        }
        let table = self.tails.table.get_or_init(|| {
            let blocks = chain_blocks(len);
            TailTable::for_chain(
                (0..blocks)
                    .map(|block| {
                        self[chain_block_range(block, len)]
                            .iter()
                            .any(|stage| class(stage) == StageClass::Stateful)
                    })
                    .collect(),
            )
        });
        if table.chainable() {
            TailPlan::Split
        } else {
            TailPlan::Copy
        }
    }

    /// The stages that stand for `stages[from..]` of a pipe longer than
    /// [`MAX_KEPT_TAIL_STAGES`] once [`Self::chain_plan`] has split it (#5679):
    /// the rest of the block `from` is in, then, for the blocks after it, a link
    /// to each run of blocks that hold no evaluation state and the stages of each
    /// block that holds some, cloned (#5722).
    ///
    /// A link is a kept [`SharedArg::run`], so cloning it is a reference-count
    /// bump and what a pipe remembers about its stages is read off its own
    /// stages, not walked again for each call. A pipe with no stateful stage hands
    /// on the rest of its block and one link, however long it is; each stateful
    /// block adds its stages and one more link to that.
    #[inline(never)]
    fn chained_tail(&self, from: usize) -> Vec<Expr> {
        let len = self.len();
        let table = self
            .tails
            .table
            .get()
            .expect("a chained tail follows the plan that built its table");
        let chain = table
            .chain
            .get_or_init(|| self.build_chain(&table.block_stateful));
        // The plan only chains a tail that starts before the last block, so there is a block
        // after this one.
        let block = chain_block_of(from, len);
        debug_assert!(block + 1 < chain_blocks(len));
        let mut tail = self[from..chain_block_range(block, len).end].to_vec();
        let mut next = block + 1;
        while next < chain.len() {
            match &chain[next] {
                Some(link) => {
                    tail.push(Expr::Shared(Rc::clone(link)));
                    // The link runs up to the next block that holds state.
                    next = table.run_ends[next] as usize;
                }
                None => {
                    tail.extend_from_slice(&self[chain_block_range(next, len)]);
                    next += 1;
                }
            }
        }
        tail
    }

    /// The links of this pipe's chain: link `i` is the pipe over block `i` and
    /// the blocks after it up to the next block that holds evaluation state
    /// (`None` for such a block, and for block 0, which no tail starts after).
    #[inline(never)]
    fn build_chain(&self, block_stateful: &[bool]) -> Box<[Option<Rc<SharedArg>>]> {
        let len = self.len();
        let blocks = chain_blocks(len);
        let mut links: Vec<Option<Rc<SharedArg>>> = vec![None; blocks];
        for block in (1..blocks).rev() {
            if block_stateful[block] {
                continue;
            }
            let mut stages = self[chain_block_range(block, len)].to_vec();
            if let Some(link) = links.get(block + 1).and_then(Option::as_ref) {
                stages.push(Expr::Shared(Rc::clone(link)));
            }
            let mut arg = SharedArg::new(Expr::Pipe(stages.into()));
            arg.run = true;
            links[block] = Some(Rc::new(arg));
        }
        links.into()
    }

    /// The stages from `from` on as a pipe of their own, for a caller that
    /// copies a tail ([`TailPlan::Copy`]).
    ///
    /// A pipe linked to a table (#5424, #5436) hands its copy the same link, at
    /// the offset where the copy starts: the copy's stages are the pipe's, so
    /// the tails of the copy that the table keeps are the ones it keeps for the
    /// pipe. Without it a tail copied because it holds a stage that reads a
    /// variable is a pipe nothing is known about, and each tail of that copy is
    /// copied in turn.
    ///
    /// A copy is made shareable, and a tail of a pipe that is shareable is a
    /// view of its storage (#5488), unless a stage of the tail holds evaluation
    /// state: a view shares the stage itself, which would carry what evaluation
    /// did to it from one call to the next (#3148). Copied, the tails of one
    /// value down a pipe of `n` stages were `n - 1`, `n - 2`, ... stage clones;
    /// now the first is a copy and every tail of it a reference-count bump.
    ///
    /// A tail that does hold state is the third shape, when two or more stateless stages lead it
    /// (`first_state`, [`Self::split_state_tail`], #5871): one `Expr::Shared` link of those
    /// stages, whose own tails are views, then the stages from the first stateful one on, cloned.
    ///
    /// `state_end` answers how many stages lead up to and include the last
    /// that holds state (0 when none does). It is asked of a shareable pipe
    /// once and remembered, and every copy and view of a tail starts knowing
    /// its own answer, so no tail of the pipe walks its stages again. A pipe
    /// that owns a `Vec` is copied without asking, so a pipe that goes down
    /// once pays no walk. A copy no view could come of stays a `Vec`: one
    /// whose tails past its last stateful stage are shorter than two stages
    /// (a lone stage is handed on bare, never as a tail copy), which covers
    /// every copy of fewer than three stages.
    pub(crate) fn tail_copy(
        &self,
        from: usize,
        state_end: impl FnOnce(&[Expr]) -> usize,
        first_state: impl FnOnce(&[Expr]) -> usize,
    ) -> Self {
        let end = match &self.storage {
            Storage::Shared { .. } => Some(self.state_end_or_init(state_end)),
            Storage::Own(_) => self.state_end.get().map(|end| end as usize),
        };
        if let Some(end) = end.filter(|&end| end > from) {
            if let Some(split) = self.split_state_tail(from, end, first_state) {
                return split;
            }
        }
        let mut copy = match (&self.storage, end) {
            (Storage::Shared { stages, start }, Some(end)) if end <= from => {
                self.view_from(stages, *start as usize + from)
            }
            _ => {
                let copy = self.copy_of(&self[from..]);
                let end = end.map_or(0, |end| end.saturating_sub(from));
                if copy.len() >= end.max(1) + 2 {
                    copy.into_shared()
                } else {
                    copy
                }
            }
        };
        if let Some(end) = end {
            copy.state_end
                .set(Some(Self::stage_index(end.saturating_sub(from))));
        }
        if let Some((table, base)) = &self.tails.origin {
            copy.tails.origin = Some((Weak::clone(table), base + from));
        }
        copy
    }

    /// A tail that holds evaluation state, as the stages before its first stateful stage and the
    /// stages from there on (#5871): `[Shared(prefix), stateful stage, ...]`, or `None` when the
    /// prefix is shorter than [`MIN_STATELESS_PREFIX`] stages.
    ///
    /// A tail holding state is copied rather than viewed (#3148), and each tail of that copy holds
    /// it too, so a pipe of `n` stages ending in a `def` call cloned `n - 1`, `n - 2`, ... stages
    /// for each value that went down it. The prefix holds none, so it is one pipe whose own tails
    /// are views (#5488): the evaluator goes on through that link, and only the stateful part, which
    /// has to start empty for each call, is cloned again. The link is the shape a long pipe's chain
    /// hands on ([`Self::chained_tail`], #5679).
    ///
    /// `end` is the number of stages up to and including the last stateful one, counted from the
    /// start of this pipe, and exceeds `from`; `first_state` answers the position, in the tail, of
    /// its first stateful stage, which the caller must derive from the same predicate as `end`
    /// (checked in debug builds): a stateful stage left in the prefix would carry what evaluation
    /// did to it from one call to the next, as a view of it would (#3148).
    ///
    /// A marker a re-entry rewrites is not rewritten inside the link, but the rewrite is read only
    /// by a resolver invocation, which reads the markers of the expression it starts from: a
    /// stage's markers are its own, and what flows from one stage to the next is a value. So the
    /// suffix's call cannot read the prefix's markers, and the caller only has to refuse a prefix
    /// that holds both a marker and a node that can start one.
    #[inline(never)]
    fn split_state_tail(
        &self,
        from: usize,
        end: usize,
        first_state: impl FnOnce(&[Expr]) -> usize,
    ) -> Option<Self> {
        let first = first_state(&self[from..]);
        if first < MIN_STATELESS_PREFIX || first >= self.len() - from {
            return None;
        }
        debug_assert!(
            from + first < end,
            "the first stateful stage ({}) is not past the last one ({end}): `first_state` and \
             `state_end` disagree",
            from + first
        );
        let prefix = self.copy_of(&self[from..from + first]);
        // None of the prefix's stages holds state, which `first_state` just settled: its tails are
        // views from its first ask.
        prefix.state_end.set(Some(0));
        let mut arg = SharedArg::new(Expr::Pipe(prefix.into_shared()));
        arg.run = true;
        let mut stages = Vec::with_capacity(self.len() - from - first + 1);
        stages.push(Expr::Shared(Rc::new(arg)));
        #[cfg(test)]
        copied_stages::add(self.len() - from - first);
        stages.extend_from_slice(&self[from + first..]);
        let mut split = Self::from(stages);
        self.inherit_settled(&split);
        split
            .state_end
            .set(Some(Self::stage_index(1 + end - from - first)));
        // The stages after the link are this pipe's from `from + first` on, so the table that keeps
        // this pipe's tails keeps the split's too, at the offset where its stage 1 is (a tail
        // never starts at the link: tail 0 is the pipe itself).
        if let Some((table, base)) = &self.tails.origin {
            split.tails.origin = Some((Weak::clone(table), base + from + first - 1));
        }
        Some(split)
    }

    /// The shared storage this pipe's stages are in, and where in it they start (#5488, #5488
    /// slice 2): `None` for a pipe that owns its stages. Every view of one storage answers with
    /// the same `Rc`, so what is worked out about the storage once is the answer for each of them.
    pub(crate) fn shared_view(&self) -> Option<(&Rc<Vec<Expr>>, usize)> {
        match &self.storage {
            Storage::Shared { stages, start } => Some((stages, *start as usize)),
            Storage::Own(_) => None,
        }
    }

    /// A pipe of `stages`, some of this pipe's own, that starts with every `false` this pipe has
    /// settled (#5488). Every copy of stages of a pipe goes through here.
    ///
    /// Each answer is "some stage holds X" over the stages, so a pipe of a subset of them (a tail,
    /// a run) holds no X when this one holds none. A `true` is not inherited: the stage that holds
    /// it may not be among the copy's. Without this a copy starts with empty cells and re-walks
    /// its stages for each question, which for the tails of one pipe is quadratic in its length,
    /// as the copies themselves are.
    fn copy_of(&self, stages: &[Expr]) -> Self {
        #[cfg(test)]
        copied_stages::add(stages.len());
        let copy = Self::from(stages.to_vec());
        self.inherit_settled(&copy);
        copy
    }

    /// A pipe over `stages[start..]`, this pipe's shared storage (#5488),
    /// starting with every `false` this pipe has settled, as [`Self::copy_of`].
    fn view_from(&self, stages: &Rc<Vec<Expr>>, start: usize) -> Self {
        assert!(start <= stages.len(), "a view starts within its storage");
        let view = Self {
            storage: Storage::Shared {
                stages: Rc::clone(stages),
                start: Self::stage_index(start),
            },
            ..Self::default()
        };
        self.inherit_settled(&view);
        view
    }

    /// This pipe, with its stages in storage a view can share (#5488).
    fn into_shared(mut self) -> Self {
        if let Storage::Own(stages) = &mut self.storage {
            self.storage = Storage::Shared {
                stages: Rc::new(core::mem::take(stages)),
                start: 0,
            };
        }
        self
    }

    /// Sets in `copy`, a pipe of a subset of these stages, every `false` this
    /// pipe has settled (see [`Self::copy_of`]).
    fn inherit_settled(&self, copy: &Self) {
        self.flags.inherit_false_into(&copy.flags);
        if self.state_end.get() == Some(0) {
            copy.state_end.set(Some(0));
        }
    }

    /// The table this pipe's tails are kept in and the offset of its first
    /// stage there: its own, or the one it was linked or kept to (#5424).
    fn table_and_base(&self) -> Option<(Rc<TailTable>, usize)> {
        match &self.tails.origin {
            Some((table, base)) => Some((table.upgrade()?, *base)),
            None => Some((Rc::clone(self.tails.table.get()?), 0)),
        }
    }

    /// This pipe's own table of kept tails, built on first use: for each
    /// offset, where the next stage that is not a run is, where the next stage
    /// holding evaluation state is, and whether a run starts at or after it.
    fn tail_table(&self, class: impl Fn(&Expr) -> StageClass) -> &Rc<TailTable> {
        self.tails
            .table
            .get_or_init(|| self.build_table(class, |_| false))
    }

    /// The table of a pipe that reads a variable (#5436): [`Self::tail_table`]'s,
    /// but a stage `is_volatile` is not a run, and no tail that starts at or
    /// before the last one is kept. Separate from the pipe's own table, which a
    /// pipe that reads a variable no substitution rewrites (`$ENV`) keeps using.
    fn linked_table(
        &self,
        class: impl Fn(&Expr) -> StageClass,
        is_volatile: impl Fn(&Expr) -> bool,
    ) -> &Rc<TailTable> {
        self.tails
            .linked_table
            .get_or_init(|| self.build_table(class, is_volatile))
    }

    /// The table over these stages: a stage that `is_volatile` is a
    /// [`StageClass::Barrier`] at least, so no run holds one.
    fn build_table(
        &self,
        class: impl Fn(&Expr) -> StageClass,
        is_volatile: impl Fn(&Expr) -> bool,
    ) -> Rc<TailTable> {
        let len = self.len();
        let (mut stops, mut states) = (vec![len as u32; len + 1], vec![len as u32; len + 1]);
        let mut shares = vec![false; len + 1];
        let mut volatile_through = 0;
        for (i, stage) in self.iter().enumerate().rev() {
            let mut class = class(stage);
            if is_volatile(stage) {
                if volatile_through == 0 {
                    volatile_through = i as u32 + 1;
                }
                if class == StageClass::Run {
                    class = StageClass::Barrier;
                }
            }
            stops[i] = if class == StageClass::Run {
                stops[i + 1]
            } else {
                i as u32
            };
            states[i] = if class == StageClass::Stateful {
                i as u32
            } else {
                states[i + 1]
            };
            shares[i] = shares[i + 1] || stops[i] as usize >= i + 2;
        }
        let slots = || (0..len).map(|_| core::cell::OnceCell::new()).collect();
        // Only a tail of `MIN_SPLIT_TAIL_STAGES` stages or more is split, and a
        // pipe that asks this table is no longer than it.
        let splits = states[0] < len as u32 || volatile_through > 0;
        let runs = if splits && len > MIN_SPLIT_TAIL_STAGES {
            slots()
        } else {
            Box::default()
        };
        Rc::new(TailTable {
            volatile_through,
            slots: slots(),
            stops: stops.into(),
            states: states.into(),
            shares: shares.into(),
            runs,
            chain: core::cell::OnceCell::new(),
            block_stateful: Box::default(),
            run_ends: Box::default(),
        })
    }

    /// Makes this pipe hand on the tails `source` keeps instead of keeping
    /// tails of its own (#5424), for a pipe rebuilt from `source` by a
    /// substitution that changed none of the stages the tails hold: a body
    /// rebuilt for each value is a new pipe each time, so tails kept for it
    /// would be made once per value and used once. Linked, the values after
    /// the first find them made.
    ///
    /// A `source` that reads no variable is rebuilt stage for stage, which the
    /// caller has checked (`is_volatile` is `None`). One that reads a variable
    /// is rebuilt with a different copy of each stage that reads it for each
    /// value (`is_volatile`, #5436): it links to a table of its own, whose
    /// runs end at such a stage. The tails after the last one hold no variable,
    /// so they are the ones the source keeps; a tail that starts at or before
    /// it is split around the reading stages (#5441), its runs the ones the
    /// source keeps and each reading stage cloned from this pipe, or copied for
    /// the value when it is too short to split ([`TailTable::volatile_through`]).
    ///
    /// The stages being the same, the tails are the ones the source keeps, and
    /// a stage that is not a run (`class`, #3148, #5421) is cloned afresh
    /// from this pipe as [`Self::tail_plan`] has it for the source. Unlike a
    /// pipe of the program, a linked pipe answers [`TailPlan::Split`] or
    /// [`TailPlan::Whole`] from its first ask: the source has been asked.
    ///
    /// The first rebuild is not linked (see [`TailState::rebuilt`]); a pipe too
    /// short to keep a tail, or too long to keep any, is never linked.
    pub(crate) fn share_tails_of(
        &mut self,
        source: &Self,
        class: impl Fn(&Expr) -> StageClass,
        is_volatile: Option<&dyn Fn(&Expr) -> bool>,
    ) {
        let len = self.len();
        if !(3..=MAX_KEPT_TAIL_STAGES).contains(&len) {
            return;
        }
        self.tails.origin = match &source.tails.origin {
            // A source with a link is a pipe rebuilt from one by a substitution (or a
            // copy of a tail of one), and a pipe is only ever linked to the table of
            // its source: `linked_table` when the source reads a variable (#5436),
            // `tail_table` when it reads none. The copies a pipe's own table keeps
            // can hold a variable its table does not count as volatile, but they are
            // only evaluated, never substituted into: `Expr::Shared` is opaque to
            // `substitute_var_impl`, and cloning a pipe drops its link.
            Some(link) => Some(link.clone()),
            None if !source.tails.rebuilt.replace(true) => return,
            None => match is_volatile {
                None => Some((Rc::downgrade(source.tail_table(class)), 0)),
                Some(is_volatile) => {
                    let table = source.linked_table(class, is_volatile);
                    // Nothing would be kept when no tail of two stages or more
                    // starts after the last stage that reads a variable and no
                    // tail is long enough to split around one (#5441).
                    let after_the_last = table.volatile_through as usize + 2 <= len;
                    let splits = len > MIN_SPLIT_TAIL_STAGES && table.shares[1];
                    if !after_the_last && !splits {
                        return;
                    }
                    Some((Rc::downgrade(table), 0))
                }
            },
        };
    }

    /// The pipe over the `end - at` stages that start at `at` in the table's
    /// offsets and at `from` in these stages, kept in the slot of `kind`.
    fn kept_run(
        &self,
        table: &Rc<TailTable>,
        kind: SlotKind,
        at: usize,
        from: usize,
        end: usize,
        may_keep: impl FnOnce(&[Expr]) -> bool,
    ) -> Option<Rc<SharedArg>> {
        let slots = match kind {
            SlotKind::Tail => &table.slots,
            SlotKind::Run => &table.runs,
        };
        slots
            .get(at)?
            .get_or_init(|| {
                let tail = &self[from..from + (end - at)];
                may_keep(tail).then(|| {
                    let mut copy = self.copy_of(tail);
                    if matches!(kind, SlotKind::Tail) {
                        copy.tails.origin = Some((Rc::downgrade(table), at));
                    }
                    let mut arg = SharedArg::new(Expr::Pipe(copy));
                    arg.run = matches!(kind, SlotKind::Run);
                    Rc::new(arg)
                })
            })
            .clone()
    }

    /// Whether any stage needs path context, computing it with `classify` on
    /// the first call.
    pub(crate) fn needs_path_context_or_init(
        &self,
        classify: impl FnOnce(&[Expr]) -> bool,
    ) -> bool {
        self.flags
            .get_or_init(PipeFlags::NEEDS_PATH_CONTEXT, || classify(self))
    }

    /// Whether any stage of this pipe reads a jq-mode position or metadata extension (#8611),
    /// computing it with `classify` on the first call.
    pub(crate) fn uses_jq_position_ext_or_init(
        &self,
        classify: impl FnOnce(&[Expr]) -> bool,
    ) -> bool {
        self.flags
            .get_or_init(PipeFlags::JQ_POSITION_EXT, || classify(self))
    }

    /// Whether any stage of this pipe reads a kept-node metadata getter (`line`, `column`,
    /// `style`, `anchor`, `alias`, `line_comment`, `head_comment`, `foot_comment`) anywhere in its
    /// tree (#4712), computing it with `classify` on the first call.
    pub(crate) fn reads_node_metadata_or_init(
        &self,
        classify: impl FnOnce(&[Expr]) -> bool,
    ) -> bool {
        self.flags
            .get_or_init(PipeFlags::READS_NODE_METADATA, || classify(self))
    }

    /// Whether a stage before the last may have an effect, computing it with
    /// `classify` on the first call (#4293).
    pub(crate) fn effect_before_last_or_init(
        &self,
        classify: impl FnOnce(&[Expr]) -> bool,
    ) -> bool {
        self.flags
            .get_or_init(PipeFlags::EFFECT_BEFORE_LAST, || classify(self))
    }

    /// Whether an `Expr::TrackedVar` is somewhere in the stages, computing it
    /// with `classify` on the first call (#5404). Without one a re-entry has no
    /// marker to rewrite.
    pub(crate) fn holds_tracked_var_or_init(&self, classify: impl FnOnce(&[Expr]) -> bool) -> bool {
        self.flags
            .get_or_init(PipeFlags::HOLDS_TRACKED_VAR, || classify(self))
    }

    /// Whether a node that can start a resolver invocation is somewhere in the
    /// stages, computing it with `classify` on the first call (#5404). Without
    /// one nothing reads a rewritten marker.
    pub(crate) fn holds_resolver_node_or_init(
        &self,
        classify: impl FnOnce(&[Expr]) -> bool,
    ) -> bool {
        self.flags
            .get_or_init(PipeFlags::HOLDS_RESOLVER_NODE, || classify(self))
    }

    /// Whether an `Expr::As` is somewhere in the stages, computing it with
    /// `classify` on the first call (#5404). Without one no `as` bind can reach
    /// a resolver; a destructuring bind is an `Expr::AsPattern`, which this
    /// does not cover.
    pub(crate) fn holds_bind_or_init(&self, classify: impl FnOnce(&[Expr]) -> bool) -> bool {
        self.flags
            .get_or_init(PipeFlags::HOLDS_BIND, || classify(self))
    }

    /// Whether an `Expr::Var` is somewhere in the stages, computing it with
    /// `classify` on the first call (#5424). Without one a substitution of a
    /// variable rebuilds the pipe stage for stage.
    pub(crate) fn holds_var_or_init(&self, classify: impl FnOnce(&[Expr]) -> bool) -> bool {
        self.flags
            .get_or_init(PipeFlags::HOLDS_VAR, || classify(self))
    }

    /// Whether a retrying destructuring bind (`?//`) is somewhere in the stages,
    /// computing it with `classify` on the first call (#8394).
    pub(crate) fn holds_retrying_pattern_bind_or_init(
        &self,
        classify: impl FnOnce(&[Expr]) -> bool,
    ) -> bool {
        self.flags
            .get_or_init(PipeFlags::HOLDS_RETRYING_PATTERN_BIND, || classify(self))
    }

    /// Whether any stage strictly between the head and the last (`stages[1..len - 1]`)
    /// may answer more than once in jq mode, computing it with `classify` on the first
    /// call (#8394). Used by `collected_rest` so streaming is decided once per pipe.
    pub(crate) fn rest_streams_before_last_or_init(
        &self,
        classify: impl FnOnce(&[Expr]) -> bool,
    ) -> bool {
        self.flags
            .get_or_init(PipeFlags::REST_STREAMS_BEFORE_LAST, || classify(self))
    }

    /// Whether any stage after the head (`stages[1..]`) may answer more than once in
    /// jq mode, computing it with `classify` on the first call (#8394).
    pub(crate) fn rest_streams_or_init(&self, classify: impl FnOnce(&[Expr]) -> bool) -> bool {
        self.flags
            .get_or_init(PipeFlags::REST_STREAMS, || classify(self))
    }

    /// How many stages lead up to and include the last that holds evaluation
    /// state, 0 when none does, computing it with `classify` on the first call
    /// (#5488): from where on [`Self::tail_copy`] may view rather than copy.
    pub(crate) fn state_end_or_init(&self, classify: impl FnOnce(&[Expr]) -> usize) -> usize {
        match self.state_end.get() {
            Some(end) => end as usize,
            None => {
                let end = classify(self);
                self.state_end.set(Some(Self::stage_index(end)));
                end
            }
        }
    }

    /// `at`, a position among a pipe's stages, as it is stored.
    fn stage_index(at: usize) -> u32 {
        u32::try_from(at).expect("a pipe has fewer than 2^32 stages")
    }

    /// Whether this pipe's stages are a view of the storage `other` holds
    /// (#5488), for tests.
    #[cfg(test)]
    pub(crate) fn shares_storage_with(&self, other: &Self) -> bool {
        match (&self.storage, &other.storage) {
            (Storage::Shared { stages: a, .. }, Storage::Shared { stages: b, .. }) => {
                Rc::ptr_eq(a, b)
            }
            _ => false,
        }
    }

    /// The stages as a `Vec` to edit, after which nothing this pipe settled
    /// holds: the remembered answers and the tails are forgotten. A pipe that
    /// shares its storage (a view, or the owner of one) is given a `Vec` of its
    /// own first; one that holds it alone is edited in place, dropping the
    /// stages before its start.
    pub fn make_mut(&mut self) -> &mut Vec<Expr> {
        // Rebuilt from `Default`, so a memo added later is forgotten without
        // a line here to forget it.
        let stages = core::mem::take(&mut self.storage).into_vec();
        *self = Self {
            storage: Storage::Own(stages),
            ..Self::default()
        };
        match &mut self.storage {
            Storage::Own(stages) => stages,
            Storage::Shared { .. } => unreachable!("the storage was just made a `Vec`"), // patchcov: coverage tolerate-line reason="unreachable: the `if` above replaces shared storage with a `Vec`"
        }
    }

    /// The stages. Inherent because `<[Expr]>::as_slice` is not stable, and
    /// call sites spell a pipe's stages this way.
    #[inline]
    pub fn as_slice(&self) -> &[Expr] {
        self
    }

    /// The stages, without the remembered answers.
    pub fn into_vec(self) -> Vec<Expr> {
        self.storage.into_vec()
    }

    /// How many tails are kept, for tests.
    #[cfg(test)]
    pub(crate) fn kept_tail_count(&self) -> usize {
        self.tails.table.get().map_or(0, |table| {
            table
                .slots
                .iter()
                .filter(|slot| slot.get().is_some_and(Option::is_some))
                .count()
        })
    }
}

impl From<Vec<Expr>> for PipeStages {
    fn from(stages: Vec<Expr>) -> Self {
        Self {
            storage: Storage::Own(stages),
            ..Self::default()
        }
    }
}

impl FromIterator<Expr> for PipeStages {
    fn from_iter<I: IntoIterator<Item = Expr>>(iter: I) -> Self {
        Vec::from_iter(iter).into()
    }
}

impl Storage {
    /// The stages, cloned only when another pipe shares them.
    fn into_vec(self) -> Vec<Expr> {
        match self {
            Self::Own(stages) => stages,
            Self::Shared { stages, start } => match Rc::try_unwrap(stages) {
                Ok(mut stages) => {
                    stages.drain(..start as usize);
                    stages
                }
                Err(shared) => shared[start as usize..].to_vec(),
            },
        }
    }
}

impl core::ops::Deref for PipeStages {
    type Target = [Expr];

    /// Read on every dispatch of a pipe: inlined, and with no panic path to
    /// keep it small (a view's `start` is at most its storage's length, as
    /// `PipeStages::view_from` checks).
    #[inline(always)]
    fn deref(&self) -> &[Expr] {
        match &self.storage {
            Storage::Own(stages) => stages,
            Storage::Shared { stages, start } => stages.get(*start as usize..).unwrap_or_default(),
        }
    }
}

/// Forgets what the pipe settled, as [`PipeStages::make_mut`] does.
impl core::ops::DerefMut for PipeStages {
    fn deref_mut(&mut self) -> &mut [Expr] {
        self.make_mut()
    }
}

impl IntoIterator for PipeStages {
    type Item = Expr;
    type IntoIter = <Vec<Expr> as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.into_vec().into_iter()
    }
}

impl<'a> IntoIterator for &'a PipeStages {
    type Item = &'a Expr;
    type IntoIter = core::slice::Iter<'a, Expr>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut PipeStages {
    type Item = &'a mut Expr;
    type IntoIter = core::slice::IterMut<'a, Expr>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl Clone for PipeStages {
    fn clone(&self) -> Self {
        self.to_vec().into()
    }
}

impl PartialEq for PipeStages {
    fn eq(&self, other: &Self) -> bool {
        self[..] == other[..]
    }
}

/// Prints as the bare stages, so an `Expr::Pipe` prints the same whether or not
/// it has been asked, or is a view.
impl core::fmt::Debug for PipeStages {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self[..].fmt(f)
    }
}

/// A complete jq program including module directives and the main expression.
#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    /// Optional module metadata declaration
    pub module: Option<ModuleMeta>,
    /// Import directives
    pub imports: Vec<Import>,
    /// Include directives
    pub includes: Vec<Include>,
    /// The main expression (function definitions followed by the filter)
    pub expr: Expr,
    /// Whether the text held an expression of its own after its definitions. A library
    /// (a module, or `~/.jq`) may not: jq refuses one that does with `library should only
    /// have function definitions, not a main expression` (#5351). A text of definitions
    /// alone has `expr` set to the identity too, so `expr` cannot tell the two apart.
    pub has_main_expr: bool,
}

impl Default for Program {
    fn default() -> Self {
        Self {
            module: None,
            imports: Vec::new(),
            includes: Vec::new(),
            expr: Expr::Identity,
            has_main_expr: false,
        }
    }
}

impl Program {
    /// Create a program from just an expression (no module directives).
    pub fn from_expr(expr: Expr) -> Self {
        Self {
            module: None,
            imports: Vec::new(),
            includes: Vec::new(),
            expr,
            has_main_expr: true,
        }
    }
}

/// Module metadata declaration: `module { ... };`
#[derive(Debug, Clone, PartialEq)]
pub struct ModuleMeta {
    /// Metadata key-value pairs, in source order (#5321)
    pub metadata: MetaObject,
}

/// A metadata object, its keys in the order they were written (#5321).
///
/// A repeated key keeps the position of its first spelling and the value of its last, as jq
/// builds the object by setting one key after another; `modulemeta` prints it in that order.
pub type MetaObject = Vec<(String, MetaValue)>;

/// Values allowed in module metadata.
#[derive(Debug, Clone, PartialEq)]
pub enum MetaValue {
    /// `null`
    Null,
    /// String value
    String(String),
    /// A number: a literal keeps the spelling it was written with (`1.50`, `0.1e2`, and
    /// `100000000000000000001`, which a double would round), a computed one is plain (#5344)
    Number(Literal),
    /// Boolean value
    Bool(bool),
    /// Array of values
    Array(Vec<Self>),
    /// Nested object
    Object(MetaObject),
}

/// Import directive: `import "path" as name;` or `import "path" as name { meta };`
#[derive(Debug, Clone, PartialEq)]
pub struct Import {
    /// The module path, exactly as written -- `.jq` is appended
    /// unconditionally when resolving it to a file (#2702), so a path that
    /// already ends in `.jq` is not stripped or treated specially here.
    pub path: String,
    /// The namespace alias, without the `$` a data import spells it with --
    /// see [`Self::data`].
    pub alias: String,
    /// Whether this was written `import "f" as $d;` (a **data** import,
    /// binding the file's parsed JSON to a `$`-variable) rather than
    /// `import "m" as m;` (a **module** import, binding a namespace of defs).
    ///
    /// The two are different directives that happen to share a keyword, and
    /// `alias` cannot tell them apart because the `$` is not part of the
    /// identifier. Recorded here (#2865) so a module loader can decline to
    /// resolve a data import as a module -- resolving one that way reports
    /// `module not found`, where jq reads `<path>.json`. Data imports are
    /// otherwise still unimplemented; see #2956.
    pub data: bool,
    /// Optional metadata overrides
    pub metadata: Option<MetaObject>,
    /// Position of this directive among *all* `import`/`include` directives in
    /// the program, counting from 0 in true source order (#2857). The parser
    /// keeps `imports: Vec<Import>` and `includes: Vec<Include>` as two
    /// separate lists, which preserves order within each kind but loses how
    /// an `import` interleaved with an `include`; this index rebuilds that
    /// interleaving when succinctly must report which directive failed last,
    /// as jq's module-resolution error does.
    pub decl_index: usize,
}

/// Include directive: `include "path";` or `include "path" { meta };`
#[derive(Debug, Clone, PartialEq)]
pub struct Include {
    /// The module path, exactly as written -- `.jq` is appended
    /// unconditionally when resolving it to a file (#2702), so a path that
    /// already ends in `.jq` is not stripped or treated specially here.
    pub path: String,
    /// Optional metadata overrides
    pub metadata: Option<MetaObject>,
    /// See [`Import::decl_index`] -- shared source-order counter over both
    /// kinds of directive.
    pub decl_index: usize,
}

/// A pattern for destructuring variable binding.
///
/// Exclusively constructed by the parser's `parse_pattern` (`src/jq/parser.rs`),
/// which caps recursion at `MAX_PATTERN_DEPTH` (256) and returns a clean parse
/// error past that rather than overflowing the stack (#1240). Every recursive
/// `Pattern`-walking function elsewhere (`walk_pattern_each`,
/// `collect_pattern_var_names`, `pattern_binds_var` in `src/jq/eval.rs`) is
/// therefore transitively bounded by that same limit too, and deliberately
/// carries no depth counter of its own -- there is no other construction path
/// that could hand any of them a deeper tree to walk.
#[derive(Debug, Clone, PartialEq)]
pub enum Pattern {
    /// Simple variable: `$x`
    Var(String),
    /// Object pattern: `{name: $n, age: $a}`
    Object(Vec<PatternEntry>),
    /// Array pattern: `[$first, $second]`
    Array(Vec<Self>),
}

/// An entry in an object destructuring pattern.
#[derive(Debug, Clone, PartialEq)]
pub struct PatternEntry {
    /// The key to match -- a literal (`{a: P}`, `{"a": P}`, the `{$a}`/
    /// `{$a: P}` shorthands) or a computed expression (`{(EXPR): P}`, or an
    /// interpolated string `{"\(EXPR)": P}`, #2677). A `$name`-shorthand
    /// entry's key is always [`ObjectKey::Literal`] -- the bound name itself,
    /// never computed.
    pub key: ObjectKey,
    /// The `$name` of a `{$name: P}` entry, bound to the matched value before
    /// `pattern` runs on it. `None` for `{key: P}` and for the `{$name}`
    /// shorthand (which desugars to `key: name, pattern: Var(name)`).
    pub bind: Option<String>,
    /// The pattern to bind the value to
    pub pattern: Pattern,
}

/// A part of a string interpolation expression.
#[derive(Debug, Clone, PartialEq)]
pub enum StringPart {
    /// Literal string content
    Literal(String),
    /// Expression to be evaluated and converted to string
    Expr(Box<Expr>),
}

/// Format string types for @format expressions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatType {
    /// @text - convert to string (same as tostring)
    Text,
    /// @json - format as JSON
    Json,
    /// @uri - URI encode
    Uri,
    /// @csv - CSV format (for arrays)
    Csv,
    /// @tsv - TSV format (for arrays)
    Tsv,
    /// @dsv(delimiter) - Generic DSV format with custom delimiter
    Dsv(String),
    /// @base64 - base64 encode
    Base64,
    /// @base64d - base64 decode
    Base64d,
    /// @html - HTML entity escape
    Html,
    /// @sh - shell quote
    Sh,
    /// @urid - URI decode (percent decoding)
    Urid,
    /// @yaml - format as YAML string (yq)
    Yaml,
    /// @props - Java properties format (yq)
    Props,
    /// yq's `to_json` / `to_json(N)` (#4206): the value as a JSON string with `N` spaces of
    /// indent and a trailing line break; `0` is compact with no line break. Not an `@name` (the parser builds it from the call form), yq mode only.
    YqJson(usize),
    /// yq's `to_yaml(N)` (#4206): `@yaml` with `N` as the indent. `to_yaml` itself is plain
    /// [`FormatType::Yaml`].
    YqYaml(usize),
    /// yq's `-o=props|shell|csv|tsv|base64|uri` encoders (#6850): a whole result written as that
    /// format, line ends included. Not an `@name` (the `@` operators differ for some values, and
    /// real yq has no `@shell`), so the parser never builds it; the yq runner wraps a program in it.
    YqOutput(YqOutputEncoder),
    /// #3357: a format name the parser didn't recognize, jq mode only.
    /// jq's own grammar accepts any `@name` token at parse time and defers
    /// the "is this a real format" check to when the format is actually
    /// applied (`"foo is not a valid format"`, confirmed live against jq
    /// 1.7.1) -- unlike real yq, whose lexer rejects an unrecognized
    /// `@name` outright, matching `parse_format_string`'s own yq-mode
    /// behavior, which stays a parse error and never constructs this
    /// variant. Carries the name (without the leading `@`) so
    /// `format_owned` can raise jq's exact message.
    Unknown(String),
}

/// Where the comments `-o=toml` writes were read from (#7170).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TomlCommentSource {
    /// A YAML document, or a value built by the filter: a node's comments are the ones its own node holds.
    Yaml,
    /// A TOML file read with `-p toml`: yq's decoder gives every comment to a value node, and the read writes
    /// the text so that a comment above a key, or after a key whose value follows, is that value's.
    Toml,
}

/// The encoder of `-o=<format>` in `succinctly yq` (#6850), see [`FormatType::YqOutput`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YqOutputEncoder {
    /// `-o=props`, with `--properties-separator` (empty means the default ` = `) and
    /// `--properties-array-brackets`
    Props {
        separator: String,
        array_brackets: bool,
        /// `--unwrapScalar`: false quotes a value with a space in it (#7093)
        unwrap: bool,
    },
    /// `-o=shell`, with the `--shell-key-separator` between the parts of a name and whether
    /// `--unwrapScalar` writes a value unquoted (#7093)
    Shell(String, bool),
    /// `-o=csv`, with `--csv-separator`
    Csv(char),
    /// `-o=lua`, with the four `--lua-*` options
    Lua(Box<LuaOptions>),
    /// `-o=tsv`
    Tsv,
    /// `-o=ini`
    Ini,
    /// `-o=toml`, and where the comments it writes were read from (#7170)
    Toml(TomlCommentSource),
    /// `-o=kyaml`, with `-I` as the indent, whether `-r` / `--unwrapScalar` prints a string result as
    /// its own text (#7093), and whether the first document's leading `---` is written (`-N` says not,
    /// #7158)
    Kyaml(usize, bool, bool),
    /// `-o=xml`, with `-I` and the `--xml-*` options
    Xml(Box<XmlOptions>),
    /// `-o=base64`: a string only, and no line end
    Base64,
    /// `-o=uri`: a string only, and no line end
    Uri,
}

/// The `--lua-*` options of `-o=lua` (#6924), see [`YqOutputEncoder::Lua`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LuaOptions {
    /// `--lua-prefix`, escapes already read (default `return `)
    pub prefix: String,
    /// `--lua-suffix`, escapes already read (default `;` and a line break)
    pub suffix: String,
    /// `--lua-unquoted`: `{foo = "bar"}` for a key that is a Lua name
    pub unquoted: bool,
    /// `--lua-globals`: one assignment per top-level key and no table around them
    pub globals: bool,
}

/// The `--xml-*` options and `-I` of `-o=xml` (#6924), see [`YqOutputEncoder::Xml`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlOptions {
    /// `-I`: spaces per level
    pub indent: usize,
    /// `--xml-attribute-prefix` (default `+@`)
    pub attribute_prefix: String,
    /// `--xml-content-name` (default `+content`)
    pub content_name: String,
    /// `--xml-proc-inst-prefix` (default `+p_`)
    pub proc_inst_prefix: String,
    /// `--xml-directive-name` (default `+directive`)
    pub directive_name: String,
    /// A `null` is written as empty text, not `null`. Set when the run read `-p xml`, where an
    /// empty element is a `null` that yq prints as the empty string it was made with (#6925).
    pub empty_null: bool,
}

/// The unary libm builtins jq exposes beyond the trigonometric/exponential
/// core (#3042).
///
/// One `Builtin::Libm1` variant carries the whole family so that adding a
/// function is a row here and a match arm in the evaluator, not a new
/// variant threaded through the parser, three walker lists, the path-rule
/// table and the dispatcher. `.` is the operand; every function is `number -> number` except
/// `frexp`/`modf`/`lgamma_r`, which answer a two-element array, and `pow10`,
/// which is a runtime error in every jq 1.7.1 build (`pow10/0 not found at
/// build time`) because no platform libm still exports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Libm1 {
    Cbrt,
    Erf,
    Erfc,
    Expm1,
    Frexp,
    Gamma,
    J0,
    J1,
    Lgamma,
    LgammaR,
    Log1p,
    Logb,
    Modf,
    Nearbyint,
    Pow10,
    Rint,
    Significand,
    Tgamma,
    Y0,
    Y1,
}

impl Libm1 {
    /// Every member with its jq name, in roster order.
    pub const ALL: [(&'static str, Self); 20] = [
        ("cbrt", Self::Cbrt),
        ("erf", Self::Erf),
        ("erfc", Self::Erfc),
        ("expm1", Self::Expm1),
        ("frexp", Self::Frexp),
        ("gamma", Self::Gamma),
        ("j0", Self::J0),
        ("j1", Self::J1),
        ("lgamma", Self::Lgamma),
        ("lgamma_r", Self::LgammaR),
        ("log1p", Self::Log1p),
        ("logb", Self::Logb),
        ("modf", Self::Modf),
        ("nearbyint", Self::Nearbyint),
        ("pow10", Self::Pow10),
        ("rint", Self::Rint),
        ("significand", Self::Significand),
        ("tgamma", Self::Tgamma),
        ("y0", Self::Y0),
        ("y1", Self::Y1),
    ];
}

/// The two-argument libm builtins (#3042): `f(a; b)`.
///
/// `.` is ignored and both arguments are generator arguments nested
/// rightmost-outermost, as for every C-implemented jq builtin
/// (`[ldexp((1,2);(3,4))]` is `[8,16,16,32]`, captured live).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Libm2 {
    Copysign,
    Drem,
    Fdim,
    Fmax,
    Fmin,
    Fmod,
    Hypot,
    Jn,
    Ldexp,
    Nextafter,
    Nexttoward,
    Remainder,
    Scalb,
    Scalbln,
    Yn,
}

impl Libm2 {
    /// Every member with its jq name, in roster order.
    pub const ALL: [(&'static str, Self); 15] = [
        ("copysign", Self::Copysign),
        ("drem", Self::Drem),
        ("fdim", Self::Fdim),
        ("fmax", Self::Fmax),
        ("fmin", Self::Fmin),
        ("fmod", Self::Fmod),
        ("hypot", Self::Hypot),
        ("jn", Self::Jn),
        ("ldexp", Self::Ldexp),
        ("nextafter", Self::Nextafter),
        ("nexttoward", Self::Nexttoward),
        ("remainder", Self::Remainder),
        ("scalb", Self::Scalb),
        ("scalbln", Self::Scalbln),
        ("yn", Self::Yn),
    ];
}

/// The three-argument libm builtins (#3042): only `fma(a; b; c)`, the third
/// argument outermost and the first innermost (`[fma((1,2);(3,4);(5,6))]`
/// is `[8,11,9,13,9,12,10,14]`, captured live).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Libm3 {
    Fma,
}

impl Libm3 {
    /// Every member with its jq name.
    pub const ALL: [(&'static str, Self); 1] = [("fma", Self::Fma)];
}

/// What `load(file)` makes of the file's bytes (#6985).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadKind {
    /// `load`: the YAML (or, for a `.json` name, JSON) document it holds.
    Document,
    /// yq's `load_str` (`strload`, `loadstr`): the bytes as a string.
    Text,
    /// yq's `load_base64`: the bytes decoded as base64, as `@base64d` decodes a string.
    Base64,
    /// yq's `load_props`: the file read as `-p props` reads it (#6998).
    Props,
    /// yq's `load_xml`: the file read as `-p xml` reads it (#6998).
    Xml,
}

/// yq's codec operators over a string (#6998): the decoder of `-p props|csv|tsv|xml` applied to
/// the string, or the XML encoder of `-o xml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextCodec {
    /// `from_props`
    FromProps,
    /// `from_csv`
    FromCsv,
    /// `from_tsv`
    FromTsv,
    /// `from_xml`
    FromXml,
    /// `to_xml`, `to_xml(N)` and `@xml`, with the spaces per level
    ToXml(usize),
}

/// Builtin functions supported by jq.
#[derive(Debug, Clone, PartialEq)]
pub enum Builtin {
    // Type functions
    /// `type` - returns the type name as a string
    Type,
    /// `isnull` - returns true if null
    IsNull,
    /// `isboolean` - returns true if boolean
    IsBoolean,
    /// `isnumber` - returns true if number
    IsNumber,
    /// `isstring` - returns true if string
    IsString,
    /// `isarray` - returns true if array
    IsArray,
    /// `isobject` - returns true if object
    IsObject,

    // Type filter functions (select by type)
    /// `values` - select non-null values (equivalent to `select(. != null)`)
    Values,
    /// `nulls` - select only null values
    Nulls,
    /// `booleans` - select only boolean values
    Booleans,
    /// `numbers` - select only number values
    Numbers,
    /// `strings` - select only string values
    Strings,
    /// `arrays` - select only array values
    Arrays,
    /// `objects` - select only object values
    Objects,
    /// `iterables` - select arrays and objects
    Iterables,
    /// `scalars` - select non-iterables (null, bool, number, string)
    Scalars,

    // Length & Keys functions
    /// `length` - string/array/object length
    Length,
    /// `utf8bytelength` - byte length of string
    Utf8ByteLength,
    /// `keys` - sorted object keys or array indices
    Keys,
    /// `keys_unsorted` - object keys in original order
    KeysUnsorted,
    /// `has(key)` - check if object/array has key/index
    Has(Box<Expr>),
    /// `in(obj)` - check if key exists in object
    In(Box<Expr>),
    /// `IN(s)` - true if any output of s equals the current value
    UpperIn(Box<Expr>),
    /// `IN(src; s)` - true if any output of src equals any output of s
    UpperInSrc(Box<Expr>, Box<Expr>),

    // Selection & Filtering
    /// `select(condition)` - output input only if condition is truthy
    Select(Box<Expr>),
    /// `empty` - output nothing
    Empty,

    // Map & Iteration
    /// `map(f)` - apply f to each element: [.[] | f]
    Map(Box<Expr>),

    /// yq's `filter(f)` (#7171): `[.[] | select(f)]` (the expression held, already desugared) that yq runs
    /// once per node of its context. It evaluates as that array does, but a pipe whose left side matched
    /// nothing does not run it, where an array construction on its own is emitted once over an empty
    /// context (`.b[]? | filter(f)` is nothing, `.b[]? | [.[] | select(f)]` is `[]`).
    Filter(Box<Expr>),
    /// `map_values(f)` - apply f to each object value
    MapValues(Box<Expr>),

    // Reduction
    /// `add` - sum/concatenate array elements
    Add,
    /// `any` - true if any element is truthy
    Any,
    /// `any(cond)` - true if cond is truthy for any element of `.[]`
    AnyF(Box<Expr>),
    /// `any(gen; cond)` - true if cond is truthy for any output of gen
    AnyCond(Box<Expr>, Box<Expr>),
    /// `all` - true if all elements are truthy
    All,
    /// `all(cond)` - true if cond is truthy for every element of `.[]`
    AllF(Box<Expr>),
    /// `all(gen; cond)` - true if cond is truthy for every output of gen
    AllCond(Box<Expr>, Box<Expr>),
    /// yq's `any_c(f)` (#3966): the predicate form of `any`, over an array only.
    ///
    /// `f` is held as written, so a user `def any_c(f)` that shadows it receives what
    /// the call passed; evaluation runs `f` to completion per element and lets only its
    /// first output decide (real yq skips an element whose `f` yields nothing, and
    /// still raises an error from a later output) through the `any(cond)` engine, after
    /// yq's bare-`any` rejection of a mapping or a scalar. The second slot is the *first extra argument* of `any_c(f; g)`, which real
    /// yq parses and never evaluates, after which the form behaves as a predicate that
    /// yields nothing; later extras are parsed and dropped. Parsed in yq mode only; jq
    /// has no `any_c`.
    AnyC(Box<Expr>, Option<Box<Expr>>),
    /// yq's `all_c(f)` (#3966): the `all` twin of [`Builtin::AnyC`].
    AllC(Box<Expr>, Option<Box<Expr>>),
    /// `min` - minimum element
    Min,
    /// `max` - maximum element
    Max,
    /// `min_by(f)` - minimum element by key
    MinBy(Box<Expr>),
    /// `max_by(f)` - maximum element by key
    MaxBy(Box<Expr>),

    // Phase 5: String Functions
    /// `ascii_downcase` - lowercase ASCII characters
    AsciiDowncase,
    /// `ascii_upcase` - uppercase ASCII characters
    AsciiUpcase,
    /// yq's `downcase` - lowercase by Go's simple Unicode case mapping (#6091); jq has no such
    /// builtin, its `ascii_downcase` stays ASCII.
    Downcase,
    /// yq's `upcase` - uppercase by Go's simple Unicode case mapping (#6091).
    Upcase,
    /// `ltrimstr(s)` - remove prefix s
    Ltrimstr(Box<Expr>),
    /// `rtrimstr(s)` - remove suffix s
    Rtrimstr(Box<Expr>),
    /// `startswith(s)` - check if string starts with s
    Startswith(Box<Expr>),
    /// `endswith(s)` - check if string ends with s
    Endswith(Box<Expr>),
    /// `split(s)` - split string by separator
    Split(Box<Expr>),
    /// `join(s)` - join array elements with separator
    Join(Box<Expr>),
    /// `contains(b)` - check if input contains b
    Contains(Box<Expr>),
    /// `inside(b)` - check if input is inside b
    Inside(Box<Expr>),

    // Phase 5: Array Functions
    /// `first` - first element (`.[0]`)
    First,
    /// `last` - last element (`.[−1]`)
    Last,
    /// `nth(n)` - nth element
    Nth(Box<Expr>),
    /// `reverse` - reverse array
    Reverse,
    /// `flatten` - flatten nested arrays (1 level)
    Flatten,
    /// `flatten(depth)` - flatten to specific depth
    FlattenDepth(Box<Expr>),
    /// `group_by(f)` - group by key function
    GroupBy(Box<Expr>),
    /// `unique` - remove duplicates
    Unique,
    /// `unique_by(f)` - remove duplicates by key
    UniqueBy(Box<Expr>),
    /// `sort` - sort array
    Sort,
    /// `sort_by(f)` - sort by key function
    SortBy(Box<Expr>),

    // Phase 5: Object Functions
    /// `to_entries` - {k:v} → [{key:k, value:v}]
    ToEntries,
    /// `from_entries` - [{key:k, value:v}] → {k:v}
    FromEntries,
    /// `with_entries(f)` - to_entries | map(f) | from_entries
    WithEntries(Box<Expr>),

    // Phase 6: Type Conversions
    /// `tostring` - convert to string
    ToString,
    /// `tonumber` - convert to number
    ToNumber,
    /// `tojson` - convert value to JSON string
    ToJson,
    /// `fromjson` - parse JSON string to value
    FromJson,
    /// yq's `from_json` and `from_yaml` (#4206): the string's first YAML document, as a value.
    /// A non-string passes through unchanged. Yq mode only.
    FromYaml,
    /// yq's `from_props`, `from_csv`, `from_tsv`, `from_xml` and `to_xml` (#6998). Yq mode only.
    TextCodec(TextCodec),
    /// yq's `envsubst` and `envsubst(nu, ne, ff)` (#4872): `$VAR`, `${VAR}` and `${VAR:-d}` in a
    /// string replaced by the environment. Yq mode only.
    Envsubst(super::envsubst::EnvsubstFlags),

    // Phase 6: Additional String Functions
    /// `explode` - string to array of codepoints
    Explode,
    /// `implode` - array of codepoints to string
    Implode,
    /// `test(re)` - test if regex matches (basic string contains for now)
    Test(Box<Expr>),
    /// `indices(s)` - array of indices where s occurs
    Indices(Box<Expr>),
    /// `index(s)` - first index of s, or null
    Index(Box<Expr>),
    /// `rindex(s)` - last index of s, or null
    Rindex(Box<Expr>),
    /// `INDEX(idx_expr)` - build an object keyed by idx_expr from `.[]`
    UpperIndex(Box<Expr>),
    /// `INDEX(stream; idx_expr)` - build an object keyed by idx_expr from stream
    UpperIndexStream(Box<Expr>, Box<Expr>),
    /// `tojsonstream` - convert to JSON stream format
    ToJsonStream,
    /// `fromjsonstream` - convert from JSON stream format
    FromJsonStream,
    /// `tostream` - jq-compatible stream of `[path,value]` / `[path]` events
    ToStream,
    /// `fromstream(f)` - reconstruct values from a stream of events produced by `f`
    FromStream(Box<Expr>),
    /// `truncate_stream(f)` - drop the leading `.` path components from `f`'s stream events
    TruncateStream(Box<Expr>),
    /// `getpath(path)` - get value at path
    GetPath(Box<Expr>),

    // Phase 8: Advanced Control Flow Builtins
    /// `recurse` - recursively apply .[] (same as recurse(.[];true))
    Recurse,
    /// `recurse(f)` - recursively apply f
    RecurseF(Box<Expr>),
    /// `recurse(f; cond)` - recurse while condition holds
    RecurseCond(Box<Expr>, Box<Expr>),
    /// `walk(f)` - apply f to all values bottom-up
    Walk(Box<Expr>),
    /// `isvalid(expr)` - true if expr produces at least one output without error
    IsValid(Box<Expr>),

    // Phase 10: Path Expressions
    /// `path(expr)` - return the path to values selected by expr
    Path(Box<Expr>),
    /// `path` (no-arg, yq) - return the current traversal path
    /// Used as `.a.b | path` to get `["a", "b"]`
    PathNoArg,
    /// `is_key` (no-arg, yq) - whether the current node is a mapping key node (#8585)
    IsKey,
    /// `parent` (no-arg, yq) - return the parent node of the current position
    /// Used as `.a.b | parent` to get the value at `.a`
    Parent,
    /// `parent(n)` (yq) - return the nth parent node (0 = self, 1 = parent, etc.)
    ParentN(Box<Expr>),
    /// `paths` - all paths to values (excluding empty paths)
    Paths,
    /// `paths(filter)` - paths to values matching filter
    PathsFilter(Box<Expr>),
    /// `leaf_paths` - paths to scalar (non-container) values
    LeafPaths,
    /// `setpath(path; value)` - set value at path (returns modified copy)
    SetPath(Box<Expr>, Box<Expr>),
    /// `delpaths(paths)` - delete paths from value
    DelPaths(Box<Expr>),

    // Phase 10: Math Functions
    /// `floor` - floor of number
    Floor,
    /// `ceil` - ceiling of number
    Ceil,
    /// `round` - round to nearest integer
    Round,
    /// `sqrt` - square root
    Sqrt,
    /// `fabs` - absolute value
    Fabs,
    /// `log` - natural logarithm
    Log,
    /// `log10` - base-10 logarithm
    Log10,
    /// `log2` - base-2 logarithm
    Log2,
    /// `exp` - e^x
    Exp,
    /// `exp10` - 10^x
    Exp10,
    /// `exp2` - 2^x
    Exp2,
    /// `pow(x; y)` - x^y
    Pow(Box<Expr>, Box<Expr>),
    /// `sin` - sine
    Sin,
    /// `cos` - cosine
    Cos,
    /// `tan` - tangent
    Tan,
    /// `asin` - arc sine
    Asin,
    /// `acos` - arc cosine
    Acos,
    /// `atan` - arc tangent
    Atan,
    /// `atan(x; y)` - two-argument arc tangent
    Atan2(Box<Expr>, Box<Expr>),
    /// `sinh` - hyperbolic sine
    Sinh,
    /// `cosh` - hyperbolic cosine
    Cosh,
    /// `tanh` - hyperbolic tangent
    Tanh,
    /// `asinh` - inverse hyperbolic sine
    Asinh,
    /// `acosh` - inverse hyperbolic cosine
    Acosh,
    /// `atanh` - inverse hyperbolic tangent
    Atanh,
    /// The rest of jq's unary libm surface (`cbrt`, `frexp`, `tgamma`, ...),
    /// one variant for the family (#3042).
    Libm1(Libm1),
    /// `f(a; b)` for the two-argument libm surface (`ldexp`, `fmax`, ...).
    Libm2(Libm2, Box<Expr>, Box<Expr>),
    /// `fma(a; b; c)`.
    Libm3(Libm3, Box<Expr>, Box<Expr>, Box<Expr>),

    // Phase 10: Number Classification & Constants
    /// `infinite` - positive infinity constant
    Infinite,
    /// `nan` - NaN constant
    Nan,
    /// `isinfinite` - true if value is infinite
    IsInfinite,
    /// `isnan` - true if value is NaN
    IsNan,
    /// `isnormal` - true if value is a normal number (not zero, infinite, NaN, or subnormal)
    IsNormal,
    /// `isfinite` - true for a number that is not infinite (a NaN included, as in jq, #6041)
    IsFinite,

    // Phase 10: Debug
    /// `debug` - output value to stderr, pass through unchanged
    Debug,
    /// `debug(msg)` - output message and value to stderr
    DebugMsg(Box<Expr>),

    // Process control (#791)
    /// `halt` - stop the interpreter immediately, exit code 0, no output
    Halt,
    /// `stderr` - print input in raw/compact mode to stderr (no trailing
    /// newline, not even for the passed-through value), pass through unchanged
    Stderr,
    /// `halt_error` - print input to stderr and exit (default code 5)
    HaltError,
    /// `halt_error(exit_code)` - print input to stderr and exit with the given code
    HaltErrorCode(Box<Expr>),

    // Phase 10: Environment
    /// `env` - object of all environment variables
    Env,
    /// `env.VAR` or `$ENV.VAR` - get environment variable (expression-based)
    EnvVar(Box<Expr>),
    /// `env(VAR_NAME)` - get environment variable by literal name (yq syntax)
    EnvObject(String),
    /// `strenv(VAR_NAME)` - get environment variable as string (yq syntax)
    StrEnv(String),

    // Phase 10: Null handling
    /// `null` - the null constant
    NullLit,

    // Phase 10: String functions
    /// `trim` - remove leading/trailing whitespace
    Trim,
    /// `ltrim` - remove leading whitespace
    Ltrim,
    /// `rtrim` - remove trailing whitespace
    Rtrim,

    // Phase 10: Array functions
    /// `transpose` - transpose array of arrays
    Transpose,
    /// `bsearch(x)` - binary search for x in sorted array
    BSearch(Box<Expr>),

    // Phase 10: Object functions
    /// `modulemeta` - get module metadata for the input module name. Real
    /// jq's builtin is arity 0, not arity 1 (#2035), and always errors --
    /// succinctly has no real module system to describe, and matches that
    /// behavior rather than stubbing it out (#2111).
    ModuleMeta,
    /// jq `pick(pathexps)` or yq `pick(keys)`, selected by evaluation mode.
    Pick(Box<Expr>),
    /// `omit(keys)` - remove specified keys from object/indices from array (yq)
    /// Inverse of `pick`: keeps all keys/indices except those specified.
    Omit(Box<Expr>),

    // YAML metadata functions (yq)
    /// `tag` - return YAML type tag (!!str, !!int, !!map, etc.)
    Tag,
    /// `anchor` - return anchor name if present, or empty string
    Anchor,
    /// `alias` - return the name of the anchor an alias node (`*name`) refers to, or empty string
    Alias,
    /// `style` - return scalar style (double, single, literal, folded) or collection style (flow)
    Style,
    /// `kind` - return node kind: "scalar", "seq", or "map"
    Kind,
    /// `key` - return the current key when iterating (yq)
    Key,
    /// `line` - return the 1-based line number of the current node (yq)
    Line,
    /// `column` - return the 1-based column number of the current node (yq)
    Column,
    /// `document_index` / `di` - return the 0-indexed document position in multi-doc stream (yq)
    DocumentIndex,
    /// `line_comment` - return the trailing same-line comment text, or "" (yq, #710)
    LineComment,
    /// `head_comment` - return the standalone comment lines directly above
    /// this node, newline-joined, or "" (yq, #798). For a mapping entry
    /// these live on the *key* node, so real yq answers
    /// `.b | key | head_comment` and returns "" for `.b | head_comment`; a
    /// sequence item owns its own directly.
    HeadComment,
    /// `foot_comment` - the standalone comment lines directly below this
    /// node, newline-joined, or "" (yq, #798). See [`Self::HeadComment`].
    FootComment,
    /// `file_index` / `fileIndex` / `fi` - return the 0-indexed origin file
    /// position within an `--eval-all` combined evaluation (yq/succinctly
    /// extension, #715). Resolves via the same `current_path`-derived
    /// mechanism as `key`, not `document_index`'s cursor mechanism, since
    /// only that path reaches the combined-array evaluation `--eval-all`
    /// requires. Outside `--eval-all` (or reachable through the same
    /// supported shapes `key`/`document_index` already document — plain
    /// navigation/`select`/comparisons, not `map`/`if`/literals/user
    /// functions), returns 0 -- the same "0 outside supported context"
    /// contract `document_index` already has today.
    FileIndex,
    /// `filename` - the name of the file the current node was read from, as
    /// given on the command line (`-` for stdin), or the empty string for a
    /// node with no file (yq only, #2648). Answered from the same origin
    /// `FileIndex` reads, through the CLI's per-run file-name table. jq has
    /// no such builtin, so the parser only produces this in yq mode.
    Filename,
    /// `shuffle` - randomly shuffle array elements (yq)
    Shuffle,
    /// `pivot` - transpose arrays/objects (yq)
    /// For array of arrays: transposes rows/columns
    /// For array of objects: collects values by key
    Pivot,
    /// `array_to_map` (yq, #5458, #8287) - array/map to map dropping null values;
    /// returns `{}` inside yq's read-only context (`Context.DontAutoCreate`), where yq's
    /// `(.[] | select(. != null)) as $i ireduce({}; .[$i | key] = $i)` refuses to create
    /// missing keys on `{}`.
    ArrayToMap,
    /// `split_doc` - marks outputs as separate YAML documents (yq)
    /// Each output from this operator should be printed with `---` separator.
    /// Semantically returns the input unchanged, but signals document boundary.
    SplitDoc,
    /// `sort_keys(f)` (yq): for every path `f` resolves, reorder that node's
    /// own mapping entries by key -- shallow, one level (#2855). `None` when
    /// the call was written with no usable argument (bare `sort_keys` or
    /// `sort_keys()`), which is a *runtime* error in real yq ("expects 1 arg
    /// but received none"), not a parse error -- confirmed live: it isn't
    /// raised early even when the call sits in an unevaluated branch.
    SortKeys(Option<Box<Expr>>),
    /// The shallow reorder-by-key step `SortKeys` desugars its resolved
    /// paths through via `crate::jq::eval::eval_update`, reusing that
    /// function's own generic path-resolution/write machinery instead of
    /// reimplementing it. Never spelled directly in source -- constructed
    /// only by `SortKeys`'s own evaluation, so it has no parser entry and no
    /// arity/shadowing concerns of its own. Given a `Mapping`, reorders its
    /// entries by key (the same comparator `--sort-keys` already uses);
    /// given anything else, returns it unchanged.
    SortKeysOneLevel,

    // Phase 11: Path manipulation
    /// `del(path)` - delete value at path
    Del(Box<Expr>),

    // Phase 12: Additional builtins
    /// `now` - current Unix timestamp
    Now,
    /// `input` - read and return the next input document, erroring once the
    /// input stream is exhausted -- real jq's own error text there is
    /// exactly `break` (confirmed live against jq 1.7.1), not the more
    /// descriptive "No more inputs" the C source's internal name suggests
    /// (#723)
    Input,
    /// `inputs` - generator yielding every remaining input document one at a
    /// time, stopping (not erroring) once exhausted (#723)
    Inputs,
    /// `input_line_number` - the line number of the most recently read
    /// input document (#723)
    InputLineNumber,
    /// `input_filename` - the file the current input came from (#3046)
    InputFilename,
    /// `get_search_list` - the module search path (#3046)
    GetSearchList,
    /// `get_jq_origin` - the directory the running binary was invoked from (#3046)
    GetJqOrigin,
    /// `get_prog_origin` - the directory of the `-f` program, or the current
    /// directory (#3046)
    GetProgOrigin,
    /// `abs` - absolute value (#3041: `if . < 0 then -. else . end` in real
    /// jq, not an alias for `fabs`)
    Abs,
    /// `builtins` - list all builtin function names
    Builtins,
    /// `normals` - select only normal numbers (not zero, infinite, NaN, or subnormal)
    Normals,
    /// `finites` - select only non-infinite numbers (#3071: NaN passes
    /// through, matching jq's own `select(isinfinite | not)`; not symmetric
    /// with `normals` above, which does exclude NaN)
    Finites,

    // Phase 13: Iteration control
    /// `limit(n; expr)` - output at most n values from expr
    Limit(Box<Expr>, Box<Expr>),
    /// `first(expr)` - output only the first value from expr (sugar for limit(1; expr))
    /// Note: no-arg `first` uses `Builtin::First` from Phase 5
    FirstStream(Box<Expr>),
    /// `last(expr)` - output only the last value from expr
    /// Note: no-arg `last` uses `Builtin::Last` from Phase 5
    LastStream(Box<Expr>),
    /// `nth(n; expr)` - output only the nth value from expr (0-indexed)
    /// Note: no-arg `nth(n)` uses `Builtin::Nth` from Phase 5
    NthStream(Box<Expr>, Box<Expr>),
    /// `isempty(expr)` - returns true if expr produces no outputs
    IsEmpty(Box<Expr>),

    // Phase 14: Recursive traversal (extends Phase 8)
    /// `recurse_down` - recurse downward (alias for recurse)
    RecurseDown,

    // Phase 15: Date/Time functions
    /// `gmtime` - convert Unix timestamp to broken-down UTC time
    /// Returns [year, month(0-11), day(1-31), hour, minute, second, weekday(0-6), yearday(0-365)]
    Gmtime,
    /// `localtime` - convert Unix timestamp to broken-down local time
    /// Returns [year, month(0-11), day(1-31), hour, minute, second, weekday(0-6), yearday(0-365)]
    Localtime,
    /// `mktime` - convert broken-down time to Unix timestamp
    Mktime,
    /// `strftime(fmt)` - format broken-down time as string
    Strftime(Box<Expr>),
    /// `format(name)` - apply the `@name` format named by `name`'s value
    /// (#3046). jq's own dynamic spelling of `@text`/`@json`/`@csv`/...;
    /// only jq's format names are accepted, without the `@`.
    FormatNamed(Box<Expr>),
    /// `strflocaltime(fmt)` - `strftime` in the local zone (#3046)
    Strflocaltime(Box<Expr>),
    /// `strptime(fmt)` - parse string to broken-down time
    Strptime(Box<Expr>),
    /// `todate` - convert Unix timestamp to ISO 8601 date string (alias for todateiso8601)
    Todate,
    /// `fromdate` - parse ISO 8601 date string to Unix timestamp (alias for fromdateiso8601)
    Fromdate,
    /// `todateiso8601` - convert Unix timestamp to ISO 8601 date string
    Todateiso8601,
    /// `fromdateiso8601` - parse ISO 8601 date string to Unix timestamp
    Fromdateiso8601,

    // Phase 16: Regex functions
    /// `test(re; flags)` - test if regex matches with flags
    /// Flags: "i" (case insensitive), "x" (extended), "s" (single-line), "m" (multi-line), "g" (global)
    TestFlags(Box<Expr>, Box<Expr>),
    /// `match(re)` - find first regex match, returning {offset, length, string, captures}
    Match(Box<Expr>),
    /// `match(re; flags)` - find regex match(es) with flags
    MatchFlags(Box<Expr>, Box<Expr>),
    /// `capture(re)` - capture named groups from first match, returning {name: value, ...}
    Capture(Box<Expr>),
    /// `capture(re; flags)` - capture named groups with flags
    CaptureFlags(Box<Expr>, Box<Expr>),
    /// `sub(re; replacement)` - replace first match
    Sub(Box<Expr>, Box<Expr>),
    /// `sub(re; replacement; flags)` - replace first match with flags
    SubFlags(Box<Expr>, Box<Expr>, Box<Expr>),
    /// `gsub(re; replacement)` - replace all matches
    Gsub(Box<Expr>, Box<Expr>),
    /// `gsub(re; replacement; flags)` - replace all matches with flags
    GsubFlags(Box<Expr>, Box<Expr>, Box<Expr>),
    /// `scan(re)` - find all matches, outputting each as a stream
    Scan(Box<Expr>),
    /// `scan(re; flags)` - find all matches with flags
    ScanFlags(Box<Expr>, Box<Expr>),
    /// `split(re; flags)` - split string by regex with flags
    SplitRegex(Box<Expr>, Box<Expr>),
    /// `splits(re)` - split string by regex, outputting as stream
    Splits(Box<Expr>),
    /// `splitsFlags(re; flags)` - split string by regex with flags, outputting as stream
    SplitsFlags(Box<Expr>, Box<Expr>),

    // Phase 17: Combinations
    /// `combinations` - generate all combinations from array of arrays
    ///
    /// Input: `[[1,2], [3,4]]` -> outputs `[1,3]`, `[1,4]`, `[2,3]`, `[2,4]`
    Combinations,
    /// `combinations(n)` - generate n-way combinations (Cartesian product with itself n times)
    ///
    /// Input with n=2: `[1,2]` -> outputs `[1,1]`, `[1,2]`, `[2,1]`, `[2,2]`
    CombinationsN(Box<Expr>),

    // Phase 18: Additional math functions
    /// `trunc` - truncate toward zero (remove fractional part)
    /// 2.7 -> 2, -2.7 -> -2
    Trunc,

    // Phase 19: Type conversion
    /// `toboolean` - convert to boolean
    /// Accepts: true, false, "true", "false"
    /// Errors on other types
    ToBoolean,

    // Phase 20: Iteration control extension
    /// `skip(n; expr)` - skip first n outputs from expr
    /// Outputs all remaining values after skipping the first n
    Skip(Box<Expr>, Box<Expr>),

    // Phase 21: Extended Date/Time functions (yq)
    /// `from_unix` - convert Unix epoch to ISO 8601 date string
    /// Input: 1705766400 -> "2024-01-20T16:00:00Z"
    FromUnix,
    /// `to_unix` - convert ISO 8601 date string to Unix epoch
    /// Input: "2024-01-20T16:00:00Z" -> 1705766400
    ToUnix,
    /// `tz(zone)` - convert Unix timestamp to datetime in specified timezone
    /// Input: now | tz("America/New_York") -> "2024-01-20T11:00:00-05:00"
    /// Supported zones: "UTC", "local", or IANA timezone names
    Tz(Box<Expr>),
    /// `format_datetime(format)` (yq, #5863) - a timestamp read under the datetime layout and
    /// written with Go's layout `format`, then read back as a YAML snippet
    FormatDatetime(Box<Expr>),
    /// `with_dtf(layout; expr)` (yq, #5863) - `expr` evaluated with `layout` as the datetime
    /// layout `+`, `-`, the ordering comparisons, `format_datetime`, `tz` and `to_unix` read and
    /// write timestamps with
    WithDtf(Box<Expr>, Box<Expr>),

    /// `eval(expr)` (yq, #6081) - each string `expr` yields is parsed as a yq expression and
    /// evaluated against the current node; a node that is not a scalar has no text and is the
    /// empty expression, which is the node itself. The flag is the run's `--jq-extensions`
    /// (#7012): the parsed text is read with the same opt-in as the program that holds the call
    EvalExpr(Box<Expr>, bool),

    // Phase 22: File operations (yq)
    /// `load(file)` - load external YAML/JSON file and return its parsed content
    /// Input: load("config.yaml") -> {parsed content}
    /// Supports both YAML and JSON files (auto-detected by extension). yq's `load_str` and
    /// `load_base64` read the file as text instead (#6985), [`LoadKind`].
    Load(Box<Expr>, LoadKind),

    /// yq's `system(command)` and `system(command; args)` (#7025): run a program with this node's YAML on
    /// its standard input and answer its standard output (one trailing newline dropped) as a string.
    /// Refused unless `--security-enable-system-operator` is given. yq mode only.
    System(Box<Expr>, Option<Box<Expr>>),

    // Phase 23: Position-based navigation (succinctly extension)
    /// `at_offset(n)` - jump to node at byte offset n (0-indexed)
    /// Returns the value at the specified byte offset in the document.
    /// This is a succinctly-specific extension not available in standard jq.
    AtOffset(Box<Expr>),
    /// `at_position(line; col)` - jump to node at line/column (1-indexed)
    /// Returns the value at the specified line and column in the document.
    /// This is a succinctly-specific extension not available in standard jq.
    AtPosition(Box<Expr>, Box<Expr>),
}

/// Declares [`Builtin::value_arg`] and [`Builtin::with_value_arg`] for the single-argument
/// builtins whose argument jq binds with `as` -- a `$param` of a jq-defined builtin
/// (`def flatten($x)`, `def join($x)`) or an argument of a C-coded one, which jq evaluates
/// as a backtracking sub-expression before the call (`has`, `startswith`, ...) -- so a
/// failure raised anywhere after the call, and a consumer's stop, reaches the argument
/// generator (#3487). Closure parameters (`map(f)`, `select(f)`, `limit(n; f)`) are not
/// listed: they are not bound once per argument value. A builtin added to the parser with a
/// single bound argument belongs in the list below; nothing else checks that it is.
macro_rules! value_arg_builtins {
    ($($variant:ident),* $(,)?) => {
        impl Builtin {
            /// The argument jq binds with `as` for this builtin, if it has one (#3487).
            pub fn value_arg(&self) -> Option<&Expr> {
                match self {
                    $(Self::$variant(arg) => Some(arg),)*
                    _ => None,
                }
            }

            /// This builtin with its [`Self::value_arg`] replaced by `arg`.
            pub fn with_value_arg(&self, arg: Expr) -> Option<Self> {
                match self {
                    $(Self::$variant(_) => Some(Self::$variant(Box::new(arg))),)*
                    _ => None,
                }
            }

            /// [`Self::value_arg`], for replacing in place.
            fn value_arg_mut(&mut self) -> Option<&mut Expr> {
                match self {
                    $(Self::$variant(arg) => Some(arg),)*
                    _ => None,
                }
            }
        }
    };
}

impl Builtin {
    /// Every argument jq binds once per value for this builtin, in jq's binding order: the
    /// outermost loop first, the one varying fastest last (#7474).
    ///
    /// jq runs `B(a; b)` as nested bindings, `b as $b | a as $a | B($a; $b)` for a C-coded
    /// builtin (its rightmost argument varies slowest) and `a as $a | b as $b | ...` for a
    /// jq-defined `def f($a; $b)`, so `B`'s first output comes from the first value of each
    /// argument and a consumer's stop ends every argument generator. The order is the one
    /// jq 1.7.1 prints for `B((a1, a2); (b1, b2))`, captured per builtin (`tests/jq_cli/i7474.rs`):
    /// `setpath`, `pow`, `atan2`, the two- and three-argument libm functions and the flags of
    /// `test`/`match`/`capture` nest rightmost-outermost; `scan`'s and `sub`/`gsub`'s nest
    /// leftmost-outermost. A closure argument is not listed: `sub`'s replacement runs once per
    /// match, and `split`/`splits`'s flags are read inside the array of matches, so
    /// `split("a"; ("", "i"))` is two outputs in jq, not four.
    pub fn value_args_mut(&mut self) -> Vec<&mut Expr> {
        if self.value_arg().is_some() {
            return self.value_arg_mut().into_iter().collect();
        }
        match self {
            // `format/1` and `halt_error/1` (#7558) are C-coded; `nth/1` is `def nth($n):
            // .[$n];`. `in(xs)` binds its input before `xs` runs, so the parser spells it out
            // when `xs` holds a `?//` (`parser::retry_collected_arg`).
            Self::FormatNamed(arg) | Self::Nth(arg) | Self::HaltErrorCode(arg) => {
                alloc::vec![&mut **arg]
            }
            Self::SetPath(path, value) => alloc::vec![&mut **value, &mut **path],
            Self::Pow(a, b) | Self::Atan2(a, b) | Self::Libm2(_, a, b) => {
                alloc::vec![&mut **b, &mut **a]
            }
            Self::Libm3(_, a, b, c) => alloc::vec![&mut **c, &mut **b, &mut **a],
            Self::TestFlags(re, flags)
            | Self::MatchFlags(re, flags)
            | Self::CaptureFlags(re, flags) => {
                alloc::vec![&mut **flags, &mut **re]
            }
            Self::ScanFlags(re, flags) => alloc::vec![&mut **re, &mut **flags],
            Self::SubFlags(re, _, flags) | Self::GsubFlags(re, _, flags) => {
                alloc::vec![&mut **re, &mut **flags]
            }
            Self::SplitRegex(re, _)
            | Self::SplitsFlags(re, _)
            | Self::Sub(re, _)
            | Self::Gsub(re, _) => {
                alloc::vec![&mut **re]
            }
            _ => Vec::new(),
        }
    }
}

value_arg_builtins!(
    Has,
    Ltrimstr,
    Rtrimstr,
    Startswith,
    Endswith,
    Split,
    Join,
    Contains,
    Inside,
    FlattenDepth,
    Test,
    Indices,
    Index,
    Rindex,
    GetPath,
    DelPaths,
    BSearch,
    Strftime,
    Strptime,
    Strflocaltime,
    Match,
    Capture,
    Scan,
    Splits,
);

/// Arithmetic operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArithOp {
    /// Addition: `+`
    Add,
    /// Subtraction: `-`
    Sub,
    /// Multiplication: `*`, or yq's merge operator with optional flag suffixes
    /// (`*+`, `*?`, `*n`, `*d`, `*c`, combinable, e.g. `*+d`).
    Mul(MergeFlags),
    /// Division: `/`
    Div,
    /// Modulo: `%`
    Mod,
}

impl ArithOp {
    /// Whether yq's result for a `null` left operand is a copy of the right operand's node:
    /// `null + x` and `null - x` are (`[.z + .n]` over `z: null` / `n: 5 # n` is `- 5 # n`), and
    /// every other operator's result is a copy of the left one (`[.z * .w]` is `- null # z`).
    /// The one definition of the rule, which the evaluator's arithmetic fanout and the traced
    /// presentation route of the YAML runner both ask (ADR-0030 P2, #5429).
    pub fn yq_null_left_copies_right(&self) -> bool {
        matches!(self, Self::Add | Self::Sub)
    }
}

/// yq merge-flag suffixes on the `*`/`*=` merge operator (e.g. `*+d`, `*=nd`).
/// Combinable and order-independent — each flag is an independent switch.
///
/// `clobber_tags` (`c`) is parsed and carried here but currently has no
/// observable effect: succinctly's YAML parser rejects custom tags outright,
/// so there is no tag data to clobber or preserve either way (issue #713).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MergeFlags {
    /// `+` — append arrays instead of merging/replacing by index.
    pub append_arrays: bool,
    /// `?` — only update fields/indices that already exist; never create new ones.
    pub only_existing: bool,
    /// `n` — only write fields/indices that don't already exist (or are `null`).
    pub only_new: bool,
    /// `d` — deep-merge arrays: treat them like objects, merging by index.
    pub deep_merge_arrays: bool,
    /// `c` — clobber custom tags (default preserves the left side's tag). No-op today.
    pub clobber_tags: bool,
}

/// Comparison operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareOp {
    /// Equal: `==`
    Eq,
    /// Not equal: `!=`
    Ne,
    /// Less than: `<`
    Lt,
    /// Less than or equal: `<=`
    Le,
    /// Greater than: `>`
    Gt,
    /// Greater than or equal: `>=`
    Ge,
}

/// Compound assignment operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    /// Addition assignment: `+=`
    Add,
    /// Subtraction assignment: `-=`
    Sub,
    /// Multiplication/merge assignment: `*=`, with optional yq flag suffixes
    /// after the `=` (`*=+`, `*=?`, `*=n`, `*=d`, `*=c`, combinable, e.g. `*=+d`).
    Mul(MergeFlags),
    /// Division assignment: `/=`
    Div,
    /// Modulo assignment: `%=`
    Mod,
}

/// An entry in an object construction expression.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectEntry {
    /// The key expression. Can be a literal string or a dynamic expression.
    pub key: ObjectKey,
    /// The value expression.
    pub value: Expr,
}

/// Object key in construction - either literal or dynamic.
#[derive(Debug, Clone, PartialEq)]
pub enum ObjectKey {
    /// Literal string key: `{foo: .bar}`
    Literal(String),
    /// Dynamic key from expression: `{(.name): .value}`
    Expr(Box<Expr>),
    /// yq mode only (#2783): an entry with no `:` at all, `{$a}` or `{.x, "k": 1}`.
    /// yq's `{...}` is `COLLECT_OBJECT` over a union of `key: value` pairs, so a
    /// lone expression is a legal entry that is not a pair -- it contributes its
    /// raw outputs to the union instead of a one-key map. The expression lives in
    /// [`ObjectEntry::value`] so every walker that visits values visits it.
    Bare,
}

/// The number an [`Expr::Index`]/[`Expr::Slice`] component is reported as by
/// `path()`, when it kept a spelling its own `i64` cannot render.
///
/// jq's rule for a numeric path component is that there is no rule: the
/// resolved key value is appended unchanged, so whatever spelling it still
/// carries is what comes back out (#1088). These are the two shapes a
/// *non-integer-spelled* key can be in by the time it reaches a component.
///
/// There is deliberately no `Int` arm. A plain integer renders identically
/// whether it goes out as `OwnedValue::Int` or as its own literal text, so
/// an integer key keeps folding to [`Expr::Index`] and nothing on the hot
/// navigation path changes shape.
///
/// The apparent "negative float indices collapse to integers" asymmetry
/// jq shows (`path(.[-1.0])` is `[-1]`, not `[-1.0]`) is *not* modelled
/// here, because it is not a rule about indices at all: jq's unary minus
/// destroys number-literal preservation, so `-1.0` in filter source is
/// already the computed double `-1` before any indexing happens — and jq
/// prints a whole double without a decimal point. A negative float that
/// arrives from *data* keeps its spelling in both
/// (`{"i":-1.00} | .i as $x | path(.a[$x])` is `["a",-1.00]`). The parser's
/// own negative-literal fold reproduces that by dropping to
/// [`Float`](Self::Float) whenever it negates.
#[derive(Debug, Clone, PartialEq)]
pub enum NumberKey {
    /// A computed float, with no source spelling left to preserve — the
    /// jq-compatible rendering of the `f64` is the component. Covers both
    /// a runtime `OwnedValue::Float` key and any literal the parser had to
    /// negate.
    Float(f64),
    /// A float-spelled literal that still carries its own source text,
    /// mirroring `OwnedValue::NumberLiteral`: `2.0`, `2.00`, `1e10`.
    ///
    /// The value is a bare `f64` rather than a [`NumberRepr`] because an
    /// `Int` repr cannot occur here by construction: an integer-spelled
    /// literal renders identically to its own `i64`, so it folds to
    /// [`Expr::Index`] and never reaches this type. Spelling that
    /// invariant into the field is what keeps [`Self::value`] total
    /// instead of carrying an arm nothing can reach.
    Literal(f64, Box<str>),
}

/// The spelling a *slice* bound is reported as in a resolved path component.
///
/// [`NumberKey`]'s superset, for the one place a bound can be something a
/// number key cannot represent at all. `Expr::Index`'s own key keeps using
/// `NumberKey` directly, so [`NumberKey::value`] stays total and
/// `index_component_value` keeps one definition of #1088's rule.
#[derive(Debug, Clone, PartialEq)]
pub enum SliceBoundKey {
    /// A resolved number that kept a spelling of its own (#1326).
    Number(NumberKey),
    /// A bound jq never parsed, because the target was `null` (#2853).
    ///
    /// jq's `INDEX` opcode answers `null` for a null target *without*
    /// looking at the slice descriptor's bounds, so a non-numeric bound
    /// resolves into the path verbatim and only the eventual write refuses
    /// it. The value goes into the `{"start":..,"end":..}` descriptor as it
    /// stands.
    ///
    /// **Invariant: the `i64` side of a `Raw` bound is always `None`.**
    /// There is no integer to navigate with -- the bound is not a number --
    /// and the component only ever exists over a `null` target, where every
    /// navigation answers `null` regardless of the bounds.
    ///
    /// `Box`ed to keep [`Expr`] at its pinned size (#1401): an inline
    /// `OwnedValue` would grow this enum past `Option<NumberKey>`'s 32
    /// bytes and every parsed program pays `size_of::<Expr>()`.
    Raw(Box<OwnedValue>),
    /// The whole slice descriptor an index key named, `.[{"start":s,..}]`
    /// (#3300), when it is not the canonical `{"start":s,"end":e}` pair.
    ///
    /// jq appends an index key to the path exactly as given, so `path(.[{
    /// "end":2,"start":1,"x":3}])` keeps the key order and the extra key, and
    /// over `null` a descriptor with a *missing* bound resolves too
    /// (`null | path(.[{"start":1}])` is `[{"start":1}]`) -- none of which
    /// two per-bound keys can spell. Carried in `start_key` only, with
    /// `end_key` `None`; the component renders as this object, and the
    /// `i64` sides navigate as usual.
    ///
    /// `Box`ed for [`Self::Raw`]'s reason: [`Expr`]'s pinned size (#1401).
    Verbatim(Box<OwnedValue>),
}

impl NumberKey {
    /// The `f64` this key denotes, spelling discarded.
    ///
    /// Used by the parser's negation fold, which is precisely the operation
    /// that discards the spelling — see this type's own doc comment.
    pub fn value(&self) -> f64 {
        match self {
            Self::Float(f) | Self::Literal(f, _) => *f,
        }
    }
}

/// Literal values that can appear in jq expressions.
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    /// null
    Null,
    /// true or false
    Bool(bool),
    /// A number literal written directly in filter source text, keeping its
    /// original spelling (e.g. `1.500`, `1e2`) the same way document-parsed
    /// numbers do via `OwnedValue::NumberLiteral` (#1035) -- jq always
    /// echoes a number literal's own source text back out rather than a
    /// freshly-formatted `f64`/`i64` rendering, and `parse`'s tokenizer
    /// already has that text on hand for free. `Int`/`Float` below remain
    /// for internally-synthesized literals (e.g. desugaring) that have no
    /// source text to preserve.
    ///
    /// The `NumberRepr` is the same value `parse`'s tokenizer already
    /// computed (via `parse_i64_or_f64`) to decide whether this spelling
    /// even qualifies for `NumberLiteral` in the first place (#1062) --
    /// carrying it through means `literal_to_owned`/`eval_single` (via
    /// `From<Literal> for OwnedValue`) clone a pre-parsed `Copy` value on
    /// every evaluation of this AST node instead of re-running
    /// `i64`/`f64::from_str`. `JqValue::from_literal` (`lazy.rs`)
    /// deliberately does *not* benefit -- see its own doc comment for why
    /// its laziness means reading `repr` here at all would be premature,
    /// same shape as `OwnedValue::NumberLiteral(NumberRepr, Box<str>)`
    /// already uses on the read side.
    NumberLiteral(NumberRepr, String),
    /// Integer number
    Int(i64),
    /// Floating-point number
    Float(f64),
    /// String literal
    String(SharableString),
}

impl Expr {
    /// Whether this key-rename target is the rename half the yq parser split off a comma target
    /// that mixes value branches with `(PATH | key)` branches (#8140): `(K1, K2, ...) | key`, whose
    /// first stage is a bare comma. The yq grammar cannot spell that (a pipe binds tighter than
    /// `,`, so a comma before `|` is either parenthesised or not part of the pipe at all), which is
    /// what tells it apart from a written `((.a, .b) | key)`.
    #[must_use]
    pub fn is_split_key_rename(&self) -> bool {
        matches!(self, Self::Pipe(stages) if matches!(stages.first(), Some(Self::Comma(_))))
    }

    /// Whether this key-rename target is an all-key comma rewritten by `yq_split_whole_program`
    /// (`((P1 | key), (P2 | key)) = LITERAL`, #8139 / #8140).
    #[must_use]
    pub fn is_pure_key_comma_rename(&self) -> bool {
        matches!(self, Self::Paren(inner) if inner.is_split_key_rename())
    }

    /// `PATH` of a metadata-write target spelled `(PATH | key)`: the mapping-key node of the member
    /// `PATH` names, which is where yq keeps the comments above and below an entry (#2796).
    /// `None` for any other target.
    #[must_use]
    pub fn key_node_prefix(&self) -> Option<Self> {
        let mut target = self;
        while let Self::Paren(inner) = target {
            target = inner;
        }
        match target {
            Self::As { expr, var, body } if var.starts_with("%key context ") => {
                let prefix = body.key_node_prefix()?;
                Some(Self::As {
                    expr: expr.clone(),
                    var: var.clone(),
                    body: Box::new(prefix),
                })
            }
            Self::Pipe(stages) => {
                let (last, prefix) = stages.split_last()?;
                if !matches!(last, Self::Builtin(Builtin::Key)) || prefix.is_empty() {
                    return None;
                }
                Some(match prefix {
                    [only] => only.clone(),
                    _ => Self::pipe(prefix.to_vec()),
                })
            }
            _ => None,
        }
    }
}

impl Expr {
    /// Whether this expression, parentheses peeled, is a `+` or `*` -- the operators whose result
    /// yq reads a bracketed key of without a parent to vivify it under (#4361).
    #[must_use]
    pub fn is_sum_or_merge(&self) -> bool {
        let mut node = self;
        while let Self::Paren(inner) = node {
            node = inner;
        }
        matches!(
            node,
            Self::Arithmetic {
                op: ArithOp::Add | ArithOp::Mul(_),
                ..
            }
        )
    }
}

impl Expr {
    /// Spell an arbitrary value in place as a passthrough snapshot with no
    /// bound node -- the one node that can hold a value no literal syntax
    /// spells (a `NumberLiteral` with its own text, a value above the
    /// reindex cap).
    pub fn tracked_value(value: OwnedValue) -> Self {
        Self::TrackedVar(Tracked::snapshot(value))
    }

    /// Whether this is a static slice path component.
    ///
    /// One definition for the callers that only need "is this a slice", so
    /// a boolean-only check doesn't hand-copy a pattern that the match arms
    /// needing `start`/`end` spell out themselves (CLAUDE.md: "duplicated
    /// predicates diverge silently", #106).
    pub(crate) fn is_slice(&self) -> bool {
        matches!(self, Self::Slice { .. })
    }

    /// Whether this expression is a pure identity (`.`, `(.)`, `. | .`, ...), with no
    /// value-replacing step (#8766).
    #[must_use]
    pub fn is_pure_identity(&self) -> bool {
        match self {
            Self::Identity => true,
            Self::Paren(inner) => inner.is_pure_identity(),
            Self::Pipe(stages) => !stages.is_empty() && stages.iter().all(Self::is_pure_identity),
            _ => false,
        }
    }

    /// Create an identity expression.
    pub fn identity() -> Self {
        Self::Identity
    }

    /// Create a field access expression.
    pub fn field(name: impl Into<String>) -> Self {
        Self::Field(name.into())
    }

    /// Create an index expression.
    pub fn index(i: i64) -> Self {
        Self::Index { idx: i, key: None }
    }

    /// Create an iterate expression.
    pub fn iterate() -> Self {
        Self::Iterate
    }

    /// For a bracket on a single string literal (`E["k"]`, `E[("k")]`), the indexed target `E` and
    /// the key: the form a yq `del()` argument keeps instead of folding it into `E.k` (#2126).
    /// Every analysis that treats `Field` as plain navigation must treat this the same way.
    #[must_use]
    pub fn literal_bracket_key(&self) -> Option<(&Self, &str)> {
        let Self::IndexExpr { target, key } = self else {
            return None;
        };
        let mut key = key.as_ref();
        while let Self::Paren(inner) = key {
            key = inner;
        }
        match key {
            Self::Literal(Literal::String(name)) => Some((target.as_ref(), name.as_str())),
            _ => None,
        }
    }

    /// For a bracket on an integer literal whose text is not its decimal value (`E[0x1]`, `E[01]`,
    /// `E[(-0)]`), the indexed target `E`, the value and the text (#7999). Only the yq parser
    /// keeps such a key unfolded: yq names a mapping's key by the text and a sequence's slot by
    /// the value, so this is static navigation whose step the node's kind decides. Every analysis
    /// that treats `Field` and `Index` as plain navigation must treat this the same way.
    #[must_use]
    pub fn spelled_int_bracket(&self) -> Option<(&Self, i64, &str)> {
        let Self::IndexExpr { target, key } = self else {
            return None;
        };
        let (idx, text) = Self::spelled_int_key(key)?;
        Some((target.as_ref(), idx, text))
    }

    /// The value and text of an integer literal written other than as its decimal value (`0x1`,
    /// `01`, `-0`), seen through parentheses: the key [`Self::spelled_int_bracket`] names.
    #[must_use]
    pub fn spelled_int_key(key: &Self) -> Option<(i64, &str)> {
        match key {
            Self::Paren(inner) => Self::spelled_int_key(inner),
            Self::Literal(Literal::NumberLiteral(NumberRepr::Int(i), text))
                if !crate::jq::eval::is_canonical_int_text(*i, text) =>
            {
                Some((*i, text.as_str()))
            }
            _ => None,
        }
    }

    /// Whether a yq mapping key names a *pattern*: real yq treats `*` and `?`
    /// in a traversal key as wildcards (`pkg/yqlib` `matchKey`, #3374).
    #[must_use]
    pub fn is_yq_key_pattern(name: &str) -> bool {
        name.bytes().any(|b| matches!(b, b'*' | b'?'))
    }

    /// The key generator behind a wildcard traversal `.["a*"]` (yq mode, #3374, #2800):
    /// every key of the input mapping whose text the pattern matches, in document order, as that
    /// text (so a typed key -- `1: y`, `True: t`, `~: n` -- is found through the ordinary string
    /// lookup, as in yq's `matchKey`), or the pattern itself as a literal key when none does (so
    /// a read answers `null` and a write creates the key, as in yq). A non-mapping input yields
    /// the pattern too, leaving the ordinary `cannot index` error to the index step. It is
    /// `. as $m | [[try KEYS catch (try ($m * {} | KEYS) catch empty)] | .[]
    ///   | (if type == "!!str" then .
    ///      elif isarray or isobject then ""
    ///      else tostring end)
    ///   | select(. == PAT)]
    /// | if length == 0 then PAT else .[] end`, where yq mode's `==` already applies the same
    /// glob to its right operand. `KEYS` yields nothing for a non-mapping (keeping `.*` on a
    /// sequence the `cannot index array with string "*"` error without filtering mapping keys
    /// through `has`, which cannot see past the first `<<` merge level, #9374); on a mapping it
    /// is `keys_unsorted[]`, or `.[] | key` on a mapping with a `<<` merge key, which the
    /// traversal looks through (#9278). Where that lists a boolean key, whose spelling `tostring`
    /// drops (#9307), `KEYS` is `to_entries[].key`, or on a merge map `.[] | key` with each
    /// boolean read off the end of its path instead. A pattern that no spelling of a boolean
    /// matches is listed the first way alone.
    #[must_use]
    pub fn yq_wildcard_keys(pattern: &str) -> Self {
        Self::yq_wildcard_keys_as(pattern, YQ_WILDCARD_MAP, &[])
    }

    /// [`Self::yq_wildcard_keys`] for a pattern written in brackets where yq can tell it from a
    /// field step: a bracket in a `del()` argument turns the `null` it indexes into the mapping
    /// the key implies, `.["a*"]` as `.["a"]` does and `.a*` does not (#9270, #2126).
    #[must_use]
    pub fn yq_bracket_wildcard_keys(pattern: &str) -> Self {
        Self::yq_wildcard_keys_as(pattern, YQ_BRACKET_WILDCARD_MAP, &[])
    }

    /// The key generator for a pattern in a bracket's list of keys, after the keys `earlier`.
    ///
    /// yq steps the keys of a list in order, and stepping into an absent key creates it, so a
    /// later pattern finds it as the mapping's last member (#7193): over `r: {x: 1}`,
    /// `.r["zz", "*"]` is `null`, `1`, `null`, and `.q["zz", "*"] = 9` writes `zz` and no key `*`.
    /// The names in `earlier` that decide what `pattern` matches are added to the keys it is
    /// matched against. A read in yq's read-only context, which creates nothing, needs no rule of
    /// its own: the added name is absent there, and an absent key answers nothing. `bracket` is
    /// whether the pattern is marked as [`Self::yq_bracket_wildcard_keys`] marks it.
    #[must_use]
    pub(crate) fn yq_wildcard_keys_after(earlier: &[&str], pattern: &str, bracket: bool) -> Self {
        let mut created: Vec<&str> = Vec::new();
        for &name in earlier.iter().rev() {
            // A name neither this pattern nor a pattern kept before it matches changes nothing.
            if super::glob::yq_match_key(name, pattern)
                || created
                    .iter()
                    .any(|later| super::glob::yq_match_key(name, later))
            {
                created.push(name);
            }
        }
        created.reverse();
        let map = if bracket {
            YQ_BRACKET_WILDCARD_MAP
        } else {
            YQ_WILDCARD_MAP
        };
        Self::yq_wildcard_keys_as(pattern, map, &created)
    }

    /// `[.[] | select(. == NAME)]`: the key texts of the input that `name` matches.
    fn yq_key_texts_matching(name: &str) -> Self {
        Self::Array(Box::new(Self::pipe(vec![
            Self::Iterate,
            Self::yq_select_key_text(name),
        ])))
    }

    /// `select(. == NAME)`, where yq mode's `==` applies a pattern in `name`.
    fn yq_select_key_text(name: &str) -> Self {
        Self::Builtin(Builtin::Select(Box::new(Self::Compare {
            op: CompareOp::Eq,
            left: Box::new(Self::Identity),
            right: Box::new(Self::Literal(Literal::String(name.into()))),
        })))
    }

    /// The key texts of the mapping in `map`, the input, as they are once each of `created` was
    /// stepped into: a name that matches none of them is added. A sequence has no keys and creates
    /// none, so the pattern itself is what fails to index it.
    ///
    /// This is a stage after the keys are listed, never an `if` around the listing: the listing
    /// reads `key`, and an `if` that holds such a read evaluates the listing's own stages ahead of
    /// the conditions that guard them, which raises over a `null` or a scalar.
    fn yq_add_created_key_texts(map: &str, created: &[&str]) -> Self {
        let stages = created.iter().map(|&name| Self::If {
            cond: Box::new(Self::Compare {
                op: CompareOp::Eq,
                left: Box::new(Self::pipe(vec![
                    Self::yq_key_texts_matching(name),
                    Self::Builtin(Builtin::Length),
                ])),
                right: Box::new(Self::Literal(Literal::Int(0))),
            }),
            then_branch: Box::new(Self::arithmetic(
                ArithOp::Add,
                Self::Identity,
                Self::Array(Box::new(Self::Literal(Literal::String(name.into())))),
            )),
            else_branch: Box::new(Self::Identity),
        });
        Self::If {
            cond: Box::new(Self::pipe(vec![
                Self::Var(map.into()),
                Self::Builtin(Builtin::IsArray),
            ])),
            then_branch: Box::new(Self::Identity),
            else_branch: Box::new(Self::pipe(stages.collect())),
        }
    }

    fn yq_wildcard_keys_as(pattern: &str, map: &str, created: &[&str]) -> Self {
        let pat = || Self::Literal(Literal::String(pattern.into()));
        let type_is = |tag: &str| Self::Compare {
            op: CompareOp::Eq,
            left: Box::new(Self::Builtin(Builtin::Type)),
            right: Box::new(Self::Literal(Literal::String(tag.into()))),
        };
        // `tostring` gives a boolean key as `true` however it is spelled, and yq matches the
        // spelling (#9307): where `listing` has one, the keys are read from `spelled`, which
        // keeps it. A pattern that no spelling of a boolean matches pays nothing for this.
        let may_match_bool = ["true", "True", "TRUE", "false", "False", "FALSE"]
            .iter()
            .any(|text| super::glob::yq_match_key(text, pattern));
        let by_spelling = |listing: Self, spelled: Self| {
            if !may_match_bool {
                listing
            } else {
                Self::If {
                    cond: Box::new(Self::Compare {
                        op: CompareOp::Eq,
                        left: Box::new(Self::pipe(vec![
                            Self::Array(Box::new(Self::pipe(vec![
                                listing.clone(),
                                Self::Builtin(Builtin::Select(Box::new(type_is("!!bool")))),
                            ]))),
                            Self::Builtin(Builtin::Length),
                        ])),
                        right: Box::new(Self::Literal(Literal::Int(0))),
                    }),
                    then_branch: Box::new(listing),
                    else_branch: Box::new(spelled),
                }
            }
        };
        // A mapping's keys as the traversal visits them: `keys` lists a `<<` merge key, where
        // `.[]` looks through it to the members it merges (#9278), and a member's path ends
        // with its key as spelled. Non-mappings yield nothing so an array's indices never match
        // a pattern without needing a `has` filter that drops keys two merges deep (#9374).
        let listed_keys = || {
            Self::If {
                cond: Box::new(Self::Builtin(Builtin::IsObject)),
                then_branch: Box::new(Self::If {
                    cond: Box::new(Self::Builtin(Builtin::Has(Box::new(Self::Literal(
                        Literal::String("<<".into()),
                    ))))),
                    then_branch: Box::new(by_spelling(
                        Self::pipe(vec![Self::Iterate, Self::Builtin(Builtin::Key)]),
                        // Only a boolean is read off the path: a path gives `0x10` as 16.
                        Self::pipe(vec![
                            Self::Iterate,
                            Self::If {
                                cond: Box::new(Self::pipe(vec![
                                    Self::Builtin(Builtin::Key),
                                    type_is("!!bool"),
                                ])),
                                then_branch: Box::new(Self::pipe(vec![
                                    Self::Builtin(Builtin::PathNoArg),
                                    Self::index_by(Self::Identity, Self::Literal(Literal::Int(-1))),
                                ])),
                                else_branch: Box::new(Self::Builtin(Builtin::Key)),
                            },
                        ]),
                    )),
                    else_branch: Box::new(by_spelling(
                        Self::pipe(vec![Self::Builtin(Builtin::KeysUnsorted), Self::Iterate]),
                        Self::pipe(vec![
                            Self::Builtin(Builtin::ToEntries),
                            Self::Iterate,
                            Self::Field("key".into()),
                        ]),
                    )),
                }),
                else_branch: Box::new(Self::Builtin(Builtin::Empty)),
            }
        };
        // `keys` refuses an alias node, as yq's does, where the traversal follows it (#9267):
        // there the keys are read from a merge with `{}`, which follows it too.
        let followed_keys = Self::Try {
            expr: Box::new(Self::pipe(vec![
                Self::arithmetic(
                    ArithOp::Mul(MergeFlags::default()),
                    Self::Var(map.into()),
                    Self::Object(Vec::new()),
                ),
                listed_keys(),
            ])),
            catch: Some(Box::new(Self::Builtin(Builtin::Empty))),
        };
        let keys = Self::Try {
            expr: Box::new(listed_keys()),
            catch: Some(Box::new(followed_keys)),
        };
        // The keys are collected before they are filtered: a `select` straight after the
        // `try` reads a merge map as an owned value, whose members are in another order.
        let mut texts = vec![
            Self::Array(Box::new(keys)),
            Self::Iterate,
            // yq matches a key by its text, so one that reads as null, a boolean or a
            // number is matched as it is spelled (#9307). A list or mapping key, which `keys`
            // gives as itself (ADR-0034), has the text `""`, as its node's value is empty
            // (#6547).
            Self::If {
                cond: Box::new(type_is("!!str")),
                then_branch: Box::new(Self::Identity),
                else_branch: Box::new(Self::If {
                    cond: Box::new(Self::Or(
                        Box::new(Self::Builtin(Builtin::IsArray)),
                        Box::new(Self::Builtin(Builtin::IsObject)),
                    )),
                    then_branch: Box::new(Self::Literal(Literal::String("".into()))),
                    else_branch: Box::new(Self::Builtin(Builtin::ToString)),
                }),
            },
        ];
        let mut stages = if created.is_empty() {
            texts.push(Self::yq_select_key_text(pattern));
            vec![Self::Array(Box::new(Self::pipe(texts)))]
        } else {
            vec![
                Self::Array(Box::new(Self::pipe(texts))),
                Self::yq_add_created_key_texts(map, created),
                Self::yq_key_texts_matching(pattern),
            ]
        };
        let none_matched = Self::Compare {
            op: CompareOp::Eq,
            left: Box::new(Self::Builtin(Builtin::Length)),
            right: Box::new(Self::Literal(Literal::Int(0))),
        };
        stages.push(Self::If {
            cond: Box::new(none_matched),
            then_branch: Box::new(pat()),
            else_branch: Box::new(Self::Iterate),
        });
        Self::As {
            expr: Box::new(Self::Identity),
            var: map.into(),
            body: Box::new(Self::pipe(stages)),
        }
    }

    /// Whether this expression is the synthetic key built by [`Self::yq_wildcard_keys`] for a yq
    /// wildcard field step (`.x*`, `.*`), or a bracket's list of keys with one in it (#9270).
    #[must_use]
    pub fn is_yq_wildcard_key(&self) -> bool {
        match self {
            Self::As { var, .. } => var == YQ_WILDCARD_MAP || var == YQ_BRACKET_WILDCARD_MAP,
            Self::Comma(parts) => {
                parts.iter().any(Self::is_yq_wildcard_key)
                    && parts
                        .iter()
                        .all(|part| matches!(part, Self::Literal(_)) || part.is_yq_wildcard_key())
            }
            _ => false,
        }
    }

    /// Whether this key holds a pattern written in brackets ([`Self::yq_bracket_wildcard_keys`]),
    /// alone or in a list of keys (#9270).
    #[must_use]
    pub fn is_yq_bracket_wildcard_key(&self) -> bool {
        match self {
            Self::As { var, .. } => var == YQ_BRACKET_WILDCARD_MAP,
            Self::Comma(parts) => {
                self.is_yq_wildcard_key() && parts.iter().any(Self::is_yq_bracket_wildcard_key)
            }
            _ => false,
        }
    }

    /// The glob pattern held by a single [`Self::yq_wildcard_keys`] /
    /// [`Self::yq_bracket_wildcard_keys`] node (`None` for a comma list or other expr, #9458).
    #[must_use]
    pub(crate) fn yq_wildcard_pattern(&self) -> Option<&str> {
        if let Self::As { var, body, .. } = self {
            if let (true, Self::Pipe(stages)) = (
                var == YQ_WILDCARD_MAP || var == YQ_BRACKET_WILDCARD_MAP,
                body.as_ref(),
            ) {
                if let Some(Self::If { then_branch, .. }) = stages.last() {
                    if let Self::Literal(Literal::String(p)) = then_branch.as_ref() {
                        return Some(p.as_str());
                    }
                }
            }
        }
        None
    }

    /// Create a computed-key index expression: `target[key]`.
    pub fn index_by(target: Self, key: Self) -> Self {
        Self::IndexExpr {
            target: Box::new(target),
            key: Box::new(key),
        }
    }

    /// Create a slice expression.
    pub fn slice(start: Option<i64>, end: Option<i64>) -> Self {
        Self::Slice {
            start,
            end,
            start_key: None,
            end_key: None,
        }
    }

    /// Create a computed-bounds slice expression: `target[start:end]`.
    pub fn slice_by(target: Self, start: Option<Self>, end: Option<Self>) -> Self {
        Self::SliceExpr {
            target: Box::new(target),
            start: start.map(Box::new),
            end: end.map(Box::new),
        }
    }

    /// Whether this is a slice whose bounds read its own input: the stage the yq parser makes of
    /// `E[S:T]` (#8438), `.[S:T]` with an identity target, optional or not.
    pub fn is_yq_bound_slice_stage(&self) -> bool {
        let mut stage = self;
        while let Self::Optional(inner) = stage {
            stage = inner;
        }
        matches!(stage, Self::SliceExpr { target, .. } if matches!(**target, Self::Identity))
    }

    /// Make this expression optional.
    pub fn optional(self) -> Self {
        Self::Optional(Box::new(self))
    }

    /// A yq bracket written right after a collection, a variable or a parenthesised term, with no
    /// `.` before it (`[1][0]`, `$v[0]`, `([1, 2])[1]`), as the yq parser marks it (#8053): the
    /// bracket alone in a pipe of one stage, which no program text builds ([`Self::pipe`] never
    /// makes one) and which evaluates as the bracket does.
    ///
    /// yq's lexer reads such a bracket as `TRAVERSE_ARRAY` on the term, whose keys are evaluated
    /// over the term's own context, not as `| .[0]`. Over an empty context that is the term's
    /// answer there with no keys, which yq splats: `select(false) | [1][0]` is nothing in yq (`[]`
    /// splat) and `select(false) | {"a": 1, "b": 2}["a"]` is `1`, `2`, where `[1] | .[0]` is
    /// `null`. Only the empty-stage rule asks for the mark ([`Self::yq_dotless_bracket`]).
    pub(crate) fn yq_dotless_bracket_of(bracket: Self) -> Self {
        Self::Pipe(vec![bracket].into())
    }

    /// The bracket of a stage [`Self::yq_dotless_bracket_of`] marked, or `None` for any other stage.
    pub(crate) fn yq_dotless_bracket(&self) -> Option<&Self> {
        fn is_bracket(expr: &Expr) -> bool {
            match expr {
                Expr::Optional(inner) => is_bracket(inner),
                other => matches!(
                    other,
                    Expr::Index { .. } | Expr::Field(_) | Expr::Slice { .. }
                ),
            }
        }
        match self {
            Self::Pipe(stages) if stages.len() == 1 && is_bracket(&stages[0]) => stages.first(),
            _ => None,
        }
    }

    /// A yq dotless computed-key bracket (`$v[$i]`, `{"a": 1}[$k]`, `($y.b)[.x]`), as the yq
    /// parser marks it (#8933): the `IndexExpr` (or `Optional(IndexExpr)`) alone in a 1-stage
    /// `Pipe`, keeping it distinct from a dotted or post-field `IndexExpr` (`$v.[$i]`, `$v.b[$i]`).
    pub(crate) fn yq_dotless_index_expr_of(index_expr: Self) -> Self {
        Self::Pipe(vec![index_expr].into())
    }

    /// The `IndexExpr` (or `Optional(IndexExpr)`) of a stage [`Self::yq_dotless_index_expr_of`]
    /// marked, or `None` for any other stage (#8933).
    pub(crate) fn yq_dotless_index_expr(&self) -> Option<&Self> {
        fn is_index_expr(expr: &Expr) -> bool {
            match expr {
                Expr::Optional(inner) => is_index_expr(inner),
                other => matches!(other, Expr::IndexExpr { .. }),
            }
        }
        match self {
            Self::Pipe(stages) if stages.len() == 1 && is_index_expr(&stages[0]) => stages.first(),
            _ => None,
        }
    }

    /// Whether `self` is a 1-stage `Pipe` dotless-bracket sentinel ([`Self::yq_dotless_bracket`] or
    /// [`Self::yq_dotless_index_expr`], #8053, #8933).
    pub(crate) fn is_yq_dotless_sentinel(&self) -> bool {
        self.yq_dotless_bracket().is_some() || self.yq_dotless_index_expr().is_some()
    }

    /// The `[., [READ], ...]` wrapper tuple `bind_ireduce_node_reads` appends to a fold's source
    /// (#6088), with its leading `.` wrapped in a 1-stage `Pipe` no program text builds
    /// ([`Self::pipe`] collapses 1-stage pipes).
    ///
    /// Marking the tuple lets yq's empty-stage rule recognize it even after a pipe's rest is cloned
    /// into a fresh `Expr::Pipe` (e.g. `RestPipe::run_owned`, `owned_select_door`) so the wrapper
    /// never re-emits `[]` over an empty stage (#9391, #9419).
    pub(crate) fn yq_ireduce_node_read_tuple_of(mut items: Vec<Self>) -> Self {
        debug_assert!(matches!(items.first(), Some(Self::Identity)));
        if let Some(first) = items.first_mut() {
            *first = Self::Pipe(vec![Self::Identity].into());
        }
        Self::Array(Box::new(Self::comma(items)))
    }

    /// Whether `self` is a wrapper tuple built by [`Self::yq_ireduce_node_read_tuple_of`] (#9419).
    pub(crate) fn is_yq_ireduce_node_read_tuple(&self) -> bool {
        matches!(
            self,
            Self::Array(inner)
                if matches!(
                    inner.as_ref(),
                    Self::Comma(items)
                        if matches!(
                            items.first(),
                            Some(Self::Pipe(stages))
                                if matches!(stages.as_slice(), [Self::Identity])
                        )
                )
        )
    }

    /// Chain multiple expressions together.
    pub fn pipe(exprs: Vec<Self>) -> Self {
        if exprs.len() == 1 {
            exprs.into_iter().next().unwrap()
        } else {
            Self::Pipe(exprs.into())
        }
    }

    /// Create a comma expression (multiple outputs).
    pub fn comma(exprs: Vec<Self>) -> Self {
        if exprs.len() == 1 {
            exprs.into_iter().next().unwrap()
        } else {
            Self::Comma(exprs)
        }
    }

    /// Create an array construction expression.
    pub fn array(inner: Self) -> Self {
        Self::Array(Box::new(inner))
    }

    /// Create an object construction expression.
    pub fn object(entries: Vec<ObjectEntry>) -> Self {
        Self::Object(entries)
    }

    /// Create a literal expression.
    pub fn literal(lit: Literal) -> Self {
        Self::Literal(lit)
    }

    /// Create a recursive descent expression.
    pub fn recursive_descent() -> Self {
        Self::RecursiveDescent
    }

    /// Create a parenthesized expression.
    pub fn paren(inner: Self) -> Self {
        Self::Paren(Box::new(inner))
    }

    /// Create an arithmetic expression.
    pub fn arithmetic(op: ArithOp, left: Self, right: Self) -> Self {
        Self::Arithmetic {
            op,
            left: Box::new(left),
            right: Box::new(right),
            settle: ArithSettleMemo::default(),
        }
    }

    /// Create a comparison expression.
    pub fn compare(op: CompareOp, left: Self, right: Self) -> Self {
        Self::Compare {
            op,
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    /// Create an AND expression.
    pub fn and(left: Self, right: Self) -> Self {
        Self::And(Box::new(left), Box::new(right))
    }

    /// Create an OR expression.
    pub fn or(left: Self, right: Self) -> Self {
        Self::Or(Box::new(left), Box::new(right))
    }

    /// Create a NOT expression.
    pub fn not() -> Self {
        Self::Not
    }

    /// Create an alternative expression.
    pub fn alternative(left: Self, right: Self) -> Self {
        Self::Alternative(Box::new(left), Box::new(right))
    }

    /// Create an if-then-else expression.
    pub fn if_then_else(cond: Self, then_branch: Self, else_branch: Self) -> Self {
        Self::If {
            cond: Box::new(cond),
            then_branch: Box::new(then_branch),
            else_branch: Box::new(else_branch),
        }
    }

    /// Create a try expression.
    pub fn try_expr(expr: Self, catch: Option<Self>) -> Self {
        Self::Try {
            expr: Box::new(expr),
            catch: catch.map(Box::new),
        }
    }

    /// Create an error expression.
    pub fn error(msg: Option<Self>) -> Self {
        Self::Error(msg.map(Box::new))
    }

    /// Create a builtin function expression.
    pub fn builtin(b: Builtin) -> Self {
        Self::Builtin(b)
    }

    /// Returns true if this is the identity expression.
    pub fn is_identity(&self) -> bool {
        matches!(self, Self::Identity)
    }
}

impl ObjectEntry {
    /// Create a new object entry with a literal key.
    pub fn new(key: impl Into<String>, value: Expr) -> Self {
        Self {
            key: ObjectKey::Literal(key.into()),
            value,
        }
    }

    /// Create a new object entry with a dynamic key.
    pub fn dynamic(key_expr: Expr, value: Expr) -> Self {
        Self {
            key: ObjectKey::Expr(Box::new(key_expr)),
            value,
        }
    }
}

impl Literal {
    /// Create a null literal.
    pub fn null() -> Self {
        Self::Null
    }

    /// Create a boolean literal.
    pub fn bool(b: bool) -> Self {
        Self::Bool(b)
    }

    /// Create an integer literal.
    pub fn int(n: i64) -> Self {
        Self::Int(n)
    }

    /// Create a float literal.
    pub fn float(f: f64) -> Self {
        Self::Float(f)
    }

    /// Create a string literal.
    pub fn string(s: impl Into<SharableString>) -> Self {
        Self::String(s.into())
    }

    /// Create a source-text-preserving number literal (#1062), parsing
    /// `text` once here rather than leaving every call site to compute its
    /// own `NumberRepr`. Panics if `text` isn't RFC-8259-valid number
    /// syntax -- every real caller (the parser, `From<OwnedValue>`-style
    /// splices) already knows `text` parses, from having produced or
    /// validated it itself; this constructor exists for the many call
    /// sites (mostly tests) that only ever pass a literal they already
    /// know is valid.
    ///
    /// Gated on `is_valid_number`, not just `parse_i64_or_f64`: Rust's own
    /// `f64::from_str` accepts spellings like `"nan"`/`"inf"`/`"infinity"`
    /// that aren't valid JSON/jq number syntax at all -- without this
    /// check, this constructor would silently succeed on those instead of
    /// panicking as documented, unlike the real parser (which gates on the
    /// identical check before ever reaching `Literal::NumberLiteral`).
    #[track_caller]
    pub fn number_literal(text: impl Into<String>) -> Self {
        let text = text.into();
        // A direct `panic!` (not inside a closure) so `#[track_caller]`
        // actually blames the caller, not this function's own line --
        // `.unwrap_or_else(|| panic!(...))` would defeat it.
        if !crate::json::validate::is_valid_number(text.as_bytes()) {
            panic!("Literal::number_literal: {text:?} is not a valid number spelling");
        }
        // `is_valid_number` guarantees `parse_i64_or_f64` succeeds --
        // RFC-8259 number syntax always parses as `f64` at worst (extreme
        // magnitudes just become +/-infinity, never a parse failure).
        let repr = super::value::parse_i64_or_f64(&text)
            .expect("is_valid_number guarantees parse_i64_or_f64 succeeds");
        Self::NumberLiteral(repr, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_expr_constructors() {
        assert_eq!(Expr::identity(), Expr::Identity);
        assert_eq!(Expr::field("foo"), Expr::Field("foo".into()));
        assert_eq!(Expr::index(0), Expr::Index { idx: 0, key: None });
        assert_eq!(Expr::iterate(), Expr::Iterate);
        assert_eq!(
            Expr::slice(Some(1), Some(3)),
            Expr::Slice {
                start: Some(1),
                end: Some(3),
                start_key: None,
                end_key: None,
            }
        );
    }

    /// #1827/#1401: pins that a float-spelled component is classified
    /// exactly as its plain counterpart by every shared predicate, and that
    /// the preserved spelling is the *only* thing that differs.
    ///
    /// Before #1401 this pinned two *pairs* of variants
    /// (`Index`/`IndexNumber`, `Slice`/`SliceNumber`) against each other,
    /// because a site could handle one member and forget the sibling — the
    /// `delete_expr_array_paths` bug #1827 exists to catch. Folding the
    /// keys onto the surviving variants made that unrepresentable, so what
    /// is left to pin is the classification itself. The end-to-end
    /// behavioural equivalence of the two spellings across the dispatch
    /// sites lives in `tests/jq_index_number_invariant_tests.rs`.
    #[test]
    fn test_float_spelled_components_classify_as_plain_ones_1827() {
        let index = Expr::Index { idx: 1, key: None };
        let index_number = Expr::Index {
            idx: 1,
            key: Some(NumberKey::Literal(1.0, "1.0".into())),
        };
        assert!(!index.is_slice());
        assert!(!index_number.is_slice());
        assert!(matches!(index, Expr::Index { idx: 1, key: None }));
        assert!(matches!(
            &index_number,
            Expr::Index { idx: 1, key: Some(k) } if k.value() == 1.0
        ));

        let slice = Expr::Slice {
            start: Some(1),
            end: Some(3),
            start_key: None,
            end_key: None,
        };
        let slice_number = Expr::Slice {
            start: Some(1),
            end: Some(3),
            start_key: Some(SliceBoundKey::Number(NumberKey::Literal(1.0, "1.0".into()))),
            end_key: None,
        };
        assert!(slice.is_slice());
        assert!(slice_number.is_slice());
        // A bound only ever carries its *own* key: the plain `end` bound
        // stays `None` rather than getting a synthesized spelling.
        assert!(matches!(
            &slice_number,
            Expr::Slice { start_key: Some(SliceBoundKey::Number(k)), end_key: None, .. }
                if k.value() == 1.0
        ));
    }

    /// #1401: pins `Expr`'s footprint, so the next variant that grows it
    /// has to say so in a diff rather than land unmeasured.
    ///
    /// #1088 and #1326 each added a variant that widened this enum, and the
    /// cost only surfaced when #1401 went looking for it afterwards.
    /// `Expr` is stored by value throughout (`Vec<Self>` in `Pipe`/`Comma`/
    /// `FuncCall` args) and deep-cloned per binding by `substitute_var`, so
    /// the width is paid by programs that never use the widening variant.
    ///
    /// 96 bytes is currently held jointly by `Slice` (16 + 16 + 32 + 32)
    /// and `FuncDef` (24 + 24 + 8 + 8 + 24, since #2094's `bound` cache) —
    /// so shrinking either one alone does not move this number. Re-measure
    /// with `cargo +nightly rustc --features cli --lib -- -Zprint-type-sizes`
    /// before changing it. Same 64-bit gate as `EvalError`'s own pin
    /// (`src/jq/error.rs`), for the same reason.
    /// #3287: a `SharedArg`'s remembered answers are derived state, like
    /// `BoundBody`'s cache -- they take no part in equality or `Debug`, so a
    /// node reads the same whether or not it has been evaluated.
    #[test]
    fn shared_arg_equality_and_debug_ignore_remembered_answers_3287() {
        let fresh = SharedArg::new(Expr::Identity);
        let classified = SharedArg::new(Expr::Identity);
        assert!(classified.eager_or_init(|_| true));
        assert!(!classified.needs_path_context_or_init(|_| false));
        assert!(classified.retrying_bind_or_init(|_| true));
        assert_eq!(fresh, classified);
        assert_eq!(format!("{fresh:?}"), format!("{classified:?}"));
        assert_eq!(format!("{fresh:?}"), format!("{:?}", Expr::Identity));
        assert_ne!(fresh, SharedArg::new(Expr::Literal(Literal::Null)));
    }

    /// #3410: the `?//` memo answers from its first classification until the
    /// argument is rewritten, and a rewrite (`expr_mut`) forgets it -- a
    /// stale `false` would send a body that now holds a `?//` down the eager,
    /// non-retrying collector.
    #[test]
    fn shared_arg_retrying_bind_memo_is_reset_by_expr_mut_3410() {
        let mut arg = SharedArg::new(Expr::Identity);
        assert!(!arg.retrying_bind_or_init(|_| false));
        assert!(!arg.retrying_bind_or_init(|_| unreachable!("answered from the memo")));
        *arg.expr_mut() = Expr::Literal(Literal::Null);
        assert!(arg.retrying_bind_or_init(|_| true));
    }

    /// #3455: a `FuncDefData`'s remembered answer is derived state -- it
    /// takes no part in equality or `Debug` (which marks it with a trailing
    /// `..` instead of printing it), it answers from its first
    /// classification, and a clone forgets it, so a body rewritten after the
    /// copy is never read through the original's answer.
    #[test]
    fn func_def_data_memo_is_derived_state_3455() {
        let fresh = FuncDefData::new("f".into(), Vec::new(), Expr::Identity);
        let asked = FuncDefData::new("f".into(), Vec::new(), Expr::Identity);
        assert!(asked.needs_path_context_or_init(|_| true));
        assert!(asked.needs_path_context_or_init(|_| unreachable!("answered from the memo")));
        assert_eq!(fresh, asked);
        assert_eq!(format!("{fresh:?}"), format!("{asked:?}"));
        assert_eq!(
            format!("{asked:?}"),
            r#"FuncDefData { name: "f", params: [], body: Identity, .. }"#
        );

        let copy = asked.clone();
        assert!(!copy.needs_path_context_or_init(|_| false));
        assert!(asked.needs_path_context_or_init(|_| unreachable!("the original kept its own")));
    }

    /// #3886: `PipeStages`' remembered answer is derived state -- equality and
    /// `Debug` ignore it, a clone starts empty, and a mutable borrow of the
    /// stages forgets it, since a rewrite may change the answer.
    #[test]
    fn pipe_stages_memo_is_derived_state_3886() {
        let stages = || vec![Expr::field("a"), Expr::Identity];
        let fresh = Expr::Pipe(stages().into());
        let asked = Expr::Pipe(stages().into());
        let Expr::Pipe(asked_stages) = &asked else {
            unreachable!(); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: reports a failed test invariant (#3673)"
        };
        assert!(asked_stages.needs_path_context_or_init(|_| true));
        assert!(asked_stages.needs_path_context_or_init(|_| unreachable!("answered from the memo")));
        assert_eq!(fresh, asked);
        assert_eq!(format!("{fresh:?}"), format!("{asked:?}"));
        assert_eq!(format!("{asked:?}"), r#"Pipe([Field("a"), Identity])"#);

        let copy = asked_stages.clone();
        assert!(!copy.needs_path_context_or_init(|_| false));
        assert!(
            asked_stages.needs_path_context_or_init(|_| unreachable!("the original kept its own"))
        );

        let mut rewritten = asked.clone();
        let Expr::Pipe(rewritten_stages) = &mut rewritten else {
            unreachable!(); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: reports a failed test invariant (#3673)"
        };
        assert!(rewritten_stages.needs_path_context_or_init(|_| true));
        assert!(rewritten_stages.effect_before_last_or_init(|_| true));
        rewritten_stages.make_mut().push(Expr::Identity);
        assert!(
            !rewritten_stages.needs_path_context_or_init(|_| false),
            "a rewrite forgets"
        );
        assert!(
            !rewritten_stages.effect_before_last_or_init(|_| false),
            "a rewrite forgets the effect answer too (#4293)"
        );
        assert_eq!(rewritten_stages.clone().into_vec().len(), 3);
        let mut iterated = asked_stages.clone();
        assert!(iterated.needs_path_context_or_init(|_| true));
        for stage in &mut iterated {
            *stage = Expr::Identity;
        }
        assert!(
            !iterated.needs_path_context_or_init(|_| false),
            "a rewrite by iteration forgets"
        );
    }

    /// #5488: a copy of some of a pipe's stages inherits every `false` the pipe has settled, so the
    /// tails of one pipe do not each re-walk their stages for each question (quadratic in its
    /// length, as the copies are). A `true` is not inherited: the stage that holds it may not be
    /// among the copy's.
    #[test]
    fn a_tail_copy_inherits_the_negative_memos_5488() {
        let stages = || PipeStages::from(vec![Expr::Identity; 6]);
        let settle = |pipe: &PipeStages, answer: bool| {
            assert_eq!(pipe.needs_path_context_or_init(|_| answer), answer);
            assert_eq!(pipe.effect_before_last_or_init(|_| answer), answer);
            assert_eq!(pipe.holds_tracked_var_or_init(|_| answer), answer);
            assert_eq!(pipe.holds_resolver_node_or_init(|_| answer), answer);
            assert_eq!(pipe.holds_bind_or_init(|_| answer), answer);
            assert_eq!(pipe.holds_var_or_init(|_| answer), answer);
        };
        let owner = stages();
        settle(&owner, false);
        let copy = owner.tail_copy(2, <[Expr]>::len, |_| 0);
        assert_eq!(copy.len(), 4);
        // Every question is answered from the owner's `false`: a walk here would panic.
        assert!(!copy.needs_path_context_or_init(|_| unreachable!("inherited")));
        assert!(!copy.effect_before_last_or_init(|_| unreachable!("inherited")));
        assert!(!copy.holds_tracked_var_or_init(|_| unreachable!("inherited")));
        assert!(!copy.holds_resolver_node_or_init(|_| unreachable!("inherited")));
        assert!(!copy.holds_bind_or_init(|_| unreachable!("inherited")));
        assert!(!copy.holds_var_or_init(|_| unreachable!("inherited")));

        // A `true` is the owner's alone, and an unanswered question is not guessed.
        let owner = stages();
        settle(&owner, true);
        let copy = owner.tail_copy(2, <[Expr]>::len, |_| 0);
        assert!(
            !copy.needs_path_context_or_init(|_| false),
            "the copy asks for itself"
        );
        assert!(
            !copy.holds_var_or_init(|_| false),
            "the copy asks for itself"
        );
        let unanswered = stages().tail_copy(1, <[Expr]>::len, |_| 0);
        assert!(
            unanswered.holds_bind_or_init(|_| true),
            "nothing to inherit"
        );

        // A kept copy (the second ask for a tail) inherits them too.
        let owner = stages();
        settle(&owner, false);
        assert!(
            owner.kept_tail(1, |_| true).is_none(),
            "the first ask keeps nothing"
        );
        let kept = owner
            .kept_tail(1, |_| true)
            .expect("kept on the second ask");
        let Expr::Pipe(kept_stages) = kept.expr() else {
            unreachable!(); // patchcov: coverage tolerate-line reason="unreachable in a passing suite: a kept tail is a pipe (#5404)"
        };
        assert!(!kept_stages.holds_bind_or_init(|_| unreachable!("inherited")));
        assert!(!kept_stages.needs_path_context_or_init(|_| unreachable!("inherited")));

        // Mutating a copy forgets what it inherited, as it does for any pipe.
        let owner = stages();
        settle(&owner, false);
        let mut mutated = owner.tail_copy(2, <[Expr]>::len, |_| 0);
        assert!(!mutated.holds_bind_or_init(|_| unreachable!("inherited")));
        mutated.make_mut().push(Expr::Identity);
        assert!(mutated.holds_bind_or_init(|_| true), "a rewrite forgets");
    }

    /// An integer literal stage, for the #5488 view tests.
    fn lit_5488(n: i64) -> Expr {
        Expr::Literal(Literal::Int(n))
    }

    /// #5488: a tail of a pipe that owns its `Vec` (a pipe of the program, one
    /// a substitution rebuilt) is a copy, made shareable, without asking
    /// whether a stage holds evaluation state; a tail of that copy, when no
    /// stage holds state, is a view of its storage, and a view of a view shares
    /// it too. One of a pipe that holds state is a copy (#3148). The state
    /// question is asked of a shareable pipe once, and a view inherits its
    /// `false`, as it does every other.
    #[test]
    fn a_tail_of_a_stateless_copy_is_a_view_of_its_stages_5488() {
        let numbered = |n: i64| PipeStages::from((0..n).map(lit_5488).collect::<Vec<_>>());
        let program = numbered(7);
        let not_asked = |_: &[Expr]| -> usize {
            unreachable!("an owned `Vec` is copied without asking") // patchcov: coverage tolerate-line reason="unreachable in a passing suite: the closure fails the test if it is asked"
        };
        let owner = program.tail_copy(1, not_asked, |_| 0);
        assert!(
            !core::ptr::eq(&raw const owner[0], &raw const program[1]),
            "a copy of its own"
        );
        assert_eq!(owner.as_slice(), &program[1..]);
        assert!(!owner.holds_bind_or_init(|_| false));

        let view = owner.tail_copy(2, |_| 0, |_| 0);
        assert!(view.shares_storage_with(&owner), "a view, not a copy");
        assert_eq!(view.as_slice(), &owner[2..]);
        assert!(
            core::ptr::eq(&raw const view[0], &raw const owner[2]),
            "the owner's own stages"
        );
        assert_eq!(view.state_end_or_init(|_| unreachable!("inherited")), 0);
        assert!(!view.holds_bind_or_init(|_| unreachable!("inherited")));
        assert!(
            owner.state_end_or_init(|_| unreachable!("asked once")) == 0,
            "the owner remembers its answer"
        );

        // A view of a view starts where the outer one does, in the same storage.
        let inner = view.tail_copy(3, |_| unreachable!("inherited"), |_| 0);
        assert!(inner.shares_storage_with(&owner));
        assert_eq!(inner.as_slice(), &owner[5..]);
        assert_eq!(format!("{inner:?}"), format!("{:?}", &owner[5..]));
        assert_eq!(inner, PipeStages::from(owner[5..].to_vec()));

        // A pipe that holds state is copied, and copied again on every ask.
        let stateful = numbered(7).tail_copy(1, |_| unreachable!("not asked"), |_| 0);
        let copy = stateful.tail_copy(2, <[Expr]>::len, |_| 0);
        assert!(!copy.shares_storage_with(&stateful), "a copy of its own");
        assert_eq!(copy.as_slice(), &stateful[2..]);
        let again = stateful.tail_copy(1, |_| unreachable!("asked once"), |_| 0);
        assert!(!again.shares_storage_with(&stateful));

        // A tail starting past the last stateful stage is a view. One starting
        // before it is a copy that knows its own answer, and whose tails past
        // that stage are views in turn.
        let early = numbered(8).tail_copy(1, |_| unreachable!("not asked"), |_| 0);
        let past = early.tail_copy(2, |_| 2, |_| 0);
        assert!(past.shares_storage_with(&early), "past the state: a view");
        assert_eq!(past.state_end_or_init(|_| unreachable!("inherited")), 0);
        let before = early.tail_copy(1, |_| unreachable!("asked once"), |_| 0);
        assert!(!before.shares_storage_with(&early), "before it: a copy");
        assert_eq!(before.state_end_or_init(|_| unreachable!("inherited")), 1);
        let after = before.tail_copy(1, |_| unreachable!("inherited"), |_| 0);
        assert!(after.shares_storage_with(&before), "and past it: a view");

        // A copy whose state ends too late for any view stays a `Vec`, and a
        // tail of it is copied knowing its answer: no stage is walked again.
        let late = numbered(8).tail_copy(1, |_| unreachable!("not asked"), |_| 0);
        let copy = late.tail_copy(1, <[Expr]>::len, |_| 0);
        assert_eq!(copy.state_end_or_init(|_| unreachable!("inherited")), 6);
        let again = copy.tail_copy(1, |_| unreachable!("inherited"), |_| 0);
        assert!(!again.shares_storage_with(&copy));
        assert_eq!(again.state_end_or_init(|_| unreachable!("inherited")), 5);
        let not_shared = again.tail_copy(4, |_| unreachable!("a `Vec`, not asked"), |_| 0);
        assert_eq!(not_shared.as_slice(), &again[4..]);

        // So does a copy of fewer than three stages: its one tail is a lone stage.
        let short = numbered(3).tail_copy(1, not_asked, |_| 0);
        let lone = short.tail_copy(1, |_| unreachable!("a `Vec`, not asked"), |_| 0);
        assert_eq!(lone.as_slice(), &short[1..]);

        // A clone of a view is a deep copy, never another view (#3148).
        let cloned = view.clone();
        assert!(!cloned.shares_storage_with(&owner));
        assert_eq!(cloned, view);
    }

    /// #5488: editing a view gives it a `Vec` of its own and leaves the pipe it
    /// views alone, and so does editing a view that holds its storage alone,
    /// which drops the stages before its start. `into_vec` returns the view's
    /// stages only.
    #[test]
    fn editing_a_view_leaves_its_owner_alone_5488() {
        let numbered = |n: i64| PipeStages::from((0..n).map(lit_5488).collect::<Vec<_>>());
        let shareable = |n: i64| numbered(n + 1).tail_copy(1, |_| unreachable!("not asked"), |_| 0);
        let owner = shareable(5);
        let mut view = owner.tail_copy(2, |_| 0, |_| 0);
        view.make_mut().push(Expr::Identity);
        assert!(!view.shares_storage_with(&owner));
        assert_eq!(view.len(), 4);
        assert_eq!(owner.len(), 5, "the owner is untouched");
        assert_eq!(owner.as_slice(), shareable(5).as_slice());

        // The owner outlived by its view: the view holds the storage alone.
        let mut alone = shareable(5).tail_copy(3, |_| 0, |_| 0);
        assert_eq!(alone.make_mut().as_slice(), &shareable(5)[3..]);

        // `DerefMut` goes through the same edit.
        let owner = shareable(4);
        let mut written = owner.tail_copy(1, |_| 0, |_| 0);
        written[0] = Expr::Identity;
        assert_eq!(owner[1], lit_5488(2), "the owner is untouched");
        assert_eq!(
            written.as_slice(),
            &[Expr::Identity, lit_5488(3), lit_5488(4)]
        );

        // `into_vec` and by-value iteration yield the view's stages, shared or not.
        let owner = shareable(4);
        assert_eq!(
            owner.tail_copy(2, |_| 0, |_| 0).into_vec(),
            owner[2..].to_vec()
        );
        let last: Vec<Expr> = shareable(4)
            .tail_copy(3, |_| 0, |_| 0)
            .into_iter()
            .collect();
        assert_eq!(last, vec![lit_5488(4)]);
        assert_eq!(shareable(2).into_vec(), vec![lit_5488(1), lit_5488(2)]);
    }

    /// #5404: a pipe keeps the owned copy of a tail from its second ask on,
    /// builds it once, and forgets it when its stages change or when it is
    /// cloned.
    #[test]
    fn test_pipe_stages_keep_a_tail_copy_from_the_second_ask_5404() {
        let stages = |n: usize| PipeStages::from(vec![Expr::Identity; n]);
        let mut pipe = stages(5);
        assert!(
            pipe.kept_tail(1, |_| unreachable!("not asked on the first ask"))
                .is_none(),
            "a pipe that goes down once keeps nothing"
        );
        let first = pipe.kept_tail(1, |_| true).expect("a tail of four stages");
        assert!(matches!(first.expr(), Expr::Pipe(tail) if tail.len() == 4));
        let again = pipe.kept_tail(1, |_| unreachable!("kept"));
        assert!(again.is_some_and(|again| Rc::ptr_eq(&again, &first)));
        assert!(
            pipe.kept_tail(2, |_| true)
                .is_some_and(|tail| matches!(tail.expr(), Expr::Pipe(t) if t.len() == 3)),
            "each offset has its own"
        );
        assert!(
            pipe.kept_tail(3, |_| true).is_some(),
            "a tail of two stages"
        );
        assert_eq!(pipe.kept_tail_count(), 3);
        assert!(pipe
            .kept_tail(4, |_| unreachable!("a lone stage is not kept"))
            .is_none());
        assert!(pipe
            .kept_tail(0, |_| unreachable!("the pipe itself is not a tail"))
            .is_none());
        let clone = pipe.clone();
        assert!(
            clone.kept_tail(1, |_| true).is_none(),
            "a clone starts without the copies, and its first ask keeps nothing"
        );
        pipe.make_mut().push(Expr::Identity);
        assert_eq!(pipe.kept_tail_count(), 0, "a rewrite drops the copies");
        assert!(pipe.kept_tail(1, |_| true).is_none(), "and asks afresh");
        assert!(pipe
            .kept_tail(1, |_| true)
            .is_some_and(|tail| matches!(tail.expr(), Expr::Pipe(t) if t.len() == 5)));
    }

    /// #5404: a kept copy has no copies of its own. Asked for a tail, it
    /// answers with the very copy its pipe keeps for that tail, so the copies
    /// of one pipe are one table however the evaluation reaches them.
    #[test]
    fn test_kept_tail_copies_share_the_table_of_their_pipe_5404() {
        let pipe = PipeStages::from(vec![Expr::Identity; 6]);
        assert!(pipe.kept_tail(1, |_| true).is_none());
        let first = pipe.kept_tail(1, |_| true).unwrap();
        let Expr::Pipe(copy) = first.expr() else {
            panic!("a pipe");
        };
        let through_copy = copy.kept_tail(1, |_| true).unwrap();
        let through_root = pipe
            .kept_tail(2, |_| unreachable!("kept by the copy"))
            .unwrap();
        assert!(Rc::ptr_eq(&through_copy, &through_root));
        let Expr::Pipe(second) = through_copy.expr() else {
            panic!("a pipe");
        };
        let deeper = second.kept_tail(2, |_| true).unwrap();
        assert!(Rc::ptr_eq(
            &deeper,
            &pipe
                .kept_tail(4, |_| unreachable!("kept by the copy"))
                .unwrap()
        ));
        assert_eq!(pipe.kept_tail_count(), 3, "the tails at offsets 1, 2 and 4");
        assert_eq!(
            copy.kept_tail_count(),
            0,
            "a copy holds no table of its own"
        );
        drop(pipe);
        assert!(
            copy.kept_tail(2, |_| true).is_none(),
            "a copy whose pipe is gone keeps nothing, and does not dangle"
        );
    }

    /// #5404: a tail `may_keep` declines is asked once and stays declined, and
    /// a pipe past the limit keeps nothing.
    #[test]
    fn test_pipe_stages_remember_a_declined_tail_and_keep_none_past_the_limit_5404() {
        let pipe = PipeStages::from(vec![Expr::Identity; 4]);
        assert!(pipe.kept_tail(1, |_| unreachable!("first ask")).is_none());
        let mut asks = 0;
        for _ in 0..3 {
            assert!(pipe
                .kept_tail(1, |_| {
                    asks += 1;
                    false
                })
                .is_none());
        }
        assert_eq!(asks, 1);
        let long = PipeStages::from(vec![Expr::Identity; MAX_KEPT_TAIL_STAGES + 1]);
        for _ in 0..2 {
            assert!(long
                .kept_tail(1, |_| unreachable!("too long to keep copies"))
                .is_none());
        }
        let longest = PipeStages::from(vec![Expr::Identity; MAX_KEPT_TAIL_STAGES]);
        assert!(longest.kept_tail(1, |_| true).is_none());
        assert!(longest.kept_tail(1, |_| true).is_some());
    }

    /// #5424: a pipe rebuilt stage for stage from another reads the tails that
    /// pipe keeps, from its first ask, so the tails are made once however many
    /// pipes are rebuilt from it. The first rebuild is not linked (a
    /// substitution that happens once pays nothing); a rebuilt pipe keeps none
    /// of its own, a rewrite of it forgets the link, and a pipe too short or
    /// too long to keep tails is not linked.
    #[test]
    fn test_pipe_stages_rebuilt_from_a_pipe_read_its_kept_tails_5424() {
        let source = PipeStages::from(vec![Expr::Field("a".into()); 6]);
        let rebuild = |from: &PipeStages| {
            let mut copy = PipeStages::from(from.to_vec());
            copy.share_tails_of(from, |_| StageClass::Run, None);
            copy
        };
        let first = rebuild(&source);
        assert!(first.tails.origin.is_none(), "the first rebuild is alone");
        assert!(first.kept_tail(2, |_| unreachable!("first ask")).is_none());
        let mut made = 0;
        let second = rebuild(&source);
        let kept = second
            .kept_tail(2, |_| {
                made += 1;
                true
            })
            .expect("kept from its first ask: the source's table exists");
        let third = rebuild(&source);
        let again = third
            .kept_tail(2, |_| unreachable!("made for the second"))
            .unwrap();
        assert!(Rc::ptr_eq(&kept, &again));
        assert_eq!(made, 1);
        assert_eq!(
            source.kept_tail_count(),
            1,
            "the tail is kept in the source's table, not the rebuilt pipe's"
        );
        assert_eq!(second.kept_tail_count(), 0);
        // A pipe rebuilt from a rebuilt one reads the same table.
        let fourth = rebuild(&second);
        assert!(fourth
            .kept_tail(2, |_| unreachable!("made for the second"))
            .is_some_and(|tail| Rc::ptr_eq(&tail, &kept)));
        // A rewrite makes it a different pipe.
        let mut rewritten = rebuild(&source);
        rewritten.make_mut().push(Expr::Identity);
        assert!(rewritten.kept_tail(2, |_| true).is_none(), "asks afresh");
        // Too short to keep a tail, too long to keep any.
        for len in [2, MAX_KEPT_TAIL_STAGES + 1] {
            let source = PipeStages::from(vec![Expr::Identity; len]);
            for _ in 0..2 {
                assert!(rebuild(&source).tails.origin.is_none(), "{len} stages");
            }
        }
    }

    /// #5436: a pipe that reads a variable is linked to a table that keeps the
    /// tails after its last reading stage. A tail that starts at or before that
    /// stage holds a stage a rebuilt pipe has a copy of its own of, so it is
    /// not kept; the stages after it are the same in every rebuild, and are
    /// kept once. A reading stage in the last two places leaves no tail to keep,
    /// and the pipe is not linked.
    #[test]
    fn test_pipe_stages_rebuilt_from_a_pipe_that_reads_a_variable_keep_the_tails_after_it_5436() {
        let reads = |e: &Expr| matches!(e, Expr::Var(_));
        let source_with = |at: usize| {
            let mut stages = vec![Expr::Field("a".into()); 8];
            stages[at] = Expr::Var("x".into());
            PipeStages::from(stages)
        };
        let rebuild = |from: &PipeStages| {
            let mut copy = PipeStages::from(from.to_vec());
            copy.share_tails_of(from, |_| StageClass::Run, Some(&reads));
            copy
        };
        let source = source_with(2);
        assert!(
            rebuild(&source).tails.origin.is_none(),
            "the first is alone"
        );
        let (second, third) = (rebuild(&source), rebuild(&source));
        // Starting at or before the reading stage: copied.
        for from in 1..=2 {
            assert!(second.kept_tail(from, |_| true).is_none(), "from {from}");
        }
        // Starting after it: kept once, however many pipes are rebuilt.
        let mut made = 0;
        let kept = second
            .kept_tail(3, |_| {
                made += 1;
                true
            })
            .expect("kept from its first ask");
        let again = third.kept_tail(3, |_| unreachable!("made for the second"));
        assert!(again.is_some_and(|tail| Rc::ptr_eq(&tail, &kept)));
        assert_eq!(made, 1);
        assert_eq!(second.kept_tail_count(), 0, "kept in the source's table");
        assert_eq!(source.kept_tail_count(), 0, "not in the source's own table");
        // The reading stage in the last two places: nothing after it to keep.
        for at in [6, 7] {
            let source = source_with(at);
            for _ in 0..2 {
                assert!(rebuild(&source).tails.origin.is_none(), "stage {at}");
            }
        }
        // A pipe rebuilt from a rebuilt one reads the same table.
        let fourth = rebuild(&second);
        assert!(fourth
            .kept_tail(3, |_| unreachable!("made for the second"))
            .is_some_and(|tail| Rc::ptr_eq(&tail, &kept)));
        assert!(fourth.kept_tail(2, |_| true).is_none());
    }

    /// #5436: a copy of a tail of a linked pipe reaches the same table, at the
    /// offset where it starts, so a tail copied because it holds a stage that
    /// reads a variable keeps the tails after it; a copy of a tail of a pipe that
    /// is not linked is a plain pipe.
    #[test]
    fn test_tail_copy_of_a_linked_pipe_keeps_the_link_5436() {
        let reads = |e: &Expr| matches!(e, Expr::Var(_));
        let mut stages = vec![Expr::Field("a".into()); 10];
        stages[2] = Expr::Var("x".into());
        let source = PipeStages::from(stages);
        let rebuild = || {
            let mut copy = PipeStages::from(source.to_vec());
            copy.share_tails_of(&source, |_| StageClass::Run, Some(&reads));
            copy
        };
        let _first = rebuild();
        let (second, third) = (rebuild(), rebuild());
        let kept = second
            .kept_tail(5, |_| true)
            .expect("after the reading stage");
        // The tail from 1 is copied, and the copy is linked.
        assert!(second.kept_tail(1, |_| true).is_none());
        let copy = second.tail_copy(1, <[Expr]>::len, |_| 0);
        assert_eq!(copy.len(), 9);
        assert!(
            copy.kept_tail(1, |_| true).is_none(),
            "the reading stage is in it"
        );
        let again = copy
            .kept_tail(4, |_| unreachable!("made for the second"))
            .expect("offset 5 of the pipe");
        assert!(Rc::ptr_eq(&again, &kept));
        // A tail of the copy keeps it too: a view of the copy's stages
        // (#5488), whose origin is the copy's, at the offset it starts from.
        let inner = copy.tail_copy(2, |_| 0, |_| 0);
        assert!(inner.shares_storage_with(&copy), "a view of the copy");
        assert!(inner
            .kept_tail(2, |_| unreachable!("made for the second"))
            .is_some_and(|tail| Rc::ptr_eq(&tail, &kept)));
        // Not linked: a plain copy, which keeps nothing on its first ask.
        let alone = third.tail_copy(0, <[Expr]>::len, |_| 0);
        assert_eq!(alone.len(), 10);
        let unlinked = PipeStages::from(vec![Expr::Field("a".into()); 6]);
        let plain = unlinked.tail_copy(2, <[Expr]>::len, |_| 0);
        assert_eq!(plain.len(), 4);
        assert!(plain.tails.origin.is_none());
    }

    /// #5871: a tail of a linked pipe that holds state is split into a link and the stages from
    /// the first stateful one, and the stages after the link keep the table: the split's stage `j`
    /// is the pipe's stage `from + first + j - 1`, so a tail of the split reaches the tail of the
    /// pipe it is made of. A pipe that is not linked splits into a pipe that is not either, and a
    /// prefix shorter than [`MIN_STATELESS_PREFIX`] stays a copy.
    #[test]
    fn test_split_state_tail_keeps_the_table_at_the_offset_of_its_first_stage_5871() {
        let reads = |e: &Expr| matches!(e, Expr::Var(_));
        let mut stages = vec![Expr::Field("a".into()); 10];
        stages[2] = Expr::Var("x".into());
        let source = PipeStages::from(stages);
        let rebuild = || {
            let mut copy = PipeStages::from(source.to_vec());
            copy.share_tails_of(&source, |_| StageClass::Run, Some(&reads));
            copy
        };
        let _first = rebuild();
        let second = rebuild();
        let kept = second
            .kept_tail(5, |_| true)
            .expect("after the reading stage");
        // The last stateful stage is the 10th; the first of the tail from 1 is its 4th.
        second.state_end.set(Some(10));
        let split = second.tail_copy(1, |_| unreachable!("settled"), |_| 3);
        assert_eq!(
            split.len(),
            1 + 6,
            "one link, then the pipe's stages 4 to 9"
        );
        assert!(matches!(&split[0], Expr::Shared(arg) if arg.run_stages().is_some()));
        assert_eq!(split[1], second[4]);
        assert_eq!(split.state_end.get(), Some(7));
        // Stage 3 of the split is the pipe's stage 6; its tail from 2 is the pipe's from 5.
        assert!(split
            .kept_tail(2, |_| unreachable!("made for the second"))
            .is_some_and(|tail| Rc::ptr_eq(&tail, &kept)));
        // Not linked: split, and linked to nothing.
        let unlinked = PipeStages::from(vec![Expr::Field("a".into()); 10]);
        unlinked.state_end.set(Some(10));
        let plain = unlinked.tail_copy(1, |_| unreachable!("settled"), |_| 3);
        assert_eq!(plain.len(), 7);
        assert!(plain.tails.origin.is_none());
        // A prefix of one stage stays a copy.
        let short = second.tail_copy(1, |_| unreachable!("settled"), |_| 1);
        assert_eq!(short.len(), 9);
        assert!(matches!(&short[0], Expr::Field(_)));
    }

    /// #5441: a pipe rebuilt from one that reads a variable splits a tail that
    /// holds a reading stage around it, wherever it is, once the tail is long
    /// enough: the runs between the reading stages are the ones the source
    /// keeps, one copy for every rebuilt pipe, and each reading stage is cloned
    /// from the rebuilt pipe. Only when asked to split (jq mode); a tail too
    /// short to split is copied, and a pipe with no run to share, or too short
    /// to split and with nothing after its last reader to keep, is not linked.
    #[test]
    fn test_pipe_stages_rebuilt_from_a_pipe_that_reads_a_variable_split_around_it_5441() {
        let reads = |e: &Expr| matches!(e, Expr::Var(_));
        let source_with = |len: usize, at: &[usize]| stages_5421(len, at, Expr::Var("x".into()));
        let rebuild = |from: &PipeStages| {
            let mut copy = PipeStages::from(from.to_vec());
            copy.share_tails_of(from, |_| StageClass::Run, Some(&reads));
            copy
        };
        let plan = |pipe: &PipeStages, from: usize, splittable: bool| {
            pipe.tail_plan(from, |_| StageClass::Run, splittable, |_| true)
        };
        let is_run = |stage: &Expr, len: usize| run_len_5421(stage) == Some(len);
        let same_run = |a: &Expr, b: &Expr| match (a, b) {
            (Expr::Shared(a), Expr::Shared(b)) => Rc::ptr_eq(a, b),
            _ => false,
        };

        // The reader in the last stage: linked from the second rebuild.
        let source = source_with(12, &[11]);
        assert!(
            rebuild(&source).tails.origin.is_none(),
            "the first is alone"
        );
        let (second, third) = (rebuild(&source), rebuild(&source));
        assert!(matches!(plan(&second, 1, true), TailPlan::Split));
        assert!(
            matches!(plan(&second, 1, false), TailPlan::Copy),
            "not split where the caller does not split (yq mode)"
        );
        assert!(
            matches!(plan(&second, 5, true), TailPlan::Copy),
            "a tail shorter than {MIN_SPLIT_TAIL_STAGES} stages is copied"
        );
        let split = second.split_tail(1, |_| true);
        assert_eq!(split.len(), 2);
        assert!(is_run(&split[0], 10), "the ten stages before the reader");
        assert!(matches!(split[1], Expr::Var(_)), "the reader, cloned");
        let again = third.split_tail(1, |_| unreachable!("kept for the second"));
        assert!(same_run(&split[0], &again[0]));
        assert!(
            matches!(&split[0], Expr::Shared(run) if run.run_stages().is_some()),
            "marked as a run"
        );
        // From a later offset the run is shorter, and a run of its own.
        let later = second.split_tail(3, |_| true);
        assert!(later.len() == 2 && is_run(&later[0], 8));

        // The reader in the middle: a run on each side of it, the one after it
        // as kept for the tail that starts there.
        let source = source_with(21, &[10]);
        let _first = rebuild(&source);
        let middle = rebuild(&source);
        let split = middle.split_tail(1, |_| true);
        assert_eq!(split.len(), 3);
        assert!(is_run(&split[0], 9) && is_run(&split[2], 10));
        assert!(matches!(split[1], Expr::Var(_)));
        assert!(matches!(plan(&middle, 11, true), TailPlan::Whole(_)));

        // Two readers: the run between them.
        let source = source_with(12, &[0, 11]);
        let _first = rebuild(&source);
        let split = rebuild(&source).split_tail(1, |_| true);
        assert!(split.len() == 2 && is_run(&split[0], 10));
        // A reader in every stage, or every other: no run to share.
        for at in [
            (0..12).collect::<Vec<_>>(),
            (0..12).step_by(2).collect::<Vec<_>>(),
        ] {
            let source = source_with(12, &at);
            for _ in 0..2 {
                assert!(rebuild(&source).tails.origin.is_none(), "{at:?}");
            }
        }
        // Too short to split, with nothing kept after the reader either.
        let source = source_with(MIN_SPLIT_TAIL_STAGES, &[MIN_SPLIT_TAIL_STAGES - 1]);
        for _ in 0..2 {
            assert!(rebuild(&source).tails.origin.is_none(), "eight stages");
        }
    }

    /// #5424: a pipe rebuilt from another that holds a stage with evaluation
    /// state splits its tail as that pipe does, from its first ask, through the
    /// source's table: the runs are the ones the source keeps and the stateful
    /// stage is the rebuilt pipe's own clone.
    #[test]
    fn test_pipe_stages_rebuilt_from_a_pipe_split_around_their_stateful_stages_5424() {
        let source = stages_5421(12, &[5], Expr::Identity);
        let rebuild = || {
            let mut copy = PipeStages::from(source.to_vec());
            copy.share_tails_of(&source, class_5421, None);
            copy
        };
        assert!(rebuild().tails.origin.is_none(), "the first is alone");
        let (second, third) = (rebuild(), rebuild());
        assert!(matches!(
            second.tail_plan(1, class_5421, true, |_| true),
            TailPlan::Split
        ));
        let split = second.split_tail(1, |_| true);
        // Run 1..5, the stage at 5, run 6..12.
        assert_eq!(split.len(), 3);
        assert!(matches!(&split[1], Expr::Identity));
        let other = third.split_tail(1, |_| unreachable!("kept for the second"));
        let same_run = |a: &Expr, b: &Expr| match (a, b) {
            (Expr::Shared(a), Expr::Shared(b)) => Rc::ptr_eq(a, b),
            _ => false,
        };
        assert!(same_run(&split[0], &other[0]) && same_run(&split[2], &other[2]));
        // A tail after the stateful stage is kept whole.
        assert!(matches!(
            third.tail_plan(6, class_5421, true, |_| true),
            TailPlan::Whole(_)
        ));
    }

    /// The stages a tail stands for with its chain links followed (#5679): what a chained tail
    /// hands on, as the one flat pipe it is to evaluate.
    fn flatten_chained_5679(stages: &[Expr]) -> Vec<Expr> {
        let mut flat = Vec::new();
        for stage in stages {
            match stage {
                Expr::Shared(link) if link.run_stages().is_some() => {
                    flat.extend(flatten_chained_5679(link.run_stages().unwrap()));
                }
                other => flat.push(other.clone()),
            }
        }
        flat
    }

    /// #5722: a long pipe with a stage holding evaluation state links the runs of blocks around it
    /// and clones only the block that holds it, so a tail is the stateful blocks' stages plus a link
    /// per run, not the whole rest; a pipe whose every block holds one is copied whole.
    #[test]
    fn test_a_long_pipe_links_around_a_stateful_block_5722() {
        let total = 1000;
        let stateful_at = [5 * CHAIN_BLOCK_STAGES + 3, 20 * CHAIN_BLOCK_STAGES];
        let stages = PipeStages::from(
            (0..total)
                .map(|i| Expr::Field(format!("s{i}")))
                .collect::<Vec<_>>(),
        );
        let class = |stage: &Expr| match stage {
            Expr::Field(name) if stateful_at.iter().any(|at| *name == format!("s{at}")) => {
                StageClass::Stateful
            }
            _ => StageClass::Run,
        };
        let plan = |from: usize| stages.tail_plan(from, class, true, |_| true);
        for from in [1, 15, 16, 40, 79, 80, 95, 96, 200, 319, 320, 500] {
            assert!(matches!(plan(from), TailPlan::Split), "from {from}");
            let tail = stages.split_tail(from, |_| unreachable!("a chained tail keeps no run"));
            assert_eq!(
                flatten_chained_5679(&tail),
                stages[from..].to_vec(),
                "from {from}"
            );
            // The rest of the block, a cloned block per stateful block and a link per run.
            assert!(
                tail.len() <= 3 * CHAIN_BLOCK_STAGES + 3,
                "from {from}: {} stages",
                tail.len()
            );
        }
        // The stateful stage itself is a stage of the tail, not inside a kept link.
        let tail = stages.split_tail(1, |_| true);
        assert!(tail
            .iter()
            .any(|stage| matches!(stage, Expr::Field(name) if *name == "s83")));
        for stage in &tail {
            if let Expr::Shared(link) = stage {
                for inner in flatten_chained_5679(link.run_stages().unwrap()) {
                    assert!(
                        !matches!(&inner, Expr::Field(name) if *name == "s83" || *name == "s320"),
                        "a kept link holds a stateful stage"
                    );
                }
            }
        }
        // Links past the last stateful block are shared between tails.
        let (one, two) = (
            stages.split_tail(500, |_| true),
            stages.split_tail(501, |_| true),
        );
        assert!(matches!((one.last(), two.last()),
            (Some(Expr::Shared(left)), Some(Expr::Shared(right))) if Rc::ptr_eq(left, right)));
        // Every block stateful: nothing to share, so the tail is copied whole.
        let all = |_: &Expr| StageClass::Stateful;
        let fresh = PipeStages::from(stages.to_vec());
        assert!(matches!(
            fresh.tail_plan(1, all, true, |_| true),
            TailPlan::Copy
        ));
    }

    /// #5679: a pipe longer than [`MAX_KEPT_TAIL_STAGES`] hands on, for the tail of any stage, at
    /// most two blocks and a link to the rest, however long it is. Copied whole the tails were
    /// `n - 1`, `n - 2`, ... stages for the `n` calls nested at the deepest.
    #[test]
    fn test_a_long_pipe_hands_on_a_bounded_tail_5679() {
        let total = 1000;
        let stages = |count: usize| {
            PipeStages::from(
                (0..count)
                    .map(|i| Expr::Field(format!("s{i}")))
                    .collect::<Vec<_>>(),
            )
        };
        let plan = |pipe: &PipeStages, from: usize, splittable: bool| {
            pipe.tail_plan(from, |_| StageClass::Run, splittable, |_| true)
        };
        let pipe = stages(total);
        let last_block_starts = (chain_blocks(total) - 1) * CHAIN_BLOCK_STAGES;
        for from in [1, 2, 15, 16, 17, 100, 500, last_block_starts - 1] {
            assert!(
                matches!(plan(&pipe, from, true), TailPlan::Split),
                "from {from}"
            );
            let tail = pipe.split_tail(from, |_| unreachable!("a chained tail keeps no run"));
            assert!(
                tail.len() <= CHAIN_BLOCK_STAGES + 1,
                "from {from}: {} stages",
                tail.len()
            );
            assert_eq!(
                flatten_chained_5679(&tail),
                pipe[from..].to_vec(),
                "from {from}"
            );
        }
        // A tail inside the last block is a copy of at most two blocks, and the first ask of
        // a short pipe is still a copy.
        for from in [last_block_starts, last_block_starts + 5, total - 2] {
            assert!(matches!(plan(&pipe, from, true), TailPlan::Copy), "{from}");
        }
        assert!(matches!(plan(&pipe, 0, true), TailPlan::Copy));
        assert!(
            matches!(plan(&pipe, 1, false), TailPlan::Copy),
            "yq splits nothing"
        );
        assert!(matches!(
            plan(&stages(MAX_KEPT_TAIL_STAGES), 1, true),
            TailPlan::Copy
        ));
        // The links are built once, so two tails of one block share the one after it.
        let (one, two) = (pipe.split_tail(1, |_| true), pipe.split_tail(2, |_| true));
        assert!(matches!((one.last(), two.last()),
            (Some(Expr::Shared(left)), Some(Expr::Shared(right))) if Rc::ptr_eq(left, right)));
        // Exactly the pipe's stages, whatever its length leaves in the last block.
        for len in [129, 130, 143, 144, 145, 159, 160, 161, 333] {
            let pipe = stages(len);
            let last = (chain_blocks(len) - 1) * CHAIN_BLOCK_STAGES;
            assert!(
                len - last >= CHAIN_BLOCK_STAGES,
                "the last block of {len} is a block"
            );
            assert!(matches!(plan(&pipe, 1, true), TailPlan::Split), "{len}");
            for from in 1..last {
                let tail = pipe.split_tail(from, |_| true);
                assert_eq!(
                    flatten_chained_5679(&tail),
                    pipe[from..].to_vec(),
                    "{len}/{from}"
                );
            }
        }
    }

    /// #5679, #5722: a stage that holds evaluation state is never kept in the chain, which is
    /// shared by every call: its block is cloned for each call, and the blocks without one are
    /// linked. A pipe whose every block holds one copies its tails whole.
    #[test]
    fn test_a_long_pipe_with_a_stateful_stage_is_not_chained_5679() {
        let mut pipe = vec![Expr::Field("a".into()); 400];
        pipe[390] = Expr::Identity;
        let pipe = PipeStages::from(pipe);
        assert!(matches!(
            pipe.tail_plan(1, class_5421, true, |_| true),
            TailPlan::Split
        ));
        let tail = pipe.split_tail(1, |_| true);
        assert!(!tail.iter().any(|stage| matches!(stage, Expr::Shared(link)
            if flatten_chained_5679(link.run_stages().unwrap()).contains(&Expr::Identity))));
        let mut every = vec![Expr::Field("a".into()); 400];
        for block in 0..chain_blocks(400) {
            every[block * CHAIN_BLOCK_STAGES] = Expr::Identity;
        }
        assert!(matches!(
            PipeStages::from(every).tail_plan(1, class_5421, true, |_| true),
            TailPlan::Copy
        ));
    }

    /// The classes the #5421 tests give: `.a` is a run, `.` holds state, `.b`
    /// is a barrier that holds none.
    fn class_5421(stage: &Expr) -> StageClass {
        match stage {
            Expr::Identity => StageClass::Stateful,
            Expr::Field(name) if name == "b" => StageClass::Barrier,
            _ => StageClass::Run,
        }
    }

    /// `n` stages of `.a` with the stages at `at` replaced by `with`.
    fn stages_5421(n: usize, at: &[usize], with: Expr) -> PipeStages {
        let mut stages = vec![Expr::Field("a".into()); n];
        for &i in at {
            stages[i] = with.clone();
        }
        PipeStages::from(stages)
    }

    /// The length of the kept run a split stage stands for, if it is one.
    fn run_len_5421(stage: &Expr) -> Option<usize> {
        match stage {
            Expr::Shared(run) => match run.expr() {
                Expr::Pipe(stages) => Some(stages.len()),
                _ => None,
            },
            _ => None,
        }
    }

    /// #5421: a tail holding a stage with evaluation state is split. Its runs
    /// are kept, one copy for all calls, and each other stage is cloned afresh
    /// for the call; a tail after the last stateful stage is kept whole, and a
    /// short one is copied.
    #[test]
    fn test_pipe_stages_split_a_tail_holding_state_into_kept_runs_5421() {
        let pipe = stages_5421(12, &[5, 9], Expr::Identity);
        let plan = |from: usize| pipe.tail_plan(from, class_5421, true, |_| true);
        assert!(
            matches!(plan(1), TailPlan::Copy),
            "the first ask keeps nothing"
        );
        assert!(matches!(plan(1), TailPlan::Split), "stages 1.. hold state");
        let first = pipe.split_tail(1, |_| true);
        // Run 1..5, the stage at 5, run 6..9, the stage at 9, run 10..12.
        assert_eq!(first.len(), 5);
        assert_eq!(
            [&first[0], &first[2], &first[4]].map(run_len_5421),
            [Some(4), Some(3), Some(2)],
            "the runs between the stateful stages"
        );
        assert!(matches!(first[1], Expr::Identity) && matches!(first[3], Expr::Identity));
        let again = pipe.split_tail(1, |_| unreachable!("kept"));
        for at in [0, 2, 4] {
            assert!(
                matches!((&first[at], &again[at]), (Expr::Shared(a), Expr::Shared(b)) if Rc::ptr_eq(a, b)),
                "a run is kept once for every call"
            );
        }
        // A run is a pipe of its own, which keeps tails of its own from its
        // second ask.
        let keeps_its_own_tails = |run: &PipeStages| {
            let first = matches!(run.tail_plan(1, class_5421, true, |_| true), TailPlan::Copy);
            let second = run.tail_plan(1, class_5421, true, |_| true);
            first
                && matches!(second, TailPlan::Whole(inner)
                    if matches!(inner.expr(), Expr::Pipe(t) if t.len() == 3))
        };
        assert!(matches!(
            &first[0],
            Expr::Shared(run) if matches!(run.expr(), Expr::Pipe(run) if keeps_its_own_tails(run))
        ));
        // A tail after the last stateful stage is a whole kept tail, a short
        // tail holding state is copied.
        assert!(
            matches!(plan(10), TailPlan::Whole(tail) if matches!(tail.expr(), Expr::Pipe(t) if t.len() == 2)),
            "the two stages after the last stateful one"
        );
        assert!(matches!(plan(11), TailPlan::Copy), "a lone stage");
        assert!(matches!(plan(6), TailPlan::Copy), "six stages are copied");
        let state_first = stages_5421(12, &[0], Expr::Identity);
        for _ in 0..2 {
            let _ = state_first.tail_plan(1, class_5421, true, |_| true);
        }
        assert!(matches!(
            state_first.tail_plan(1, class_5421, true, |_| true),
            TailPlan::Whole(_)
        ));
    }

    /// #5421: a barrier that holds no state is a stage of the split, never in
    /// a run, and does not stop a tail without state being kept whole. A split
    /// is chosen only when asked for and when a run of two stages is there to
    /// share.
    #[test]
    fn test_split_tail_cuts_runs_at_a_barrier_and_needs_a_run_to_share_5421() {
        let barrier = Expr::Field("b".into());
        let pipe = stages_5421(12, &[4], barrier.clone());
        assert!(matches!(
            pipe.tail_plan(1, class_5421, true, |_| true),
            TailPlan::Copy
        ));
        assert!(
            matches!(
                pipe.tail_plan(1, class_5421, true, |_| true),
                TailPlan::Whole(tail) if matches!(tail.expr(), Expr::Pipe(t) if t.len() == 11)
            ),
            "no stateful stage: kept whole, barrier or not"
        );
        let with_state = stages_5421(12, &[4], barrier);
        let mut stages: Vec<Expr> = with_state.into_vec();
        stages[8] = Expr::Identity;
        let pipe = PipeStages::from(stages);
        let _ = pipe.tail_plan(1, class_5421, true, |_| true);
        assert!(matches!(
            pipe.tail_plan(1, class_5421, false, |_| true),
            TailPlan::Copy
        ));
        assert!(matches!(
            pipe.tail_plan(1, class_5421, true, |_| true),
            TailPlan::Split
        ));
        let split = pipe.split_tail(1, |_| true);
        // Run 1..4, the barrier at 4, run 5..8, the stateful stage at 8, run 9..12.
        assert_eq!(
            split.iter().map(run_len_5421).collect::<Vec<_>>(),
            [Some(3), None, Some(3), None, Some(3)]
        );
        // Nothing to share: runs of a single stage.
        let alternating: Vec<Expr> = (0..12)
            .map(|i| {
                if i % 2 == 0 {
                    Expr::Identity
                } else {
                    Expr::Field("a".into())
                }
            })
            .collect();
        let pipe = PipeStages::from(alternating);
        for _ in 0..3 {
            assert!(matches!(
                pipe.tail_plan(1, class_5421, true, |_| true),
                TailPlan::Copy
            ));
        }
    }

    /// #5421: a run `may_keep` declines is cloned stage by stage into the split
    /// and asked once; a run of one stage is the stage.
    #[test]
    fn test_split_tail_clones_a_declined_run_and_a_lone_stage_5421() {
        let mut stages = vec![Expr::Field("a".into()); 12];
        stages[3] = Expr::Identity;
        stages[5] = Expr::Identity;
        let pipe = PipeStages::from(stages);
        assert!(matches!(
            pipe.tail_plan(1, class_5421, true, |_| unreachable!("first")),
            TailPlan::Copy
        ));
        assert!(matches!(
            pipe.tail_plan(1, class_5421, true, |_| true),
            TailPlan::Split
        ));
        let mut asked = 0;
        for _ in 0..2 {
            let split = pipe.split_tail(1, |run| {
                asked += 1;
                run.len() != 2
            });
            // Run 1..3 (declined: two stages), stage 3, the lone stage 4, stage 5,
            // run 6..12 (six stages).
            assert_eq!(split.len(), 2 + 1 + 1 + 1 + 1);
            assert!(matches!(split[0], Expr::Field(_)) && matches!(split[1], Expr::Field(_)));
            assert!(matches!(split[2], Expr::Identity));
            assert!(matches!(split[3], Expr::Field(_)) && matches!(split[4], Expr::Identity));
            assert_eq!(run_len_5421(&split[5]), Some(6));
        }
        assert_eq!(asked, 2, "the declined run and the long one, once each");
    }

    /// #5404: the three facts a pipe remembers are asked once, and forgotten
    /// when its stages change or when it is cloned.
    #[test]
    fn test_pipe_stages_remember_what_they_hold_5404() {
        let mut pipe = PipeStages::from(vec![Expr::Identity; 2]);
        assert!(pipe.holds_bind_or_init(|_| true));
        assert!(pipe.holds_bind_or_init(|_| unreachable!("answered from the memo")));
        assert!(pipe.holds_tracked_var_or_init(|_| true));
        assert!(pipe.holds_resolver_node_or_init(|_| true));
        assert!(
            !pipe.clone().holds_bind_or_init(|_| false),
            "a clone starts without them"
        );
        pipe.make_mut().push(Expr::Identity);
        assert!(
            !pipe.holds_bind_or_init(|stages| {
                assert_eq!(stages.len(), 3, "asked of the stages as they now are");
                false
            }),
            "a rewrite of the stages forgets the facts"
        );
        assert!(
            !pipe.holds_tracked_var_or_init(|_| false),
            "and so do the others"
        );
        assert!(!pipe.holds_resolver_node_or_init(|_| false));
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn test_expr_size_is_pinned_1401() {
        assert_eq!(
            core::mem::size_of::<Expr>(),
            96,
            "size_of::<Expr>() moved -- every parsed program pays this, whether or not it \
             uses the variant that grew. See #1401 before re-pinning."
        );
    }

    /// #3997: every outcome and cost the settle analysis can leave on a node
    /// reads back as written, and one too big to pack is left unremembered.
    #[test]
    fn arith_settle_memo_round_trips_3997() {
        let memo = ArithSettleMemo::default();
        assert_eq!(memo.get(), None);
        for result in [Some(false), Some(true), None] {
            for cost in [1, 2, 1024, ArithSettleMemo::MAX_COST] {
                memo.set(result, cost);
                assert_eq!(memo.get(), Some((result, cost)));
            }
        }
        memo.set(Some(true), 5);
        memo.set(Some(false), ArithSettleMemo::MAX_COST + 1);
        assert_eq!(memo.get(), Some((Some(true), 5)), "too big: kept the last");
    }

    #[test]
    fn test_pipe_simplification() {
        // Single element pipe simplifies to the element itself
        let single = Expr::pipe(vec![Expr::field("foo")]);
        assert_eq!(single, Expr::Field("foo".into()));

        // Multiple elements remain as pipe
        let multi = Expr::pipe(vec![Expr::field("foo"), Expr::field("bar")]);
        assert!(matches!(multi, Expr::Pipe(_)));
    }

    #[test]
    fn test_comma_simplification() {
        // Single element comma simplifies to the element itself
        let single = Expr::comma(vec![Expr::field("foo")]);
        assert_eq!(single, Expr::Field("foo".into()));

        // Multiple elements remain as comma
        let multi = Expr::comma(vec![Expr::field("foo"), Expr::field("bar")]);
        assert!(matches!(multi, Expr::Comma(_)));
    }

    #[test]
    fn test_array_construction() {
        let arr = Expr::array(Expr::iterate());
        assert!(matches!(arr, Expr::Array(_)));
    }

    #[test]
    fn test_object_construction() {
        let obj = Expr::object(vec![
            ObjectEntry::new("name", Expr::field("name")),
            ObjectEntry::dynamic(Expr::field("key"), Expr::field("value")),
        ]);
        assert!(matches!(obj, Expr::Object(_)));
    }

    #[test]
    fn test_literals() {
        assert_eq!(Expr::literal(Literal::null()), Expr::Literal(Literal::Null));
        assert_eq!(
            Expr::literal(Literal::bool(true)),
            Expr::Literal(Literal::Bool(true))
        );
        assert_eq!(
            Expr::literal(Literal::int(42)),
            Expr::Literal(Literal::Int(42))
        );
        assert_eq!(
            Expr::literal(Literal::string("hello")),
            Expr::Literal(Literal::String("hello".into()))
        );
    }

    #[test]
    fn test_literal_float() {
        assert_eq!(Literal::float(2.5), Literal::Float(2.5));
    }

    #[test]
    fn test_number_literal_carries_parsed_repr_1062() {
        assert_eq!(
            Literal::number_literal("1.500"),
            Literal::NumberLiteral(NumberRepr::Float(1.5), "1.500".to_string())
        );
        assert_eq!(
            Literal::number_literal("42"),
            Literal::NumberLiteral(NumberRepr::Int(42), "42".to_string())
        );
        assert_eq!(
            Literal::number_literal("1e2"),
            Literal::NumberLiteral(NumberRepr::Float(100.0), "1e2".to_string())
        );
    }

    #[test]
    #[should_panic(expected = "is not a valid number")]
    fn test_number_literal_panics_on_invalid_text_1062() {
        Literal::number_literal("not a number");
    }

    /// Rust's own `f64::from_str` accepts `"nan"`/`"inf"`/`"infinity"`, but
    /// none of those are valid JSON/jq number syntax -- `number_literal`
    /// must reject them too, not just gate on `parse_i64_or_f64` succeeding.
    #[test]
    #[should_panic(expected = "is not a valid number spelling")]
    fn test_number_literal_rejects_rust_only_float_spellings_1062() {
        Literal::number_literal("nan");
    }

    #[test]
    #[should_panic(expected = "is not a valid number spelling")]
    fn test_number_literal_rejects_infinity_spelling_1062() {
        Literal::number_literal("infinity");
    }

    #[test]
    fn test_optional_and_paren() {
        assert_eq!(
            Expr::field("x").optional(),
            Expr::Optional(Box::new(Expr::Field("x".into())))
        );
        assert_eq!(
            Expr::paren(Expr::identity()),
            Expr::Paren(Box::new(Expr::Identity))
        );
    }

    #[test]
    fn test_recursive_descent_and_not() {
        assert_eq!(Expr::recursive_descent(), Expr::RecursiveDescent);
        assert_eq!(Expr::not(), Expr::Not);
    }

    #[test]
    fn test_arithmetic_and_compare() {
        let one = || Expr::literal(Literal::int(1));
        let two = || Expr::literal(Literal::int(2));
        assert_eq!(
            Expr::arithmetic(ArithOp::Add, one(), two()),
            Expr::Arithmetic {
                op: ArithOp::Add,
                left: Box::new(Expr::Literal(Literal::Int(1))),
                right: Box::new(Expr::Literal(Literal::Int(2))),
                settle: ArithSettleMemo::default(),
            }
        );
        assert!(matches!(
            Expr::compare(CompareOp::Lt, one(), two()),
            Expr::Compare {
                op: CompareOp::Lt,
                ..
            }
        ));
    }

    #[test]
    fn test_boolean_and_alternative() {
        assert!(matches!(
            Expr::and(Expr::identity(), Expr::identity()),
            Expr::And(_, _)
        ));
        assert!(matches!(
            Expr::or(Expr::identity(), Expr::identity()),
            Expr::Or(_, _)
        ));
        assert!(matches!(
            Expr::alternative(Expr::identity(), Expr::literal(Literal::int(0))),
            Expr::Alternative(_, _)
        ));
    }

    #[test]
    fn test_if_try_error_builtin() {
        assert!(matches!(
            Expr::if_then_else(Expr::identity(), Expr::identity(), Expr::identity()),
            Expr::If { .. }
        ));
        assert!(matches!(
            Expr::try_expr(Expr::identity(), Some(Expr::identity())),
            Expr::Try { .. }
        ));
        assert!(matches!(Expr::error(None), Expr::Error(None)));
        assert_eq!(Expr::builtin(Builtin::Type), Expr::Builtin(Builtin::Type));
    }

    #[test]
    fn test_is_identity() {
        assert!(Expr::identity().is_identity());
        assert!(!Expr::field("x").is_identity());
    }

    #[test]
    fn test_program_from_expr() {
        let prog = Program::from_expr(Expr::identity());
        assert_eq!(prog.expr, Expr::Identity);
        assert!(prog.module.is_none());
        assert!(prog.imports.is_empty(), "{:?}", prog.imports);
        assert!(prog.includes.is_empty(), "{:?}", prog.includes);
    }

    /// #1371: `BoundBody` is derived state, so it must not participate in
    /// either of the two things `Expr` derives around it.
    ///
    /// **Equality** — two calls with the same definition, arguments and frame
    /// count are the same call, whether or not one of them has been evaluated
    /// yet. If the cache took part, a node would stop comparing equal to
    /// itself the moment it ran, which would silently change what every
    /// `assert_eq!` over an `Expr` in this crate means.
    ///
    /// **`Debug`** — the rendering must not change once the body is cached
    /// either. A cache that prints is the exact shape that made `assert_eq!`
    /// on `{:?}` unreliable for YAML's own sequential-cursor cache, where a
    /// shared index leaked its `Cell` into the formatted output.
    #[test]
    fn test_bound_body_is_invisible_to_eq_and_debug_1371() {
        let call = |bound| Expr::DefCall {
            def: Rc::new(FuncDefData::new(
                "f".into(),
                vec![Param::Bare("n".to_string())],
                Expr::Identity,
            )),
            args: vec![Expr::Literal(Literal::Int(1))],
            frames: 3,
            bound,
        };
        let cold = call(BoundBody::default());

        // Populate the warm side's cache before it's ever wrapped in an
        // `Expr::DefCall`, so the two stay indistinguishable without needing
        // to destructure `bound` back out of `warm` afterwards.
        let warm_bound = BoundBody::default();
        let _ = warm_bound.get_or_try_init(|| Ok::<_, ()>(Rc::new(Expr::Identity)));
        let warm = call(warm_bound);

        assert_eq!(cold, warm, "the cache must not affect equality");
        assert_eq!(
            format!("{cold:?}"),
            format!("{warm:?}"),
            "the cache must not affect Debug output"
        );
    }

    /// #2092 (finding #6): a second `get_or_try_init` call on an
    /// already-populated `BoundBody` must return the cached value without
    /// re-invoking `bind` -- confirms the early `self.0.get()` return still
    /// holds after switching the populate path from `get_or_init` to `set`.
    #[cfg(feature = "std")]
    #[test]
    fn test_bound_body_second_call_returns_cached_without_rebinding_2092() {
        let bound = BoundBody::default();
        let mut bind_calls = 0usize;
        let first = bound
            .get_or_try_init(|| {
                bind_calls += 1;
                Ok::<_, ()>(Rc::new(Expr::Identity))
            })
            .expect("first bind succeeds");
        assert_eq!(*first, Expr::Identity);
        assert_eq!(bind_calls, 1);

        let second = bound
            .get_or_try_init(|| {
                bind_calls += 1;
                Ok::<_, ()>(Rc::new(Expr::RecursiveDescent))
            })
            .expect("cached read succeeds");
        assert_eq!(
            *second,
            Expr::Identity,
            "must return the first bind's cached value, not re-bind"
        );
        assert_eq!(bind_calls, 1, "bind must not run a second time");
    }

    /// #3148: with no retention scope open -- a top-level call site -- the
    /// first bind keeps the body for the node's lifetime (cold), as before
    /// #3148, and a second use makes it hot without binding again. `std`
    /// only: a `no_std` build never has a scope open and holds nothing at all
    /// (see the test below).
    #[cfg(feature = "std")]
    #[test]
    fn test_bound_body_without_scope_keeps_cold_then_hot_3148() {
        let bound = BoundBody::default();
        let mut binds = 0usize;
        let mut bind = || {
            binds += 1;
            Ok::<_, ()>(Rc::new(Expr::Identity))
        };
        let first = bound.get_or_try_init(&mut bind).unwrap();
        assert!(bound.available().is_some(), "kept with no scope open");
        assert!(!bound.is_hot(), "a first use is cold");
        let second = bound.get_or_try_init(&mut bind).unwrap();
        assert!(Rc::ptr_eq(&first, &second), "reused, not re-bound");
        assert!(bound.is_hot(), "a second use is hot");
        assert_eq!(binds, 1);
    }

    /// #5422: a `no_std` build has no scope stack, so the first bind frees
    /// the body with the caller's last reference -- the `fib` shape, where a
    /// node is reached once -- rather than keeping it for the node's
    /// lifetime; the second reach binds once more and keeps the result, hot,
    /// and the third reuses it.
    #[cfg(not(feature = "std"))]
    #[test]
    fn test_bound_body_without_scope_frees_cold_then_keeps_hot_5422() {
        let bound = BoundBody::default();
        let mut binds = 0usize;
        let mut bind = || {
            binds += 1;
            Ok::<_, ()>(Rc::new(Expr::Identity))
        };
        let first = bound.get_or_try_init(&mut bind).unwrap();
        assert!(bound.available().is_none(), "a first use is not kept");
        assert!(!bound.is_hot(), "a first use is cold");
        let weak = Rc::downgrade(&first);
        drop(first);
        assert!(weak.upgrade().is_none(), "the body died with its caller");
        let second = bound.get_or_try_init(&mut bind).unwrap();
        assert!(bound.is_hot(), "a second use is hot");
        assert!(bound.available().is_some(), "a hot node keeps its body");
        let third = bound.get_or_try_init(&mut bind).unwrap();
        assert!(Rc::ptr_eq(&second, &third), "reused, not re-bound");
        assert_eq!(binds, 2);
    }

    /// #3148: a first bind inside a cold scope is held only until that scope
    /// closes -- the `fib` shape, where a node is reached once and its body
    /// must not outlive its caller -- and a later use binds once more and
    /// keeps the result, hot.
    #[cfg(feature = "std")]
    #[test]
    fn test_bound_body_held_until_cold_scope_closes_3148() {
        let bound = BoundBody::default();
        let mut binds = 0usize;
        let mut bind = || {
            binds += 1;
            Ok::<_, ()>(Rc::new(Expr::Identity))
        };
        let released = {
            let _scope = retention_scope::enter(retention_scope::Scope::Cold);
            let body = bound.get_or_try_init(&mut bind).unwrap();
            assert!(bound.available().is_some(), "held while the scope is open");
            assert!(!bound.is_hot());
            Rc::downgrade(&body)
        };
        assert!(
            bound.available().is_none(),
            "released when the scope closes"
        );
        assert_eq!(released.strong_count(), 0, "and the body is freed");
        bound.get_or_try_init(&mut bind).unwrap();
        assert_eq!(binds, 2, "a use after the scope closed binds again");
        assert!(bound.is_hot(), "and keeps the body, hot");
    }

    /// #3148: a node reached twice while its scope is still open (siblings
    /// under `map(f)`) reuses the held body and keeps it, with no second
    /// bind -- the case a keep-only-during-the-call cache would re-bind.
    #[cfg(feature = "std")]
    #[test]
    fn test_bound_body_reused_in_open_scope_is_kept_without_rebinding_3148() {
        let bound = BoundBody::default();
        let mut binds = 0usize;
        let mut bind = || {
            binds += 1;
            Ok::<_, ()>(Rc::new(Expr::Identity))
        };
        {
            let _scope = retention_scope::enter(retention_scope::Scope::Cold);
            let first = bound.get_or_try_init(&mut bind).unwrap();
            let second = bound.get_or_try_init(&mut bind).unwrap();
            assert!(Rc::ptr_eq(&first, &second));
            assert!(bound.is_hot());
        }
        assert!(bound.available().is_some(), "kept past the scope's close");
        assert_eq!(binds, 1);
    }

    /// #3148: under a hot scope (the evaluation of a call reached twice) a
    /// first bind is kept, hot, so a subtree evaluated repeatedly is bound
    /// once rather than once per round.
    #[cfg(feature = "std")]
    #[test]
    fn test_bound_body_first_use_under_hot_scope_is_kept_3148() {
        let bound = BoundBody::default();
        {
            let _scope = retention_scope::enter(retention_scope::Scope::Hot);
            bound
                .get_or_try_init(|| Ok::<_, ()>(Rc::new(Expr::Identity)))
                .unwrap();
        }
        assert!(bound.available().is_some());
        assert!(bound.is_hot());
    }

    /// #3148: a static probe shares the cache but is not a reach. Counting
    /// it made the evaluation after every probe a second reach, so the whole
    /// tree the probe's route evaluated once was kept (hot).
    #[test]
    fn test_bound_body_probe_is_not_a_reach_3148() {
        let bound = BoundBody::default();
        let mut binds = 0usize;
        let mut bind = || {
            binds += 1;
            Ok::<_, ()>(Rc::new(Expr::Identity))
        };
        let probed = bound.probe(&mut bind).unwrap();
        let _ = bound.probe(&mut bind).unwrap();
        assert!(!bound.is_hot(), "probes alone never make a node hot");
        let first = bound.get_or_try_init(&mut bind).unwrap();
        // A `no_std` build holds nothing (#5422), so a probed body is gone
        // once its caller lets go and every evaluation binds again.
        #[cfg(feature = "std")]
        assert!(
            Rc::ptr_eq(&probed, &first),
            "evaluation reuses the probed body"
        );
        assert!(
            !bound.is_hot(),
            "the evaluation after a probe is the first reach"
        );
        bound.get_or_try_init(&mut bind).unwrap();
        assert!(bound.is_hot(), "the second evaluation is");
        #[cfg(feature = "std")]
        assert_eq!(binds, 1);
        #[cfg(not(feature = "std"))]
        {
            // Two probes and two evaluations, each binding afresh.
            assert_eq!(binds, 4);
            drop(probed);
        }
    }

    /// #3148 review: pruning is amortised. A scope whose own entries are
    /// mostly live, running a loop whose fresh nodes each die at once, used
    /// to free exactly one dead entry per prune and rescan the whole list on
    /// every push -- quadratic in the loop count.
    #[cfg(feature = "std")]
    #[test]
    fn test_retention_scope_prune_is_amortised_3148() {
        let _scope = retention_scope::enter(retention_scope::Scope::Cold);
        let bind = || Ok::<_, ()>(Rc::new(Expr::Identity));
        let live: Vec<BoundBody> = (0..1_000)
            .map(|_| {
                let bound = BoundBody::default();
                bound.get_or_try_init(bind).unwrap();
                bound
            })
            .collect();
        let before = retention_scope::SCANNED.with(core::cell::Cell::get);
        for _ in 0..20_000 {
            BoundBody::default().get_or_try_init(bind).unwrap();
        }
        let scanned = retention_scope::SCANNED.with(core::cell::Cell::get) - before;
        assert!(
            scanned < 10 * 21_000,
            "prune examined {scanned} entries for 20,000 pushes"
        );
        assert!(live.iter().all(|bound| bound.available().is_some()));
    }

    /// #3148: a scope never keeps a body alive past its node. A node rebuilt
    /// per iteration inside one long call (an `as` body's substituted copy)
    /// frees its body when it drops, and the scope's list of dead entries is
    /// pruned instead of growing with the iteration count.
    #[cfg(feature = "std")]
    #[test]
    fn test_retention_scope_frees_dropped_nodes_and_prunes_3148() {
        let _scope = retention_scope::enter(retention_scope::Scope::Cold);
        let before = retention_scope::registered();
        let mut last = None;
        for _ in 0..10_000 {
            let bound = BoundBody::default();
            let body = bound
                .get_or_try_init(|| Ok::<_, ()>(Rc::new(Expr::Identity)))
                .unwrap();
            last = Some(Rc::downgrade(&body));
        }
        assert_eq!(
            last.unwrap().strong_count(),
            0,
            "a dropped node's body is freed with the scope still open"
        );
        let growth = retention_scope::registered() - before;
        assert!(
            growth <= 64,
            "dead entries must be pruned, not accumulate: {growth} registered"
        );
    }

    /// Same invariant as [`test_bound_body_is_invisible_to_eq_and_debug_1371`],
    /// for [`FuncDefBound`] (#2094) -- and additionally covers that a
    /// *depth-mismatched* cache entry is just as invisible as an empty one,
    /// since `FuncDefBound` (unlike `BoundBody`) can hold a populated-but-
    /// stale entry rather than only empty-or-fresh.
    #[test]
    fn test_func_def_bound_is_invisible_to_eq_and_debug_2094() {
        let def = |bound| Expr::FuncDef {
            name: "f".into(),
            params: Vec::new(),
            body: Box::new(Expr::Identity),
            then: Box::new(Expr::Identity),
            bound,
        };
        let cold = def(FuncDefBound::default());

        let warm_bound = FuncDefBound::default();
        let _ = warm_bound.get_or_init_at(0, || Rc::new(Expr::Identity));
        let warm = def(warm_bound);

        let stale_bound = FuncDefBound::default();
        let _ = stale_bound.get_or_init_at(99, || Rc::new(Expr::Identity));
        let stale = def(stale_bound);

        for (label, other) in [("warm", &warm), ("stale", &stale)] {
            assert_eq!(cold, *other, "the cache must not affect equality ({label})");
            assert_eq!(
                format!("{cold:?}"),
                format!("{other:?}"),
                "the cache must not affect Debug output ({label})"
            );
        }
    }

    /// #8394: bit-packed `PipeFlags` keeps every flag independent, inherits settled `false`s
    /// (and never `true`s) onto tail copies/views, and resets on clone or `make_mut`.
    #[test]
    fn pipe_flags_packed_memos_stay_independent_and_inherit_false_8394() {
        let mut pipe = PipeStages::from(vec![Expr::Identity; 4]);
        // Settling each new flag to `true` must not leak into any other slot.
        assert!(pipe.holds_retrying_pattern_bind_or_init(|_| true));
        assert!(pipe.holds_retrying_pattern_bind_or_init(|_| unreachable!("memoized")));
        assert!(!pipe.holds_var_or_init(|_| false));
        assert!(!pipe.rest_streams_before_last_or_init(|_| false));
        assert!(pipe.rest_streams_or_init(|_| true));
        assert!(pipe.rest_streams_or_init(|_| unreachable!("memoized")));
        // Independent from the earlier slots.
        assert!(!pipe.needs_path_context_or_init(|_| false));
        assert!(pipe.holds_bind_or_init(|_| true));
        // A tail copy inherits settled `false`s and leaves `true`s unset.
        let copy = pipe.tail_copy(1, |_| 0, |_| 0);
        assert!(!copy.holds_var_or_init(|_| unreachable!("inherited false")));
        assert!(!copy.rest_streams_before_last_or_init(|_| unreachable!("inherited false")));
        assert!(!copy.needs_path_context_or_init(|_| unreachable!("inherited false")));
        assert!(
            !copy.holds_retrying_pattern_bind_or_init(|_| false),
            "true is not inherited"
        );
        assert!(
            !copy.rest_streams_or_init(|_| false),
            "true is not inherited"
        );
        // Clone and `make_mut` start fresh.
        let cloned = pipe.clone();
        assert!(!cloned.holds_retrying_pattern_bind_or_init(|_| false));
        assert!(cloned.holds_var_or_init(|_| true));
        pipe.make_mut().push(Expr::Identity);
        assert!(!pipe.holds_retrying_pattern_bind_or_init(|_| false));
        assert!(pipe.rest_streams_before_last_or_init(|_| true));
    }
}
