//! Metadata writes under `map`, and those staged behind other writes.

use super::*;

#[derive(Clone, Copy)]
enum MapMetaTarget<'a> {
    Direct(&'a Expr),
    Update { path: &'a Expr, body: &'a Expr },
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
    if !has_map_meta_assign(expr) {
        return Ok(None);
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let Some(idx) = stages.iter().position(|s| has_map_meta_assign(s)) else {
        return Ok(None); // patchcov: coverage tolerate-line reason="unreachable: `has_map_meta_assign` matched a descendant of `expr`"
    };
    let (target, body) = match strip_parens(stages[idx]) {
        Expr::Builtin(Builtin::Map(body)) => (MapMetaTarget::Direct(body), body),
        Expr::Update { path, filter } => {
            let Expr::Builtin(Builtin::Map(body)) = strip_parens(filter) else {
                return Ok(None);
            };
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
            (MapMetaTarget::Update { path, body }, body)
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
    let mut out_docs = Vec::with_capacity(docs.len());
    for (mut val, mut tree) in docs {
        match target {
            MapMetaTarget::Direct(body) => {
                match apply_map_meta_to_pair(body, val, tree, false, sink, start)? {
                    Some(pair) => out_docs.push(pair),
                    None => return Ok(Some(Vec::new())),
                }
            }
            MapMetaTarget::Update { path, body } => {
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
                for p in paths {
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
    eval_tail_over_docs(docs, &tail, sink, flags, reports_start).map(Some)
}
