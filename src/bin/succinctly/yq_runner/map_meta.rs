//! Metadata writes under `map`, and those staged behind other writes.

use super::*;

#[derive(Clone, Copy)]
enum MapMetaTarget<'a> {
    Direct(&'a Expr),
    Update { path: &'a Expr, body: &'a Expr },
    WithMap { path: &'a Expr, body: &'a Expr },
    UpdateBody { path: &'a Expr, body: &'a Expr },
}

/// Extract `BODY` from `with(PATH; map(BODY))` (`PATH |= reduce map(BODY) as $_ (.; .)`, #7069).
fn discarded_map_body(expr: &Expr) -> Option<std::borrow::Cow<'_, Expr>> {
    use std::borrow::Cow;
    let Expr::Reduce {
        input,
        init,
        update,
        ..
    } = strip_parens(expr)
    else {
        return None;
    };
    let ok = matches!(strip_parens(init), Expr::Identity)
        && matches!(strip_parens(update), Expr::Identity);
    let body = match strip_parens(input) {
        Expr::Builtin(Builtin::Map(b)) if ok => Cow::Borrowed(b.as_ref()),
        Expr::Pipe(ps) if ok && ps.len() == 2 && jq::is_yq_map_over_the_list(&ps[0], &ps[1]) => {
            let Expr::If { then_branch, .. } = &ps[0] else {
                return None; // patchcov: coverage tolerate-line reason="unreachable: is_yq_map_over_the_list requires If"
            };
            let Expr::Array(inner) = then_branch.as_ref() else {
                return None; // patchcov: coverage tolerate-line reason="unreachable: is_yq_map_over_the_list requires Array"
            };
            let Expr::Pipe(ss) = inner.as_ref() else {
                return None; // patchcov: coverage tolerate-line reason="defensive: list-walk wraps Iterate pipe"
            };
            Cow::Owned(Expr::pipe(ss.strip_prefix(&[Expr::Iterate])?.to_vec()))
        }
        _ => return None,
    };
    (count_meta_assigns(&body) > 0).then_some(body)
}

/// Whether `with(PATH; map(BODY))` can run in place without leaving unhandled writes behind (#7069).
#[cold]
#[inline(never)]
fn with_map_body_supported(body: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_plain_pipe(body, &mut stages);
    stages
        .iter()
        .position(|stage| {
            let u = strip_parens(stage);
            !match u {
                Expr::Identity => true,
                Expr::Builtin(Builtin::Select(cond)) => !holds_write(cond),
                Expr::MetaAssign { slot, .. } => *slot != MetaSlot::KeyName,
                Expr::Builtin(Builtin::Map(inner)) if has_map_meta_assign(u) => {
                    with_map_body_supported(inner)
                }
                _ => is_in_place_write(u) && !reads_style(u),
            }
        })
        .is_none_or(|from| {
            let tail = pipe_of(&stages[from..]);
            count_meta_assigns(&tail) == 0 && !holds_write(&tail)
        })
}

fn is_update_meta_stage(stage: &Expr) -> bool {
    matches!(
        strip_parens(stage),
        Expr::Update { path, filter }
            if !may_yield_its_input(path)
                && !matches!(strip_parens(filter), Expr::Builtin(Builtin::Map(_)))
                && count_meta_assigns(filter) > 0
    )
}

fn meta_failed(sink: &ErrorSink, start: usize) -> bool {
    sink.report_count() != start || sink.halted().is_some()
}

fn non_update_meta_rhs(expr: &Expr) -> Option<&Expr> {
    match strip_parens(expr) {
        Expr::MetaAssign {
            slot,
            value,
            is_update: false,
            ..
        } if *slot != MetaSlot::KeyName => Some(value),
        _ => None,
    }
}

fn is_pinnable_meta_assign(expr: &Expr) -> bool {
    non_update_meta_rhs(expr).is_some_and(|v| !is_plain_literal(v) && !reads_node_context(v))
}

const MAP_META_INNER_FLAGS: AliasEvalFlags = AliasEvalFlags {
    need_comments: true,
    strip_style: false,
    sort_keys: false,
};

