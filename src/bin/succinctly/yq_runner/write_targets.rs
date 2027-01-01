//! Which paths a write touches, and what it does to each.

use super::*;

// `is_alias_sensitive_assign` (and its `contains_assign` half) moved into the
// library (`jq::is_alias_sensitive_assign`, #1351) so the alias-identity
// redirect's `|=` terminal rule and this file's alias-sync/presentation gates
// read one definition.

/// One step of a *statically resolvable* write path (#870).
///
/// A negative index is kept exactly as written: `-1` only means anything
/// relative to the container it lands in, so
/// [`reconcile_presentation_at_depth`] resolves it once it has that
/// container in hand.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum PathStep {
    Key(String),
    Index(i64),
    /// Every member of the node at the path (`.[]`): a write of a closed literal through it
    /// (`.[] |= [1]`) reaches each child, whichever key or slot it holds (#7236). Only
    /// [`collect_write_targets`] makes one, for `=` and `|=` with a closed literal, alone or beside
    /// other writes of the pipe.
    Each,
    /// A spelled integer key (`.m[0x1]`, `.s[01]`, #7999) as the AST names it: the key of that
    /// text in a mapping, the slot of that value anywhere else. [`collect_write_targets`]
    /// resolves it against the document into a [`PathStep::Key`] or [`PathStep::Index`] before
    /// anything else reads the path, and `chained_write_stages` into the index.
    Spelled(i64, String),
}

/// What a write did at the path it resolved to (#870).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WriteKind {
    /// `=`, `|=`, a compound assign or `//=`: the node **at** the path was
    /// rewritten in place.
    Set,
    /// `del(...)`: the node at the path was removed from its parent, so the
    /// parent's later children all shifted down one slot.
    Del,
}

/// Structural shape of a wholesale array write at a [`WriteTarget`] (#7070, #8770, #7236).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ArrayWriteShape {
    None,
    /// Appends one string literal (`+= "z"`, `|= . + "z"`, `= PATH + "z"`, #7070): yq copies the
    /// quote style of the sequence's first element onto it.
    AppendsString,
    /// Reverses the sequence in place: `|= reverse` (#8770) or `= (PATH | reverse)` (#2511).
    Reverses,
    /// Keeps one run of the sequence in place: `|= .[S:E]` or `= (PATH | .[S:E])` (#2511).
    Slices(Option<i64>, Option<i64>),
    /// Builds a sequence directly from static indices of the sequence itself: `|= [.[1], .[0]]`
    /// or `= [.a[1], .a[0]]` (#7236).
    Indices(Box<[i64]>),
    /// Pipe update containing a bare closed-literal stage (`|= (... | [7, 8, 9] | ...)`, #8462).
    PipeLiteral,
}

impl ArrayWriteShape {
    /// Whether this shape rearranges elements by exact index without making new non-null values.
    pub(super) fn is_reshape(&self) -> bool {
        matches!(self, Self::Reverses | Self::Slices(..) | Self::Indices(_))
    }

    /// The shape of a stage that rearranges its input without making any element.
    pub(super) fn of_reshape(expr: &Expr) -> Self {
        match strip_parens(expr) {
            Expr::Builtin(Builtin::Reverse) => Self::Reverses,
            Expr::Slice { start, end, .. } => Self::Slices(*start, *end),
            Expr::Array(inner) => Self::indices_of(&[], inner),
            _ => Self::None,
        }
    }

    /// Static index selection `[PREFIX[i0], PREFIX[i1], ...]` (#7236).
    fn indices_of(prefix: &[PathStep], inner: &Expr) -> Self {
        array_literal_items(inner)
            .into_iter()
            .map(|item| {
                let mut steps = Vec::new();
                if !static_path_steps(item, &mut steps)
                    || steps.len() != prefix.len() + 1
                    || steps[..prefix.len()] != *prefix
                {
                    return None;
                }
                match steps.last() {
                    Some(PathStep::Index(idx)) => Some(*idx),
                    _ => None,
                }
            })
            .collect::<Option<Vec<i64>>>()
            .filter(|indices| !indices.is_empty())
            .map_or(Self::None, |indices| {
                Self::Indices(indices.into_boxed_slice())
            })
    }

    /// The shape of `PATH = value` when `value` is `PATH` itself rearranged (#2511, #7236).
    pub(super) fn of_self_reshape(path: &Expr, value: &Expr) -> Self {
        let mut written = Vec::new();
        if !static_path_steps(path, &mut written) {
            return Self::None;
        }
        match strip_parens(value) {
            Expr::Pipe(stages) => {
                let mut source = Vec::new();
                match stages.split_last() {
                    Some((last, read))
                        if read.iter().all(|s| static_path_steps(s, &mut source))
                            && written == source =>
                    {
                        Self::of_reshape(last)
                    }
                    _ => Self::None,
                }
            }
            Expr::Array(inner) => Self::indices_of(&written, inner),
            _ => Self::None,
        }
    }

    /// For each result element of a `len`-element sequence so rearranged, the slot it came from
    /// (`None` for an out-of-bounds index that yields `null`).
    pub(super) fn sources(&self, len: usize) -> Option<Vec<Option<usize>>> {
        match self {
            Self::Reverses => Some((0..len).rev().map(Some).collect()),
            Self::Slices(start, end) => {
                let bound = |b: i64| {
                    let from_end = usize::try_from(b.unsigned_abs()).unwrap_or(usize::MAX);
                    if b < 0 {
                        len.saturating_sub(from_end)
                    } else {
                        from_end.min(len)
                    }
                };
                let start = start.map_or(0, bound);
                Some(
                    (start..end.map_or(len, bound).max(start))
                        .map(Some)
                        .collect(),
                )
            }
            Self::Indices(indices) => {
                Some(indices.iter().map(|&idx| resolve_index(idx, len)).collect())
            }
            Self::None | Self::AppendsString | Self::PipeLiteral => None,
        }
    }
}

/// A path a write actually touched, plus what it did there (#870).
#[derive(Clone, Debug)]
pub(super) struct WriteTarget {
    pub(super) path: Vec<PathStep>,
    pub(super) kind: WriteKind,
    /// The written value is a closed literal — it reads nothing from the
    /// document, so every node it produces is freshly constructed and can
    /// have inherited no presentation from anything. See
    /// [`is_closed_literal`].
    pub(super) fresh: bool,
    /// The written value is another node of the document (`= .j`, `= $x`), not a closed literal:
    /// in yq it brings that node's own presentation along (#4113).
    pub(super) copies: bool,
    /// Which write of the pipe this is, in execution order (#2512). The paths of one
    /// `del(.arr[0], .arr[2])` share a stage and name slots of the same array; a later stage's
    /// static index is read after every earlier `del` has renumbered it.
    pub(super) stage: usize,
    /// Structural shape of a wholesale array write at this path (#7070, #8770).
    pub(super) array_shape: ArrayWriteShape,
    /// #8137: the keys the written value spells as string literals (`= {"1": 5}`), when one of
    /// them reads as another type once plain; see [`mark_string_keys`].
    pub(super) literal_keys: Option<Box<LiteralKeys>>,
    /// #8137: the positions in `path` of a [`PathStep::Key`] resolved from an integer the filter
    /// spells (`.m[0x1]`, [`resolve_spelled_steps`]), which yq makes an integer key, not a string.
    pub(super) spelled_keys: Vec<usize>,
}

/// Collect the [`PathStep`]s of a *static* navigation chain, returning
/// `false` for anything whose resolved path is not a single, document-
/// independent sequence known from the AST alone.
///
/// Accepts exactly `Identity`/`Field`/`Index` chained through `Pipe`, plus
/// the `Paren`/`Optional` wrappers [`is_alias_sensitive_assign`] already
/// unwraps. Everything else — `Iterate` (`.[]`), a computed key
/// (`IndexExpr`), a slice, a `Comma`, a function call — is rejected, and
/// its caller falls back to the pre-#870 lockstep walk.
///
/// Constant keys never need special handling here: the parser folds
/// `.["a"]` into [`Expr::Field`] and `.[0]` into [`Expr::Index`] (see
/// [`Expr::IndexExpr`]'s own doc comment), so a static chain is always
/// spelled with those two variants. [`Expr::Index`]'s `key` slot only
/// carries a *spelling* for `path()` output; `idx` is what navigation —
/// and therefore reconciliation — actually uses.
/// The elements of an array literal's body: the parser stores `[a, b]` as
/// `Array(Comma([a, b]))` and a one-element `[a]` as `Array(a)`.
pub(super) fn array_literal_items(inner: &Expr) -> Vec<&Expr> {
    match inner {
        Expr::Comma(items) => items.iter().collect(),
        single => vec![single],
    }
}

/// [`static_path_steps`] for a path spelled as an array literal of string
/// and integer literals (`["arr", 0]`), the form `setpath`/`delpaths` take.
pub(super) fn literal_path_steps(expr: &Expr, out: &mut Vec<PathStep>) -> bool {
    let Expr::Array(inner) = expr else {
        return false;
    };
    array_literal_items(inner).iter().all(|item| match item {
        Expr::Literal(Literal::String(key)) => {
            out.push(PathStep::Key(key.to_string()));
            true
        }
        Expr::Literal(Literal::Int(idx)) => {
            out.push(PathStep::Index(*idx));
            true
        }
        // The parser keeps an integer literal's spelling (`NumberLiteral`,
        // #1008); only a plain integer spelling names an index.
        Expr::Literal(Literal::NumberLiteral(_, text)) => match text.parse::<i64>() {
            Ok(idx) => {
                out.push(PathStep::Index(idx));
                true
            }
            Err(_) => false,
        },
        _ => false,
    })
}

pub(super) fn static_path_steps(expr: &Expr, out: &mut Vec<PathStep>) -> bool {
    static_path_steps_each(expr, false, out)
}

/// [`static_path_steps`], reading `.[]` as a [`PathStep::Each`] when `each` is set (#7236).
pub(super) fn static_path_steps_each(expr: &Expr, each: bool, out: &mut Vec<PathStep>) -> bool {
    static_path_steps_each_spelled(expr, each, out, None)
}

/// [`static_path_steps_each`], optionally recording step indices of spelled-null bracket keys
/// (`.m[~]`, `.m[Null]`, #8107, #4136) so [`mark_written_keys`] leaves them bare while quoting
/// string-literal `.m["~"]`/`.m["Null"]`.
fn static_path_steps_each_spelled(
    expr: &Expr,
    each: bool,
    out: &mut Vec<PathStep>,
    mut spelled: Option<&mut Vec<usize>>,
) -> bool {
    match expr {
        Expr::Identity => true,
        Expr::Iterate if each => {
            out.push(PathStep::Each);
            true
        }
        Expr::Field(name) => {
            out.push(PathStep::Key(name.clone()));
            true
        }
        Expr::Index { idx, .. } => {
            out.push(PathStep::Index(*idx));
            true
        }
        // #2126: `del(.["a"][0])` keeps the bracket form; it is `del(.a[0])` to the reconcile.
        // #7999: a spelled integer key is a field or an index, which the document decides.
        // #8484: substituted integer literals (`0 as $i | del(.[$i])`) stay `IndexExpr` too.
        Expr::IndexExpr { target, key } => {
            let Some(step) = static_comma_key_step(key) else {
                return false;
            };
            let is_spelled_null = matches!(
                strip_parens(key),
                Expr::Literal(Literal::String(s))
                    if s.time_mark() != jq::TimeMark::Text && key_reads_as_non_string(s)
            );
            static_path_steps_each_spelled(target, each, out, spelled.as_deref_mut()) && {
                if let Some(spelled) = spelled.filter(|_| is_spelled_null) {
                    spelled.push(out.len());
                }
                out.push(step);
                true
            }
        }
        // #3551: bare `first` is yq's path step to a sequence's element 0
        // (`del(first)` on `[1,2]` is `[2]`), so a delete through it shifts
        // the same positions `del(.[0])` does. Without this arm the
        // reconcile gave up on the write and fell back to positional
        // lockstep, which put `# one` on what had been the second item and
        // swapped anchors. A mapping never reaches a write through `first`
        // (the evaluator refuses it), and on an empty sequence, a scalar or
        // `null` it names no path, so the document -- and the reconcile --
        // is untouched either way.
        Expr::Builtin(Builtin::First) => {
            out.push(PathStep::Index(0));
            true
        }
        Expr::Paren(inner) | Expr::Optional(inner) => {
            static_path_steps_each_spelled(inner, each, out, spelled)
        }
        Expr::Pipe(stages) => stages
            .iter()
            .all(|s| static_path_steps_each_spelled(s, each, out, spelled.as_deref_mut())),
        _ => false,
    }
}

/// The path whose key or slot `del(lhs)` removes when `lhs` ends in a run of slices (#8461), or
/// `None` for any other `lhs`.
///
/// yq's `del(X[S:T])`, and any longer run (`X[S:T][U:V]`, `X | .[S:T]`), removes `X` itself rather
/// than the sliced elements (`yq_del_slice_outcome` in the evaluator, #1116/#1219), so the
/// reconcile has to see a `del` of `X`: without it a sequence's later elements keep the comments
/// and anchors of the slot they moved into.
///
/// `None` also for a run with nothing in front of it (`del(.[0:1])` is a no-op in yq) and for a
/// prefix that is not static. A computed bound may produce no value and so delete nothing. In a
/// sequence the reconcile notices that from the length it gets back, but a mapping key it would
/// take for removed and written again, so a computed bound is read only after an index.
pub(super) fn del_slice_run_prefix(lhs: &Expr) -> Option<Vec<PathStep>> {
    fn leaves<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match expr {
            Expr::Paren(inner) | Expr::Optional(inner) => leaves(inner, out),
            Expr::Pipe(stages) => stages.iter().for_each(|s| leaves(s, out)),
            other => out.push(other),
        }
    }
    let mut steps = Vec::new();
    leaves(lhs, &mut steps);
    let mut cut = steps.len();
    let mut computed = false;
    while let Some(last) = steps[..cut].last() {
        match last {
            Expr::Slice { .. } => {}
            // The yq parser's `E[S:T]` with a computed bound: `E | .[S:T]` (#8438).
            Expr::SliceExpr { target, .. } if matches!(**target, Expr::Identity) => {
                computed = true;
            }
            _ => break,
        }
        cut -= 1;
    }
    if cut == steps.len() {
        return None;
    }
    let mut path = Vec::new();
    if !steps[..cut].iter().all(|s| static_path_steps(s, &mut path)) {
        return None;
    }
    match path.last() {
        Some(PathStep::Index(_)) => Some(path),
        Some(_) if !computed => Some(path),
        _ => None,
    }
}

