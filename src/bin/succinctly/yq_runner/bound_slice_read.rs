//! Reading a slice or node bound before a write, keeping its document metadata and YAML
//! presentation (#9141, #9172).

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
    /// True for a `#6821` null-drain, which runs `read` once for any output count of `write`.
    always_once: bool,
}

/// Where `expr`, run at `at`, leaves a read of the slice bound to `$var`.
///
/// `None` where it may look at anything else: the written document, or a node above the slice.
fn reads_only_the_slice(expr: &Expr, var: &str, literal_vars: &[&str], at: Place) -> Option<Place> {
    let run = |inner: &Expr| reads_only_the_slice(inner, var, literal_vars, at);
    match expr {
        Expr::Var(name) if name == var => Some(Place::Slice),
        Expr::Var(name) if literal_vars.contains(&name.as_str()) => Some(Place::Derived),
        Expr::Var(_) => None,
        Expr::Literal(_) => Some(Place::Derived),
        Expr::Paren(inner) => run(inner),
        Expr::Pipe(stages) => stages.iter().try_fold(at, |at, stage| {
            reads_only_the_slice(stage, var, literal_vars, at)
        }),
        Expr::Comma(items) => items
            .iter()
            .all(|item| run(item).is_some())
            .then_some(Place::Derived),
        Expr::Array(inner) => run(inner).map(|_| Place::Derived),
        Expr::Object(entries) => entries
            .iter()
            .all(|e| matches!(e.key, ObjectKey::Literal(_)) && run(&e.value).is_some())
            .then_some(Place::Derived),
        Expr::Compare { left, right, .. }
        | Expr::Arithmetic { left, right, .. }
        | Expr::And(left, right)
        | Expr::Or(left, right)
        | Expr::Alternative(left, right) => {
            (run(left).is_some() && run(right).is_some()).then_some(Place::Derived)
        }
        // A variable bound inside the read. Its node is not followed, so its `parent` is refused.
        Expr::As {
            expr: source,
            var: bound,
            body,
        } if bound != var => {
            run(source)?;
            let mut vars = literal_vars.to_vec();
            vars.push(bound);
            reads_only_the_slice(body, var, &vars, at)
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
        Expr::Slice { .. } | Expr::RecursiveDescent | Expr::Format(_) | Expr::Not => {
            Some(Place::Derived)
        }
        Expr::Builtin(builtin) => match builtin {
            Builtin::Parent => (at == Place::Below).then_some(Place::Derived),
            Builtin::Select(cond) => run(cond).map(|_| at),
            // Run on each element.
            Builtin::Map(f)
            | Builtin::SortBy(f)
            | Builtin::UniqueBy(f)
            | Builtin::GroupBy(f)
            | Builtin::AnyC(f, None)
            | Builtin::AllC(f, None) => {
                reads_only_the_slice(f, var, literal_vars, below(at)).map(|_| Place::Derived)
            }
            // `filter(f)` holds `[.[] | select(f)]`; the others take an argument read at the input.
            Builtin::Filter(f)
            | Builtin::Has(f)
            | Builtin::Contains(f)
            | Builtin::Test(f)
            | Builtin::Split(f)
            | Builtin::Join(f)
            | Builtin::Pick(f)
            | Builtin::Omit(f) => run(f).map(|_| Place::Derived),
            // yq's `keys` parses as `KeysUnsorted`.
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
            | Builtin::Length
            | Builtin::KeysUnsorted
            | Builtin::Reverse
            | Builtin::Sort
            | Builtin::Unique
            | Builtin::Upcase
            | Builtin::Downcase
            | Builtin::Trim
            | Builtin::ToString => Some(Place::Derived),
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

/// Whether `expr` contains `eval(...)` or a bound `def` call whose writes cannot be inspected.
fn has_dynamic_eval(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Builtin(Builtin::EvalExpr(..)) | Expr::DefCall { .. }
        )
    })
}

/// Whether `expr` writes nothing, calls no `def`/`eval`, and has no side effect.
fn is_pure_expr(expr: &Expr) -> bool {
    !holds_write(expr)
        && !condition_has_effect(expr)
        && !calls_a_def(expr)
        && !has_dynamic_eval(expr)
}

/// Whether `stage` is a slice step with literal or pure computed bounds (`.[1:]`, `.[$i:]`).
fn is_slice_stage(stage: &Expr) -> bool {
    match strip_parens(stage) {
        Expr::Slice { .. } => true,
        Expr::SliceExpr { target, start, end } => {
            matches!(strip_parens(target), Expr::Identity)
                && start.as_deref().is_none_or(is_pure_expr)
                && end.as_deref().is_none_or(is_pure_expr)
        }
        _ => false,
    }
}

/// The steps to the node `source` names, or to the sequence that `source` slices.
///
/// `source` is a static navigation (`.`, `.a`, `.m`, `.a[1]`), optionally followed by one or more
/// slices with literal or pure computed bounds (`.a[1:]`, `.a[$i:]`, `.a[1:][1:]`); `None` for
/// anything else.
fn sliced_base(source: &Expr) -> Option<Vec<OwnedValue>> {
    let mut stages = Vec::new();
    flatten_plain_pipe(source, &mut stages);
    let at = stages
        .iter()
        .copied()
        .position(is_slice_stage)
        .unwrap_or(stages.len());
    if !stages[at..].iter().copied().all(is_slice_stage) {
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

/// Static steps of a write or `del` target, including `.` (the current node inside `with`).
fn target_steps(path: &Expr) -> Option<Vec<TreeStep<'_>>> {
    if matches!(strip_parens(path), Expr::Identity) {
        Some(Vec::new())
    } else {
        static_nav_steps(path)
    }
}

/// Append `steps` to `prefix` as an owned path.
fn extend_path(prefix: &[OwnedValue], steps: &[TreeStep<'_>]) -> Vec<OwnedValue> {
    let mut full = prefix.to_vec();
    full.extend(steps_to_owned_path(steps));
    full
}

/// Static write and `del` targets inside `writes`, including `with(...)` bodies, metadata writes,
/// `select(...)`, `sort_keys(...)`, and pure stages alongside writes (#9141, #9172).
fn collect_write_targets(writes: &Expr) -> Option<SafeAliasWriteTargets> {
    fn walk(
        expr: &Expr,
        prefix: &[OwnedValue],
        strict: bool,
        targets: &mut SafeAliasWriteTargets,
    ) -> bool {
        match expr {
            Expr::Paren(inner) | Expr::Optional(inner) => walk(inner, prefix, strict, targets),
            Expr::Pipe(stages) => {
                let mut cur = prefix.to_vec();
                for (idx, stage) in stages.iter().enumerate() {
                    let later = stages[idx + 1..].iter().any(holds_write);
                    if holds_write(stage) {
                        if !walk(stage, &cur, strict, targets) {
                            return false;
                        }
                        if later && matches!(strip_parens(stage), Expr::Pipe(_) | Expr::Optional(_))
                        {
                            targets.writes.push(Vec::new());
                            cur.clear();
                        }
                    } else if matches!(strip_parens(stage), Expr::Identity) {
                        continue;
                    } else if strict {
                        return false;
                    } else if later
                        && !matches!(strip_parens(stage), Expr::Builtin(Builtin::Select(_)))
                    {
                        if let Some(steps) = target_steps(stage) {
                            cur = extend_path(&cur, &steps);
                        } else {
                            targets.writes.push(Vec::new());
                            cur.clear();
                        }
                    }
                }
                true
            }
            Expr::Identity => true,
            Expr::Assign { path, value }
            | Expr::CompoundAssign { path, value, .. }
            | Expr::AlternativeAssign { path, value }
                if !holds_write(value) =>
            {
                let Some(steps) = target_steps(path) else {
                    return false;
                };
                targets.writes.push(extend_path(prefix, &steps));
                true
            }
            Expr::Update { path, filter } => {
                let Some(steps) = target_steps(path) else {
                    return false;
                };
                let sub = extend_path(prefix, &steps);
                if holds_write(filter) {
                    walk(filter, &sub, true, targets)
                } else {
                    targets.writes.push(sub);
                    true
                }
            }
            Expr::MetaAssign { target, value, .. } if !holds_write(value) => {
                let full = target_steps(target)
                    .map_or_else(|| prefix.to_vec(), |steps| extend_path(prefix, &steps));
                targets.writes.push(full);
                true
            }
            Expr::Builtin(Builtin::Del(path)) => {
                let Some(steps) = target_steps(path) else {
                    return false;
                };
                let full = extend_path(prefix, &steps);
                targets.dels.push(full.clone());
                targets.writes.push(full);
                true
            }
            Expr::Builtin(Builtin::SortKeys(f)) if f.as_deref().is_none_or(|e| !holds_write(e)) => {
                let full = f
                    .as_deref()
                    .and_then(target_steps)
                    .map_or_else(|| prefix.to_vec(), |steps| extend_path(prefix, &steps));
                targets.writes.push(full);
                true
            }
            _ if !strict && !holds_write(expr) => true,
            _ => false,
        }
    }

    if condition_has_effect(writes) || calls_a_def(writes) || has_dynamic_eval(writes) {
        return None;
    }
    let mut targets = SafeAliasWriteTargets::empty();
    walk(writes, &[], false, &mut targets).then_some(targets)
}

/// Split `source as $var | body` under `outer` pure bindings into its write prefix and slice read.
fn try_split_bind(
    source: &Expr,
    var: &str,
    body: &Expr,
    outer: &[(&Expr, &str)],
    literal_vars: &[&str],
) -> Option<BoundSliceRead> {
    let base = sliced_base(source)?;
    let mut stages = Vec::new();
    flatten_plain_pipe(body, &mut stages);
    let only_slice = |s: &[&Expr]| {
        reads_only_the_slice(&pipe_of(s), var, literal_vars, Place::Document).is_some()
    };
    let once_split = (0..stages.len()).find_map(|at| {
        let Expr::Reduce {
            input,
            init,
            update,
            ..
        } = stages[at]
        else {
            return None;
        };
        let (read, always_once) = match (&**init, &**update, &stages[at + 1..]) {
            (
                Expr::Literal(Literal::Bool(false)),
                Expr::Literal(Literal::Bool(true)),
                [Expr::If {
                    cond, then_branch, ..
                }, rest @ ..],
            ) if matches!(**cond, Expr::Identity) => {
                let mut r = vec![then_branch.as_ref()];
                r.extend_from_slice(rest);
                (r, false)
            }
            (Expr::Literal(Literal::Null), Expr::Literal(Literal::Null), rest)
                if !rest.is_empty() =>
            {
                (rest.to_vec(), true)
            }
            _ => return None,
        };
        let mut prefix = stages[..at].to_vec();
        prefix.push(input.as_ref());
        only_slice(&read).then(|| (pipe_of(&prefix), read, always_once))
    });
    let (writes, read_stages, always_once) = match once_split {
        Some(found) => found,
        None if stages.len() < 2 || only_slice(&stages) => return None,
        None => {
            let split = (1..stages.len()).find(|&at| only_slice(&stages[at..]))?;
            (pipe_of(&stages[..split]), stages[split..].to_vec(), false)
        }
    };
    let targets = collect_write_targets(&writes)?;
    let wrap = |inner: Expr| {
        let mut built = Expr::As {
            expr: Box::new(source.clone()),
            var: var.to_string(),
            body: Box::new(inner),
        };
        for &(outer_src, outer_var) in outer.iter().rev() {
            built = Expr::As {
                expr: Box::new(outer_src.clone()),
                var: outer_var.to_string(),
                body: Box::new(built),
            };
        }
        built
    };
    Some(BoundSliceRead {
        base,
        targets,
        write: wrap(writes),
        read: wrap(pipe_of(&read_stages)),
        always_once,
    })
}

/// `expr` as a [`BoundSliceRead`], if it is one whose writes have static targets.
fn split_bound_slice_read(expr: &Expr) -> Option<BoundSliceRead> {
    let mut outer: Vec<(&Expr, &str)> = Vec::new();
    let mut literal_vars: Vec<&str> = Vec::new();
    let mut cur = expr;
    while let Expr::As {
        expr: source,
        var,
        body,
    } = strip_parens(cur)
    {
        if let Some(split) = try_split_bind(source, var, body, &outer, &literal_vars) {
            return Some(split);
        }
        let closed = is_closed_literal(source);
        if !(closed || target_steps(source).is_some()) {
            return None;
        }
        if closed {
            literal_vars.push(var);
        } else {
            literal_vars.retain(|&v| v != var);
        }
        outer.push((source, var));
        cur = body;
    }
    None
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
    if !cursor.index().has_aliases() {
        return true;
    }
    let groups = collect_alias_groups(cursor);
    let (merged, merged_mappings) = succinctly::yaml::collect_merge_info(cursor);
    let overlaps =
        |p: &[OwnedValue], q: &[OwnedValue]| path_starts_with(p, q) || path_starts_with(q, p);
    let mut roots: Vec<&[OwnedValue]> = vec![split.base.as_slice()];
    let mut idx = 0;
    while idx < roots.len() {
        let root = roots[idx];
        idx += 1;
        let mut add = |p| {
            if !roots[1..].iter().any(|w| path_eq(w, p)) {
                roots.push(p);
            }
        };
        for (anc, al) in &groups {
            if al.iter().any(|a| overlaps(a, root)) {
                add(anc.as_slice());
            }
        }
        for mm in merged_mappings
            .iter()
            .filter(|m| overlaps(&m.mapping, root))
        {
            if let Some(la) = mm.list_alias.as_deref() {
                add(la);
            }
            for s in &mm.slots {
                if let jq::MergedSlot::Merge(ms) = s {
                    ms.iter()
                        .filter_map(|m| m.path.as_deref())
                        .for_each(&mut add);
                }
            }
        }
    }
    if roots.len() == 1 {
        return true;
    }
    let targets = split.targets.redirect(&groups, &merged);
    roots[1..].iter().all(|anchor| {
        !targets.writes.iter().any(|w| overlaps(w, anchor))
            && !targets
                .dels
                .iter()
                .any(|del| path_invalidated_by_del(anchor, del))
    })
}

/// `.a[1:] as $s | .b = 1 | $s` / `.a[1:] as $s | .b = 1 | $s[0] | path` (#9141, #9172).
///
/// `$s` ignores its input, so the stages from it on are run on the document as it was bound, where
/// each element still has its place, metadata, and YAML presentation. The writes run first, for
/// what they report and to confirm they keep the single document (a `select` that drops it answers
/// `$s[0]` with every element of the slice, so `written.len() != 1` leaves it to the route below).
///
/// `None` leaves the filter to the routes after this one: any other shape, a write that drops or
/// fans out the document, or a write that an alias in the slice shows ([`slice_outlives_writes`]).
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
    let has_raising_meta = jq::walk::any_subexpr(&split.write, &mut |e| {
        matches!(
            e,
            Expr::MetaAssign { slot, value, .. }
                if *slot == MetaSlot::Style || !matches!(strip_parens(value), Expr::Literal(_))
        )
    });
    let write_comments = has_raising_meta && is_alias_sensitive_assign(&split.write);
    let written =
        evaluate_yaml_cursor_in_document(cursor, &split.write, sink, write_comments, false, false)?;
    if sink.report_count() != reports_start {
        return Ok(Some(Vec::new()));
    }
    // The origin filed for the written document is not the read's.
    clear_last_dom_origins();
    if !split.always_once && written.len() != 1 {
        return Ok(None);
    }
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