/// Run `map(BODY)` or `PATH |= map(BODY)` with metadata writes (#7069).
#[cold]
#[inline(never)]
pub(super) fn evaluate_map_meta_assign<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Option<Vec<ResultWithComments>>> {
    if count_meta_assigns(expr) == 0 {
        return Ok(None);
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let Some(idx) = stages
        .iter()
        .position(|s| has_map_meta_assign(s) || is_update_meta_stage(s))
    else {
        return Ok(None);
    };
    let owned_body;
    let (target, body) = match strip_parens(stages[idx]) {
        Expr::Builtin(Builtin::Map(body)) => (MapMetaTarget::Direct(body), body.as_ref()),
        Expr::Update { path, filter } => {
            let bad = !is_pure_navigation(path)
                || jq::walk::any_subexpr(path, &mut |e| {
                    use Expr as E;
                    matches!(
                        e,
                        E::RecursiveDescent
                            | E::RecursiveDescentWithKeys
                            | E::Slice { .. }
                            | E::Comma(_)
                    )
                });
            if bad {
                return Ok(None);
            }
            match strip_parens(filter) {
                Expr::Builtin(Builtin::Map(b)) => {
                    (MapMetaTarget::Update { path, body: b }, b.as_ref())
                }
                other => match discarded_map_body(other) {
                    Some(b) if with_map_body_supported(&b) => {
                        owned_body = b;
                        let body = owned_body.as_ref();
                        (MapMetaTarget::WithMap { path, body }, body)
                    }
                    None if is_update_meta_stage(stages[idx]) => (
                        MapMetaTarget::UpdateBody { path, body: filter },
                        filter.as_ref(),
                    ),
                    _ => return Ok(None),
                },
            }
        }
        _ => return Ok(None),
    };
    if jq::walk::any_subexpr_outside_omit_keys(body, &mut |e| {
        non_update_meta_rhs(e).is_some_and(reads_node_context)
    }) {
        return Ok(None);
    }
    let start = sink.report_count();
    let (prefix, tail) = (&stages[..idx], &stages[idx + 1..]);
    if matches!(target, MapMetaTarget::UpdateBody { .. })
        && (prefix.iter().copied().any(condition_has_effect)
            || condition_has_effect(body)
            || prefix.iter().copied().any(tail_reads_stream_context)
            || tail_reads_stream_context(body))
    {
        return Ok(None);
    }
    let docs = if prefix.is_empty() {
        let snap = to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor));
        let Some(pair) = sink.materialize(DiagStyle::Yq, snap, &no_location()) else {
            return Ok(Some(Vec::new()));
        };
        vec![pair]
    } else {
        let _pause = PauseDomOrigins::enter();
        let docs =
            evaluate_yaml_cursor_in_document(cursor, &pipe_of(prefix), sink, true, false, false)?;
        if meta_failed(sink, start) {
            return Ok(Some(Vec::new()));
        }
        docs
    };
    let maybe_aliased = cursor.index().has_aliases() || !prefix.is_empty();
    let keep_style = flags.need_comments || tail.iter().copied().any(reads_style);
    let mut out_docs = Vec::with_capacity(docs.len());
    for (mut val, mut tree) in docs {
        let aliased = maybe_aliased && (holds_alias_mark(&tree) || holds_merge_record(&tree));
        match target {
            MapMetaTarget::Direct(body) if aliased => {
                if !AliasedMap::run(
                    (&mut val, &mut tree),
                    (&[], body, false, false),
                    (sink, start, keep_style),
                )? {
                    return Ok(Some(Vec::new()));
                }
                out_docs.push((val, tree));
            }
            MapMetaTarget::Direct(body) => {
                match apply_map_meta_to_pair(body, val, tree, false, sink, start)? {
                    Some(pair) => out_docs.push(pair),
                    None => return Ok(Some(Vec::new())),
                }
            }
            MapMetaTarget::Update { path, body } | MapMetaTarget::WithMap { path, body } => {
                let in_with = matches!(target, MapMetaTarget::WithMap { .. });
                let path_expr = Expr::Builtin(Builtin::Path(Box::new(path.clone())));
                let (mut paths, mut missing) = (Vec::new(), false);
                for pv in evaluate_input_quiet(&val, &path_expr).unwrap_or_default() {
                    let Some(p) = meta_path_from_value(&pv, &val) else {
                        continue; // patchcov: coverage tolerate-line reason="defensive: pure navigation yields path arrays"
                    };
                    if owned_value_at(&val, &p).is_some() {
                        paths.push(p);
                    } else {
                        missing = true;
                    }
                }
                if paths.is_empty() && missing {
                    let noop = Expr::Update {
                        path: Box::new(path.clone()),
                        filter: Box::new(Expr::Builtin(Builtin::Map(Box::new(Expr::Identity)))),
                    };
                    let mut created = eval_with_reindexed_doc(
                        &val,
                        &tree,
                        &noop,
                        sink,
                        ReindexEval::Document(MAP_META_INNER_FLAGS),
                    )?;
                    if meta_failed(sink, start) {
                        return Ok(Some(Vec::new()));
                    }
                    out_docs.append(&mut created);
                    continue;
                }
                if in_with
                    && (missing
                        || paths.iter().any(|p| match owned_value_at(&val, p) {
                            Some(OwnedValue::Object(m)) => m
                                .keys()
                                .any(|k| matches!(m.key_note(k), Some(KeyNote::Collection(_)))),
                            Some(owned_null!()) => comment_tree_at_path(&tree, &tree_steps_of(p))
                                .is_some_and(|n| n.alias_name().is_some()),
                            _ => false,
                        }))
                {
                    return Ok(None);
                }
                for p in paths {
                    if aliased || in_with {
                        if !AliasedMap::run(
                            (&mut val, &mut tree),
                            (&p, body, true, in_with),
                            (sink, start, keep_style),
                        )? {
                            return Ok(Some(Vec::new()));
                        }
                        continue;
                    }
                    let Some(sv) = owned_value_at(&val, &p).cloned() else {
                        continue; // patchcov: coverage tolerate-line reason="defensive: earlier loop confirmed path exists"
                    };
                    let st = tree_steps_of(&p)
                        .iter()
                        .fold(&tree, |n, s| match s {
                            TreeStep::Key(k) => n.field(k),
                            TreeStep::Index(i) => n.at_index(*i),
                        })
                        .clone();
                    let Some((nv, nt)) = apply_map_meta_to_pair(body, sv, st, true, sink, start)?
                    else {
                        return Ok(Some(Vec::new()));
                    };
                    set_pair_at_path(&mut val, &mut tree, &p, nv, nt);
                }
                out_docs.push((val, tree));
            }
            MapMetaTarget::UpdateBody { path, body } => {
                if !aliased {
                    return Ok(None);
                }
                match AliasedMap::run_update(
                    (&mut val, &mut tree),
                    (path, body),
                    (sink, start, keep_style),
                )? {
                    Some(true) => out_docs.push((val, tree)),
                    Some(false) => return Ok(Some(Vec::new())),
                    None => return Ok(None),
                }
            }
        }
    }
    if !tail.is_empty() {
        return eval_tail_over_docs(out_docs, &pipe_of(tail), sink, flags, start).map(Some);
    }
    if flags.need_comments {
        let unwrap = !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst);
        for (value, comments) in &mut out_docs {
            if unwrap {
                unwrap_bare_scalar_tree(value, comments, false);
            }
            defer_held_line_comments(value, comments, flags.strip_style);
            if flags.strip_style {
                *comments = strip_presentation_style(value, comments);
            }
            enforce_anchor_soundness_printed(value, comments, flags.sort_keys, None);
        }
    }
    Ok(Some(out_docs))
}