/// `expr` without its enclosing parentheses.
pub(super) fn strip_parens(expr: &Expr) -> &Expr {
    match expr {
        Expr::Paren(inner) => strip_parens(inner),
        other => other,
    }
}

/// Whether `value` is a `+` or `*` chain whose leftmost operand is `path` (`.a = .a + ...`,
/// `.a = .a * ...`, `.a = (.a + ["z"]) + ["w"]`, #7070): such a write extends `path` itself
/// rather than copying another container's flow style onto an empty `[]` / `{}`.
fn is_self_merge_assign(path: &Expr, value: &Expr) -> bool {
    let target = strip_parens(path);
    let mut cur = strip_parens(value);
    let mut saw_merge = false;
    while let Expr::Arithmetic {
        op: ArithOp::Add | ArithOp::Mul(_),
        left,
        ..
    } = cur
    {
        saw_merge = true;
        cur = strip_parens(left);
    }
    saw_merge && cur == target
}

/// Whether `expr` is a string literal written in the filter (`"z"`), parentheses aside (#7070).
fn is_string_literal(expr: &Expr) -> bool {
    matches!(strip_parens(expr), Expr::Literal(Literal::String(_)))
}

/// Whether `expr` produces a value that reads nothing from the document, so
/// every node in it is freshly constructed (#870).
///
/// Real yq carries presentation on node identity: `.o = {"a": "1"}` drops
/// `a`'s old comment because the `"1"` in the filter is a *new* scalar node,
/// while `.o = {"a": .o.a}` keeps it because that one is the original node
/// arriving by a different route (both verified against yq v4.53.3).
/// Provable closedness is the half of that distinction reachable without a
/// shared-node value model (#1351 closed the alias half of that model with a
/// path redirect, not a shared node, so this half still stands alone).
///
/// Deliberately one-directional: `true` means "certainly constructed", and
/// anything not on this list answers `false` even when it happens to be
/// closed. A false `true` would *discard* presentation the document really
/// owns, so the burden of proof sits on the destructive answer.
/// Whether an `Expr::Update` body replaces its target with a fresh literal (#6861, #8462).
fn update_replaces_with_literal(expr: &Expr) -> bool {
    let id_lit = |e: &Expr| match strip_parens(e) {
        Expr::Assign { path, value } => {
            matches!(strip_parens(path), Expr::Identity) && is_closed_literal(value)
        }
        Expr::Builtin(Builtin::SetPath(p, v)) => {
            matches!(strip_parens(p), Expr::Array(i) if array_literal_items(i).is_empty())
                && is_closed_literal(v)
        }
        _ => false,
    };
    match strip_parens(expr) {
        Expr::Pipe(stages) => is_closed_literal(expr) || stages.iter().any(id_lit),
        Expr::Builtin(Builtin::ToString) => true,
        other => is_closed_literal(other) || builds_bool(other) || id_lit(other),
    }
}

pub(super) fn is_closed_literal(expr: &Expr) -> bool {
    match expr {
        Expr::Literal(_) => true,
        Expr::Array(inner) | Expr::Paren(inner) | Expr::Negate(inner) => is_closed_literal(inner),
        Expr::Comma(parts) => parts.iter().all(is_closed_literal),
        // `[1] | .` reads nothing either: the stages after the first only pass it on (#7236). `debug`
        // is one of them, as in `is_value_identity_stage`.
        Expr::Pipe(stages) => match stages.split_first() {
            Some((first, rest)) => {
                is_closed_literal(first)
                    && rest
                        .iter()
                        .all(|s| is_value_identity_stage(strip_parens(s)))
            }
            None => false,
        },
        Expr::Arithmetic { left, right, .. } => is_closed_literal(left) && is_closed_literal(right),
        Expr::Object(entries) => entries.iter().all(|e| {
            let key_closed = match &e.key {
                ObjectKey::Literal(_) => true,
                ObjectKey::Bare => false,
                ObjectKey::Expr(k) => is_closed_literal(k),
            };
            key_closed && is_closed_literal(&e.value)
        }),
        _ => false,
    }
}

/// Whether `expr` ends in a comparison or a boolean operator, whose result yq builds as a new
/// node: `.a = (.b == 1)` writes `true` over an `a: True` it equals, as a literal does (#8524).
/// `//` is not one, it hands on the node it picked.
pub(super) fn builds_bool(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => builds_bool(inner),
        Expr::Pipe(stages) => stages.last().is_some_and(builds_bool),
        Expr::Compare { .. } | Expr::And(..) | Expr::Or(..) | Expr::Not => true,
        _ => false,
    }
}

/// Whether the filter was parsed with `--jq-extensions`, whose `{name: v}` spells a key as a bare
/// identifier the AST keeps as a literal key (#8137): [`KeyShape::of`] then knows nothing.
pub(super) static JQ_EXTENSION_KEYS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Whether a key spelled `key` would read back as another type than a string if it were written
/// plain: what go-yaml's encoder quotes a string for (#8137).
pub(super) fn key_reads_as_non_string(key: &str) -> bool {
    go_yaml_resolved_tag(key) != "!!str"
}

/// The keys a mapping construction in the filter spells as string literals (#8137), with the shape
/// of the value under each: `{"1": {"2": 5}}` gives `1` and, under it, `2`. Only a mapping
/// construction every key of which is a distinct string literal says anything; nothing is known
/// about any other value, a sequence construction included, whose elements a generator or `empty`
/// puts out of step with the values it makes (`[.l[], {"1": 5}]`).
#[derive(Clone, Debug)]
pub(super) enum KeyShape {
    /// A mapping construction: each key it spells as a string literal, with its value's shape.
    Object(Vec<(String, Self)>),
    /// Anything else.
    Opaque,
}

impl KeyShape {
    pub(super) fn of(expr: &Expr) -> Self {
        Self::single(expr).unwrap_or(Self::Opaque)
    }

    /// The shape of `expr` when it is certain to yield exactly one value: a literal scalar
    /// ([`Self::Opaque`], no keys of its own) or a mapping construction every value of which is one
    /// such in turn. `None` for anything else. A value that can yield nothing (`.e[]`,
    /// `select(false)`) leaves the document as it was, keys and all, and one that reads the
    /// document (`.a`) can yield nothing or several, so a construction with one says nothing.
    pub(super) fn single(expr: &Expr) -> Option<Self> {
        match expr {
            Expr::Paren(inner) => Self::single(inner),
            Expr::Literal(_) => Some(Self::Opaque),
            // Under `--jq-extensions` a bare identifier (`{true: 5}`) is a literal key too, which yq
            // reads as the bool it spells, and the tree cannot tell it from `"true"`.
            Expr::Object(_) if JQ_EXTENSION_KEYS.load(std::sync::atomic::Ordering::Relaxed) => None,
            // A key spelled any other way can have the same text as a literal one (`{"1": 5, 1: 6}`,
            // `{"1": 5, (1): 6}`, where yq keeps the integer key), and a literal key written twice
            // takes its last value (`{"a": {"1": 5}, "a": .x}`), so a construction with either says
            // nothing about its keys.
            Expr::Object(entries) => {
                let mut seen = std::collections::HashSet::new();
                entries
                    .iter()
                    .map(|entry| match &entry.key {
                        ObjectKey::Literal(key) if seen.insert(key.as_str()) => {
                            Some((key.clone(), Self::single(&entry.value)?))
                        }
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()
                    .map(Self::Object)
            }
            _ => None,
        }
    }

    /// Whether some key of the shape reads as another type once plain, so has to be marked.
    pub(super) fn needs_marks(&self) -> bool {
        match self {
            Self::Object(entries) => entries
                .iter()
                .any(|(key, value)| key_reads_as_non_string(key) || value.needs_marks()),
            Self::Opaque => false,
        }
    }

    /// Mark in `tree` each key of `value` the shape spells as a string literal and the write
    /// leaves a string: every one `pristine` (the node the construction was written into, `None`
    /// for one it replaced) did not hold, and the held ones `how` says yq re-creates
    /// ([`KeyWrite`], #8161).
    pub(super) fn mark(
        &self,
        value: &OwnedValue,
        tree: &mut CommentTree,
        pristine: Option<&OwnedValue>,
        how: KeyWrite,
    ) {
        if let (Self::Object(entries), OwnedValue::Object(members)) = (self, value) {
            let held = match pristine {
                Some(OwnedValue::Object(held)) => Some(held),
                _ => None,
            };
            for (key, shape) in entries {
                let Some(member) = members.get(key) else {
                    continue;
                };
                // `Some(below)`: mark the key and go on under it, comparing with `below`.
                let step = match (held.and_then(|held| held.get(key)), how) {
                    // yq's `*?` creates no key, so one in the result is not its string.
                    (
                        None,
                        KeyWrite::Merge {
                            only_existing: true,
                            ..
                        },
                    ) => None,
                    (None, _) => Some((true, None)),
                    // yq's `+` takes the new value whole under a key that is the same string.
                    // One spelled like another type may be the document's integer, beside which
                    // yq adds the string key, and the DOM holds only one of the two.
                    (Some(_), KeyWrite::Add) => {
                        (!key_reads_as_non_string(key)).then_some((false, None))
                    }
                    // yq's `*n` writes only what the document lacks, under a held key too.
                    (Some(below), KeyWrite::Merge { only_new: true, .. }) => {
                        Some((false, Some(below)))
                    }
                    // yq's `*` writes the construction's key node over the held one, so the held
                    // key is the construction's string. It drops the key's anchor, which the
                    // tree keeps, so an anchored key stays as it was.
                    (
                        Some(below),
                        KeyWrite::Merge {
                            only_new: false, ..
                        },
                    ) => Some((tree.key_anchor(key).is_none(), Some(below))),
                    (Some(_), KeyWrite::Replace | KeyWrite::Other) => None,
                };
                let Some((mark, below)) = step else {
                    continue;
                };
                if mark && key_reads_as_non_string(key) {
                    tree.mark_key_as_string(key);
                }
                if shape.needs_marks() {
                    if let Some(child) = tree.field_mut_or_insert(key) {
                        shape.mark(member, child, below, how);
                    } // patchcov: coverage tolerate-line reason="unreachable: an object value never has an array tree, so the child is always there (#8137)"
                }
            }
        }
    }
}

/// What a write does with a key of the node at its path that its value spells too (#8161).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeyWrite {
    /// `=`, `|=`, `setpath`: the value replaces the node, so every key of it is the value's own.
    Replace,
    /// `+=`: a shallow add, which appends to a sequence and adds to a mapping.
    Add,
    /// `*=`: a deep merge. With `only_new` (`*=n`) it leaves what is there, and with
    /// `only_existing` (`*=?`) it creates no key.
    Merge { only_new: bool, only_existing: bool },
    /// Any other compound assignment: a held key is left alone.
    Other,
}

impl KeyWrite {
    fn of_compound(op: &AssignOp) -> Self {
        match op {
            AssignOp::Add => Self::Add,
            AssignOp::Mul(flags) => Self::Merge {
                only_new: flags.only_new,
                only_existing: flags.only_existing,
            },
            AssignOp::Sub | AssignOp::Div | AssignOp::Mod => Self::Other,
        }
    }
}

/// The keys a write's value spells as string literals ([`KeyShape`], #8137), and what the write
/// does with a key the node already held ([`KeyWrite`]).
#[derive(Clone, Debug)]
pub(super) struct LiteralKeys {
    pub(super) shape: KeyShape,
    pub(super) how: KeyWrite,
}

impl LiteralKeys {
    /// `None` when no key of `value` needs marking, which is every write but a rare one.
    pub(super) fn of(value: &Expr, how: KeyWrite) -> Option<Box<Self>> {
        let shape = KeyShape::of(value);
        shape.needs_marks().then(|| Box::new(Self { shape, how }))
    }

    pub(super) fn replaces(&self) -> bool {
        self.how == KeyWrite::Replace
    }

