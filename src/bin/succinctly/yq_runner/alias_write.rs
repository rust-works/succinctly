//! Evaluating the rest of a program on the document that a write through an alias left.

use super::*;

/// Output presentation flags threaded through the `#8717` alias write-then-tail helpers.
#[derive(Clone, Copy)]
pub(super) struct AliasEvalFlags {
    pub(super) need_comments: bool,
    pub(super) strip_style: bool,
    pub(super) sort_keys: bool,
}

impl AliasEvalFlags {
    /// Intermediate document evaluation that preserves presentation and anchors for a later stage.
    const INNER: Self = Self {
        need_comments: true,
        strip_style: false,
        sort_keys: false,
    };
}

/// Static path steps from a literal array expression (`["y", 0]`) for `setpath`/`delpaths`.
fn literal_owned_path_steps(expr: &Expr) -> Option<Vec<OwnedValue>> {
    let Expr::Array(inner) = strip_parens(expr) else {
        return None;
    };
    let items: Vec<&Expr> = match strip_parens(inner) {
        Expr::Comma(items) => items.iter().collect(),
        Expr::Builtin(Builtin::Empty) => return Some(Vec::new()),
        single => vec![single],
    };
    let mut path = Vec::with_capacity(items.len());
    for item in items {
        match strip_parens(item) {
            Expr::Literal(Literal::String(s)) => path.push(OwnedValue::String(s.clone())),
            Expr::Literal(Literal::Int(i) | Literal::NumberLiteral(NumberRepr::Int(i), _))
                if *i >= 0 =>
            {
                path.push(OwnedValue::Int(*i));
            }
            _ => return None,
        }
    }
    Some(path)
}

/// Static path steps as `OwnedValue` keys/indices, matching `collect_alias_groups`.
pub(super) fn steps_to_owned_path(steps: &[TreeStep<'_>]) -> Vec<OwnedValue> {
    steps
        .iter()
        .map(|step| match step {
            TreeStep::Key(name) => OwnedValue::String((*name).to_string().into()),
            TreeStep::Index(slot) => OwnedValue::Int(*slot as i64),
        })
        .collect()
}

/// Whether two static path steps name the same member, matching an AST integer step (`.m[0]`)
/// against a YAML mapping's stringified integer key (`0: *a`, #8726).
fn path_step_matches(a: &OwnedValue, b: &OwnedValue) -> bool {
    match (a, b) {
        (OwnedValue::String(s), OwnedValue::Int(i))
        | (OwnedValue::Int(i), OwnedValue::String(s)) => s.as_str() == i.to_string(),
        _ => a == b,
    }
}

pub(super) fn path_eq(a: &[OwnedValue], b: &[OwnedValue]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| path_step_matches(x, y))
}

pub(super) fn path_starts_with(path: &[OwnedValue], prefix: &[OwnedValue]) -> bool {
    path.len() >= prefix.len() && path_eq(&path[..prefix.len()], prefix)
}

fn path_strip_prefix<'a>(
    path: &'a [OwnedValue],
    prefix: &[OwnedValue],
) -> Option<&'a [OwnedValue]> {
    path_starts_with(path, prefix).then(|| &path[prefix.len()..])
}

/// Static write and `del` targets inside a safe alias-write expression (#8717).
pub(super) struct SafeAliasWriteTargets {
    pub(super) writes: Vec<Vec<OwnedValue>>,
    pub(super) dels: Vec<Vec<OwnedValue>>,
}

impl SafeAliasWriteTargets {
    pub(super) fn empty() -> Self {
        Self {
            writes: Vec::new(),
            dels: Vec::new(),
        }
    }

    pub(super) fn redirect(
        &self,
        groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
        merged: &[jq::MergedMember],
    ) -> Self {
        Self {
            writes: self
                .writes
                .iter()
                .map(|w| redirect_path_through_aliases(w, groups, merged, false, false))
                .collect(),
            dels: self
                .dels
                .iter()
                .map(|d| redirect_path_through_aliases(d, groups, merged, false, false))
                .collect(),
        }
    }
}

/// Static write and `del` targets inside a shape-preserving write prefix (including `del`,
/// `setpath`, `delpaths`, `sort_keys`, `as`, and zero-arity `def` calls); `None` if any write
/// target is dynamic or unrecognised, or if `expr` contains a metadata write (#8717).
pub(super) fn prefix_write_and_del_targets(expr: &Expr) -> Option<SafeAliasWriteTargets> {
    fn walk<'e>(
        expr: &'e Expr,
        scope: &mut DefScope<'e>,
        targets: &mut Vec<Vec<OwnedValue>>,
        dels: &mut Vec<Vec<OwnedValue>>,
    ) -> bool {
        match expr {
            Expr::Identity
            | Expr::Builtin(Builtin::Debug | Builtin::DebugMsg(_) | Builtin::SortKeys(_)) => true,
            // Allow filtering stages (`select(...)`, `empty`) only *before* any write so a
            // post-write filter (`(.y[0] = 9 | select(false)), .x`) splits off the write prefix
            // and commits its mutation before the filter runs (#8717).
            Expr::Builtin(Builtin::Select(_) | Builtin::Empty) => targets.is_empty(),
            Expr::Assign { path, .. }
            | Expr::Update { path, .. }
            | Expr::CompoundAssign { path, .. }
            | Expr::AlternativeAssign { path, .. } => {
                let Some(steps) = static_nav_steps(path) else {
                    return false;
                };
                targets.push(steps_to_owned_path(&steps));
                true
            }
            Expr::Builtin(Builtin::Del(path)) => {
                let Some(steps) = static_nav_steps(path) else {
                    return false;
                };
                let owned = steps_to_owned_path(&steps);
                dels.push(owned.clone());
                targets.push(owned);
                true
            }
            Expr::Builtin(Builtin::SetPath(path_expr, _)) => {
                let Some(path) = literal_owned_path_steps(path_expr) else {
                    return false;
                };
                targets.push(path);
                true
            }
            Expr::Builtin(Builtin::DelPaths(paths_expr)) => {
                let Expr::Array(inner) = strip_parens(paths_expr) else {
                    return false;
                };
                let items: Vec<&Expr> = match strip_parens(inner) {
                    Expr::Comma(items) => items.iter().collect(),
                    Expr::Builtin(Builtin::Empty) => return true,
                    single => vec![single],
                };
                for item in items {
                    let Some(path) = literal_owned_path_steps(item) else {
                        return false;
                    };
                    dels.push(path.clone());
                    targets.push(path);
                }
                true
            }
            Expr::Paren(inner) | Expr::Optional(inner) => walk(inner, scope, targets, dels),
            Expr::Pipe(stages) => stages.iter().all(|s| walk(s, scope, targets, dels)),
            Expr::As { body, .. } | Expr::AsPattern { body, .. } => {
                walk(body, scope, targets, dels)
            }
            Expr::YqAsWithOuter(b) => walk(&b.body, scope, targets, dels),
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
                scope.with_def(def, |scope| walk(then, scope, targets, dels))
            }
            Expr::FuncCall { name, args, .. } => {
                scope.resolve(name, args.len()).is_some_and(|def| {
                    scope.in_def_body(def, false, |scope| walk(def.body, scope, targets, dels))
                })
            }
            _ => false,
        }
    }

    let mut writes = Vec::new();
    let mut dels = Vec::new();
    walk(expr, &mut DefScope::default(), &mut writes, &mut dels)
        .then_some(SafeAliasWriteTargets { writes, dels })
}

