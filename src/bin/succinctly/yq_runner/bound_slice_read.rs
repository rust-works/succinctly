//! Reading a slice or node bound before a write, on a document with aliases (#9141, #9172).

use super::*;

/// What a stage of a read stands on, for [`reads_only_the_slice`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The written document, which the read may not look at.
    Document,
    /// The bound slice itself, whose `parent` is a node of the written document.
    Slice,
    /// A node one or more steps below the slice.
    Below,
    /// Anything else built or read from the slice, whose `parent` is not followed.
    Derived,
}

/// `SLICE as $var | WRITES | READ`, taken apart.
struct BoundSliceRead {
    /// The navigation to the sliced sequence.
    base: Vec<OwnedValue>,
    targets: SafeAliasWriteTargets,
    /// `SLICE as $var | WRITES`.
    write: Expr,
    /// `SLICE as $var | READ`.
    read: Expr,
}

/// Where `expr`, run at `at`, leaves a read of the slice bound to `$var`.
///
/// `None` where it may look at anything else: the written document, or a node above the slice.
fn reads_only_the_slice(expr: &Expr, var: &str, at: Place) -> Option<Place> {
    let run = |inner: &Expr| reads_only_the_slice(inner, var, at);
    match expr {
        Expr::Var(name) => (name == var).then_some(Place::Slice),
        Expr::Literal(_) => Some(Place::Derived),
        Expr::Paren(inner) => run(inner),
        Expr::Pipe(stages) => stages
            .iter()
            .try_fold(at, |at, stage| reads_only_the_slice(stage, var, at)),
        Expr::Comma(items) => items
            .iter()
            .all(|item| run(item).is_some())
            .then_some(Place::Derived),
        Expr::Array(inner) => run(inner).map(|_| Place::Derived),
        Expr::Object(entries) => entries
            .iter()
            .all(|e| matches!(e.key, ObjectKey::Literal(_)) && run(&e.value).is_some())
            .then_some(Place::Derived),
        Expr::Compare { left, right, .. } | Expr::Arithmetic { left, right, .. } => {
            (run(left).is_some() && run(right).is_some()).then_some(Place::Derived)
        }
        Expr::IndexExpr { target, key } => {
            let next = run(target)?;
            run(key).map(|_| below(next))
        }
        Expr::SliceExpr { target, start, end } => {
            let next = run(target)?;
            start
                .iter()
                .chain(end.iter())
                .all(|b| run(b).is_some())
                .then_some(if next == Place::Slice {
                    Place::Slice
                } else {
                    Place::Derived
                })
        }
        _ if at == Place::Document => None,
        Expr::Identity => Some(at),
        Expr::Field(_) | Expr::Index { .. } | Expr::Iterate => Some(below(at)),
        Expr::Slice { .. } if at == Place::Slice => Some(at),
        Expr::Slice { .. } | Expr::RecursiveDescent => Some(Place::Derived),
        Expr::Builtin(builtin) => match builtin {
            Builtin::Parent => (at == Place::Below).then_some(Place::Derived),
            Builtin::Select(cond) => run(cond).map(|_| at),
            Builtin::Map(f) => reads_only_the_slice(f, var, below(at)).map(|_| Place::Derived),
            Builtin::Key
            | Builtin::PathNoArg
            | Builtin::Line
            | Builtin::Column
            | Builtin::Tag
            | Builtin::Kind
            | Builtin::Type
            | Builtin::Style
            | Builtin::Anchor
            | Builtin::Alias
            | Builtin::LineComment
            | Builtin::HeadComment
            | Builtin::FootComment
            | Builtin::Length => Some(Place::Derived),
            _ => None,
        },
        _ => None,
    }
}

/// Where a step down from `at` lands.
fn below(at: Place) -> Place {
    if at == Place::Derived {
        at
    } else {
        Place::Below
    }
}

/// The steps to the node `source` names, or to the sequence that `source` slices.
///
/// `source` is a static navigation (`.`, `.a`, `.m`, `.a[1]`), optionally followed by one or more
/// slices with literal bounds (`.a[1:]`, `.a[1:][1:]`); `None` for anything else.
fn sliced_base(source: &Expr) -> Option<Vec<OwnedValue>> {
    let mut stages = Vec::new();
    flatten_plain_pipe(source, &mut stages);
    let is_slice = |stage: &&Expr| matches!(stage, Expr::Slice { .. });
    let at = stages.iter().position(is_slice).unwrap_or(stages.len());
    if !stages[at..].iter().all(is_slice) {
        return None;
    }
    let mut steps = Vec::new();
    for stage in &stages[..at] {
        if matches!(strip_parens(stage), Expr::Identity) {
            continue;
        }
        steps.extend(static_nav_steps(stage)?);
    }
    Some(steps_to_owned_path(&steps))
}