    /// [`KeyShape::mark`] on the node at the write's path. `+=` on a sequence appends the value as
    /// one new element (`.m += {"1": 5}` over `m: [1]`), whose keys are all the value's own
    /// (#8161); an appended sequence is [`KeyShape::Opaque`] and marks nothing. In a document
    /// [`mark_string_keys`] marks as before #8161 (`as_before`), a held key is left alone
    /// whatever the write.
    pub(super) fn mark(
        &self,
        result: &OwnedValue,
        tree: &mut CommentTree,
        pristine: Option<&OwnedValue>,
        as_before: bool,
    ) {
        let how = match self.how {
            KeyWrite::Add | KeyWrite::Merge { .. } if as_before => KeyWrite::Other,
            how => how,
        };
        match (result, pristine) {
            (OwnedValue::Array(items), Some(OwnedValue::Array(held))) if how == KeyWrite::Add => {
                if let Some(last) = items.last().filter(|_| items.len() == held.len() + 1) {
                    if let Some(child) = tree.item_mut_or_fill(held.len(), items.len()) {
                        self.shape.mark(last, child, None, KeyWrite::Replace);
                    } // patchcov: coverage tolerate-line reason="unreachable: an array value has an array tree of its length, a silent one or a leaf, so the slot is always there (#8161)"
                }
            }
            _ => self.shape.mark(result, tree, pristine, how),
        }
    }
}

/// Whether some mapping of `value` writes a key twice. The tree holds one entry per key's text for
/// all of them, so a mark meant for one would quote the key of another (#8161).
pub(super) fn writes_a_key_twice(value: &OwnedValue) -> bool {
    match value {
        OwnedValue::Object(members) => {
            members.has_shadows() || members.values().any(writes_a_key_twice)
        }
        OwnedValue::Array(items) => items.iter().any(writes_a_key_twice),
        _ => false,
    }
}

/// Give each of `targets` the string-literal keys of `value` ([`LiteralKeys::of`]). Always `true`,
/// to chain after the push it follows.
fn attach_literal_keys(targets: &mut [WriteTarget], value: &Expr, how: KeyWrite) -> bool {
    if let Some(keys) = LiteralKeys::of(value, how) {
        for target in targets {
            target.literal_keys = Some(keys.clone());
        }
    }
    true
}

/// The integer `text` spells in plain decimal (`0`, `-1`), `None` for any other spelling.
fn plain_index(text: &str) -> Option<i64> {
    text.parse::<i64>().ok().filter(|n| n.to_string() == text)
}

/// Whether a path step naming `key` names it as a string [`mark_string_keys`] has to mark
/// (#8137, #4136). Spelled-null brackets (`.m[~]`, `.m[Null]`) are tracked in `spelled_keys`.
fn path_key_needs_mark(key: &str) -> bool {
    key_reads_as_non_string(key)
}

impl WriteTarget {
    /// Whether this write can create a key [`mark_string_keys`] has to mark.
    fn may_create_string_key(&self) -> bool {
        self.kind == WriteKind::Set
            && (self.literal_keys.is_some()
                || self.path.iter().enumerate().any(|(i, step)| {
                    matches!(step, PathStep::Key(key) if path_key_needs_mark(key))
                        && !self.spelled_keys.contains(&i)
                }))
    }
}

/// Whether `expr` is one single write ([`is_lone_write`]) with nothing but `del`s before and after
/// it. A `del` creates no key, so the keys that write spells are still the ones to mark:
/// `del(.d[0]) | .m = {"1": 6}` writes the string key `"1"` (#9193).
pub(super) fn is_one_write_among_dels(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    let mut writes = stages
        .iter()
        .filter(|stage| !matches!(strip_parens(stage), Expr::Builtin(Builtin::Del(_))));
    matches!((writes.next(), writes.next()), (Some(write), None) if is_lone_write(write))
}

/// Whether `expr` is a single write and nothing else (#8137): one `=`, `|=`, compound assignment,
/// `//=` or `setpath`, with no stage before or after it. Only then is a key absent from the document
/// one the write itself created, and the key the result holds the one the write left: an earlier
/// stage can reorder a sequence the pristine document is matched against by position, rename or
/// fill a node, and a later one can replace the node or write the key again as an integer
/// (`.m["1"] = 5 | .m = {1: 6}`), so [`mark_string_keys`] marks nothing for any other filter,
/// leaving the key bare as before.
///
/// A left side with a `,` in it writes several paths, which can name one key twice, once as an
/// integer and once as a string (`(.m[1], .m["1"]) += "z"`, where yq keeps the integer key), so
/// it is not one write either.
pub(super) fn is_lone_write(expr: &Expr) -> bool {
    let path = match strip_parens(expr) {
        Expr::Assign { path, .. }
        | Expr::Update { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::AlternativeAssign { path, .. } => path,
        Expr::Builtin(Builtin::SetPath(..)) => return true,
        _ => return false,
    };
    !jq::walk::any_subexpr(path, &mut |e| matches!(e, Expr::Comma(_)))
}

/// A string key a `del` removed and a later stage writes again is a string still, quoted where its
/// plain spelling would read as another type (`del(.env[] | select(. == "old")) | .env["8080"] = 1`,
/// #9193). It is not where an integer spells it (`.m[8080] = 1`, `.m += {8080: 1}`), which yq
/// makes an integer key, nor where the node was copied from another, which brings its own keys.
pub(super) fn mark_recreated_string_keys(
    expr: &Expr,
    pristine_tree: &CommentTree,
    result: &OwnedValue,
    tree: &mut CommentTree,
    targets: &[WriteTarget],
) {
    let spelled_as_integer = |key: &str| {
        jq::walk::any_subexpr(expr, &mut |e| {
            matches!(e, Expr::Object(entries) if entries.iter().any(|entry| matches!(
                &entry.key,
                ObjectKey::Expr(spelled) if matches!(
                    static_comma_key_step(spelled),
                    Some(PathStep::Index(n)) if n.to_string() == key
                )
            )))
        })
    };
    // Checked in the order of their cost: nearly every `del` names a key nothing writes again, and
    // looking through all of `targets` for each of them would be quadratic.
    for del in targets.iter().filter(|t| t.kind == WriteKind::Del) {
        let Some((PathStep::Key(key), parent)) = del.path.split_last() else {
            continue;
        };
        if !path_key_needs_mark(key) || !is_recreated_quoted(pristine_tree, result, parent, key) {
            continue;
        }
        let written_otherwise = targets.iter().any(|t| {
            t.kind == WriteKind::Set
                && (t.copies && parent.starts_with(&t.path)
                    || t.path.starts_with(parent)
                        && matches!(t.path.get(parent.len()), Some(PathStep::Index(n)) if n.to_string() == *key))
        });
        if written_otherwise || spelled_as_integer(key) {
            continue;
        }
        if let Some(node) = tree_node_mut(tree, result, parent) {
            node.mark_key_as_string(key);
        }
    }
}

/// Whether `result` holds `key` again in the mapping at `parent`, and the document spelled it
/// with quotes there.
fn is_recreated_quoted(
    pristine_tree: &CommentTree,
    result: &OwnedValue,
    parent: &[PathStep],
    key: &str,
) -> bool {
    let (mut held, mut value) = (pristine_tree, result);
    for step in parent {
        match (step, value) {
            (PathStep::Key(k), OwnedValue::Object(members)) => {
                let Some(member) = members.get(k.as_str()) else {
                    return false;
                };
                (held, value) = (held.field(k), member);
            }
            (PathStep::Index(i), OwnedValue::Array(items)) => {
                let Some(at) = resolve_index(*i, items.len()) else {
                    return false;
                };
                (held, value) = (held.at_index(at), &items[at]);
            }
            _ => return false,
        }
    }
    matches!(value, OwnedValue::Object(members) if members.contains_key(key))
        && (is_quoted_string_style(held.key_style(key))
            || matches!(held.key_style(key), "literal" | "folded"))
}

/// The node of `tree` at `path`, which `result` holds.
fn tree_node_mut<'t>(
    mut tree: &'t mut CommentTree,
    mut result: &OwnedValue,
    path: &[PathStep],
) -> Option<&'t mut CommentTree> {
    for step in path {
        match (step, result) {
            (PathStep::Key(k), OwnedValue::Object(members)) => {
                result = members.get(k.as_str())?;
                tree = tree.field_mut_or_insert(k)?;
            }
            (PathStep::Index(i), OwnedValue::Array(items)) => {
                let at = resolve_index(*i, items.len())?;
                result = &items[at];
                tree = tree.item_mut_or_fill(at, items.len())?;
            }
            _ => return None,
        }
    }
    Some(tree)
}

/// Forgets, in the `tree` of `result`, the own keys that the body of a `|=` or `with` deleted from
/// merging mappings and that `result` holds again (#6838): `.web |= del(.image)` over
/// `web: {<<: *base, image: b}` shows the `image` of `base`, which stays in the `<<` and has nothing of
/// the deleted node's comment or style. The reconcile sees a write to `web` alone. A body with a
/// condition is not followed, nor a target behind an index beside other stages, which may move it.
pub(super) fn forget_own_keys_deleted_in_bodies(
    expr: &Expr,
    result: &OwnedValue,
    tree: &mut CommentTree,
    groups: &[alias_identity::AliasGroup],
) {
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    let alone = stages.len() == 1;
    let hops = groups.iter().map(|(_, slots)| slots.len()).sum::<usize>() + 1;
    for stage in stages {
        let Expr::Update { path, filter } = strip_parens(stage) else {
            continue;
        };
        let deleted = keys_deleted_by_body(filter);
        if deleted.is_empty() {
            continue;
        }
        let targets: Vec<&Expr> = match strip_parens(path) {
            Expr::Comma(branches) => branches.iter().collect(),
            path => vec![path],
        };
        for target in targets {
            let mut above = Vec::new();
            if !static_path_steps_each(target, true, &mut above)
                || !(alone || above.iter().all(|step| matches!(step, PathStep::Key(_))))
            {
                continue;
            }
            for below in &deleted {
                let mut steps = above.clone();
                steps.extend_from_slice(below);
                if !groups.is_empty() {
                    steps = redirect_path_with_live_groups(&steps, groups, &[], hops, false);
                }
                forget_own_key(result, tree, &steps);
            }
        }
    }
}

/// The paths to keys that the update body `body` deletes whatever its input holds, if it is a chain of
/// writes. Not a key that may be no string in the document, which such a `del` leaves alone (#8726).
fn keys_deleted_by_body(body: &Expr) -> Vec<Vec<PathStep>> {
    let mut stages = Vec::new();
    flatten_pipe_stages(body, &mut stages);
    let mut deleted = Vec::new();
    for stage in stages {
        match strip_parens(stage) {
            Expr::Builtin(Builtin::Del(path)) => {
                deleted.extend(static_del_paths(path).into_iter().flatten().filter(|steps| {
                    matches!(steps.last(), Some(PathStep::Key(key)) if !path_key_needs_mark(key))
                }));
            }
            Expr::Identity
            | Expr::Assign { .. }
            | Expr::Update { .. }
            | Expr::CompoundAssign { .. }
            | Expr::AlternativeAssign { .. } => {}
            _ => return Vec::new(),
        }
    }
    deleted
}

/// [`forget_own_keys_deleted_in_bodies`] for the key at the end of `path`, where the mapping there has
/// it as its own after a `<<`.
fn forget_own_key(result: &OwnedValue, tree: &mut CommentTree, path: &[PathStep]) {
    let Some((step, rest)) = path.split_first() else {
        return;
    };
    match (step, result) {
        (PathStep::Key(key), OwnedValue::Object(members)) => {
            let Some(member) = members.get(key.as_str()) else {
                return;
            };
            if !rest.is_empty() {
                if let Some(child) = tree.field_mut_or_insert(key) {
                    forget_own_key(member, child, rest);
                }
                return;
            }
            let own =
                |slot: &MergeSlotRecord| matches!(slot, MergeSlotRecord::Local(k) if k == key);
            let after_merge = tree.meta().merge_record().is_some_and(|record| {
                let mut slots = record.slots.iter();
                slots.any(|slot| matches!(slot, MergeSlotRecord::Merge(_))) && slots.any(own)
            });
            if !after_merge {
                return;
            }
            if let Some(record) = tree.meta_mut().merge_record_mut() {
                record.slots.retain(|slot| !own(slot));
            }
            if let CommentTree::Object(_, _, keys) = tree {
                if let Some(meta) = keys.get_mut(key) {
                    *meta = KeyMeta::default();
                }
            }
            if let Some(child) = tree.field_mut_or_insert(key) {
                *child = CommentTree::empty();
            }
        }
        (PathStep::Index(i), OwnedValue::Array(items)) => {
            if let Some(at) = resolve_index(*i, items.len()) {
                if let Some(child) = tree.item_mut_or_fill(at, items.len()) {
                    forget_own_key(&items[at], child, rest);
                }
            }
        }
        (PathStep::Each, OwnedValue::Array(items)) => {
            for (at, item) in items.iter().enumerate() {
                if let Some(child) = tree.item_mut_or_fill(at, items.len()) {
                    forget_own_key(item, child, rest);
                }
            }
        }
        (PathStep::Each, OwnedValue::Object(members)) if !rest.is_empty() => {
            for (key, member) in members {
                if let Some(child) = tree.field_mut_or_insert(key) {
                    forget_own_key(member, child, rest);
                }
            }
        }
        _ => {}
    }
}

/// #8137: mark in `tree` each key the write created from a string the filter spells: a key its
/// path names (`.m["1"] = 5`, `.m."1" |= 5`, `setpath(["m", "1"]; 5)`, and every key a path
/// creates on its way down), and one a construction it writes spells (`.n = {"1": 5}`,
/// `.m += {"true": 1}`). yq writes such a key as a string, quoted when its plain spelling would
/// read as another type (`"1": 5`); the DOM holds a key as its text only, which on its own reads as
/// a plain key of the document (`1: a`, an integer), so the mark ([`CommentTree::mark_key_as_string`])
/// is what tells the writer it is a string. A key the node already held is the node's own and is
/// not marked (`.m["1"] = 5` over `1: a` keeps the integer key), and nor is one an integer spells
/// (`.m[1] = 5`, `.m[0x1] = 5`), which yq makes an integer key.
pub(super) fn mark_string_keys(
    pristine: &OwnedValue,
    result: &OwnedValue,
    tree: &mut CommentTree,
    targets: &[WriteTarget],
    expands_keys: impl FnOnce() -> bool,
) {
    if !targets.iter().any(WriteTarget::may_create_string_key) {
        return;
    }
    let relative: Vec<(&[PathStep], &WriteTarget)> =
        targets.iter().map(|t| (t.path.as_slice(), t)).collect();
    // #8161: a key is marked over or under a held one only where its text names the node yq
    // matches it with. It does not where `pristine` holds a key the document does not: the text
    // of an alias used as a key (`*k : v`), which yq does not match, or a member a merge key
    // brings in (`<<: {1: a}`). Nor under a key written twice, whose entries share one tree. A
    // document with any alias, merge key or repeated key keeps the earlier behaviour.
    let as_before = expands_keys() || writes_a_key_twice(pristine);
    mark_written_keys(Some(pristine), result, tree, &relative, as_before);
}