/// Follow alias prefixes in `groups` and merge-member homes in `merged` to map `target` onto the
/// underlying anchor/source path (#8717).
fn redirect_path_through_aliases(
    target: &[OwnedValue],
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    merged: &[jq::MergedMember],
    include_terminal_alias: bool,
    use_render_home: bool,
) -> Vec<OwnedValue> {
    let hops = groups
        .iter()
        .map(|(_, aliases)| aliases.len())
        .sum::<usize>()
        + merged.len()
        + 1;
    let mut path = target.to_vec();
    for _ in 0..hops {
        let max_alias_cut = if include_terminal_alias {
            path.len() + 1
        } else {
            path.len()
        };
        let through_alias = (1..max_alias_cut).find_map(|cut| {
            let (anchor, _) = groups
                .iter()
                .find(|(_, aliases)| aliases.iter().any(|a| path_eq(a, &path[..cut])))?;
            Some(anchor.iter().chain(&path[cut..]).cloned().collect())
        });
        if let Some(moved) = through_alias {
            path = moved;
            continue;
        }
        let through_merge = (1..=path.len()).find_map(|cut| {
            let m = merged.iter().find(|m| path_eq(&m.member, &path[..cut]))?;
            let home = if use_render_home {
                &m.render_home
            } else {
                &m.write_home
            };
            Some(home.iter().chain(&path[cut..]).cloned().collect())
        });
        match through_merge {
            Some(moved) => path = moved,
            None => break,
        }
    }
    path
}

/// Whether deleting `del` removes the node at `read` or shifts an index along `read`.
pub(super) fn path_invalidated_by_del(read: &[OwnedValue], del: &[OwnedValue]) -> bool {
    if path_starts_with(read, del) {
        return true;
    }
    if let Some((OwnedValue::Int(del_idx), parent)) = del.split_last() {
        if let Some(OwnedValue::Int(read_idx)) =
            path_strip_prefix(read, parent).and_then(|rest| rest.first())
        {
            return *read_idx >= *del_idx;
        }
    }
    false
}

/// If `expr` is a shape-preserving write whose targets leave tracked anchors/aliases in place,
/// return its static write and `del` targets; `None` otherwise (#8717).
fn safe_alias_write_targets(
    expr: &Expr,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) -> Option<SafeAliasWriteTargets> {
    if !is_alias_sensitive_assign(expr) {
        return None;
    }
    let targets = prefix_write_and_del_targets(expr)?;
    writes_leave_aliases_in_place(&targets.writes, groups).then_some(targets)
}

/// One enclosing `FuncDef` peeled by [`peel_func_defs`].
pub(super) struct PeeledDef<'e> {
    pub(super) name: &'e str,
    pub(super) params: &'e [jq::Param],
    pub(super) body: &'e Expr,
}

/// Peel enclosing `Paren` and `FuncDef` wrappers from `expr`, returning the outer `FuncDef`s in
/// outermost-first order beside the inner expression.
fn peel_func_defs(mut expr: &Expr) -> (Vec<PeeledDef<'_>>, &Expr) {
    let mut defs = Vec::new();
    loop {
        expr = strip_parens(expr);
        if let Expr::FuncDef {
            name,
            params,
            body,
            then,
            ..
        } = expr
        {
            defs.push(PeeledDef {
                name: name.as_str(),
                params: params.as_slice(),
                body: body.as_ref(),
            });
            expr = then;
        } else {
            return (defs, expr);
        }
    }
}