const MAP_META_INNER: ReindexEval = ReindexEval::Document(MAP_META_INNER_FLAGS);

fn reads_style(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Builtin(Builtin::Style | Builtin::ToString)
                | Expr::Format(FormatType::Yaml | FormatType::YqYaml(_))
                | Expr::StringInterpolation(_)
        )
    })
}

fn is_in_place_write(stage: &Expr) -> bool {
    count_meta_assigns(stage) == 0
        && match strip_parens(stage) {
            Expr::Assign { path, value } => {
                !may_yield_its_input(path)
                    || is_plain_literal(value)
                    || matches!(strip_parens(value), Expr::Object(_) | Expr::Array(_))
            }
            Expr::Update { path, .. }
            | Expr::CompoundAssign { path, .. }
            | Expr::AlternativeAssign { path, .. }
            | Expr::Builtin(Builtin::Del(path)) => !may_yield_its_input(path),
            Expr::Builtin(Builtin::SortKeys(_)) => true,
            _ => false,
        }
}

fn lift_meta_target(base: Expr, target: &Expr) -> Expr {
    match strip_parens(target) {
        Expr::Identity => base,
        Expr::Comma(xs) => Expr::comma(
            xs.iter()
                .map(|x| lift_meta_target(base.clone(), x))
                .collect(),
        ),
        Expr::Pipe(ss) => Expr::pipe(core::iter::once(base).chain(ss.iter().cloned()).collect()),
        other => Expr::pipe(vec![base, other.clone()]),
    }
}

/// Evaluates `map(body)` in place against an aliased document so alias and `<<` merge writes
/// reach their anchors and surviving aliases stay linked (#9455).
struct AliasedMap<'a> {
    val: &'a mut OwnedValue,
    tree: &'a mut CommentTree,
    keep_style: bool,
    in_update: bool,
    in_with: bool,
    sink: &'a mut ErrorSink,
    start: usize,
    deferred: Vec<Expr>,
}