/// [`mark_string_keys`] at one node: `pristine` is the node before the write (`None` for one the
/// write created or replaced), `targets` the writes still to descend, each with the steps left.
/// `as_before` says the document has an alias, a merge key or a key written twice (see
/// [`mark_string_keys`]), where only the steps that name a node by its own kind are followed.
fn mark_written_keys(
    pristine: Option<&OwnedValue>,
    result: &OwnedValue,
    tree: &mut CommentTree,
    targets: &[(&[PathStep], &WriteTarget)],
    as_before: bool,
) {
    let here = || {
        targets
            .iter()
            .filter(|(steps, t)| steps.is_empty() && t.kind == WriteKind::Set)
    };
    // A node another node of the document was copied onto (`= .j`) holds that node's keys, which
    // nothing here describes.
    if here().any(|(_, t)| t.copies && t.literal_keys.is_none()) {
        return;
    }
    let replaced =
        here().any(|(_, t)| t.fresh || t.literal_keys.as_ref().is_some_and(|keys| keys.replaces()));
    let pristine = pristine.filter(|_| !replaced);
    for (_, target) in here() {
        if let Some(keys) = &target.literal_keys {
            keys.mark(
                result,
                tree,
                pristine.filter(|_| !keys.replaces()),
                as_before,
            );
        }
    }
    let below = |matches: &dyn Fn(&PathStep) -> bool| -> Vec<(&[PathStep], &WriteTarget)> {
        targets
            .iter()
            .filter_map(|(steps, t)| match steps.split_first() {
                Some((step, rest)) if matches(step) => Some((rest, *t)),
                _ => None,
            })
            .collect()
    };
    match result {
        OwnedValue::Object(members) => {
            let held = match pristine {
                Some(OwnedValue::Object(held)) => Some(held),
                _ => None,
            };
            for (key, member) in members {
                // An integer index names the key of its text in a mapping (`.m[1]["1"] = 5`,
                // #8161). It is passed through only: the key it creates is yq's integer, so
                // `named` below does not count it.
                let child = below(&|step| match step {
                    PathStep::Key(k) => k == key,
                    PathStep::Index(n) => !as_before && n.to_string() == *key,
                    PathStep::Each => true,
                    _ => false,
                });
                if !child.iter().any(|(_, t)| t.may_create_string_key()) {
                    continue;
                }
                // A key the document held is its own, even one a `del` earlier in the pipe
                // removed: yq writes `del(.m["1"]) | .m["1"] = 5` over `1: a` as `1: 5`.
                let new = !held.is_some_and(|held| held.contains_key(key));
                let named = targets.iter().any(|(steps, t)| {
                    t.kind == WriteKind::Set
                        && matches!(steps.first(), Some(PathStep::Key(k)) if k == key)
                        && !t.spelled_keys.contains(&(t.path.len() - steps.len()))
                });
                if new && named && path_key_needs_mark(key) {
                    tree.mark_key_as_string(key);
                }
                let pristine_member = held.filter(|_| !new).and_then(|held| held.get(key));
                if let Some(child_tree) = tree.field_mut_or_insert(key) {
                    mark_written_keys(pristine_member, member, child_tree, &child, as_before);
                } // patchcov: coverage tolerate-line reason="unreachable: an object value never has an array tree, so the child is always there (#8137)"
            }
        }
        OwnedValue::Array(items) => {
            let held = match pristine {
                Some(OwnedValue::Array(held)) => Some(held),
                _ => None,
            };
            for (i, item) in items.iter().enumerate() {
                // Text that spells an integer names a slot of a sequence the document holds
                // (`.a["0"] = {"1": 5}`, #8161).
                let child = below(&|step| match step {
                    PathStep::Index(n) => resolve_index(*n, items.len()) == Some(i),
                    PathStep::Key(k) => {
                        !as_before
                            && held.is_some()
                            && plain_index(k).and_then(|n| resolve_index(n, items.len())) == Some(i)
                    }
                    PathStep::Each => true,
                    _ => false,
                });
                if !child.iter().any(|(_, t)| t.may_create_string_key()) {
                    continue;
                }
                let pristine_item = held.and_then(|held| held.get(i));
                if let Some(child_tree) = tree.item_mut_or_fill(i, items.len()) {
                    mark_written_keys(pristine_item, item, child_tree, &child, as_before);
                } // patchcov: coverage tolerate-line reason="unreachable: an array value has an array tree of its length, a silent one or a leaf, so the slot is always there (#8137)"
            }
        }
        _ => {}
    }
}

pub(super) fn static_comma_key_step(expr: &Expr) -> Option<PathStep> {
    let expr = strip_parens(expr);
    if let Some((idx, text)) = Expr::spelled_int_key(expr) {
        return Some(PathStep::Spelled(idx, text.into()));
    }
    match expr {
        Expr::Literal(Literal::String(key)) => Some(PathStep::Key(key.to_string())),
        Expr::Literal(Literal::Int(idx)) => Some(PathStep::Index(*idx)),
        Expr::Literal(Literal::NumberLiteral(jq::NumberRepr::Int(idx), _)) => {
            Some(PathStep::Index(*idx))
        }
        _ => None,
    }
}

fn push_static_comma_keys(expr: &Expr, out: &mut Vec<PathStep>) -> bool {
    match strip_parens(expr) {
        Expr::Comma(items) => items.iter().all(|item| push_static_comma_keys(item, out)),
        other => {
            let Some(step) = static_comma_key_step(other) else {
                return false;
            };
            out.push(step);
            true
        }
    }
}

/// Expand a `del(...)` target into every concrete static path it names, including static
/// comma-index shapes such as `.s[0, 2]`, `.s[(0, 1), 2]`, and `.s[0, 1][0]` (#8762).
pub(super) fn static_del_paths(lhs: &Expr) -> Option<Vec<Vec<PathStep>>> {
    if let Some(prefix) = del_slice_run_prefix(lhs) {
        return Some(vec![prefix]);
    }
    match lhs {
        Expr::Paren(inner) | Expr::Optional(inner) => static_del_paths(inner),
        Expr::Comma(branches) => {
            let mut all = Vec::new();
            for b in branches {
                all.extend(static_del_paths(b)?);
            }
            Some(all)
        }
        Expr::IndexExpr { target, key } => {
            let Expr::Comma(_) = strip_parens(key) else {
                let mut path = Vec::new();
                return static_path_steps_each(lhs, false, &mut path).then_some(vec![path]);
            };
            let prefixes = static_del_paths(target)?;
            let mut steps = Vec::new();
            if !push_static_comma_keys(key, &mut steps) {
                return None;
            }
            let mut all = Vec::new();
            for prefix in &prefixes {
                for step in &steps {
                    let mut p = prefix.clone();
                    p.push(step.clone());
                    all.push(p);
                }
            }
            Some(all)
        }
        Expr::Pipe(stages) => {
            let mut paths = vec![Vec::new()];
            for stage in stages {
                let tails = static_del_paths(stage)?;
                let mut next = Vec::new();
                for prefix in &paths {
                    for tail in &tails {
                        let mut p = prefix.clone();
                        p.extend(tail.iter().cloned());
                        next.push(p);
                    }
                }
                paths = next;
            }
            Some(paths)
        }
        _ => {
            let mut path = Vec::new();
            static_path_steps_each(lhs, false, &mut path).then_some(vec![path])
        }
    }
}

/// Whether `expr` addresses only the current target or a slice run of it (`.`, `.[1:]`,
/// `.[$i:]`, `. | .[1:]`) without descending into a named child slot (#8462).
fn is_root_or_slice_run(expr: &Expr) -> bool {
    match expr {
        Expr::Identity | Expr::Slice { .. } => true,
        Expr::SliceExpr { target, .. } => is_root_or_slice_run(target),
        Expr::Paren(inner) | Expr::Optional(inner) => is_root_or_slice_run(inner),
        Expr::Pipe(stages) => !stages.is_empty() && stages.iter().all(is_root_or_slice_run),
        _ => false,
    }
}

/// Whether `path` in a self-deleting `Expr::Update` names a non-root slot (`with(.x; del(.[1:]))`,
/// `with(.[0]; del(.[1:]))`), rather than a root no-op (`with(.; del(.[1:]))`,
/// `with(.[1:]; del(.))`) that leaves the root document intact (#8462).
pub(super) fn is_non_root_update_del_path(path: &Expr) -> bool {
    !is_root_or_slice_run(path)
}

/// Whether an `Expr::Update` filter unconditionally self-deletes its target node in yq mode
/// (`with(.x; del(.[1:]))`, `.x |= del(.[1:])`, `with(.x; del(.))`, `with(.x; .[1:] |= del(.))`),
/// so comment and presentation reconciliation treats the update as a deletion of `path` (#8462).
///
/// Uses a strict allowlist for pipe prefixes: only identity-only stages (`.` / `(.)`) may precede
/// the self-deleting stage, so conditional or fan-out prefixes (`select(...)`, `.[]`, etc.) are
/// never misclassified as unconditional deletions.
pub(super) fn is_self_deleting_update_filter(filter: &Expr) -> bool {
    fn is_identity_only(expr: &Expr) -> bool {
        match strip_parens(expr) {
            Expr::Identity => true,
            Expr::Pipe(stages) => !stages.is_empty() && stages.iter().all(is_identity_only),
            _ => false,
        }
    }
    match strip_parens(filter) {
        Expr::Builtin(Builtin::Del(path)) => is_root_or_slice_run(path),
        Expr::Pipe(stages) => {
            for stage in stages {
                if is_self_deleting_update_filter(stage) {
                    return true;
                }
                if !is_identity_only(stage) {
                    return false;
                }
            }
            false
        }
        Expr::Update { path, filter } => {
            is_root_or_slice_run(path) && is_self_deleting_update_filter(filter)
        }
        _ => false,
    }
}

/// Whether `lhs` is a navigation chain that fans out (`.d[]`, `..`) over static steps, which names no
/// one slot and so is no write target (#9187).
///
/// After a `del`, such a write still has to leave the `del`'s targets in the plan: dropping them (the
/// plan is `None` once a stage is not static) falls back to positional lockstep, and every survivor of
/// the removed slot's sequence then prints the presentation of the slot it moved into. A fanned-out
/// update or `sort_keys` rewrites the nodes it reaches in place, so it moves no slot itself.
fn lhs_is_fanout_path(lhs: &Expr) -> bool {
    fn walk(expr: &Expr, fans_out: &mut bool) -> bool {
        match expr {
            Expr::Identity | Expr::Field(_) | Expr::Index { .. } => true,
            Expr::Iterate | Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys => {
                *fans_out = true;
                true
            }
            Expr::Paren(inner) | Expr::Optional(inner) => walk(inner, fans_out),
            Expr::Pipe(stages) => stages.iter().all(|s| walk(s, fans_out)),
            _ => false,
        }
    }
    let mut fans_out = false;
    walk(lhs, &mut fans_out) && fans_out
}

/// Whether `lhs` is a navigation chain that steps below a literal slice (e.g. `.s[0:1][0].y.a`,
/// not a terminal slice like `.s[0][0:]`, #8139).
fn lhs_is_slice_write_path(lhs: &Expr) -> bool {
    fn walk(expr: &Expr, seen_slice: &mut bool, step_after_slice: &mut bool) -> bool {
        match expr {
            Expr::Identity => true,
            Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => {
                if *seen_slice {
                    *step_after_slice = true;
                }
                true
            }
            Expr::Slice { .. } => {
                *seen_slice = true;
                true
            }
            Expr::Paren(inner) | Expr::Optional(inner) => walk(inner, seen_slice, step_after_slice),
            Expr::Pipe(stages) => stages.iter().all(|s| walk(s, seen_slice, step_after_slice)),
            _ => false,
        }
    }
    let (mut seen_slice, mut step_after_slice) = (false, false);
    walk(lhs, &mut seen_slice, &mut step_after_slice) && seen_slice && step_after_slice
}

/// Resolve which paths `expr` writes to, or `None` when any write stage's
/// left-hand side is not a static navigation chain (#870).
///
/// `None` is not an error — it means "reconcile the way it did before
/// #870", which is still correct for every write that doesn't reshuffle
/// positions, and no worse than before for one that does.
///
/// Only expressions [`is_alias_sensitive_assign`] already accepts reach
/// here, so the pass-through arms below mirror its own allow-list exactly:
/// `.`, `select(...)`, `empty`, `debug`/`debug(msg)` rewrite nothing and
/// therefore contribute no target.
///
/// Resolving each stage's left-hand side independently — rather than
/// re-evaluating the pipe against a running document, as an earlier plan
/// for this issue proposed — is exact precisely *because* every accepted
/// path is static: `.arr[0]` denotes `["arr", 0]` whatever the document
/// holds, so no stage's resolution can depend on an earlier stage's write.
/// A path that *would* depend on the document (`.arr[(.i)] = 1`) is
/// rejected by [`static_path_steps`] instead of being resolved against a
/// document that may already be stale.
pub(super) fn collect_write_targets(
    expr: &Expr,
    doc: Option<&OwnedValue>,
) -> Option<Vec<WriteTarget>> {
    collect_write_targets_with_aliases(expr, doc, &[])
}

/// [`collect_write_targets`] with the document's alias groups (#8548, #8762): redirects paths
/// through aliases stage by stage — rebasing the groups past each stage's `del`s and `delpaths`
/// entries — *before* [`resolve_stage_order`] aligns coordinates across stages.
pub(super) fn collect_write_targets_with_aliases(
    expr: &Expr,
    doc: Option<&OwnedValue>,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) -> Option<Vec<WriteTarget>> {
    collect_write_targets_with_aliases_and_int_keys(expr, doc, groups, &[])
}