/// Re-wrap `inner` with `defs` (outermost-first), resetting each `FuncDef`'s cached `bound` field
/// because `then` changed.
fn wrap_func_defs(defs: &[PeeledDef<'_>], mut inner: Expr) -> Expr {
    for def in defs.iter().rev() {
        inner = Expr::FuncDef {
            name: def.name.to_string(),
            params: def.params.to_vec(),
            body: Box::new(def.body.clone()),
            then: Box::new(inner),
            bound: jq::FuncDefBound::default(),
        };
    }
    inner
}

/// If `inner` is a zero-arity call to the innermost definition in `defs` and that definition is
/// not self-recursive, return a clone of its body so a pipe/comma inside the `def` can be split.
fn expand_tail_zero_arity_call(defs: &[PeeledDef<'_>], inner: &Expr) -> Option<Expr> {
    let Expr::FuncCall { name, args, .. } = strip_parens(inner) else {
        return None;
    };
    let def = defs.last()?;
    let recursive = jq::walk::any_subexpr(
        def.body,
        &mut |e| matches!(e, Expr::FuncCall { name: n, .. } if n == def.name),
    );
    (args.is_empty() && def.name == name && def.params.is_empty() && !recursive)
        .then(|| def.body.clone())
}

/// Peel enclosing `FuncDef` wrappers from `expr` and inline a non-recursive tail zero-arity call
/// to the innermost definition.
pub(super) fn peel_and_expand(expr: &Expr) -> (Vec<PeeledDef<'_>>, std::borrow::Cow<'_, Expr>) {
    let (defs, inner) = peel_func_defs(expr);
    let inner = match expand_tail_zero_arity_call(&defs, inner) {
        Some(body) => std::borrow::Cow::Owned(body),
        None => std::borrow::Cow::Borrowed(inner),
    };
    (defs, inner)
}

/// Split a pipe (possibly wrapped in `FuncDef`/`Paren`) into its longest leading safe alias-write
/// prefix, non-empty tail, and static write/`del` targets (#8717).
fn split_safe_alias_write_prefix(
    expr: &Expr,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) -> Option<(Expr, Expr, SafeAliasWriteTargets)> {
    let (defs, inner) = peel_and_expand(expr);
    let mut stages = Vec::new();
    flatten_plain_pipe(&inner, &mut stages);
    if stages.len() < 2 {
        return None;
    }
    for split in (0..stages.len() - 1).rev() {
        let prefix = wrap_func_defs(&defs, pipe_of(&stages[..=split]));
        if let Some(targets) = safe_alias_write_targets(&prefix, groups) {
            let tail = wrap_func_defs(&defs, pipe_of(&stages[split + 1..]));
            if !tail_reads_stream_context(&tail) {
                return Some((prefix, tail, targets));
            }
        }
    }
    None
}

/// Whether any branch of `raw_branches` (wrapped with `defs`) is a safe alias write or starts with
/// one.
fn any_safe_comma_write(
    raw_branches: &[&Expr],
    defs: &[PeeledDef<'_>],
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) -> bool {
    raw_branches.iter().any(|b| {
        let wrapped = wrap_func_defs(defs, (*b).clone());
        safe_alias_write_targets(&wrapped, groups).is_some()
            || split_safe_alias_write_prefix(&wrapped, groups).is_some()
    })
}

/// Whether `expr` has a shape handled by [`evaluate_alias_write_remainder`] (or
/// [`split_trailing_static_nav`]), checked statically before evaluating an `as` source or
/// construction (#8717).
pub(super) fn has_alias_write_remainder_shape(
    expr: &Expr,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) -> bool {
    if count_meta_assigns(expr) > 0 || !holds_write(expr) {
        return false;
    }
    if split_trailing_static_nav(expr).is_some() {
        return true;
    }
    let (defs, inner) = peel_and_expand(expr);
    if let Expr::As { body, .. } = &*inner {
        return has_alias_write_remainder_shape(&wrap_func_defs(&defs, (**body).clone()), groups);
    }
    if let Expr::YqAsWithOuter(b) = &*inner {
        return has_alias_write_remainder_shape(&wrap_func_defs(&defs, b.body.clone()), groups);
    }
    if let Some(raw_branches) = top_level_comma_branches(&inner) {
        return any_safe_comma_write(&raw_branches, &defs, groups);
    }
    if let Expr::Array(body) = &*inner {
        let wrapped = wrap_func_defs(&defs, (**body).clone());
        return safe_alias_write_targets(&wrapped, groups).is_some()
            || has_alias_write_remainder_shape(&wrapped, groups)
            || writes_moved_before_navigation(&wrapped, true, &|_| true).is_some();
    }
    if let Expr::Object(entries) = &*inner {
        return entries
            .iter()
            .all(|e| matches!(e.key, ObjectKey::Literal(_)))
            && entries.iter().any(|e| {
                let wrapped = wrap_func_defs(&defs, e.value.clone());
                safe_alias_write_targets(&wrapped, groups).is_some()
                    || has_alias_write_remainder_shape(&wrapped, groups)
            });
    }
    let mut stages = Vec::new();
    flatten_plain_pipe(&inner, &mut stages);
    stages.len() >= 2
        && (top_level_comma_branches(stages[0])
            .is_some_and(|branches| any_safe_comma_write(&branches, &defs, groups))
            || (0..stages.len() - 1).rev().any(|split| {
                let p = wrap_func_defs(&defs, pipe_of(&stages[..=split]));
                let r = &stages[split + 1..];
                safe_alias_write_targets(&p, groups).is_some()
                    || (is_alias_sensitive_assign(&p)
                        && r.iter().any(|s| expr_has_descent(s))
                        && !r.iter().any(|s| tail_reads_stream_context(s)))
            }))
}

/// Serialize a written `(value, comments)` pair into sound YAML text for re-indexing into a live
/// [`YamlCursor`], preserving anchors, aliases, merge keys, tags, styles and comments (#8717).
fn serialize_for_reindex(value: &OwnedValue, comments: &CommentTree) -> String {
    let mut value = value.clone();
    let mut comments = comments.clone();
    enforce_anchor_soundness_printed(&mut value, &mut comments, false, None);
    let config = OutputConfig {
        output_format: OutputFormat::Yaml,
        compact: false,
        raw_output: false,
        nul_output: false,
        join_output: false,
        ascii_output: false,
        sort_keys: false,
        no_doc: true,
        no_doc_flag: false,
        indent_str: "  ".to_string(),
        compact_seq_indent: false,
        use_color: false,
        json_sourced_floats: false,
        results_are_copies: false,
    };
    let root_indent = if matches!(value, OwnedValue::String(_)) {
        "  "
    } else {
        ""
    };
    let rendered = emit_yaml_value(&value, &comments, &config, root_indent, false);
    let is_collection = matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_));
    let anchor = comments.declared_anchor().filter(|_| is_collection);
    let tag = block_container_tag(&value, &comments);
    let body = match (anchor, tag.as_deref()) {
        (None, None) => rendered,
        (Some(anchor), None) if is_flow_safe(&value, &comments) => {
            format!("&{anchor} {rendered}")
        }
        _ => format!("{}\n{rendered}", block_header(anchor, tag.as_deref())),
    };
    let head = prepend_head_comment_lines(String::new(), comments.meta().head_comment(), "");
    let head_is_leading = comments.meta().head_is_header();
    let body = if head_is_leading || head.is_empty() {
        body
    } else {
        format!("{head}{body}")
    };
    let mut leading = comments.meta().preamble().unwrap_or_default().to_string();
    if head_is_leading {
        leading.push_str(&head);
    }
    let body = if is_collection && !is_flow_safe(&value, &comments) {
        append_own_comment_line(body, comments.own(), "")
    } else {
        with_trailing_comment(body, &trailing_comment_suffix(&comments, ""))
    };
    let trailing = append_foot_comment_lines(String::new(), comments.meta().foot_comment(), "").0;
    let mut out = String::with_capacity(leading.len() + body.len() + trailing.len() + 2);
    out.push_str(&leading);
    out.push_str(&body);
    if !trailing.is_empty() {
        // Detach a document foot comment from the last child key/item with a blank line so
        // `YamlIndex::build_yq` re-attaches it to the document root rather than the last child.
        if is_collection && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&trailing);
    }
    // As the printer does: a keep-chomped block scalar (`|+`) that ends the document ends in a
    // line break of its own, and the one after it is part of its value (#9102).
    if trailing.is_empty() || !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Which entry point [`eval_with_reindexed_doc`] calls on the freshly built cursor.
#[derive(Clone, Copy)]
pub(super) enum ReindexEval {
    Document(AliasEvalFlags),
    CoreInner,
}

/// Re-index `(value, tree)` into a live YAML cursor and evaluate `expr` against it, falling back
/// to owned evaluation if re-indexing declines (#8717).
pub(super) fn eval_with_reindexed_doc(
    value: &OwnedValue,
    tree: &CommentTree,
    expr: &Expr,
    sink: &mut ErrorSink,
    mode: ReindexEval,
) -> Result<Vec<ResultWithComments>> {
    // The re-indexed buffer is a synthetic 1-document YAML stream (`document_index == Some(0)`),
    // so pause `DOM_ORIGINS` for its duration so it cannot overwrite the caller document's
    // per-result origins (#9474).
    let _pause_origins = PauseDomOrigins::enter();
    let yaml = serialize_for_reindex(value, tree);
    let bytes = yaml.as_bytes();
    if let Ok(mut index) = YamlIndex::build_yq(bytes) {
        index.render_merges_through_aliases_only();
        index.mark_rewritten();
        let root = index.root(bytes);
        if let YamlValue::Sequence(docs) = root.value() {
            if let Some((doc_cursor, _)) = docs.uncons_cursor() {
                return match mode {
                    ReindexEval::Document(flags) => evaluate_yaml_cursor_in_document(
                        doc_cursor,
                        expr,
                        sink,
                        flags.need_comments,
                        flags.strip_style,
                        flags.sort_keys,
                    ),
                    ReindexEval::CoreInner => evaluate_yaml_cursor_core(
                        doc_cursor,
                        expr,
                        sink,
                        true,
                        false,
                        false,
                        CoreRoute::inner(None),
                    ),
                };
            }
        }
    }
    Ok(evaluate_input(value, expr, sink)?
        .into_iter()
        .map(|v| (v, CommentTree::empty()))
        .collect())
}

/// Run a shape-preserving write `write_expr` against either `state` (re-indexed) or `cursor`.
pub(super) fn eval_write_on_state<W: AsRef<[u64]> + Clone>(
    state: &Option<(OwnedValue, CommentTree)>,
    cursor: YamlCursor<'_, W>,
    write_expr: &Expr,
    sink: &mut ErrorSink,
) -> Result<Vec<ResultWithComments>> {
    if let Some((val, tree)) = state {
        eval_with_reindexed_doc(val, tree, write_expr, sink, ReindexEval::CoreInner)
    } else {
        evaluate_yaml_cursor_core(
            cursor,
            write_expr,
            sink,
            true,
            false,
            false,
            CoreRoute::inner(None),
        )
    }
}

/// Whether `node` carries a `<<` merge record naming more than one merge source (#9498).
fn is_multi_source_merge(node: &CommentTree) -> bool {
    node.meta().merge_record().is_some_and(|record| {
        record
            .slots
            .iter()
            .map(|slot| match slot {
                MergeSlotRecord::Merge(entry) => entry.anchors.len(),
                MergeSlotRecord::Local(_) => 0,
            })
            .sum::<usize>()
            > 1
    })
}

/// Whether walking `steps` passes through a mapping holding more than one `<<` source, whose
/// default-mode traversal reads the last source where the rendered owned value holds the first
/// (#9498).
#[inline(never)]
pub(super) fn nav_crosses_multi_merge(tree: &CommentTree, steps: &[TreeStep<'_>]) -> bool {
    let mut node = tree;
    for step in steps {
        if is_multi_source_merge(node) {
            return true;
        }
        node = match step {
            TreeStep::Key(k) => node.field(k),
            TreeStep::Index(i) => node.at_index(*i),
        };
    }
    false
}

/// Navigate a written `(value, tree)` by a static navigation expression (`static_nav_steps_in`),
/// finalizing the result for `flags` without a serialize-and-reindex round-trip (#8717).
fn eval_static_nav_on_written_doc(
    value: &OwnedValue,
    tree: &CommentTree,
    nav: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Option<Vec<ResultWithComments>>> {
    let Some(steps) = static_nav_steps_in(nav, Some(value)) else {
        return Ok(None);
    };
    if (!succinctly::yaml::merge_anchor_to_spec() && nav_crosses_multi_merge(tree, &steps))
        || (JSON_OUTPUT_MODE.with(core::cell::Cell::get)
            && succinctly::jq::yq_comment_tree_json_int_error(value, tree, 1).is_some())
    {
        return Ok(None);
    }
    let navigated = match descend_value_and_tree(value, tree, &steps) {
        Some((mut nv, mut sub)) => {
            if !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst) {
                unwrap_bare_scalar_tree(&nv, &mut sub, false);
            }
            finalize_written_doc(&mut nv, &mut sub, flags);
            vec![(nv, sub)]
        }
        None => evaluate_input(value, nav, sink)?
            .into_iter()
            .map(|nv| (nv, CommentTree::empty()))
            .collect(),
    };
    Ok(Some(navigated))
}

/// Evaluate `expr` against either `state` (static nav or re-indexed) or `cursor`.
pub(super) fn eval_expr_on_state<W: AsRef<[u64]> + Clone>(
    state: &Option<(OwnedValue, CommentTree)>,
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Vec<ResultWithComments>> {
    if let Some((val, tree)) = state {
        if let Some(res) = eval_static_nav_on_written_doc(val, tree, expr, sink, flags)? {
            return Ok(res);
        }
        eval_with_reindexed_doc(val, tree, expr, sink, ReindexEval::Document(flags))
    } else {
        evaluate_yaml_cursor_in_document(
            cursor,
            expr,
            sink,
            flags.need_comments,
            flags.strip_style,
            flags.sort_keys,
        )
    }
}

/// Evaluate `tail` over a written `(value, tree)` document. Pure static navigations descend
/// directly into `(value, tree)`; when `tail` begins with a static navigation followed by a
/// context-free write (`.x | .[1] = 7`, `.x | del(.[1])`), slice the navigated subtree first so
/// its own presentation and any nested aliases inside it survive while outer aliases do not leak
/// onto the write (#8717).
fn eval_tail_on_written_doc(
    value: OwnedValue,
    tree: CommentTree,
    tail: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Vec<ResultWithComments>> {
    if let Some(res) = eval_static_nav_on_written_doc(&value, &tree, tail, sink, flags)? {
        return Ok(res);
    }
    let mut tail_stages = Vec::new();
    flatten_plain_pipe(tail, &mut tail_stages);
    let lead = tail_stages
        .iter()
        .take_while(|stage| static_nav_steps(stage).is_some_and(|steps| !steps.is_empty()))
        .count();
    if lead > 0 && lead < tail_stages.len() {
        let (nav_stages, rest_stages) = tail_stages.split_at(lead);
        let rest = pipe_of(rest_stages);
        if holds_write(&rest) && !reads_node_context(&rest) {
            let nav_expr = pipe_of(nav_stages);
            if let Some(steps) = static_nav_steps_in(&nav_expr, Some(&value)) {
                if let Some((sub_val, sub_tree)) = descend_value_and_tree(&value, &tree, &steps) {
                    return eval_with_reindexed_doc(
                        &sub_val,
                        &sub_tree,
                        &rest,
                        sink,
                        ReindexEval::Document(flags),
                    );
                }
            }
        }
    }
    eval_with_reindexed_doc(&value, &tree, tail, sink, ReindexEval::Document(flags))
}

/// Run `tail` across every `(value, tree)` in `docs`, aborting with empty output on any new error.
pub(super) fn eval_tail_over_docs(
    docs: Vec<ResultWithComments>,
    tail: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
    reports_start: usize,
) -> Result<Vec<ResultWithComments>> {
    let mut out = Vec::new();
    for (val, tree) in docs {
        let res = eval_tail_on_written_doc(val, tree, tail, sink, flags)?;
        if sink.report_count() != reports_start {
            return Ok(Vec::new());
        }
        out.extend(res);
        if sink.halted().is_some() {
            break;
        }
    }
    Ok(out)
}

/// Finalize a document held by `CoreRoute::inner` for user-facing YAML/JSON output.
fn finalize_written_doc(value: &mut OwnedValue, tree: &mut CommentTree, flags: AliasEvalFlags) {
    if !flags.need_comments {
        *tree = CommentTree::empty();
        return;
    }
    defer_held_line_comments(value, tree, flags.strip_style);
    if flags.strip_style {
        *tree = strip_presentation_style(value, tree);
    }
    enforce_anchor_soundness_printed(value, tree, flags.sort_keys, None);
}

/// Evaluate a top-level comma on a document with aliases where at least one branch writes through
/// or to an alias-tracked position (`.y[0] = 9, .x`, `.x, .y[0] = 9`, `del(.y[0]), .x`,
/// `.y[0] = 9 | .x, .y`, #8717).
fn eval_alias_comma<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    branches: &[Expr],
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Option<Vec<ResultWithComments>>> {
    enum BranchKind {
        WholeWrite,
        PrefixWrite { prefix: Expr, tail: Expr },
        Other,
    }
    enum CommaSlot {
        Ready(Vec<ResultWithComments>),
        FinalRoot,
        FinalRead(Expr),
    }

    let mut kinds = Vec::with_capacity(branches.len());
    let mut raw_targets: Vec<SafeAliasWriteTargets> = Vec::with_capacity(branches.len());
    let mut any_write = false;
    for branch in branches {
        if let Some(targets) = safe_alias_write_targets(branch, groups) {
            any_write = true;
            raw_targets.push(targets);
            kinds.push(BranchKind::WholeWrite);
        } else if let Some((prefix, tail, targets)) = split_safe_alias_write_prefix(branch, groups)
        {
            any_write = true;
            raw_targets.push(targets);
            kinds.push(BranchKind::PrefixWrite { prefix, tail });
        } else {
            raw_targets.push(SafeAliasWriteTargets::empty());
            kinds.push(BranchKind::Other);
        }
    }
    if !any_write {
        return Ok(None);
    }
    let (merged, _) = succinctly::yaml::collect_merge_info(cursor);
    let branch_targets: Vec<SafeAliasWriteTargets> = raw_targets
        .into_iter()
        .map(|t| t.redirect(groups, &merged))
        .collect();

    let can_defer_read = |idx: usize, read_expr: &Expr| -> bool {
        let later_writes = kinds[idx + 1..]
            .iter()
            .any(|k| !matches!(k, BranchKind::Other));
        if !later_writes {
            return false;
        }
        if matches!(strip_parens(read_expr), Expr::Identity) {
            return true;
        }
        let Some(steps) = static_nav_steps(read_expr) else {
            return false;
        };
        let read_owned = steps_to_owned_path(&steps);
        let read_render = redirect_path_through_aliases(&read_owned, groups, &merged, true, true);
        let read_write = redirect_path_through_aliases(&read_owned, groups, &merged, true, false);
        let invalidated = |rp: &[OwnedValue]| {
            branch_targets[idx + 1..].iter().any(|t| {
                t.dels.iter().any(|del| path_invalidated_by_del(rp, del))
                    || t.writes
                        .iter()
                        .any(|w| w.len() < rp.len() && path_starts_with(rp, w))
            })
        };
        !invalidated(&read_render) && (read_write == read_render || !invalidated(&read_write))
    };

    let mut state: Option<(OwnedValue, CommentTree)> = None;
    let mut slots: Vec<CommaSlot> = Vec::with_capacity(branches.len());
    let reports_start = sink.report_count();
    for (idx, (branch, kind)) in branches.iter().zip(&kinds).enumerate() {
        match kind {
            BranchKind::WholeWrite => {
                let mut docs = eval_write_on_state(&state, cursor, branch, sink)?;
                if sink.report_count() != reports_start {
                    return Ok(Some(Vec::new()));
                }
                if docs.len() == 1 {
                    state = Some(docs.remove(0));
                    slots.push(CommaSlot::FinalRoot);
                } else {
                    for (val, tree) in &mut docs {
                        finalize_written_doc(val, tree, flags);
                    }
                    slots.push(CommaSlot::Ready(docs));
                }
            }
            BranchKind::PrefixWrite { prefix, tail } => {
                let mut docs = eval_write_on_state(&state, cursor, prefix, sink)?;
                if sink.report_count() != reports_start {
                    return Ok(Some(Vec::new()));
                }
                let slot = if docs.len() == 1 && can_defer_read(idx, tail) {
                    state = Some(docs.remove(0));
                    CommaSlot::FinalRead(tail.clone())
                } else {
                    if docs.len() == 1 {
                        state = Some(docs[0].clone());
                    }
                    let res = eval_tail_over_docs(docs, tail, sink, flags, reports_start)?;
                    if sink.report_count() != reports_start {
                        return Ok(Some(Vec::new()));
                    }
                    CommaSlot::Ready(res)
                };
                slots.push(slot);
            }
            BranchKind::Other => {
                if can_defer_read(idx, branch) {
                    slots.push(CommaSlot::FinalRead(branch.clone()));
                } else {
                    let res = eval_expr_on_state(&state, cursor, branch, sink, flags)?;
                    if sink.report_count() != reports_start {
                        return Ok(Some(Vec::new()));
                    }
                    slots.push(CommaSlot::Ready(res));
                }
            }
        }
        if sink.halted().is_some() {
            break;
        }
    }

    let mut out = Vec::new();
    for slot in slots {
        match slot {
            CommaSlot::Ready(res) => out.extend(res),
            CommaSlot::FinalRoot => {
                if let Some((mut val, mut tree)) = state.clone() {
                    finalize_written_doc(&mut val, &mut tree, flags);
                    out.push((val, tree));
                }
            }
            CommaSlot::FinalRead(read_expr) => {
                let res = eval_expr_on_state(&state, cursor, &read_expr, sink, flags)?;
                if sink.report_count() != reports_start {
                    return Ok(Some(Vec::new()));
                }
                out.extend(res);
            }
        }
    }
    Ok(Some(out))
}

/// Merge or overwrite `incoming` into `existing` at a repeated key of a constructed object,
/// matching yq's `COLLECT_OBJECT` (`*`): mappings merge recursively, arrays preserve a replaced
/// flow style while taking the incoming elements/anchor, and any other pair overwrites in place.
fn merge_constructed_object_entry(
    existing: &mut OwnedValue,
    existing_tree: &mut CommentTree,
    incoming: OwnedValue,
    incoming_tree: CommentTree,
    need_comments: bool,
) {
    match (existing, incoming) {
        (OwnedValue::Object(dst), OwnedValue::Object(src)) => {
            let mut merged_fields = need_comments.then(|| {
                match std::mem::replace(existing_tree, CommentTree::empty()) {
                    CommentTree::Object(meta, fields, _) => (
                        if incoming_tree.declared_anchor().is_some() {
                            incoming_tree.meta().clone()
                        } else {
                            meta.without_declared_anchor()
                        },
                        *fields,
                    ),
                    _ => (incoming_tree.meta().clone(), IndexMap::new()),
                }
            });
            for (k, v) in src {
                let v_tree = incoming_tree.field(&k).clone();
                if let Some(slot) = dst.get_mut(k.as_str()) {
                    let mut sub_tree = merged_fields
                        .as_ref()
                        .and_then(|(_, fields)| fields.get(&k))
                        .cloned()
                        .unwrap_or_else(CommentTree::empty);
                    merge_constructed_object_entry(slot, &mut sub_tree, v, v_tree, need_comments);
                    if let Some((_, fields)) = &mut merged_fields {
                        fields.insert(k, sub_tree);
                    }
                } else {
                    if let Some((_, fields)) = &mut merged_fields {
                        fields.insert(k.clone(), v_tree);
                    }
                    dst.insert(k, v);
                }
            }
            if let Some((meta, fields)) = merged_fields {
                *existing_tree = CommentTree::object(meta, fields, IndexMap::new());
            }
        }
        (OwnedValue::Array(dst), OwnedValue::Array(src)) => {
            if need_comments {
                let meta = if incoming_tree.meta().style.is_empty()
                    && !existing_tree.meta().style.is_empty()
                {
                    let mut meta = existing_tree.meta().without_declared_anchor();
                    if let Some(anchor) = incoming_tree.declared_anchor() {
                        meta.anchor = Some(AnchorMark::Declares(anchor.to_string()));
                    }
                    meta
                } else {
                    incoming_tree.meta().clone()
                };
                let children = (0..src.len())
                    .map(|i| incoming_tree.at_index(i).clone())
                    .collect();
                *existing_tree = CommentTree::array(meta, children);
            }
            *dst = src;
        }
        (slot, val) => {
            *slot = val;
            if need_comments {
                *existing_tree = incoming_tree;
            }
        }
    }
}

/// Evaluate a literal-key object construction whose entries contain an alias write
/// (`{"v": (.y[0] = 9 | .x)}`, #8717), threading document mutations left to right.
fn eval_alias_object_construction<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    defs: &[PeeledDef<'_>],
    entries: &[jq::ObjectEntry],
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
    any_assign: bool,
) -> Result<Option<Vec<ResultWithComments>>> {
    let Some(literal_entries): Option<Vec<(&str, &Expr)>> = entries
        .iter()
        .map(|e| match &e.key {
            ObjectKey::Literal(k) => Some((k.as_str(), &e.value)),
            _ => None,
        })
        .collect()
    else {
        return Ok(None);
    };
    if !literal_entries.iter().any(|&(_, value)| {
        let wrapped = wrap_func_defs(defs, value.clone());
        safe_alias_write_targets(&wrapped, groups).is_some()
            || has_alias_write_remainder_shape(&wrapped, groups)
            || (any_assign && is_alias_sensitive_assign(&wrapped))
    }) {
        return Ok(None);
    }
    let entry_flags = AliasEvalFlags {
        need_comments: flags.need_comments,
        strip_style: false,
        sort_keys: false,
    };
    let mut pairs: Vec<(&str, Vec<ResultWithComments>)> = Vec::with_capacity(literal_entries.len());
    let mut state: Option<(OwnedValue, CommentTree)> = None;
    let reports_start = sink.report_count();
    for (key, value) in literal_entries {
        let wrapped = wrap_func_defs(defs, value.clone());
        let res = if safe_alias_write_targets(&wrapped, groups).is_some()
            || (any_assign && is_alias_sensitive_assign(&wrapped))
        {
            let mut docs = eval_write_on_state(&state, cursor, &wrapped, sink)?;
            if docs.len() == 1 && sink.report_count() == reports_start {
                let (val, tree) = docs.remove(0);
                state = Some((val.clone(), tree.clone()));
                vec![(val, tree)]
            } else {
                docs
            }
        } else if let Some((prefix, tail, _)) = split_safe_alias_write_prefix(&wrapped, groups) {
            let docs = eval_write_on_state(&state, cursor, &prefix, sink)?;
            if sink.report_count() != reports_start {
                return Ok(Some(Vec::new()));
            }
            if docs.len() == 1 {
                state = Some(docs[0].clone());
            }
            eval_tail_over_docs(docs, &tail, sink, entry_flags, reports_start)?
        } else {
            eval_expr_on_state(&state, cursor, &wrapped, sink, entry_flags)?
        };
        if sink.report_count() != reports_start || sink.halted().is_some() {
            return Ok(Some(Vec::new()));
        }
        if res.is_empty() {
            pairs.clear();
            continue;
        }
        pairs.push((key, res));
    }
    if pairs.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let mut rows: Vec<Vec<(&str, ResultWithComments)>> = vec![Vec::with_capacity(pairs.len())];
    for (key, vals) in pairs {
        let mut next = Vec::new();
        for row in &rows {
            for val in &vals {
                let mut copy = row.clone();
                copy.push((key, val.clone()));
                next.push(copy);
            }
        }
        rows = next;
    }
    let out = rows
        .into_iter()
        .map(|row| {
            let mut fields: IndexMap<String, OwnedValue> = IndexMap::with_capacity(row.len());
            let mut trees: IndexMap<String, CommentTree> = IndexMap::new();
            for (key, (val, tree)) in row {
                if let Some(existing) = fields.get_mut(key) {
                    let mut existing_tree =
                        trees.get(key).cloned().unwrap_or_else(CommentTree::empty);
                    merge_constructed_object_entry(
                        existing,
                        &mut existing_tree,
                        val,
                        tree,
                        flags.need_comments,
                    );
                    if flags.need_comments {
                        trees.insert(key.to_string(), existing_tree);
                    }
                } else {
                    fields.insert(key.to_string(), val);
                    if flags.need_comments {
                        trees.insert(key.to_string(), tree);
                    }
                }
            }
            let mut value = OwnedValue::Object(fields.into());
            let mut tree = if flags.need_comments {
                CommentTree::object(NodeMeta::empty(), trees, IndexMap::new())
            } else {
                CommentTree::empty()
            };
            finalize_written_doc(&mut value, &mut tree, flags);
            (value, tree)
        })
        .collect();
    Ok(Some(out))
}

/// The value and tree of the node `path` names in a written document. `None` where `path` is not
/// static, names nothing, or goes through an alias, whose anchor's node it then reaches.
fn written_node<'v>(
    path: &Expr,
    value: &'v OwnedValue,
    tree: &'v CommentTree,
) -> Option<(&'v OwnedValue, &'v CommentTree)> {
    if matches!(strip_parens(path), Expr::Identity) {
        return Some((value, tree));
    }
    let steps = static_nav_steps_in(path, Some(value))?;
    let node = owned_value_at(value, &meta_path_of(&steps))?;
    let mut at = tree;
    for step in &steps {
        if at.alias_name().is_some() {
            return None;
        }
        at = match step {
            TreeStep::Key(key) => at.field(key),
            TreeStep::Index(slot) => at.at_index(*slot),
        };
    }
    Some((node, at))
}

/// Whether merging `rhs` into the node of `tree` may replace an alias still marked there. `deep` is
/// whether nested mappings merge too (`*=`), rather than replace the member (`+=`).
fn merge_may_replace_alias(rhs: &Expr, tree: &CommentTree, deep: bool) -> bool {
    match strip_parens(rhs) {
        // `+=` appends to a sequence and leaves its items as they are.
        Expr::Array(_) if !deep => false,
        Expr::Object(entries) => entries.iter().any(|entry| {
            let ObjectKey::Literal(key) = &entry.key else {
                return holds_alias_mark(tree);
            };
            let member = tree.field(key);
            if deep && member.alias_name().is_none() {
                merge_may_replace_alias(&entry.value, member, true)
            } else {
                holds_alias_mark(member)
            }
        }),
        _ => holds_alias_mark(tree),
    }
}

/// Whether `write` may have put a new node where `tree`, the document it left, still marks an alias
/// (#10005).
///
/// A write below its target's own node (`. *= {"b": 1}`) keeps the `*x` of a member whose new value
/// equals the anchor's. yq has a plain node there, so nothing may refuse it as an alias. Any mark at
/// or below a target counts, unless the write is sure to have left it alone.
fn may_mark_replaced_alias(write: &Expr, value: &OwnedValue, tree: &CommentTree) -> bool {
    let holds_at = |path: &Expr| {
        holds_alias_mark(written_node(path, value, tree).map_or(tree, |(_, node)| node))
    };
    match strip_parens(write) {
        Expr::Pipe(stages) => stages
            .iter()
            .any(|stage| may_mark_replaced_alias(stage, value, tree)),
        Expr::Identity | Expr::Builtin(Builtin::Del(_) | Builtin::Select(_)) => false,
        // A scalar written at one node takes its mark away and has nothing below it.
        Expr::Assign { path, value: rhs }
            if matches!(strip_parens(rhs), Expr::Literal(_))
                && static_nav_steps_in(path, Some(value)).is_some() =>
        {
            false
        }
        // A copied alias (`.d = .b`) is one in yq too.
        Expr::Assign { path, value: rhs } => {
            written_node(rhs, value, tree).is_none_or(|(_, from)| from.alias_name().is_none())
                && holds_at(path)
        }
        Expr::Update { path, filter } if is_alias_sensitive_assign(filter) => {
            written_node(path, value, tree).map_or_else(
                || holds_alias_mark(tree),
                |(value, node)| may_mark_replaced_alias(filter, value, node),
            )
        }
        // `n` never replaces a node that is there.
        Expr::CompoundAssign {
            op: AssignOp::Mul(flags),
            ..
        } if flags.only_new => false,
        Expr::CompoundAssign {
            op: op @ (AssignOp::Add | AssignOp::Mul(_)),
            path,
            value: rhs,
        } => written_node(path, value, tree).map_or_else(
            || holds_alias_mark(tree),
            |(_, node)| merge_may_replace_alias(rhs, node, matches!(op, AssignOp::Mul(_))),
        ),
        Expr::Update { path, .. } | Expr::CompoundAssign { path, .. } => holds_at(path),
        _ => holds_alias_mark(tree),
    }
}

/// Handle the remaining `#8717` shapes where a write through an alias is followed by, wrapped in,
/// or joined beside another stage of the same program:
/// - `as` and `def` wrappers (`. as $r | .y[0] = 9 | .x`, `def f: .y[0] = 9; f | .x`),
/// - commas (`.y[0] = 9, .x`, `.x, .y[0] = 9`, `del(.y[0]), .x`, `.y[0] = 9 | .x, .y`),
/// - constructions (`[.y[0] = 9, .x]`, `[.y[0] = 9 | .x]`, `{"v": (.y[0] = 9 | .x)}`),
/// - a write after a read (`.y[0] = 9 | .x | .[1] = 7`, `del(.y[0]) | .x | .[0] = 7`),
/// - recursive descents after a write (`.y[0] = 9 | ..`, `.y[0] = 9 | [.. | path]`,
///   `.y[0] = 9 | [.. | select(tag == "!!int")]`), plus `del(.y[0]) | [...]` and `sort_keys`.
///
/// Returns `Ok(None)` when `expr` is outside these shapes (including metadata writes and tails
/// reading stream/source-position metadata), leaving evaluation to `evaluate_yaml_cursor_core`.
pub(super) fn evaluate_alias_write_remainder<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    sink: &mut ErrorSink,
    flags: AliasEvalFlags,
) -> Result<Option<Vec<ResultWithComments>>> {
    if count_meta_assigns(expr) > 0
        || !holds_write(expr)
        || split_comment_encoder(expr).is_some_and(|(inner, _)| is_alias_sensitive_assign(&inner))
    {
        return Ok(None);
    }
    let (defs, inner) = peel_and_expand(expr);
    let has_aliases = cursor.index().has_aliases();
    let groups = if has_aliases {
        collect_alias_groups(cursor)
    } else {
        Vec::new()
    };
    let alias_inner = has_aliases.then_some(&*inner);

    // 1. `EXPR as $var | BODY`: evaluate `EXPR` against the pre-write document, substitute `$var`
    //    into `BODY` (before re-wrapping outer `def`s so `$var` cannot leak into outer definitions),
    //    and re-enter the document route so `BODY` gets the full alias-write handling.
    if let Some((source, var, body, outer)) = match alias_inner {
        Some(Expr::As {
            expr: source,
            var,
            body,
        }) => Some((source.as_ref(), var.as_str(), body.as_ref(), None)),
        Some(Expr::YqAsWithOuter(b)) => Some((&b.expr, b.var.as_str(), &b.body, Some(&b.outer))),
        _ => None,
    } {
        let wrapped_body = wrap_func_defs(&defs, body.clone());
        let uses_var = jq::walk::any_subexpr(body, &mut |e| matches!(e, Expr::Var(v) if v == var));
        // #8266, #8262: `omit`/`pick` keys inspect bound variables' document node / alias origins
        // (`BindOrigin`), which eager owned-value substitution here would erase.
        if uses_var
            && jq::walk::contains_builtin(body, |b| {
                matches!(b, Builtin::Omit(_) | Builtin::Pick(_))
            })
        {
            return Ok(None);
        }
        let var_in_path_arg = uses_var
            && !holds_write(source)
            && jq::walk::any_subexpr(body, &mut |e| {
                matches!(
                    e,
                    Expr::Builtin(Builtin::SetPath(p, _) | Builtin::DelPaths(p))
                        if jq::walk::any_subexpr(p, &mut |pe| matches!(pe, Expr::Var(v) if v == var))
                )
            });
        // #9445: keep `alias_identity` active when binding an alias or alias-bearing node.
        if uses_var && !var_in_path_arg && answers_hold_an_alias(source, cursor, true) {
            return Ok(None);
        }
        if !has_alias_write_remainder_shape(&wrapped_body, &groups) && !var_in_path_arg {
            return Ok(None);
        }
        let probed_source = if holds_write(source) {
            source.clone()
        } else {
            const PROBE_VAR: &str = "\u{1}alias-as-probe";
            Expr::As {
                expr: Box::new(source.clone()),
                var: PROBE_VAR.to_string(),
                body: Box::new(Expr::Var(PROBE_VAR.to_string())),
            }
        };
        let wrapped_source = wrap_func_defs(&defs, probed_source);
        let reports_start = sink.report_count();
        let bound_vals =
            evaluate_yaml_cursor_in_document(cursor, &wrapped_source, sink, false, false, false)?;
        if sink.report_count() != reports_start || sink.halted().is_some() {
            return Ok(Some(Vec::new()));
        }
        let mut out = Vec::new();
        if bound_vals.is_empty() {
            let sub_body = match outer {
                Some(outer_expr) => jq::substitute_var_expr_yq(body, var, outer_expr),
                None => body.clone(),
            };
            let iter_body = wrap_func_defs(&defs, sub_body);
            let res = evaluate_yaml_cursor_in_document(
                cursor,
                &iter_body,
                sink,
                flags.need_comments,
                flags.strip_style,
                flags.sort_keys,
            )?;
            if sink.report_count() != reports_start {
                return Ok(Some(Vec::new()));
            }
            out.extend(res);
            return Ok(Some(out));
        }
        for (val, _) in bound_vals {
            let sub_body = if uses_var {
                jq::substitute_vars_yq(body, [(var, &val)])
            } else {
                body.clone()
            };
            let iter_body = wrap_func_defs(&defs, sub_body);
            let res = evaluate_yaml_cursor_in_document(
                cursor,
                &iter_body,
                sink,
                flags.need_comments,
                flags.strip_style,
                flags.sort_keys,
            )?;
            if sink.report_count() != reports_start {
                return Ok(Some(Vec::new()));
            }
            out.extend(res);
            if sink.halted().is_some() {
                break;
            }
        }
        return Ok(Some(out));
    }

    // 2. Top-level comma (`.y[0] = 9, .x`, `.x, .y[0] = 9`, `del(.y[0]), .x`, ...).
    if let Some(raw_branches) = alias_inner.and_then(top_level_comma_branches) {
        let branches: Vec<Expr> = raw_branches
            .into_iter()
            .map(|b| {
                let moved =
                    writes_moved_before_navigation(b, true, &|nav| reaches_containers(nav, cursor));
                wrap_func_defs(&defs, moved.unwrap_or_else(|| b.clone()))
            })
            .collect();
        return eval_alias_comma(cursor, &branches, &groups, sink, flags);
    }

    // 3. Array construction (`[.y[0] = 9, .x]`, `[.y[0] = 9 | .x]`, `[.a.p = 2 | .b]`).
    if let Some(Expr::Array(body)) = alias_inner {
        let wrapped = wrap_func_defs(&defs, (**body).clone());
        if safe_alias_write_targets(&wrapped, &groups).is_some()
            || has_alias_write_remainder_shape(&wrapped, &groups)
            || writes_moved_before_navigation(&wrapped, true, &|_| true).is_some()
        {
            let reports_start = sink.report_count();
            let items =
                evaluate_yaml_cursor_in_document(cursor, &wrapped, sink, false, false, false)?;
            if sink.report_count() != reports_start || sink.halted().is_some() {
                return Ok(Some(Vec::new()));
            }
            let array = OwnedValue::Array(items.into_iter().map(|(v, _)| v).collect());
            return Ok(Some(vec![(array, CommentTree::empty())]));
        }
        return Ok(None);
    }

    // 4. Literal-key object construction (`{"v": (.y[0] = 9 | .x)}`).
    if let Some(Expr::Object(entries)) = alias_inner {
        let mut entries = entries.clone();
        for entry in &mut entries {
            if let Some(moved) = writes_moved_before_navigation(&entry.value, true, &|nav| {
                reaches_containers(nav, cursor)
            }) {
                entry.value = moved;
            }
        }
        return eval_alias_object_construction(
            cursor, &defs, &entries, &groups, sink, flags, false,
        );
    }

    // 5. Pipe with a comma head (`(.y[0] = 9, .x) | length`) or a safe write prefix followed by
    //    any tail (`.y[0] = 9 | .x | .[1] = 7`, `.y[0] = 9 | ..`, `.y[0] = 9 | [.. | path]`,
    //    `def f: .y[0] = 9; f | .x`, `del(.y[0]) | [.x]`, `.a.p = 2 | sort_keys(.) | [.b]`).
    let mut stages = Vec::new();
    flatten_plain_pipe(&inner, &mut stages);
    if stages.len() < 2 {
        return Ok(None);
    }
    if let Some(raw_branches) = top_level_comma_branches(stages[0]).filter(|_| has_aliases) {
        let branches: Vec<Expr> = raw_branches
            .into_iter()
            .map(|b| {
                let moved =
                    writes_moved_before_navigation(b, true, &|nav| reaches_containers(nav, cursor));
                wrap_func_defs(&defs, moved.unwrap_or_else(|| b.clone()))
            })
            .collect();
        let reports_start = sink.report_count();
        if let Some(head_docs) =
            eval_alias_comma(cursor, &branches, &groups, sink, AliasEvalFlags::INNER)?
        {
            if sink.report_count() != reports_start {
                return Ok(Some(Vec::new()));
            }
            let tail = wrap_func_defs(&defs, pipe_of(&stages[1..]));
            return eval_tail_over_docs(head_docs, &tail, sink, flags, reports_start).map(Some);
        }
    }
    if let Some(Expr::Object(es)) = has_aliases.then(|| strip_parens(stages[0])) {
        let tail = wrap_func_defs(&defs, pipe_of(&stages[1..]));
        if expr_has_descent(&tail) && !tail_reads_stream_context(&tail) {
            let (start, inner) = (sink.report_count(), AliasEvalFlags::INNER);
            if let Some(docs) =
                eval_alias_object_construction(cursor, &defs, es, &groups, sink, inner, true)?
            {
                return eval_tail_over_docs(docs, &tail, sink, flags, start).map(Some);
            }
        }
    }
    for split in (0..stages.len() - 1).rev() {
        if matches!(
            strip_parens(stages[split]),
            Expr::Identity | Expr::Builtin(Builtin::Select(_) | Builtin::Empty)
        ) {
            continue;
        }
        let prefix = wrap_func_defs(&defs, pipe_of(&stages[..=split]));
        if !is_alias_sensitive_assign(&prefix) {
            continue;
        }
        let tail = wrap_func_defs(&defs, pipe_of(&stages[split + 1..]));
        if tail_reads_stream_context(&tail)
            || condition_has_effect(&prefix)
            || has_merge_mul(&tail, succinctly::yaml::may_hold_merge_keys(cursor), true)
        {
            continue;
        }
        let reports_start = sink.report_count();
        let docs = evaluate_yaml_cursor_core(
            cursor,
            &prefix,
            sink,
            true,
            false,
            false,
            CoreRoute::inner(None),
        )?;
        if sink.report_count() != reports_start {
            return Ok(Some(Vec::new()));
        }
        if docs.is_empty() {
            return Ok(None);
        }
        let tail_slice = core::slice::from_ref(&tail);
        let tail_alias = (jq::alias_stage_may_refuse_after_write(&prefix, tail_slice)
            || jq::alias_stage_may_read_after_write(&prefix, tail_slice))
            && !docs
                .iter()
                .any(|(value, tree)| may_mark_replaced_alias(&prefix, value, tree));
        let _tail_alias = tail_alias.then(|| jq::enter_alias_refusal_scope(Some(&tail)));
        return eval_tail_over_docs(docs, &tail, sink, flags, reports_start).map(Some);
    }
    Ok(None)
}