impl<'a> AliasedMap<'a> {
    fn run(
        (val, tree): (&'a mut OwnedValue, &'a mut CommentTree),
        (path, body, keep, in_with): (&[MetaPathStep], &Expr, bool, bool),
        (sink, start, keep_style): (&'a mut ErrorSink, usize, bool),
    ) -> Result<bool> {
        Self {
            val,
            tree,
            keep_style,
            in_update: false,
            in_with,
            sink,
            start,
            deferred: Vec::new(),
        }
        .apply_at(path, body, keep)
    }

    #[cold]
    #[inline(never)]
    fn run_update(
        (val, tree): (&'a mut OwnedValue, &'a mut CommentTree),
        (path, body): (&Expr, &Expr),
        (sink, start, keep_style): (&'a mut ErrorSink, usize, bool),
    ) -> Result<Option<bool>> {
        let paths: Vec<_> =
            evaluate_input_quiet(val, &Expr::Builtin(Builtin::Path(Box::new(path.clone()))))
                .unwrap_or_default()
                .iter()
                .filter_map(|pv| meta_path_from_value(pv, val))
                .collect();
        if paths.is_empty()
            || paths
                .iter()
                .any(|p| p.is_empty() || owned_value_at(val, p).is_none())
        {
            return Ok(None);
        }
        let mut this = Self {
            val,
            tree,
            keep_style,
            in_update: true,
            in_with: false,
            sink,
            start,
            deferred: Vec::new(),
        };
        let _wrap = WrapScalarsGuard::enable();
        for (i, p) in paths.iter().rev().enumerate() {
            match this.apply_update_target(p, body, i + 1 < paths.len())? {
                Some(true) => {}
                other => return Ok(other),
            }
        }
        Ok(Some(this.flush_styles()?))
    }

    fn eval_doc(&mut self, expr: &Expr, apply: bool) -> Result<bool> {
        let mut res =
            eval_with_reindexed_doc(self.val, self.tree, expr, self.sink, MAP_META_INNER)?;
        if meta_failed(self.sink, self.start) {
            return Ok(false);
        }
        if let (true, Some((nv, nt))) = (apply, res.pop()) {
            (*self.val, *self.tree) = (nv, nt);
        }
        Ok(true)
    }

    fn flush_styles(&mut self) -> Result<bool> {
        if self.deferred.is_empty() || !self.keep_style {
            return Ok(true);
        }
        let styles = core::mem::take(&mut self.deferred);
        self.eval_doc(&Expr::pipe(styles), true)
    }

    fn style_snapshot(&mut self, want: bool) -> Result<(bool, Option<ResultWithComments>)> {
        if !want || self.deferred.is_empty() {
            return Ok((true, None));
        }
        let expr = Expr::pipe(self.deferred.clone());
        let mut res =
            eval_with_reindexed_doc(self.val, self.tree, &expr, self.sink, MAP_META_INNER)?;
        Ok((!meta_failed(self.sink, self.start), res.pop()))
    }

    fn apply_meta(&mut self, cands: &[Vec<MetaPathStep>], stage: &Expr, end: bool) -> Result<bool> {
        let (target, slot, value, is_update) = match stage {
            Expr::MetaAssign {
                target,
                slot,
                value,
                is_update,
            } => (target, *slot, value, *is_update),
            _ => return Ok(true), // patchcov: coverage tolerate-line reason="unreachable: only called from Expr::MetaAssign arm"
        };
        if (matches!(slot, MetaSlot::Tag | MetaSlot::Explode)
            || (self.keep_style && slot == MetaSlot::Style && is_update)
            || reads_style(value))
            && !self.flush_styles()?
        {
            return Ok(false);
        }
        let navs: Vec<Expr> = cands.iter().filter_map(|cand| nav_expr_of(cand)).collect();
        let empty = navs.is_empty();
        if empty && is_update {
            return Ok(true);
        }
        let rhs = if is_update || empty || is_plain_literal(value) || reads_node_context(value) {
            (**value).clone()
        } else {
            let mut picked = None;
            for cand in cands {
                if let Some(el) = owned_value_at(self.val, cand) {
                    let at = AliasRead {
                        tree: Some(self.tree),
                        base: cand,
                    };
                    match meta_rhs_answer(el, value, at, self.sink) {
                        Some(MetaRhsAnswer::Text(text)) => picked = picked.or(Some(text)),
                        Some(MetaRhsAnswer::NoNode) => {}
                        None => return Ok(false),
                    }
                }
            }
            Expr::Literal(Literal::String(picked.unwrap_or_default().into()))
        };
        let valid = matches!(strip_parens(&rhs), Expr::Literal(Literal::String(s)) if validate_style(s).is_some());
        let target = Box::new(if empty {
            Expr::Builtin(Builtin::Empty)
        } else {
            lift_meta_target(Expr::comma(navs), target)
        });
        let lifted = Expr::MetaAssign {
            target,
            slot,
            value: Box::new(rhs),
            is_update,
        };
        if !empty
            && slot == MetaSlot::Style
            && (!is_update || !self.keep_style)
            && (!self.keep_style || !end || !self.deferred.is_empty())
        {
            if let (false, Expr::MetaAssign { target: b, .. }) = (is_update, &lifted) {
                self.deferred
                    .retain(|e| !matches!(e, Expr::MetaAssign { target: a, .. } if a == b));
            }
            self.deferred.push(lifted);
            if (is_update || !valid) && !self.eval_doc(&Expr::pipe(self.deferred.clone()), false)? {
                return Ok(false);
            }
            return Ok(true);
        }
        let apply = !empty && (slot != MetaSlot::Style || self.keep_style);
        self.eval_doc(&lifted, apply)
    }

    fn apply_write(&mut self, stage: &Expr, cands: &[Vec<MetaPathStep>]) -> Result<Option<bool>> {
        if self.in_update
            && (!self.deferred.is_empty() || reads_node_context(stage) || reads_style(stage))
        {
            return Ok(None);
        }
        let is_del = matches!(stage, Expr::Builtin(Builtin::Del(_)));
        let style_read = jq::walk::contains_builtin(stage, |b| matches!(b, Builtin::Style));
        let copies =
            matches!(stage, Expr::Assign { value, .. } if static_nav_steps(value).is_some());
        let mut snap = None;
        if style_read {
            let Expr::Assign { path, value } = strip_parens(stage) else {
                return Ok(None);
            };
            let (ok, pair) = self.style_snapshot(true)?;
            if !ok {
                return Ok(Some(false));
            }
            snap = Some((pair, path.as_ref(), value.as_ref()));
        } else if !self.deferred.is_empty() && (is_del || copies || self.in_with) {
            if self.keep_style {
                if !self.flush_styles()? {
                    return Ok(Some(false));
                }
            } else if is_del || self.in_with {
                self.deferred.clear();
            }
        }
        let mut ups = Vec::with_capacity(cands.len());
        for cand in cands {
            if let Some(nav) = nav_expr_of(cand) {
                let filter = if let Some((pair, path, value)) = &snap {
                    let (pv, pt) = pair
                        .as_ref()
                        .map_or((&*self.val, &*self.tree), |(v, t)| (v, t));
                    let probe = Expr::pipe(vec![nav.clone(), (*value).clone()]);
                    let got = eval_with_reindexed_doc(pv, pt, &probe, self.sink, MAP_META_INNER)?;
                    if meta_failed(self.sink, self.start) {
                        return Ok(Some(false));
                    }
                    let Some((rhs_val, _)) = got.into_iter().next() else {
                        return Ok(None);
                    };
                    let rhs = jq::substitute_vars(&Expr::Var("v".into()), [("v", &rhs_val)]);
                    Expr::Assign {
                        path: Box::new((*path).clone()),
                        value: Box::new(rhs),
                    }
                } else {
                    stage.clone()
                };
                ups.push(Expr::Update {
                    path: Box::new(nav),
                    filter: Box::new(filter),
                });
            }
        }
        Ok(Some(
            ups.is_empty() || self.eval_doc(&Expr::pipe(ups), true)?,
        ))
    }

    fn apply_stage(
        &mut self,
        stage: &Expr,
        cands: &mut Vec<Vec<MetaPathStep>>,
        last: bool,
    ) -> Result<Option<bool>> {
        match stage {
            Expr::Identity => {}
            Expr::Builtin(Builtin::Select(cond)) if !holds_write(cond) => {
                let (ok, snap) = self.style_snapshot(reads_style(cond))?;
                if !ok {
                    return Ok(Some(false)); // patchcov: coverage tolerate-line reason="defensive: deferred styles are validated before deferral"
                }
                let (pv, pt) = snap
                    .as_ref()
                    .map_or((&*self.val, &*self.tree), |(v, t)| (v, t));
                let mut kept = Vec::with_capacity(cands.len());
                for cand in &*cands {
                    if let Some(nav) = nav_expr_of(cand) {
                        let p = Expr::pipe(vec![nav, stage.clone()]);
                        let got = eval_with_reindexed_doc(pv, pt, &p, self.sink, MAP_META_INNER)?;
                        if meta_failed(self.sink, self.start) {
                            return Ok(Some(false));
                        }
                        kept.resize(
                            kept.len()
                                + if self.in_update || self.in_with {
                                    usize::from(!got.is_empty())
                                } else {
                                    got.len()
                                },
                            cand.clone(),
                        );
                    }
                }
                *cands = kept;
            }
            Expr::MetaAssign { slot, .. } if *slot != MetaSlot::KeyName => {
                return Ok(Some(self.apply_meta(cands, stage, last)?));
            }
            Expr::Builtin(Builtin::Map(inner)) if !self.in_update && has_map_meta_assign(stage) => {
                if !self.flush_styles()? {
                    return Ok(Some(false));
                }
                for cand in &*cands {
                    if !self.apply_at(cand, inner, false)? {
                        return Ok(Some(false));
                    }
                }
            }
            _ if is_in_place_write(stage) => return self.apply_write(stage, cands),
            _ => {
                let Some(steps) = static_nav_steps(stage).filter(|steps| !steps.is_empty()) else {
                    return Ok(None);
                };
                let extra = meta_path_of(&steps);
                let mut next = Vec::with_capacity(cands.len());
                for cand in &*cands {
                    let full = [cand.as_slice(), extra.as_slice()].concat();
                    if owned_value_at(self.val, &full).is_none() {
                        return Ok(None);
                    }
                    next.push(full);
                }
                *cands = next;
            }
        }
        Ok(Some(true))
    }

    #[cold]
    #[inline(never)]
    fn apply_at(&mut self, path: &[MetaPathStep], body: &Expr, keep: bool) -> Result<bool> {
        let push = |step: MetaPathStep| [path, core::slice::from_ref(&step)].concat();
        let mut cands: Vec<Vec<MetaPathStep>> = match owned_value_at(self.val, path) {
            Some(OwnedValue::Array(items)) if !items.is_empty() => (0..items.len())
                .map(|idx| push(MetaPathStep::Index(idx)))
                .collect(),
            Some(OwnedValue::Object(map)) if !map.is_empty() => map
                .keys()
                .map(|key| push(MetaPathStep::Key(key.into())))
                .collect(),
            Some(sv) => {
                let st = comment_tree_at_path(self.tree, &tree_steps_of(path))
                    .cloned()
                    .unwrap_or_else(CommentTree::empty);
                let Some((nv, nt)) =
                    apply_map_meta_to_pair(body, sv.clone(), st, keep, self.sink, self.start)?
                else {
                    return Ok(false);
                };
                set_pair_at_path(self.val, self.tree, path, nv, nt);
                return Ok(true);
            }
            None => return Ok(true), // patchcov: coverage tolerate-line reason="defensive: caller passes existing paths"
        };
        let mut stages = Vec::new();
        flatten_plain_pipe(body, &mut stages);
        let _wrap = WrapScalarsGuard::enable();
        let mut tail_at = None;
        for (idx, stage) in stages.iter().enumerate() {
            match self.apply_stage(strip_parens(stage), &mut cands, idx + 1 == stages.len())? {
                Some(true) => {}
                Some(false) => return Ok(false),
                None => {
                    tail_at = Some(idx);
                    break;
                }
            }
        }
        let tail = tail_at.map(|from| pipe_of(&stages[from..]));
        let (ok, snap) = self.style_snapshot(tail.as_ref().is_some_and(reads_style))?;
        if !ok {
            return Ok(false);
        }
        if self.in_with {
            if let Some(tail) = tail {
                let (sv, st) = snap
                    .as_ref()
                    .map_or((&*self.val, &*self.tree), |(v, t)| (v, t));
                let navs: Vec<Expr> = if cands.is_empty() {
                    let f = Expr::Literal(Literal::Bool(false));
                    vec![Expr::Builtin(Builtin::Select(Box::new(f)))]
                } else {
                    cands.iter().filter_map(|c| nav_expr_of(c)).collect()
                };
                for nav in navs {
                    let probe = Expr::pipe(vec![nav, tail.clone()]);
                    eval_with_reindexed_doc(sv, st, &probe, self.sink, MAP_META_INNER)?;
                    if meta_failed(self.sink, self.start) {
                        return Ok(false);
                    }
                }
            }
            return self.flush_styles();
        }
        if tail.is_none() && !self.flush_styles()? {
            return Ok(false);
        }
        let (sv, st) = snap
            .as_ref()
            .map_or((&*self.val, &*self.tree), |(v, t)| (v, t));
        let shared = SharedNodes::of(st);
        let (mut seen, mut ev, mut et) = (BTreeSet::new(), Vec::new(), Vec::new());
        for cand in &cands {
            if let Some(val) = owned_value_at(sv, cand) {
                let tp = shared.node_at(cand.clone(), sv);
                let mut sub = comment_tree_at_path(st, &tree_steps_of(&tp))
                    .cloned()
                    .unwrap_or_else(CommentTree::empty);
                if tp != *cand || !seen.insert(tp) {
                    strip_declared_anchors(&mut sub);
                }
                ev.push(val.clone());
                et.push(sub);
            }
        }
        let mut meta = comment_tree_at_path(self.tree, &tree_steps_of(path))
            .map_or_else(NodeMeta::empty, |node| node.meta().clone());
        if !keep {
            meta = NodeMeta::empty()
                .with_style(meta.style)
                .with_tag(meta.tag().map(|_| "!!seq".to_string()));
        } else if matches!(meta.anchor, Some(AnchorMark::Aliases(_))) {
            meta.anchor = None;
        }
        meta.clear_merge_record();
        let mut pair = (OwnedValue::array_from(ev), CommentTree::array(meta, et));
        if let Some(tail) = tail {
            enforce_anchor_soundness_printed(&mut pair.0, &mut pair.1, false, None);
            let Some(next) =
                apply_map_meta_to_pair(&tail, pair.0, pair.1, true, self.sink, self.start)?
            else {
                return Ok(false);
            };
            pair = next;
            if !self.flush_styles()? {
                return Ok(false);
            }
        }
        set_pair_at_path(self.val, self.tree, path, pair.0, pair.1);
        Ok(true)
    }

    fn run_update_stages(
        &mut self,
        body: &Expr,
        cands: &mut Vec<Vec<MetaPathStep>>,
        allow_tail: bool,
    ) -> Result<Option<(bool, Option<Expr>)>> {
        let mut stages = Vec::new();
        flatten_plain_pipe(body, &mut stages);
        for (idx, stage) in stages.iter().enumerate() {
            let u = strip_parens(stage);
            if let Expr::As {
                expr: src,
                var,
                body: inner,
            } = u
            {
                let has_var = |e: &Expr| {
                    jq::walk::any_subexpr(e, &mut |x| matches!(x, Expr::Var(v) if v == var))
                };
                let uses_var = has_var(inner);
                if holds_write(src)
                    || condition_has_effect(src)
                    || (uses_var
                        && jq::walk::any_subexpr(inner, &mut |e| {
                            (reads_node_context(e) || reads_style(e)) && has_var(e)
                        }))
                {
                    return Ok(None);
                }
                let Some(cand) = cands.last().cloned() else {
                    continue;
                };
                let (ok, snap) = self.style_snapshot(reads_style(src))?;
                if !ok {
                    return Ok(Some((false, None))); // patchcov: coverage tolerate-line reason="defensive: deferred styles are validated before deferral"
                }
                let Some(nav) = nav_expr_of(&cand) else {
                    return Ok(None); // patchcov: coverage tolerate-line reason="defensive: update targets are non-root paths"
                };
                let (pv, pt) = snap
                    .as_ref()
                    .map_or((&*self.val, &*self.tree), |(v, t)| (v, t));
                let probe = Expr::pipe(vec![nav, (**src).clone()]);
                let got = eval_with_reindexed_doc(pv, pt, &probe, self.sink, MAP_META_INNER)?;
                if meta_failed(self.sink, self.start) {
                    return Ok(Some((false, None)));
                }
                let dirty = |n: &CommentTree| !n.meta().is_empty();
                let bad_src = got.iter().any(|(_, t)| dirty(t))
                    || static_nav_steps(src).is_some_and(|s| {
                        let full = [cand.as_slice(), meta_path_of(&s).as_slice()].concat();
                        owned_value_at(pv, &full).is_none()
                            || comment_tree_at_path(pt, &tree_steps_of(&full)).is_some_and(dirty)
                    });
                let bound: Vec<_> = got.into_iter().map(|(v, _)| v).collect();
                drop(snap);
                if bound.is_empty() || (bound.len() > 1 && idx + 1 < stages.len()) {
                    return Ok(None);
                }
                let tail_ok = allow_tail && idx + 1 == stages.len();
                let (mut next, mut inner_tail) = (Vec::new(), None);
                for bval in &bound {
                    if uses_var
                        && (bad_src || matches!(bval, OwnedValue::Object(_) | OwnedValue::Array(_)))
                    {
                        return Ok(None);
                    }
                    let sub = if uses_var {
                        jq::substitute_vars_yq(inner, [(var.as_str(), bval)])
                    } else {
                        (**inner).clone()
                    };
                    let mut sub_cands = vec![cand.clone()];
                    match self.run_update_stages(&sub, &mut sub_cands, tail_ok)? {
                        Some((true, tail)) if !sub_cands.is_empty() => {
                            if bound.len() > 1 && tail.is_some() {
                                return Ok(None);
                            }
                            next = sub_cands;
                            inner_tail = tail;
                        }
                        Some((true, _)) => {}
                        other => return Ok(other),
                    }
                }
                *cands = next;
                if inner_tail.is_some() {
                    return Ok(Some((true, inner_tail)));
                }
                continue;
            }
            match self.apply_stage(u, cands, false)? {
                Some(true) => {}
                Some(false) => return Ok(Some((false, None))),
                None => {
                    let tail = pipe_of(&stages[idx..]);
                    if !allow_tail || count_meta_assigns(&tail) > 0 || holds_write(&tail) {
                        return Ok(None);
                    }
                    return Ok(Some((true, Some(tail))));
                }
            }
        }
        Ok(Some((true, None)))
    }

    fn apply_update_target(
        &mut self,
        path: &[MetaPathStep],
        body: &Expr,
        more: bool,
    ) -> Result<Option<bool>> {
        let mut cands = vec![path.to_vec()];
        let tail = match self.run_update_stages(body, &mut cands, true)? {
            Some((true, tail)) => tail,
            Some((false, _)) => return Ok(Some(false)),
            None => return Ok(None),
        };
        let Some(cur) = cands
            .last()
            .filter(|c| tail.is_some() || c.as_slice() != path)
        else {
            return Ok(Some(true));
        };
        if !self.deferred.is_empty() && more {
            return Ok(None);
        }
        if !self.flush_styles()? {
            return Ok(Some(false)); // patchcov: coverage tolerate-line reason="defensive: deferred styles are validated before deferral"
        }
        let (ok, snap) = self.style_snapshot(tail.as_ref().is_some_and(reads_style))?;
        if !ok {
            return Ok(Some(false)); // patchcov: coverage tolerate-line reason="defensive: deferred styles are validated before deferral"
        }
        let (sv, st) = snap
            .as_ref()
            .map_or((&*self.val, &*self.tree), |(v, t)| (v, t));
        let replacement = if let Some(tail) = tail {
            let Some(nav) = nav_expr_of(cur) else {
                return Ok(None); // patchcov: coverage tolerate-line reason="defensive: update targets are non-root paths"
            };
            let probe = Expr::pipe(vec![nav, tail]);
            let got = eval_with_reindexed_doc(sv, st, &probe, self.sink, MAP_META_INNER)?;
            if meta_failed(self.sink, self.start) {
                return Ok(Some(false));
            }
            got.into_iter().last()
        } else {
            owned_value_at(sv, cur).cloned().map(|val| {
                let tp = SharedNodes::of(st).node_at(cur.clone(), sv);
                let mut sub = comment_tree_at_path(st, &tree_steps_of(&tp))
                    .cloned()
                    .unwrap_or_else(CommentTree::empty);
                if tp != *cur {
                    strip_declared_anchors(&mut sub);
                }
                (val, sub)
            })
        };
        drop(snap);
        if let Some((nv, mut nt)) = replacement {
            if let Some(old) =
                comment_tree_at_path(self.tree, &tree_steps_of(path)).map(CommentTree::meta)
            {
                if matches!(old.anchor, Some(AnchorMark::Declares(_))) {
                    return Ok(None);
                }
                let mut nm = nt.meta_mut();
                if matches!(nv, OwnedValue::Object(_) | OwnedValue::Array(_))
                    && nm.anchor.is_none()
                    && old.style != nm.style
                {
                    return Ok(None);
                }
                let (oh, of) = (old.head_comment(), old.foot_comment());
                let (nh, nf) = (nm.head_comment(), nm.foot_comment());
                if (!oh.is_empty() && !nh.is_empty()) || (!of.is_empty() && !nf.is_empty()) {
                    return Ok(None);
                }
                if (!oh.is_empty() && nh.is_empty()) || (!of.is_empty() && nf.is_empty()) {
                    *nm = nm.with_head_foot(
                        if nh.is_empty() { oh } else { nh }.to_vec(),
                        if nf.is_empty() { of } else { nf }.to_vec(),
                    );
                }
                if nm.comment.is_none() {
                    nm.comment.clone_from(&old.comment);
                }
            }
            set_pair_at_path(self.val, self.tree, path, nv, nt);
        }
        Ok(Some(true))
    }
}

#[cold]
#[inline(never)]
fn apply_map_meta_to_pair(
    body: &Expr,
    val: OwnedValue,
    tree: CommentTree,
    keep_meta: bool,
    sink: &mut ErrorSink,
    start: usize,
) -> Result<Option<ResultWithComments>> {
    let elems: Vec<ResultWithComments> = match &val {
        OwnedValue::Array(items) if !items.is_empty() => items
            .iter()
            .enumerate()
            .map(|(i, v)| (v.clone(), tree.at_index(i).clone()))
            .collect(),
        OwnedValue::Object(map) if !map.is_empty() => map
            .iter()
            .map(|(k, v)| (v.clone(), tree.field(k).clone()))
            .collect(),
        OwnedValue::Null => {
            let mut meta = tree.meta().clone();
            if meta.tag().is_some_and(is_custom_tag) {
                return Ok(Some((val, tree)));
            }
            if matches!(meta.anchor, Some(AnchorMark::Aliases(_))) {
                meta.anchor = None;
            }
            return Ok(Some((
                OwnedValue::array_from(Vec::new()),
                CommentTree::array(meta, Vec::new()),
            )));
        }
        _ => return Ok(Some((val, tree))),
    };
    let elem_vals: Vec<OwnedValue> = elems.iter().map(|(v, _)| v.clone()).collect();
    let Some(effective) = pin_map_meta_rhs(body, &elem_vals, sink) else {
        return Ok(None);
    };
    let _wrap = WrapScalarsGuard::enable();
    let (mut vals, mut trees) = (Vec::with_capacity(elems.len()), Vec::new());
    for (ev, et) in &elems {
        let m = eval_with_reindexed_doc(
            ev,
            et,
            &effective,
            sink,
            ReindexEval::Document(MAP_META_INNER_FLAGS),
        )?;
        if meta_failed(sink, start) {
            return Ok(None);
        }
        for (mv, mt) in m {
            vals.push(mv);
            trees.push(mt);
        }
    }
    let mut meta = tree.meta().clone();
    if !keep_meta {
        meta.comment = None;
        meta.anchor = None;
        meta = meta
            .with_head_foot(Vec::new(), Vec::new())
            .with_preamble(None);
        if meta.tag().is_some() {
            meta = meta.with_tag(Some("!!seq".to_string()));
        }
    } else if matches!(meta.anchor, Some(AnchorMark::Aliases(_))) {
        meta.anchor = None;
    }
    Ok(Some((
        OwnedValue::array_from(vals),
        CommentTree::array(meta, trees),
    )))
}

/// Pin non-update metadata RHS in `map(...)` to the first surviving text (checking all for errors).
#[cold]
#[inline(never)]
fn pin_map_meta_rhs(body: &Expr, elems: &[OwnedValue], sink: &mut ErrorSink) -> Option<Expr> {
    let mut stages = Vec::new();
    flatten_plain_pipe(body, &mut stages);
    if !stages.iter().any(|s| is_pinnable_meta_assign(s)) {
        return Some(body.clone());
    }
    let (mut cur, mut out) = (elems.to_vec(), Vec::with_capacity(stages.len()));
    let at = AliasRead {
        tree: None,
        base: &[],
    };
    for stage in stages {
        let u = strip_parens(stage);
        if is_pinnable_meta_assign(u) && !cur.is_empty() {
            let Expr::MetaAssign {
                target,
                slot,
                value,
                ..
            } = u
            else {
                return Some(body.clone()); // patchcov: coverage tolerate-line reason="unreachable: `is_pinnable_meta_assign` matched `MetaAssign`"
            };
            let mut picked = None;
            for elem in &cur {
                if let MetaRhsAnswer::Text(s) = meta_rhs_answer(elem, value, at, sink)? {
                    if picked.is_none() {
                        picked = Some(s);
                    }
                }
            }
            out.push(Expr::MetaAssign {
                target: target.clone(),
                slot: *slot,
                value: Box::new(Expr::Literal(Literal::String(
                    picked.unwrap_or_default().into(),
                ))),
                is_update: false,
            });
            continue;
        }
        if !is_value_identity_stage(u) && !matches!(u, Expr::MetaAssign { .. }) {
            let mut next = Vec::new();
            for elem in &cur {
                let Some(vals) = evaluate_input_quiet(elem, u) else {
                    return Some(body.clone());
                };
                next.extend(vals);
            }
            cur = next;
        }
        out.push(stage.clone());
    }
    Some(pipe_of(&out.iter().collect::<Vec<_>>()))
}

#[cold]
#[inline(never)]
fn set_pair_at_path(
    root_val: &mut OwnedValue,
    root_tree: &mut CommentTree,
    path: &[MetaPathStep],
    new_val: OwnedValue,
    new_tree: CommentTree,
) {
    let Some(dst) = owned_value_at_mut(root_val, path) else {
        return; // patchcov: coverage tolerate-line reason="defensive: caller passes existing paths"
    };
    *dst = new_val;
    let Some((last, parents)) = path.split_last() else {
        *root_tree = new_tree;
        return;
    };
    let (mut node, mut val) = (root_tree, &*root_val);
    for step in parents {
        unfold_members(node, val);
        match (node, val, step) {
            (CommentTree::Object(_, f, _), OwnedValue::Object(vf), MetaPathStep::Key(k)) => {
                let Some(nv) = vf.get(k) else { return }; // patchcov: coverage tolerate-line reason="defensive: path verified above"
                val = nv;
                node = f.entry(k.clone()).or_insert_with(CommentTree::empty);
            }
            (CommentTree::Array(_, a), OwnedValue::Array(va), MetaPathStep::Index(i)) => {
                let Some(nv) = va.get(*i) else { return }; // patchcov: coverage tolerate-line reason="defensive: path verified above"
                val = nv;
                if *i >= a.len() {
                    a.resize(*i + 1, CommentTree::empty());
                }
                node = &mut a[*i];
            }
            _ => return, // patchcov: coverage tolerate-line reason="defensive: `unfold_members` aligned kinds"
        }
    }
    unfold_members(node, val);
    match (node, last) {
        (CommentTree::Object(_, f, _), MetaPathStep::Key(k)) => {
            f.insert(k.clone(), new_tree);
        }
        (CommentTree::Array(_, a), MetaPathStep::Index(i)) => {
            if *i >= a.len() {
                a.resize(*i + 1, CommentTree::empty());
            }
            a[*i] = new_tree;
        }
        _ => {} // patchcov: coverage tolerate-line reason="defensive: `unfold_members` aligned kinds"
    }
}

/// Re-index a staged metadata write's prefix, or substitute a single-value `as $var` (#9297).
#[cold]
#[inline(never)]
pub(super) fn evaluate_staged_metadata_write<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Option<Vec<ResultWithComments>>> {
    let reports_start = sink.report_count();
    if let Expr::As {
        expr: source,
        var,
        body,
    } = strip_parens(expr)
    {
        if !holds_write(source)
            && !condition_has_effect(source)
            && jq::walk::any_subexpr(body, &mut |e| matches!(e, Expr::Var(v) if v == var))
            && (stage_needs_cursor_metadata(body) || split_staged_metadata_write(body).is_some())
        {
            let bound =
                evaluate_yaml_cursor_in_document(cursor, source, sink, false, false, false)?;
            if sink.report_count() != reports_start || sink.halted().is_some() {
                return Ok(Some(Vec::new()));
            }
            if let [(val, _)] = bound.as_slice() {
                let sub = jq::substitute_vars_yq(body, [(var.as_str(), val)]);
                return eval_expr_on_state(&None, cursor, &sub, sink, flags).map(Some);
            }
        }
    }
    if let Some((writes, reads)) = split_metadata_read_after_write(cursor, expr) {
        let _pause = PauseDomOrigins::enter();
        // A write that is refused here ran on without its metadata before, and still does.
        let mut scratch = ErrorSink::silent();
        let docs =
            evaluate_yaml_cursor_in_document(cursor, &writes, &mut scratch, true, false, false)?;
        if scratch.report_count() == 0 && docs.len() == 1 {
            return eval_tail_over_docs(docs, &reads, sink, flags, reports_start).map(Some);
        }
    }
    let Some((prefix, tail)) = split_staged_metadata_write(expr) else {
        return Ok(None);
    };
    // #4223: re-indexing a navigated subtree of an aliased document drops external `*alias` /
    // `<<: *alias` links and expands them into plain copies; keep the live `alias_identity` route.
    if cursor.index().has_aliases() && navigated_write_may_share(expr, cursor) {
        return Ok(None);
    }
    let _pause = PauseDomOrigins::enter();
    let docs = evaluate_yaml_cursor_in_document(cursor, &prefix, sink, true, false, false)?;
    if sink.report_count() != reports_start || sink.halted().is_some() {
        return Ok(Some(Vec::new()));
    }
    if docs.is_empty() && !condition_has_effect(&prefix) {
        return Ok(None);
    }
    eval_tail_over_docs(docs, &tail, sink, flags, reports_start).map(Some)
}