/// [`collect_write_targets_with_aliases`] with the document's int-keyed mapping paths (#8726):
/// drops no-op `WriteKind::Del` targets that land on an int-keyed mapping entry (which yq leaves
/// untouched) so presentation reconciliation keeps their anchors, aliases, comments, and styles.
pub(super) fn collect_write_targets_with_aliases_and_int_keys(
    expr: &Expr,
    doc: Option<&OwnedValue>,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    int_keys: &[Vec<OwnedValue>],
) -> Option<Vec<WriteTarget>> {
    /// The stage of the next write: one past the last target pushed (a comma `del` pushes
    /// several targets under one stage).
    fn next_stage(out: &[WriteTarget]) -> usize {
        out.last().map_or(0, |t| t.stage + 1)
    }

    fn push(lhs: &Expr, kind: WriteKind, flags: (bool, bool), out: &mut Vec<WriteTarget>) -> bool {
        push_with_shape(lhs, kind, flags, ArrayWriteShape::None, out)
    }

    /// [`push`] for a write that carries an [`ArrayWriteShape`].
    fn push_with_shape(
        lhs: &Expr,
        kind: WriteKind,
        flags: (bool, bool),
        array_shape: ArrayWriteShape,
        out: &mut Vec<WriteTarget>,
    ) -> bool {
        let stage = next_stage(out);
        push_at(lhs, kind, flags, array_shape, stage, out)
    }

    fn push_at(
        lhs: &Expr,
        kind: WriteKind,
        (fresh, copies): (bool, bool),
        array_shape: ArrayWriteShape,
        stage: usize,
        out: &mut Vec<WriteTarget>,
    ) -> bool {
        if kind == WriteKind::Del {
            let Some(paths) = static_del_paths(lhs) else {
                return false;
            };
            for path in paths {
                out.push(WriteTarget {
                    path,
                    kind,
                    fresh,
                    copies,
                    stage,
                    array_shape: ArrayWriteShape::None,
                    literal_keys: None,
                    spelled_keys: Vec::new(),
                });
            }
            return true;
        }
        match lhs {
            Expr::Paren(inner) => push_at(inner, kind, (fresh, copies), array_shape, stage, out),
            // `(.a, .b) += "z"`, `(.a, .b) |= . + "z"` (#7070), `(.a, .b) |= [9]`,
            // `(.a, .b) |= reverse` (#7236): writes each branch's own target the same way.
            Expr::Comma(branches)
                if array_shape == ArrayWriteShape::AppendsString
                    || (kind == WriteKind::Set && (fresh || array_shape.is_reshape())) =>
            {
                branches
                    .iter()
                    .all(|b| push_at(b, kind, (fresh, copies), array_shape.clone(), stage, out))
            }
            _ => {
                let mut path = Vec::new();
                let mut spelled_keys = Vec::new();
                // #7236: a write of a closed literal or exact sequence reshape reaches every
                // member `.[]` yields. Nothing else is read through `.[]` here.
                let each = kind == WriteKind::Set && (fresh || array_shape.is_reshape());
                if !static_path_steps_each_spelled(lhs, each, &mut path, Some(&mut spelled_keys)) {
                    // #8139: a write stepping below a slice either stays in the copy or redirects
                    // through an alias/merge member onto its anchor, without renumbering container
                    // slots; when an earlier static target (such as `del(.s[0])`) is already in
                    // `out`, accept the slice write as zero static targets instead of discarding
                    // the earlier targets, while standalone slice writes stay `None` (#870, #8461).
                    return !out.is_empty()
                        && (lhs_is_slice_write_path(lhs)
                            || (out.iter().all(|t| t.kind == WriteKind::Del)
                                && lhs_is_fanout_path(lhs)));
                }
                out.push(WriteTarget {
                    path,
                    kind,
                    fresh,
                    copies,
                    stage,
                    array_shape,
                    literal_keys: None,
                    spelled_keys,
                });
                true
            }
        }
    }

    fn walk<'e>(expr: &'e Expr, scope: &mut DefScope<'e>, out: &mut Vec<WriteTarget>) -> bool {
        match expr {
            // Only `=` and `|=` can be proved to write a constructed value, and only with a
            // closed-literal right side: a compound assign's operator reads the node already
            // there, so its result is never wholly fresh. `|=` with a closed literal reads
            // nothing from the node (#4113), and yq treats `.a |= {"k": 3}` and
            // `.a = {"k": 3}` alike (verified against v4.53.3 for object, array and scalar
            // literals). `fresh` does not change how a kind change treats an alias mark, which
            // looks only at whether the position is a write target. An `=` whose right side is
            // not closed is a `copies` write: the node it copies brings its presentation.
            Expr::Assign { path, value } => {
                let closed = is_closed_literal(value) || builds_bool(value);
                // `.a = .a + ...`, `.a = .a * ...`, `.a = (.a + ...) + ...`: grows or extends the
                // target itself rather than copying another node onto it, so an empty flow `[]` /
                // `{}` becomes block-styled (`grown`, #7070). A bare self-assign (`.a = .a`) also
                // leaves the target's own node (and any `<<` merge record) intact (#9491).
                let self_merge =
                    strip_parens(value) == strip_parens(path) || is_self_merge_assign(path, value);
                // `.a = .a + "z"`: the right side reads the same path and adds a string literal.
                let array_shape = if matches!(
                    strip_parens(value),
                    Expr::Arithmetic { op: ArithOp::Add, left, right, .. }
                        if strip_parens(left) == strip_parens(path) && is_string_literal(right)
                ) {
                    ArrayWriteShape::AppendsString
                } else {
                    ArrayWriteShape::of_self_reshape(path, value)
                };
                let before = out.len();
                let copies = !closed && !self_merge && !array_shape.is_reshape();
                push_with_shape(path, WriteKind::Set, (closed, copies), array_shape, out)
                    && attach_literal_keys(&mut out[before..], value, KeyWrite::Replace)
            }
            Expr::Update { path, filter } => {
                // #8462: `with(.x; del(.[1:]))` / `.x |= del(.[1:])` deletes `path` itself; a
                // root-only target (`with(.; del(.[1:]))`, `with(.[1:]; del(.))`) is a no-op that
                // leaves the root document intact.
                if is_self_deleting_update_filter(filter) {
                    return if is_non_root_update_del_path(path) {
                        push(path, WriteKind::Del, (false, false), out)
                    } else {
                        true
                    };
                }
                // Bare `|= reverse` (#8770), `|= .[S:E]` (#2511) or `.a |= . + "z"` (#7070).
                let array_shape = match strip_parens(filter) {
                    Expr::Arithmetic {
                        op: ArithOp::Add,
                        left,
                        right,
                        ..
                    } if matches!(strip_parens(left), Expr::Identity)
                        && is_string_literal(right) =>
                    {
                        ArrayWriteShape::AppendsString
                    }
                    _ => match ArrayWriteShape::of_reshape(filter) {
                        ArrayWriteShape::None if matches!(strip_parens(filter), Expr::Pipe(s) if s.iter().any(is_closed_literal)) => {
                            ArrayWriteShape::PipeLiteral
                        }
                        shape => shape,
                    },
                };
                let before = out.len();
                push_with_shape(
                    path,
                    WriteKind::Set,
                    (update_replaces_with_literal(filter), false),
                    array_shape,
                    out,
                ) && attach_literal_keys(&mut out[before..], filter, KeyWrite::Replace)
            }
            Expr::CompoundAssign { path, op, value } => {
                // `.a += "z"`.
                let array_shape = if matches!(op, AssignOp::Add) && is_string_literal(value) {
                    ArrayWriteShape::AppendsString
                } else {
                    ArrayWriteShape::None
                };
                let before = out.len();
                push_with_shape(path, WriteKind::Set, (false, false), array_shape, out)
                    && attach_literal_keys(&mut out[before..], value, KeyWrite::of_compound(op))
            }
            Expr::AlternativeAssign { path, .. } => push(path, WriteKind::Set, (false, false), out),
            Expr::Builtin(Builtin::Del(inner)) => push(inner, WriteKind::Del, (false, false), out),
            // #2855: `sort_keys(f)` is a write (reorders `f`'s own mapping
            // entries in place) exactly like `|=`'s -- same `WriteKind::Set`,
            // never fresh, since it only reorders what's already there. A
            // bare `sort_keys`/`sort_keys()` (no path at all) never reaches
            // a write; it always raises at evaluation, so it's treated the
            // same as `Expr::Identity` above -- no target, but not a reason
            // to give up on the whole expression's write analysis either.
            Expr::Builtin(Builtin::SortKeys(Some(path))) => {
                push(path, WriteKind::Set, (false, false), out)
            }
            Expr::Builtin(Builtin::SortKeys(None)) => true,
            // `setpath(["a", 0]; v)` / `delpaths([["a", 0]])` name their
            // paths as array literals (#1351 made both alias-sensitive, so
            // they reach this walk). Only a literal path list is static; a
            // computed one gives up the whole expression, as a computed
            // `.[(.i)]` does above.
            Expr::Builtin(Builtin::SetPath(path, value)) => {
                let mut steps = Vec::new();
                if !literal_path_steps(path, &mut steps) {
                    return false;
                }
                out.push(WriteTarget {
                    path: steps,
                    kind: WriteKind::Set,
                    fresh: is_closed_literal(value),
                    copies: !is_closed_literal(value),
                    stage: next_stage(out),
                    array_shape: ArrayWriteShape::None,
                    literal_keys: LiteralKeys::of(value, KeyWrite::Replace),
                    spelled_keys: Vec::new(),
                });
                true
            }
            // yq applies `delpaths` sequentially — each entry sees the document the earlier ones
            // left behind — which is identical to a pipe of single-path `del` stages (#8762).
            // `resolve_stage_order` aligns those sequential stages against the pristine document,
            // so `delpaths([["s",0],["x",0]])` and `delpaths([["s",0],["s",2]])` keep every
            // surviving node's anchor, alias and comment instead of falling back to positional
            // lockstep.
            Expr::Builtin(Builtin::DelPaths(paths)) => {
                let Expr::Array(inner) = paths.as_ref() else {
                    return false;
                };
                let items = array_literal_items(inner);
                for item in items {
                    let mut steps = Vec::new();
                    if !literal_path_steps(item, &mut steps) || steps.is_empty() {
                        return false;
                    }
                    out.push(WriteTarget {
                        path: steps,
                        kind: WriteKind::Del,
                        fresh: false,
                        copies: false,
                        stage: next_stage(out),
                        array_shape: ArrayWriteShape::None,
                        literal_keys: None,
                        spelled_keys: Vec::new(),
                    });
                }
                true
            }
            Expr::Identity
            | Expr::Builtin(
                Builtin::Select(_) | Builtin::Empty | Builtin::Debug | Builtin::DebugMsg(_),
            ) => true,
            Expr::MetaAssign { slot, .. } if *slot != MetaSlot::KeyName => true,
            Expr::Paren(inner) | Expr::Optional(inner) => walk(inner, scope, out),
            Expr::Shared(inner) => walk(inner, scope, out),
            Expr::Pipe(stages) => stages.iter().all(|s| walk(s, scope, out)),
            // #2091: exactly the wrappers `is_alias_sensitive_assign`
            // follows. When the gate accepted a wrapped write and this walk
            // did not, `write_targets` came back empty and
            // `reconcile_presentation` silently fell back to the positional
            // lockstep -- turning "no comments on a wrapped write" into "the
            // *wrong* comments", which `-i` then writes to disk.
            // `1 as $v | del(.arr[0])` is real yq syntax and printed
            // `- 2 # one` where yq prints `- 2 # two`.
            Expr::As { body, .. } | Expr::AsPattern { body, .. } => walk(body, scope, out),
            Expr::YqAsWithOuter(b) => walk(&b.body, scope, out),
            Expr::FuncDef {
                name,
                params,
                body,
                then,
                ..
            } => {
                let def = jq::VisibleDef {
                    name,
                    arity: params.len(),
                    body,
                    outer: scope.depth(),
                };
                scope.with_def(def, |scope| walk(then, scope, out))
            }
            // `memoize: false` -- unlike the two boolean predicates, this
            // walk's answer is not only its `bool` but the targets it
            // appended, and a cached `true` would skip appending them the
            // second time.
            Expr::FuncCall { name, args, .. } => {
                scope.resolve(name, args.len()).is_some_and(|def| {
                    scope.in_def_body(def, false, |scope| walk(def.body, scope, out))
                })
            }
            Expr::DefCall { def, args, .. } => {
                args.is_empty() && {
                    let bound = jq::bound_def(def, scope.depth());
                    scope.in_def_body(bound, false, |scope| walk(&def.body, scope, out))
                }
            }
            _ => false,
        }
    }

    let mut out = Vec::new();
    if !walk(expr, &mut DefScope::default(), &mut out) {
        return None;
    }
    resolve_spelled_steps(&mut out, doc);
    if out.iter().any(renumbers_array) && (out.len() > 1 || !groups.is_empty()) {
        resolve_negative_steps(&mut out, doc, groups);
    }
    if !groups.is_empty() || !int_keys.is_empty() {
        out = redirect_targets_through_aliases(out, groups, int_keys);
    }
    resolve_stage_order(out)
}

/// The targets of `select(C).P |= f` and its other spellings (`(select(C) | .P) |= f`,
/// `(.P | select(C)) |= f`), and of `(.P, .Q) |= f`, which [`collect_write_targets`] does not read,
/// where each of them is a static path to a sequence of `doc`, or to a node the write creates, and
/// `f` only drops or reorders the items of a sequence (#10079).
///
/// Whether `C` held is not asked: where it did not, the sequence is as it was, and an item is then
/// matched with itself. That is also why no other `f` is read here, nor an [`ArrayWriteShape`] given,
/// which would say that the items moved. The caller leaves out a document with an alias, whose mark
/// a target drops even where nothing was written.
#[cold]
#[inline(never)]
pub(super) fn moved_sequence_targets(expr: &Expr, doc: &OwnedValue) -> Option<Vec<WriteTarget>> {
    /// Carries each of `paths` on through `path`. `unread` is set where it has a `select` or a `,`.
    fn walk(path: &Expr, unread: &mut bool, paths: &mut Vec<Vec<PathStep>>) -> bool {
        match path {
            Expr::Paren(inner) | Expr::Optional(inner) => walk(inner, unread, paths),
            Expr::Pipe(stages) => stages.iter().all(|s| walk(s, unread, paths)),
            Expr::Builtin(Builtin::Select(cond)) => {
                *unread = true;
                !holds_a_write(cond)
                    && !jq::walk::any_subexpr(cond, &mut |e| matches!(e, Expr::MetaAssign { .. }))
            }
            Expr::Comma(branches) => {
                *unread = true;
                let from = std::mem::take(paths);
                branches.iter().all(|branch| {
                    let mut named = from.clone();
                    let read = walk(branch, unread, &mut named);
                    paths.append(&mut named);
                    read
                })
            }
            // `.["a", "b"]`, `.s[0, 1]`.
            Expr::IndexExpr { target, key } if matches!(strip_parens(key), Expr::Comma(_)) => {
                *unread = true;
                let mut keys = Vec::new();
                if !walk(target, unread, paths) || !push_static_comma_keys(key, &mut keys) {
                    return false;
                }
                for from in std::mem::take(paths) {
                    for key in &keys {
                        let mut named = from.clone();
                        named.push(key.clone());
                        paths.push(named);
                    }
                }
                true
            }
            other => {
                let mut steps = Vec::new();
                let read = static_path_steps(other, &mut steps);
                for p in paths.iter_mut() {
                    p.extend_from_slice(&steps);
                }
                read
            }
        }
    }
    let Expr::Update { path, filter } = strip_parens(expr) else {
        return None;
    };
    let mut unread = false;
    let mut paths = vec![Vec::new()];
    if !drops_or_sorts_items(filter) || !walk(path, &mut unread, &mut paths) || !unread {
        return None;
    }
    let is_sequence =
        |steps: &[PathStep]| matches!(read_owned_at(doc, steps), Some(OwnedValue::Array(_)));
    // A node that is not there yet has no items to match: a key its mapping lacks, or one below a
    // `null`.
    let is_created = |steps: &[PathStep]| {
        let mut node = doc;
        for step in steps {
            match read_owned_at(node, std::slice::from_ref(step)) {
                Some(next) => node = next,
                None if matches!((node, step), (OwnedValue::Object(_), PathStep::Key(_))) => {
                    return true;
                }
                None => break,
            }
        }
        node.is_null()
    };
    // Items inside items that move are not told apart, and a slot counted from the end may be one of
    // another path.
    let named: std::collections::HashSet<&[PathStep]> = paths.iter().map(Vec::as_slice).collect();
    let nests = |steps: &[PathStep]| (0..steps.len()).any(|n| named.contains(&steps[..n]));
    let from_end = |step: &PathStep| matches!(step, PathStep::Index(slot) if *slot < 0);
    if !paths.iter().any(|p| is_sequence(p))
        || !paths.iter().all(|p| is_sequence(p) || is_created(p))
        || paths.len() > 1 && paths.iter().any(|p| nests(p) || p.iter().any(from_end))
    {
        return None;
    }
    let target = |path| WriteTarget {
        path,
        kind: WriteKind::Set,
        fresh: false,
        copies: false,
        stage: 0,
        array_shape: ArrayWriteShape::None,
        literal_keys: None,
        spelled_keys: Vec::new(),
    };
    Some(paths.into_iter().map(target).collect())
}