/// Whether the targets of `writes` name every node they change, and running them has no effect.
///
/// They call no `def`, none has another write in its right side, and none holds a `select` or
/// `empty`, which can leave the read no document: yq answers `$s[0]` there with every element.
fn writes_are_plain(writes: &Expr) -> bool {
    !condition_has_effect(writes)
        && !calls_a_def(writes)
        && !jq::walk::contains_builtin(writes, |b| matches!(b, Builtin::Select(_) | Builtin::Empty))
        && !jq::walk::any_subexpr(writes, &mut |e| match e {
            Expr::Assign { value: right, .. }
            | Expr::Update { filter: right, .. }
            | Expr::CompoundAssign { value: right, .. }
            | Expr::AlternativeAssign { value: right, .. }
            | Expr::Builtin(Builtin::SetPath(_, right)) => holds_write(right),
            _ => false,
        })
}

/// `expr` as a [`BoundSliceRead`], if it is one whose writes have static targets.
fn split_bound_slice_read(expr: &Expr) -> Option<BoundSliceRead> {
    let Expr::As {
        expr: source,
        var,
        body,
    } = strip_parens(expr)
    else {
        return None;
    };
    let base = sliced_base(source)?;
    let mut stages = Vec::new();
    flatten_plain_pipe(body, &mut stages);
    let bind = |stages: &[&Expr]| Expr::As {
        expr: source.clone(),
        var: var.clone(),
        body: Box::new(pipe_of(stages)),
    };
    let split = (1..stages.len()).find(|&at| {
        reads_only_the_slice(&pipe_of(&stages[at..]), var, Place::Document).is_some()
    })?;
    let writes = pipe_of(&stages[..split]);
    let targets = prefix_write_and_del_targets(&writes).filter(|_| writes_are_plain(&writes))?;
    Some(BoundSliceRead {
        base,
        targets,
        write: bind(&stages[..split]),
        read: bind(&stages[split..]),
    })
}

/// Whether the slice reads the same after the writes as before them.
///
/// Its elements are copies, which no write reaches; but an alias in one still names the document's
/// own anchored node, so where the sequence holds an alias, no write may change, replace, remove or
/// move an aliased anchor.
fn slice_outlives_writes<W: AsRef<[u64]> + Clone>(
    split: &BoundSliceRead,
    cursor: YamlCursor<'_, W>,
) -> bool {
    let groups = collect_alias_groups(cursor);
    let (merged, merged_mappings) = succinctly::yaml::collect_merge_info(cursor);
    let overlaps =
        |p: &[OwnedValue], q: &[OwnedValue]| path_starts_with(p, q) || path_starts_with(q, p);
    let holds_alias = groups
        .iter()
        .any(|(_, aliases)| aliases.iter().any(|alias| overlaps(alias, &split.base)));
    // A `<<` merge key inside (or reached through an alias inside) `split.base` still reflects
    // later writes to its merge source in yq; conservatively decline when one is present (#9172).
    if !merged_mappings.is_empty()
        && (holds_alias
            || merged_mappings
                .iter()
                .any(|m| overlaps(&m.mapping, &split.base))
            || merged.iter().any(|m| overlaps(&m.member, &split.base)))
    {
        return false;
    }
    if !holds_alias {
        return true;
    }
    let targets = split.targets.redirect(&groups, &merged);
    groups
        .iter()
        .filter(|(_, aliases)| !aliases.is_empty())
        .all(|(anchor, _)| {
            !targets.writes.iter().any(|w| overlaps(w, anchor))
                && !targets
                    .dels
                    .iter()
                    .any(|del| path_invalidated_by_del(anchor, del))
        })
}

/// `.a[1:] as $s | .b = 1 | $s[0] | path` on a document with aliases (#9141).
///
/// `$s` ignores its input, so the stages from it on are run on the document as it was bound, where
/// each element still has its place and its metadata. The writes run first, for what they report.
/// [`writes_are_plain`] refuses those that may answer no document, over which `$s[0]` is every
/// element of the slice, not its first.
///
/// `None` leaves the filter to the routes after this one: any other shape, or a write that an alias
/// in the slice shows ([`slice_outlives_writes`]).
#[cold]
#[inline(never)]
pub(super) fn evaluate_bound_slice_read<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Option<Vec<ResultWithComments>>> {
    let Some(split) =
        split_bound_slice_read(expr).filter(|split| slice_outlives_writes(split, cursor))
    else {
        return Ok(None);
    };
    let reports_start = sink.report_count();
    evaluate_yaml_cursor_in_document(cursor, &split.write, sink, false, false, false)?;
    if sink.report_count() != reports_start {
        return Ok(Some(Vec::new()));
    }
    // The origin filed for the written document is not the read's.
    clear_last_dom_origins();
    evaluate_yaml_cursor_in_document(
        cursor,
        &split.read,
        sink,
        flags.need_comments,
        flags.strip_style,
        flags.sort_keys,
    )
    .map(Some)
}