/// Turn every [`PathStep::Spelled`] of `targets` into the step it names in `doc`, the document the
/// first write reads (#7999): the key of its text where the node it indexes is a mapping, the slot
/// of its value anywhere else (a sequence, or a `null` or absent node, which the write makes a
/// sequence, as in yq).
///
/// Where `doc` cannot say which node the step indexes, it is the slot of its value, the integer
/// index the parser folded such a key to before #7999: with no document, after a `.[]` (whose
/// members may differ in kind), or under a node an earlier stage wrote at or above, or renumbered
/// by removing a slot of a sequence above it. That is right on a sequence and, on a mapping, a
/// target the reconcile does not find, as it always was; the write itself names the key.
fn resolve_spelled_steps(targets: &mut [WriteTarget], doc: Option<&OwnedValue>) {
    for i in 0..targets.len() {
        for p in 0..targets[i].path.len() {
            let (is_spelled, idx, text) = match &targets[i].path[p] {
                PathStep::Spelled(idx, text) => (true, *idx, text.clone()),
                // #4404, #8726, #8762: yq reads a string spelling an integer (`"0"`, `"-1"`,
                // `"0x0"`) as an array index whenever it lands on a sequence.
                PathStep::Key(text) => {
                    let Some(idx) = jq::yq_parse_int64(text) else {
                        continue;
                    };
                    (false, idx, text.clone())
                }
                _ => continue,
            };
            let container = &targets[i].path[..p];
            let leads = |steps: &[PathStep]| {
                steps.len() <= container.len()
                    && steps
                        .iter()
                        .zip(container)
                        .all(|(a, b)| a == b || *a == PathStep::Each)
            };
            let stage = targets[i].stage;
            let moved = targets[..i].iter().filter(|u| u.stage < stage).any(|u| {
                leads(&u.path)
                    || (renumbers_array(u)
                        && u.path.len() <= container.len()
                        && leads(&u.path[..u.path.len() - 1]))
            });
            let known = doc.filter(|_| !moved && !container.contains(&PathStep::Each));
            let resolved = known.and_then(|doc| read_owned_at(doc, container));
            let step = if is_spelled {
                match resolved {
                    Some(OwnedValue::Object(_)) => {
                        targets[i].spelled_keys.push(p);
                        PathStep::Key(text)
                    }
                    _ => PathStep::Index(idx),
                }
            } else if matches!(resolved, Some(OwnedValue::Array(_))) {
                PathStep::Index(idx)
            } else {
                continue;
            };
            targets[i].path[p] = step;
        }
    }
}

pub(super) fn path_steps_as_values(path: &[PathStep]) -> Option<Vec<OwnedValue>> {
    path.iter()
        .map(|step| match step {
            PathStep::Key(name) => Some(OwnedValue::String(name.clone().into())),
            PathStep::Index(slot) => Some(OwnedValue::Int(*slot)),
            PathStep::Each | PathStep::Spelled(..) => None,
        })
        .collect()
}

fn owned_values_as_path_steps(values: &[OwnedValue]) -> Option<Vec<PathStep>> {
    values
        .iter()
        .map(|value| match value {
            OwnedValue::String(name) => Some(PathStep::Key(name.to_string())),
            OwnedValue::Int(slot) => Some(PathStep::Index(*slot)),
            _ => None,
        })
        .collect()
}

/// Redirect a path through `live_groups` up to `hops` times. When `include_full` is `false`, only
/// strict prefixes are redirected (descending *through* an alias moves onto the anchor, while
/// ending *at* the alias stays on the alias). When `include_full` is `true`, the full path itself
/// is also canonicalized onto its anchor (used when inspecting a container node before descending
/// into a child step).
pub(super) fn redirect_path_with_live_groups(
    path: &[PathStep],
    live_groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    invalidated_arrays: &[Vec<OwnedValue>],
    hops: usize,
    include_full: bool,
) -> Vec<PathStep> {
    let mut out = path.to_vec();
    if live_groups.is_empty() || out.is_empty() {
        return out;
    }
    'hops: for _ in 0..hops {
        let Some(values) = path_steps_as_values(&out) else {
            break;
        };
        let max_cut = if include_full {
            values.len()
        } else {
            values.len().saturating_sub(1)
        };
        for cut in 1..=max_cut {
            let Some((anchor, _)) = live_groups
                .iter()
                .find(|(_, aliases)| aliases.iter().any(|a| a[..] == values[..cut]))
            else {
                continue;
            };
            if invalidated_arrays
                .iter()
                .any(|array| cut >= array.len() && values[..array.len()] == array[..])
            {
                break 'hops;
            }
            let Some(head) = owned_values_as_path_steps(anchor) else {
                break 'hops;
            };
            out.splice(..cut, head);
            continue 'hops;
        }
        break;
    }
    out
}

/// Advance `live_groups` and `invalidated_arrays` past one stage's rebinds and deletions
/// (#8762, #8834). Each op carries `(path, kind, replaces_subtree)`, where `replaces_subtree` is
/// true for a closed-literal `Set` (`fresh == true`) that destroys any anchors or aliases strictly
/// nested under `path`.
///
/// Returns `(old_def_pre_stage, surviving_aliases_pre_stage)` for any group whose anchor
/// declaration (`def`) was deleted or destroyed by this stage so [`StageArrayTracker`] can
/// transfer tracked lengths or invalidate surviving aliases.
fn advance_live_groups(
    stage_ops: &[(&[PathStep], WriteKind, bool)],
    live_groups: &mut Vec<(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)>,
    invalidated_arrays: &mut Vec<Vec<OwnedValue>>,
) -> Vec<(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)> {
    let mut orphaned_groups: Vec<(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)> = Vec::new();
    if live_groups.is_empty() {
        return orphaned_groups;
    }
    let mut removed_keys: Vec<(Vec<OwnedValue>, String)> = Vec::new();
    let mut array_mentions: Vec<(Vec<OwnedValue>, Vec<usize>)> = Vec::new();
    for &(path, kind, replaces_subtree) in stage_ops {
        let Some(values) = path_steps_as_values(path) else {
            continue;
        };
        match kind {
            WriteKind::Set => {
                if replaces_subtree {
                    // A closed-literal `Set` replaces the subtree at `values`: an anchor strictly
                    // inside `values` is destroyed (orphaning surviving aliases outside `values`),
                    // while an anchor *at* `values` itself keeps `&name` (`.a = [1, 2]`). Any
                    // alias at or under `values` is detached.
                    let mut kept = Vec::with_capacity(live_groups.len());
                    for (def, mut aliases) in std::mem::take(live_groups) {
                        if def.len() > values.len() && def.starts_with(&values) {
                            let survivors: Vec<Vec<OwnedValue>> = aliases
                                .into_iter()
                                .filter(|a| !a.starts_with(&values))
                                .collect();
                            if !survivors.is_empty() {
                                orphaned_groups.push((def, survivors));
                            }
                            continue;
                        }
                        aliases.retain(|a| !a.starts_with(&values));
                        if !aliases.is_empty() {
                            kept.push((def, aliases));
                        }
                    }
                    *live_groups = kept;
                } else {
                    // Rebinding an alias position detaches it for later stages.
                    for (_, aliases) in live_groups.iter_mut() {
                        aliases.retain(|a| a[..] != values[..]);
                    }
                    live_groups.retain(|(_, aliases)| !aliases.is_empty());
                }
            }
            WriteKind::Del => {
                let Some((last, parent)) = values.split_last() else {
                    live_groups.clear();
                    break;
                };
                match last {
                    OwnedValue::String(key) => {
                        removed_keys.push((parent.to_vec(), key.to_string()));
                    }
                    OwnedValue::Int(slot) if *slot < 0 => {
                        let parent_vec = parent.to_vec();
                        if !invalidated_arrays.contains(&parent_vec) {
                            invalidated_arrays.push(parent_vec);
                        }
                    }
                    OwnedValue::Int(slot) => {
                        let slot = *slot as usize;
                        match array_mentions.iter_mut().find(|(a, _)| a[..] == parent[..]) {
                            Some((_, slots)) => slots.push(slot),
                            None => array_mentions.push((parent.to_vec(), vec![slot])),
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if removed_keys.is_empty() && array_mentions.is_empty() {
        return orphaned_groups;
    }
    let array_removals: Vec<(Vec<OwnedValue>, Vec<usize>)> = array_mentions
        .into_iter()
        .map(|(array, slots)| (array, effective_removals(&slots)))
        .collect();
    let rebase_one = |path: &[OwnedValue]| -> Option<Vec<OwnedValue>> {
        let mut out = path.to_vec();
        for (container, key) in &removed_keys {
            if path.len() > container.len() && path[..container.len()] == container[..] {
                if let OwnedValue::String(k) = &path[container.len()] {
                    if k.as_str() == key {
                        return None;
                    }
                }
            }
        }
        for (container, removed) in &array_removals {
            if path.len() > container.len() && path[..container.len()] == container[..] {
                if let OwnedValue::Int(slot) = &path[container.len()] {
                    let Ok(slot_u) = usize::try_from(*slot) else {
                        continue;
                    };
                    if removed.binary_search(&slot_u).is_ok() {
                        return None;
                    }
                    let shift = removed.partition_point(|&r| r < slot_u);
                    if shift > 0 {
                        out[container.len()] = OwnedValue::Int((slot_u - shift) as i64);
                    }
                }
            }
        }
        Some(out)
    };
    *live_groups = std::mem::take(live_groups)
        .into_iter()
        .filter_map(|(def, aliases)| {
            let Some(new_def) = rebase_one(&def) else {
                let survivors: Vec<Vec<OwnedValue>> = aliases
                    .into_iter()
                    .filter(|a| rebase_one(a).is_some())
                    .collect();
                if !survivors.is_empty() {
                    orphaned_groups.push((def, survivors));
                }
                return None;
            };
            let new_aliases: Vec<Vec<OwnedValue>> =
                aliases.into_iter().filter_map(|a| rebase_one(&a)).collect();
            (!new_aliases.is_empty()).then_some((new_def, new_aliases))
        })
        .collect();
    orphaned_groups
}

/// Tracks stage-by-stage array lengths, deletions, and structural invalidations against a pristine
/// document `doc` (#8834), so multi-stage negative indices and pre-`del` assignments resolve
/// against the container sizes each stage actually sees.
pub(super) struct StageArrayTracker<'v> {
    pub(super) doc: &'v OwnedValue,
    /// Completed stages' array removals in each stage's coordinates (after strict-prefix alias
    /// redirection), sorted shallowest array first.
    pub(super) prev_dels: Vec<Vec<StageRemovals>>,
    /// Number of slots removed so far from each array, keyed by its pristine path.
    pub(super) removed_count: HashMap<Vec<PathStep>, usize>,
    /// Pristine paths whose length or structure can no longer be trusted from `doc` alone
    /// (replaced by a `Set`, padded past the end, deleted by a non-array/slice `Del`, or
    /// invalidated by an unmodelled stage). An empty path invalidates every container.
    pub(super) invalidated: Vec<Vec<PathStep>>,
    pub(super) live_groups: Vec<(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)>,
    pub(super) invalidated_alias_arrays: Vec<Vec<OwnedValue>>,
    pub(super) hops: usize,
}

impl<'v> StageArrayTracker<'v> {
    pub(super) fn new(
        doc: &'v OwnedValue,
        groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    ) -> Self {
        let hops = groups
            .iter()
            .map(|(_, aliases)| aliases.len())
            .sum::<usize>()
            + 1;
        Self {
            doc,
            prev_dels: Vec::new(),
            removed_count: HashMap::new(),
            invalidated: Vec::new(),
            live_groups: groups.to_vec(),
            invalidated_alias_arrays: Vec::new(),
            hops,
        }
    }

    fn to_pristine(&self, cur_path: &[PathStep]) -> Option<Vec<PathStep>> {
        let mut path = cur_path.to_vec();
        for stage in self.prev_dels.iter().rev() {
            match shift_through_stage(&path, stage, true) {
                Shifted::Path(shifted) => path = shifted,
                Shifted::Removed | Shifted::Unknown => return None,
            }
        }
        Some(path)
    }

    fn is_invalidated(&self, pristine_path: &[PathStep]) -> bool {
        self.invalidated
            .iter()
            .any(|inv| pristine_path.starts_with(inv))
    }

    fn invalidate_pristine(&mut self, path: Vec<PathStep>) {
        if !self.invalidated.iter().any(|inv| path.starts_with(inv)) {
            self.invalidated.push(path);
        }
    }

    pub(super) fn invalidate_all(&mut self) {
        self.invalidated.clear();
        self.invalidated.push(Vec::new());
    }

    /// Look up the pristine path, pristine node, and current array length (when the node is an
    /// array) for a container `cur_path` in the current stage's coordinates. Returns `None` if the
    /// container was invalidated, deleted, or does not exist in `doc`.
    pub(super) fn current_node_and_len(
        &self,
        cur_path: &[PathStep],
    ) -> Option<(Vec<PathStep>, &'v OwnedValue, Option<usize>)> {
        // Check invalidation on the unredirected path BEFORE redirecting through `live_groups`
        // (#8834): if an ancestor container holding `*a` was overwritten (`.s = [[99], [88]]`
        // over `s: [5, *a]`), we must not jump out of invalidated `.s` onto `&a`.
        if let Some(raw_pristine) = self.to_pristine(cur_path) {
            if self.is_invalidated(&raw_pristine) {
                return None;
            }
        }
        let canon = redirect_path_with_live_groups(
            cur_path,
            &self.live_groups,
            &self.invalidated_alias_arrays,
            self.hops,
            true,
        );
        let pristine_path = self.to_pristine(&canon)?;
        if self.is_invalidated(&pristine_path) {
            return None;
        }
        let node = read_owned_at(self.doc, &pristine_path)?;
        let len = match node {
            OwnedValue::Array(items) => {
                let gone = self.removed_count.get(&pristine_path).copied().unwrap_or(0);
                Some(items.len().saturating_sub(gone))
            }
            _ => None,
        };
        Some((pristine_path, node, len))
    }

    /// Advance the tracker past one stage's already-resolved writes and deletions, returning the
    /// stage's array removals (shallowest array first) in that stage's coordinates.
    pub(super) fn apply_stage(
        &mut self,
        stage_ops: &[(Vec<PathStep>, WriteKind, bool)],
    ) -> Vec<StageRemovals> {
        let redirected: Vec<(Vec<PathStep>, WriteKind, bool)> = stage_ops
            .iter()
            .map(|(path, kind, replaces_subtree)| {
                (
                    redirect_path_with_live_groups(
                        path,
                        &self.live_groups,
                        &self.invalidated_alias_arrays,
                        self.hops,
                        false,
                    ),
                    *kind,
                    *replaces_subtree,
                )
            })
            .collect();

        let mut array_mentions: Vec<(Vec<PathStep>, Vec<i64>)> = Vec::new();
        let mut pending_invalidations: Vec<Vec<PathStep>> = Vec::new();
        // Subset of `pending_invalidations` that came from length-changing mutations (`Set`,
        // negative `Del`, OOB padding), not plain whole-key deletion (`del(.a)`), so orphaned
        // aliases can inherit exact `removed_count` when their anchor was only deleted (#8834).
        let mut length_invalidations: Vec<Vec<PathStep>> = Vec::new();

        for (path, kind, _) in &redirected {
            match kind {
                WriteKind::Set => {
                    let prefix_len = path
                        .iter()
                        .position(|step| matches!(step, PathStep::Each))
                        .unwrap_or(path.len());
                    let prefix = &path[..prefix_len];
                    // An in-bounds element write leaves parent array lengths intact; writing past
                    // the end pads the parent array, invalidating its length for later stages.
                    for (p, step) in prefix.iter().enumerate() {
                        if let PathStep::Index(idx) = step {
                            if *idx >= 0 {
                                if let Some((pristine_parent, _, Some(cur_len))) =
                                    self.current_node_and_len(&prefix[..p])
                                {
                                    if resolve_index(*idx, cur_len).is_none() {
                                        length_invalidations.push(pristine_parent.clone());
                                        pending_invalidations.push(pristine_parent);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(pristine) = self.to_pristine(prefix) {
                        length_invalidations.push(pristine.clone());
                        pending_invalidations.push(pristine);
                    }
                }
                WriteKind::Del => {
                    let has_each = path.iter().any(|step| matches!(step, PathStep::Each));
                    if !has_each {
                        if let Some((PathStep::Index(slot), array)) = path.split_last() {
                            if *slot >= 0 {
                                match array_mentions
                                    .iter_mut()
                                    .find(|(a, _)| a.as_slice() == array)
                                {
                                    Some((_, mentions)) => mentions.push(*slot),
                                    None => array_mentions.push((array.to_vec(), vec![*slot])),
                                }
                                continue;
                            }
                            let canon = redirect_path_with_live_groups(
                                array,
                                &self.live_groups,
                                &self.invalidated_alias_arrays,
                                self.hops,
                                true,
                            );
                            if let Some(pristine) = self.to_pristine(&canon) {
                                length_invalidations.push(pristine.clone());
                                pending_invalidations.push(pristine);
                            } else {
                                length_invalidations.push(Vec::new());
                                pending_invalidations.push(Vec::new());
                            }
                            continue;
                        }
                    }
                    let prefix_len = path
                        .iter()
                        .position(|step| matches!(step, PathStep::Each))
                        .unwrap_or(path.len());
                    let prefix = &path[..prefix_len];
                    if let Some(pristine) = self.to_pristine(prefix) {
                        pending_invalidations.push(pristine);
                    } else {
                        length_invalidations.push(Vec::new());
                        pending_invalidations.push(Vec::new());
                    }
                }
            }
        }

        array_mentions.sort_by_key(|(array, _)| array.len());
        let mut stage_removals: Vec<StageRemovals> = Vec::new();
        for (array, mentions) in array_mentions {
            let effective = effective_removals(&mentions);
            if let Some((pristine_array, _, Some(cur_len))) = self.current_node_and_len(&array) {
                // Deleting an out-of-bounds positive index pads the sequence in yq (`del(.s[99])`),
                // invalidating its length for later negative indices.
                if mentions
                    .iter()
                    .any(|&m| usize::try_from(m).is_ok_and(|u| u >= cur_len))
                {
                    length_invalidations.push(pristine_array.clone());
                    pending_invalidations.push(pristine_array.clone());
                }
                let actual: Vec<i64> = effective
                    .into_iter()
                    .filter(|&r| usize::try_from(r).is_ok_and(|u| u < cur_len))
                    .collect();
                if !actual.is_empty() {
                    *self.removed_count.entry(pristine_array).or_insert(0) += actual.len();
                    stage_removals.push((array, actual));
                }
            } else if !effective.is_empty() {
                stage_removals.push((array, effective));
            }
        }

        let op_refs: Vec<(&[PathStep], WriteKind, bool)> = redirected
            .iter()
            .map(|(p, k, f)| (p.as_slice(), *k, *f))
            .collect();
        let orphaned_groups = advance_live_groups(
            &op_refs,
            &mut self.live_groups,
            &mut self.invalidated_alias_arrays,
        );
        // When an anchor declaration is deleted while aliases survive, transfer the anchor's
        // tracked `removed_count` / subtree invalidations to a single surviving alias (or
        // invalidate when multiple aliases remain or the anchor's own length was already
        // invalidated) so later negative indices neither read stale pristine length nor force an
        // unnecessary positional fallback (#8834).
        for (def_vals, aliases_vals) in orphaned_groups {
            let def_pristine =
                owned_values_as_path_steps(&def_vals).and_then(|steps| self.to_pristine(&steps));
            let def_len_known = def_pristine.as_ref().is_some_and(|dp| {
                !self.is_invalidated(dp)
                    && !length_invalidations.iter().any(|inv| dp.starts_with(inv))
            });
            if def_len_known && aliases_vals.len() == 1 {
                let dp = def_pristine.unwrap();
                if let Some(alias_pristine) = owned_values_as_path_steps(&aliases_vals[0])
                    .and_then(|steps| self.to_pristine(&steps))
                {
                    let copied_counts: Vec<(Vec<PathStep>, usize)> = self
                        .removed_count
                        .iter()
                        .filter(|(k, _)| k.starts_with(&dp))
                        .map(|(k, &c)| {
                            let mut dst = alias_pristine.clone();
                            dst.extend_from_slice(&k[dp.len()..]);
                            (dst, c)
                        })
                        .collect();
                    for (dst, c) in copied_counts {
                        self.removed_count.insert(dst, c);
                    }
                    let copied_invs: Vec<Vec<PathStep>> = self
                        .invalidated
                        .iter()
                        .chain(length_invalidations.iter())
                        .filter(|inv| inv.starts_with(&dp))
                        .map(|inv| {
                            let mut dst = alias_pristine.clone();
                            dst.extend_from_slice(&inv[dp.len()..]);
                            dst
                        })
                        .collect();
                    pending_invalidations.extend(copied_invs);
                    continue;
                }
            }
            for alias_vals in aliases_vals {
                if let Some(alias_steps) = owned_values_as_path_steps(&alias_vals) {
                    if let Some(pristine_alias) = self.to_pristine(&alias_steps) {
                        pending_invalidations.push(pristine_alias);
                    } else {
                        pending_invalidations.push(Vec::new());
                    }
                }
            }
        }

        for inv in pending_invalidations {
            self.invalidate_pristine(inv);
        }
        if !stage_removals.is_empty() {
            self.prev_dels.push(stage_removals.clone());
        }
        stage_removals
    }
}

/// Turn the negative indexes of `targets` into the slots they name (#8481, #8834):
/// [`resolve_stage_order`] compares and shifts slots, which an index counted from the end does
/// not name.
///
/// Walks stages in execution order using [`StageArrayTracker`], tracking array lengths across
/// earlier `del` / `delpaths` stages (including nested arrays and alias-linked inner deletions)
/// and declining cleanly when an earlier write invalidated or padded a container.
///
/// All of them or none, since [`resolve_stage_order`] compares paths step by step, and `.s[-1]`
/// resolved in one path would no longer match `.s[-1]` left in another. Nor where any path indexes
/// past the end of a sequence, which pads it, so that a negative index after it counts from the
/// longer one.
fn resolve_negative_steps(
    targets: &mut [WriteTarget],
    doc: Option<&OwnedValue>,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) {
    let Some(doc) = doc else {
        return;
    };
    let has_negative = targets.iter().any(|t| {
        t.path
            .iter()
            .any(|step| matches!(step, PathStep::Index(idx) if *idx < 0))
    });
    if !has_negative {
        return;
    }

    let mut tracker = StageArrayTracker::new(doc, groups);
    let mut working: Vec<Vec<PathStep>> = targets.iter().map(|t| t.path.clone()).collect();
    let mut slots: Vec<(usize, usize, i64)> = Vec::new();

    let mut start = 0;
    while start < targets.len() {
        let stage = targets[start].stage;
        let mut end = start + 1;
        while end < targets.len() && targets[end].stage == stage {
            end += 1;
        }

        for (offset, path) in working[start..end].iter_mut().enumerate() {
            let i = start + offset;
            for p in 0..path.len() {
                if matches!(path[p], PathStep::Each) {
                    if path[p + 1..]
                        .iter()
                        .any(|step| matches!(step, PathStep::Index(idx) if *idx < 0))
                    {
                        return;
                    }
                    break;
                }
                let &PathStep::Index(idx) = &path[p] else {
                    continue;
                };
                let cur_len = tracker
                    .current_node_and_len(&path[..p])
                    .and_then(|(_, _, len)| len);
                if idx >= 0 {
                    if cur_len.is_some_and(|len| resolve_index(idx, len).is_none()) {
                        return;
                    }
                    continue;
                }
                let Some(slot) = cur_len.and_then(|len| resolve_index(idx, len)) else {
                    return;
                };
                path[p] = PathStep::Index(slot as i64);
                slots.push((i, p, slot as i64));
            }
        }

        let stage_ops: Vec<(Vec<PathStep>, WriteKind, bool)> = working[start..end]
            .iter()
            .zip(&targets[start..end])
            .map(|(path, target)| (path.clone(), target.kind, target.fresh))
            .collect();
        tracker.apply_stage(&stage_ops);
        start = end;
    }

    for (i, p, slot) in slots {
        targets[i].path[p] = PathStep::Index(slot);
    }
}

/// Whether `target` removes an array slot, renumbering the ones after it.
fn renumbers_array(target: &WriteTarget) -> bool {
    target.kind == WriteKind::Del && matches!(target.path.last(), Some(PathStep::Index(_)))
}

/// What one stage's `del`s did to a path, from [`shift_through_stage`].
pub(super) enum Shifted {
    /// The path, in the other side's coordinates.
    Path(Vec<PathStep>),
    /// The node the path names was removed by the stage.
    Removed,
    /// A negative index follows a renumbered array, and what it names depends on a length this
    /// walk does not know.
    Unknown,
}

/// The slots one stage removed from one array: the array's path, and the removed indices
/// ascending.
pub(super) type StageRemovals = (Vec<PathStep>, Vec<i64>);

/// Carry `path` across one stage of `del`s. Forward, `path` is read before the stage and comes
/// back as it reads after it (or [`Shifted::Removed`] if the stage removed the node); backward,
/// the reverse. A stage's removals act together, as `del(.arr[0], .arr[2])` does, and each names
/// its array as it was before the stage. So forward each is matched against the path as given;
/// backward against the path restored so far, which needs `stage` ordered shallowest array first.
pub(super) fn shift_through_stage(
    path: &[PathStep],
    stage: &[StageRemovals],
    backward: bool,
) -> Shifted {
    let mut shifted = path.to_vec();
    for (array, removed) in stage {
        let before = if backward { &shifted[..] } else { path };
        if path.len() <= array.len() || before[..array.len()] != **array {
            continue;
        }
        let PathStep::Index(slot) = &path[array.len()] else {
            continue;
        };
        match shift_slot(*slot, removed, backward) {
            Ok(moved) => shifted[array.len()] = PathStep::Index(moved),
            Err(gone) => return gone,
        }
    }
    Shifted::Path(shifted)
}

/// Carry one slot of an array across the removal of the slots `removed`, which ascend: see
/// [`shift_through_stage`].
fn shift_slot(slot: i64, removed: &[i64], backward: bool) -> Result<i64, Shifted> {
    if slot < 0 {
        return Err(Shifted::Unknown);
    }
    if backward {
        return Ok(slot_before_removals(slot, removed));
    }
    match removed.binary_search(&slot) {
        Ok(_) => Err(Shifted::Removed),
        Err(before) => Ok(slot - before as i64),
    }
}

/// The slot that became `slot` when the slots `removed`, which ascend, went: one further for each of
/// them at or before it.
pub(super) fn slot_before_removals(slot: i64, removed: &[i64]) -> i64 {
    // `removed[i] - i` is what `removed[i]` had become by its own turn, and never falls.
    let (mut from, mut to) = (0, removed.len());
    while from < to {
        let mid = from + (to - from) / 2;
        if removed[mid] - mid as i64 <= slot {
            from = mid + 1;
        } else {
            to = mid;
        }
    }
    slot + from as i64
}

/// [`StageRemovals`] of one stage by array, for a stage that removes from many.
type RemovalsByArray = HashMap<Vec<PathStep>, Vec<i64>>;

/// [`shift_through_stage`] with the stage's arrays looked up by each prefix of `path`, shortest
/// first, and not walked through for each path.
fn shift_through_arrays(path: &[PathStep], stage: &RemovalsByArray, backward: bool) -> Shifted {
    let mut shifted = path.to_vec();
    for (depth, step) in path.iter().enumerate() {
        let PathStep::Index(slot) = step else {
            continue;
        };
        let before = if backward { &shifted[..] } else { path };
        let Some(removed) = stage.get(&before[..depth]) else {
            continue;
        };
        match shift_slot(*slot, removed, backward) {
            Ok(moved) => shifted[depth] = PathStep::Index(moved),
            Err(gone) => return gone,
        }
    }
    Shifted::Path(shifted)
}

/// Put the targets of a pipe's writes in one coordinate system each can be reconciled in (#870,
/// #2512), or decline with `None`.
///
/// A `del` at an array index renumbers every later slot, so a static index written in one stage
/// names one node before a `del` and another after it: `.arr[1] = ... | del(.arr[0])` and
/// `del(.arr[0]) | .arr[0] = ...` touch the same node, and name it differently. The reconcile
/// reads two kinds of index:
///
/// - the slot a `del` removed, in the *pristine* array ([`array_sources`] remaps against it);
/// - every other step, which is descended into by the slot the node holds in the *result*
///   ([`descend_index`]).
///
/// Each target is carried across the stages that disagree with it: a `del`'s own last index back
/// across the `del`s before it, and every other step forward across the `del`s after it. A node
/// a later stage removes needs no target (it is gone from the result), so its targets are
/// dropped.
///
/// One stage's `del`s may nest (`del(.a[0], .a[1].b[0])`, #8481): they all name nodes of the
/// array as it was, so a deeper target is carried across its own stage's removals as across a
/// later stage's, and one the stage removes the whole of is dropped.
///
/// Pipes whose `del`s touch no array another write reaches are returned untouched. Declined
/// (leaving the positional walk), where [`resolve_negative_steps`] leaves a negative index: a
/// renumbering `del` that has one, and any pipe with nesting `del`s that holds one. A write past
/// the end of the array is resolved but still prints the old way: the array it makes is longer
/// than the survivors [`array_sources`] predicts.
pub(super) fn resolve_stage_order(out: Vec<WriteTarget>) -> Option<Vec<WriteTarget>> {
    // A `del` renumbers a target that goes through the array it removes a slot of. Deletions of the
    // same array in one stage are exempt: `array_sources` removes them as one set, which is what
    // `del(.arr[0], .arr[2])` means.
    // Whether any target is renumbered at all, whether one stage's `del`s nest, and whether the
    // renumbering `del` has a negative index (which slot it removes depends on a length `doc`
    // could not give). Asked once per stage and array, not per pair: a `del` may name thousands of
    // one array's slots (#9193), and no `del` renumbers itself.
    let mut dels: HashMap<&[PathStep], BTreeMap<usize, bool>> = HashMap::new();
    for d in out.iter().filter(|d| renumbers_array(d)) {
        if let Some((slot, array)) = d.path.split_last() {
            *dels.entry(array).or_default().entry(d.stage).or_default() |=
                matches!(slot, PathStep::Index(slot) if *slot < 0);
        }
    }
    let (mut related, mut nested, mut negative) = (false, false, false);
    for t in out.iter().filter(|_| !dels.is_empty()) {
        for through in 0..t.path.len() {
            for (stage, from_end) in dels.get(&t.path[..through]).into_iter().flatten() {
                let of_same_array =
                    *stage == t.stage && t.kind == WriteKind::Del && t.path.len() == through + 1;
                if !of_same_array {
                    related = true;
                    nested |= *stage == t.stage;
                    negative |= *from_end;
                }
            }
        }
    }
    if !related {
        return Some(out);
    }
    // A nesting stage moves nodes that a negative step elsewhere may name without matching it.
    let counts_from_end = |t: &WriteTarget| {
        t.path
            .iter()
            .any(|step| matches!(step, PathStep::Index(slot) if *slot < 0))
    };
    if negative || (nested && out.iter().any(counts_from_end)) {
        return None;
    }

    let out = expand_repeated_dels(out);
    let mut stages: BTreeMap<usize, RemovalsByArray> = BTreeMap::new();
    for d in out.iter().filter(|d| renumbers_array(d)) {
        let Some((PathStep::Index(slot), array)) = d.path.split_last() else {
            continue;
        };
        // Nothing else goes through this array (checked above), so what it removes is moot.
        if *slot < 0 {
            continue;
        }
        let removals = stages.entry(d.stage).or_default();
        removals.entry(array.to_vec()).or_default().push(*slot);
    }
    for removed in stages.values_mut().flat_map(HashMap::values_mut) {
        *removed = effective_removals(removed);
    }

    let mut resolved = Vec::with_capacity(out.len());
    'targets: for target in out {
        let renumbers = renumbers_array(&target);
        // Everything that is descended into reads as the result does: carried forward across this
        // stage and the ones after it. A `del`'s own last index is the exception, and keeps the
        // slot of the array it was removed from.
        let steps = target.path.len() - usize::from(renumbers);
        let mut path = target.path[..steps].to_vec();
        for (_, stage) in stages.range(target.stage..) {
            match shift_through_arrays(&path, stage, false) {
                Shifted::Path(shifted) => path = shifted,
                Shifted::Removed => continue 'targets,
                Shifted::Unknown => return None,
            }
        }
        if renumbers {
            let mut pristine = target.path.clone();
            for (_, stage) in stages.range(..target.stage).rev() {
                match shift_through_arrays(&pristine, stage, true) {
                    Shifted::Path(shifted) => pristine = shifted,
                    Shifted::Removed | Shifted::Unknown => return None,
                }
            }
            path.extend(pristine.pop());
        }
        resolved.push(WriteTarget { path, ..target });
    }
    Some(resolved)
}

/// The array and the non-negative slot a `del` target removes.
fn del_slot(d: &WriteTarget) -> Option<(&[PathStep], usize)> {
    match d.path.split_last() {
        Some((PathStep::Index(slot), array)) if renumbers_array(d) && *slot >= 0 => {
            Some((array, *slot as usize))
        }
        _ => None,
    }
}

/// Replace the `del`s of one stage that name a slot of one array more than once by one `del` per
/// slot they remove (#8551): `del(.a[0], .a[0])` removes the first two elements, so it is
/// `del(.a[0], .a[1])` as far as the walk across stages is concerned. Left as written, each
/// mention would be carried back to the pristine array on its own and name the same slot twice,
/// where the stage's second removal is the slot after the first in the array the stage read.
fn expand_repeated_dels(out: Vec<WriteTarget>) -> Vec<WriteTarget> {
    let mut groups: HashMap<(usize, &[PathStep]), Vec<usize>> = HashMap::new();
    for d in &out {
        if let Some((array, slot)) = del_slot(d) {
            groups.entry((d.stage, array)).or_default().push(slot);
        }
    }
    // The groups that repeat a slot, with the slots they remove. The others pass through.
    let mut expanded: HashMap<(usize, Vec<PathStep>), Vec<usize>> = groups
        .into_iter()
        .filter_map(|((stage, array), slots)| {
            let mut distinct = slots.clone();
            distinct.sort_unstable();
            distinct.dedup();
            (distinct.len() < slots.len())
                .then(|| ((stage, array.to_vec()), effective_removals(&slots)))
        })
        .collect();
    if expanded.is_empty() {
        return out;
    }
    let mut resolved = Vec::with_capacity(out.len());
    for d in out {
        let Some((array, _)) = del_slot(&d) else {
            resolved.push(d);
            continue;
        };
        let Some(removed) = expanded.get_mut(&(d.stage, array.to_vec())) else {
            resolved.push(d);
            continue;
        };
        // The group's first mention stands for every slot it removes; the others are dropped.
        for slot in std::mem::take(removed) {
            let mut one = d.clone();
            if let Some(last) = one.path.last_mut() {
                *last = PathStep::Index(slot as i64);
            }
            resolved.push(one);
        }
    }
    resolved
}

/// Whether a target path matches an entry in `live_int_keys` (#8726), allowing a numeric
/// `OwnedValue::Int(n)` step (from an unresolved post-shift `PathStep::Index(n)` on a mapping)
/// to match the mapping's `OwnedValue::String(n.to_string())` key.
pub(super) fn path_matches_live_int_key(values: &[OwnedValue], entry: &[OwnedValue]) -> bool {
    if values.len() != entry.len() {
        return false;
    }
    values.iter().zip(entry).all(|(step, key)| {
        step == key
            || matches!(
                (step, key),
                (OwnedValue::Int(n), OwnedValue::String(k)) if n.to_string() == k.as_str()
            )
    })
}

/// Advance `live_int_keys` past one stage's replacements and deletions (#8726).
pub(super) fn advance_live_int_keys(
    stage_ops: &[(&[PathStep], WriteKind, bool)],
    live_int_keys: &mut Vec<Vec<OwnedValue>>,
) {
    if live_int_keys.is_empty() {
        return;
    }
    let mut removed_keys: Vec<(Vec<OwnedValue>, String)> = Vec::new();
    let mut array_mentions: Vec<(Vec<OwnedValue>, Vec<usize>)> = Vec::new();
    for &(path, kind, replaces_subtree) in stage_ops {
        let Some(values) = path_steps_as_values(path) else {
            continue;
        };
        match kind {
            WriteKind::Set if replaces_subtree => {
                live_int_keys
                    .retain(|entry| entry.len() <= values.len() || !entry.starts_with(&values));
            }
            WriteKind::Set => {}
            WriteKind::Del => {
                let Some((last, parent)) = values.split_last() else {
                    live_int_keys.clear();
                    return;
                };
                match last {
                    OwnedValue::String(key) => {
                        removed_keys.push((parent.to_vec(), key.to_string()));
                    }
                    OwnedValue::Int(slot) if *slot >= 0 => {
                        let slot = *slot as usize;
                        match array_mentions.iter_mut().find(|(a, _)| a[..] == parent[..]) {
                            Some((_, slots)) => slots.push(slot),
                            None => array_mentions.push((parent.to_vec(), vec![slot])),
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if removed_keys.is_empty() && array_mentions.is_empty() {
        return;
    }
    let array_removals: Vec<(Vec<OwnedValue>, Vec<usize>)> = array_mentions
        .into_iter()
        .map(|(array, slots)| (array, effective_removals(&slots)))
        .collect();
    *live_int_keys = std::mem::take(live_int_keys)
        .into_iter()
        .filter_map(|path| {
            let mut out = path.clone();
            for (container, key) in &removed_keys {
                if path.len() > container.len() && path[..container.len()] == container[..] {
                    if let OwnedValue::String(k) = &path[container.len()] {
                        if k.as_str() == key {
                            return None;
                        }
                    }
                }
            }
            for (container, removed) in &array_removals {
                if path.len() > container.len() && path[..container.len()] == container[..] {
                    if let OwnedValue::Int(slot) = &path[container.len()] {
                        let Ok(slot_u) = usize::try_from(*slot) else {
                            continue;
                        };
                        if removed.binary_search(&slot_u).is_ok() {
                            return None;
                        }
                        let shift = removed.partition_point(|&r| r < slot_u);
                        if shift > 0 {
                            out[container.len()] = OwnedValue::Int((slot_u - shift) as i64);
                        }
                    }
                }
            }
            Some(out)
        })
        .collect();
}

/// `targets` with every path that goes *through* an alias position (`.other.p[0]` where `other` is
/// `*b`) moved onto the anchor's node (`.base.p[0]`), as the evaluator writes it (#1351, #8548).
/// A path that ends at the alias stays: it rebinds the position and leaves the anchor alone.
///
/// Walks stages in execution order, rebasing the live alias groups and int-keyed mapping entries
/// past each stage's `del`s and dropping aliases rebound by a `Set` (#8726, #8762), so a write
/// after `del(.s[0])` or `delpaths(...)` still lands on the anchor's moved position before
/// [`resolve_stage_order`] aligns coordinates, and no-op `del`s of int-keyed mapping entries are
/// discarded before reconciliation.
fn redirect_targets_through_aliases(
    targets: Vec<WriteTarget>,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    int_keys: &[Vec<OwnedValue>],
) -> Vec<WriteTarget> {
    if (groups.is_empty() && int_keys.is_empty()) || targets.is_empty() {
        return targets;
    }
    let mut live_groups: Vec<(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)> = groups.to_vec();
    let mut live_int_keys: Vec<Vec<OwnedValue>> = int_keys.to_vec();
    let mut invalidated_arrays: Vec<Vec<OwnedValue>> = Vec::new();
    let hops: usize = groups
        .iter()
        .map(|(_, aliases)| aliases.len())
        .sum::<usize>()
        + 1;

    let mut kept = Vec::with_capacity(targets.len());
    let mut iter = targets.into_iter().peekable();
    while let Some(first) = iter.next() {
        let stage = first.stage;
        let mut stage_targets = vec![first];
        while iter.peek().is_some_and(|t| t.stage == stage) {
            stage_targets.push(iter.next().expect("peeked"));
        }

        // 1. Redirect every target in this stage through the currently live alias groups.
        if !live_groups.is_empty() {
            for target in &mut stage_targets {
                target.path = redirect_path_with_live_groups(
                    &target.path,
                    &live_groups,
                    &invalidated_arrays,
                    hops,
                    false,
                );
            }
        }

        // 2. Drop no-op `del` targets that land on a live int-keyed mapping entry (#8726).
        if !live_int_keys.is_empty() {
            stage_targets.retain(|target| {
                if target.kind != WriteKind::Del {
                    return true;
                }
                let Some(values) = path_steps_as_values(&target.path) else {
                    return true;
                };
                !live_int_keys
                    .iter()
                    .any(|entry| path_matches_live_int_key(&values, entry))
            });
        }

        // 3. Advance `live_groups` and `live_int_keys` past surviving ops for later stages.
        let stage_ops: Vec<(&[PathStep], WriteKind, bool)> = stage_targets
            .iter()
            .map(|t| (t.path.as_slice(), t.kind, t.fresh))
            .collect();
        let _ = advance_live_groups(&stage_ops, &mut live_groups, &mut invalidated_arrays);
        let int_key_ops: Vec<(&[PathStep], WriteKind, bool)> = stage_targets
            .iter()
            .map(|t| (t.path.as_slice(), t.kind, t.fresh || t.copies))
            .collect();
        advance_live_int_keys(&int_key_ops, &mut live_int_keys);

        kept.extend(stage_targets);
    }

    kept
}
