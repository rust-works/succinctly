//! Copying a source node's comment, style and tag to the place an assignment copies it to.

use super::*;

/// `path` with each slice component and the index after it folded into the index of the element
/// they name (#8515): `path(.a[1:] | .[0])` is jq's `["a", {"start": 1, "end": null}, 0]`, and yq's
/// slice is a sequence of the original element nodes, so the element read is the node `.a[1]`,
/// which [`static_read_of`] copies as it copies `.c = .a[1]`. A slice of a slice narrows the
/// window it reads from. `None` when the path holds no slice, and when a slice is not followed by
/// an index that lands inside it (an index past the slice reads no node; a slice at the end of the
/// path is a new sequence, not a node), a bound is not an integer, or the slice is not of a sequence.
///
/// `None` too for a slice of an alias, which `tree` marks: yq slices the alias node's own content,
/// which is empty, so the read names no node, where `root` has the alias expanded into its anchor's
/// sequence and would name one of the anchor's elements.
fn path_through_slices(
    path: &OwnedValue,
    root: &OwnedValue,
    tree: &CommentTree,
) -> Option<OwnedValue> {
    let OwnedValue::Array(steps) = path else {
        return None; // patchcov: coverage tolerate-line reason="unreachable: `path` is the raw output of `path(..)`, always an array (see `meta_path_from_value`)"
    };
    if !steps
        .iter()
        .any(|step| matches!(step, OwnedValue::Object(_)))
    {
        return None;
    }
    let int = |v: &OwnedValue| match v {
        OwnedValue::Int(i) | OwnedValue::NumberLiteral(NumberRepr::Int(i), _) => Some(*i),
        _ => None,
    };
    let mut out: Vec<OwnedValue> = Vec::with_capacity(steps.len());
    let mut window: Option<std::ops::Range<usize>> = None;
    for step in steps {
        if let OwnedValue::Object(bounds) = step {
            let within = match window.take() {
                Some(window) => window,
                None => {
                    let at = meta_path_from_value(
                        &OwnedValue::Array(out.iter().cloned().collect()),
                        root,
                    )?;
                    let OwnedValue::Array(items) = owned_value_at(root, &at)? else {
                        return None;
                    };
                    let steps: Vec<TreeStep<'_>> = at
                        .iter()
                        .map(|step| match step {
                            MetaPathStep::Key(key) => TreeStep::Key(key.as_str()),
                            MetaPathStep::Index(i) => TreeStep::Index(*i),
                        })
                        .collect();
                    if comment_tree_at_path(tree, &steps)
                        .is_none_or(|node| node.alias_name().is_some())
                    {
                        return None;
                    }
                    0..items.len()
                }
            };
            let bound = |name: &str| match bounds.get(name) {
                Some(
                    OwnedValue::Null
                    | OwnedValue::SpelledScalar(succinctly::jq::ScalarKind::Null, _),
                ) => Some(None),
                Some(v) => int(v).map(Some),
                None => None,
            };
            let range = jq::literal_slice_range(bound("start")?, bound("end")?, within.len());
            window = Some(within.start + range.start..within.start + range.end);
            continue;
        }
        match window.take() {
            None => out.push(step.clone()),
            Some(window) => {
                let k = int(step)?;
                let position = if k >= 0 {
                    usize::try_from(k).ok().filter(|&k| k < window.len())?
                } else {
                    window
                        .len()
                        .checked_sub(usize::try_from(k.unsigned_abs()).ok()?)?
                };
                out.push(OwnedValue::Int(
                    i64::try_from(window.start + position).ok()?,
                ));
            }
        }
    }
    window
        .is_none()
        .then(|| OwnedValue::Array(out.into_iter().collect()))
}

/// The static path to the one node `value_expr` evaluates to over `root`, or `None`. `tree`, when
/// given, is `root`'s comment tree for slice folding (still marking aliases `root` has expanded).
pub(super) fn static_read_path_of(
    value_expr: &Expr,
    root: &OwnedValue,
    tree: Option<&CommentTree>,
) -> Option<Vec<MetaPathStep>> {
    let asked = Expr::Builtin(Builtin::Path(Box::new(value_expr.clone())));
    let paths = evaluate_input_quiet(root, &asked)?;
    let [path] = paths.as_slice() else {
        return None;
    };
    let folded = tree.and_then(|tree| path_through_slices(path, root, tree));
    let steps = meta_path_from_value(folded.as_ref().unwrap_or(path), root)?;
    if steps.is_empty() {
        return None;
    }
    // The operand must give that node's own value, not a value computed beside it.
    let node = owned_value_at(root, &steps)?;
    let values = evaluate_input_quiet(root, value_expr)?;
    if values.as_slice() != std::slice::from_ref(node) {
        return None;
    }
    Some(steps)
}

/// The static navigation to the one node `value_expr` evaluates to over `root`, or `None`. `tree` is
/// `root`'s comment tree, which still marks the aliases `root` has expanded.
pub(super) fn static_read_of(
    value_expr: &Expr,
    root: &OwnedValue,
    tree: &CommentTree,
) -> Option<Expr> {
    let steps = static_read_path_of(value_expr, root, Some(tree))?;
    nav_expr_of(&steps)
}

/// One stage of a chain read by [`propagate_assign_copied_presentation`] and
/// [`propagate_assign_spellings`] (#5249).
pub(super) enum CopyStage<'e> {
    Assign(&'e Expr, &'e Expr),
    /// `+=` or `-=` — behaves as a copy only when the target was absent or `null` at this stage.
    AddSub(&'e AssignOp, &'e Expr, &'e Expr),
    /// `PATH |= FILTER` — never copies a source, but writes `PATH` while leaving other copies
    /// intact (#9215).
    Update(&'e Expr, &'e Expr),
    /// A static mapping-key deletion (`del(.d)`), which leaves every array index unchanged.
    Del(Vec<PathStep>),
}

/// Extract a root-level chain of `=`, `+=`/`-=`, `|=`, identity, and static mapping-key `del`
/// stages (#5249, #9215). `None` if any stage is outside that set.
pub(super) fn collect_copy_chain(expr: &Expr) -> Option<Vec<CopyStage<'_>>> {
    match expr {
        Expr::Assign { path, value } => {
            Some(vec![CopyStage::Assign(path.as_ref(), value.as_ref())])
        }
        Expr::CompoundAssign {
            op: op @ (AssignOp::Add | AssignOp::Sub),
            path,
            value,
        } => Some(vec![CopyStage::AddSub(op, path.as_ref(), value.as_ref())]),
        Expr::Update { path, filter } => {
            Some(vec![CopyStage::Update(path.as_ref(), filter.as_ref())])
        }
        Expr::Builtin(Builtin::Del(inner)) => {
            fn key_dels(expr: &Expr, out: &mut Vec<CopyStage<'_>>) -> bool {
                match expr {
                    Expr::Paren(e) | Expr::Optional(e) => key_dels(e, out),
                    Expr::Comma(bs) => !bs.is_empty() && bs.iter().all(|b| key_dels(b, out)),
                    _ => {
                        let mut steps = Vec::new();
                        let ok = static_path_steps(expr, &mut steps)
                            && matches!(steps.last(), Some(PathStep::Key(_)));
                        if ok {
                            out.push(CopyStage::Del(steps));
                        }
                        ok
                    }
                }
            }
            let mut out = Vec::new();
            key_dels(inner, &mut out).then_some(out)
        }
        Expr::Identity => Some(Vec::new()),
        Expr::Builtin(Builtin::SortKeys(Some(path))) if !holds_a_write(path) => Some(Vec::new()),
        Expr::Paren(inner) | Expr::Optional(inner) => collect_copy_chain(inner),
        Expr::Pipe(_) => {
            let mut stages = Vec::new();
            flatten_plain_pipe(expr, &mut stages);
            let mut out = Vec::new();
            let mut trailing_meta = false;
            for stage in stages {
                if matches!(
                    strip_parens(stage),
                    Expr::MetaAssign {
                        slot: MetaSlot::Style
                            | MetaSlot::LineComment
                            | MetaSlot::HeadComment
                            | MetaSlot::FootComment
                            | MetaSlot::Comments,
                        ..
                    }
                ) {
                    trailing_meta = true;
                    continue;
                }
                if trailing_meta && !matches!(strip_parens(stage), Expr::Identity) {
                    return None;
                }
                out.extend(collect_copy_chain(stage)?);
            }
            Some(out)
        }
        _ => None,
    }
}

/// Copy the source node's trailing comment and flow style through a plain assignment (or `+=`/`-=`
/// into an absent or `null` target) whose value is a static read of it (#5249, the comment and
/// flow-style rows of #2505): `.c = .b` on `b: [*x] # t` writes `c: [*x] # t`, because go-yaml's
/// `Set` copies the whole source node, so the comments and flow style under it ride along with the
/// value.
///
/// What yq copies is decided per slot, each captured against the pinned binary:
///
/// - **The trailing comment** is the source's whenever the source has one (`.c = .b` over
///   `c: 3 # cc` is `c: 2 # bc`) and the target's own otherwise (`b: 2` over `c: 3 # cc` is
///   `c: 2 # cc`).
/// - **Everything under the node** (an item's or a field's comment and style, a key's comment)
///   is the source's, because the target takes the source's content wholesale.
/// - **The node's own style** is flow when either node is flow, and otherwise the source's
///   unless the target already is a non-empty container of the same kind, which keeps the style
///   it had. So `b: [1]` over a block `c: [9]` is `c: [1]`, a block `b` over a non-empty flow
///   `c` stays flow, and a block `b` over an empty or scalar `c` is block.
///
/// A scalar's quoting and an explicit tag, and a container's tag, are copied by
/// [`copied_scalar_presentation`] and [`copied_container_tag`] (#5257).
///
/// A sequence item and a mapping value both take the head and foot lines of the value they copy
/// ([`copy_source`], #9041, #9045): on a sequence item into `head_comment`/`foot_comment`, and on
/// a mapping value into `value_head`/`value_foot` so the target key's own comments stay untouched.
/// Never copied: an anchor declaration, which the target never takes
/// ([`propagate_assign_alias_marks`] owns every alias mark, so the copy carries none).
///
/// The copy is made only when the finished value at the target equals the value at the source:
/// a source a later stage rewrites (`.c = .b | .b = 5`) has presentation that no longer
/// describes the target, and a shape-parallel clone of it would not line up with the value. The
/// same holds for a target a later stage edits (`.c = .b | .c[0].a = 2`), where yq still carries
/// the comment and style and this prints plain.
pub(super) fn propagate_assign_copied_presentation(
    expr: &Expr,
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) -> bool {
    if propagate_built_document(expr, value, pristine_value, pristine, tree) {
        return true;
    }
    propagate_arithmetic_write(expr, value, pristine_value, pristine, tree);
    if has_merge_write(expr) {
        propagate_merge_write_keys(expr, value, pristine_value, pristine, tree);
    }
    propagate_added_reads(expr, value, pristine_value, pristine, tree);
    // Every step below reads from and writes to the document root, as in
    // [`propagate_assign_spellings`].
    let Some(stages) = collect_copy_chain(expr) else {
        return false;
    };
    let mut copied_any = false;
    let stage_count = stages.len();
    let lone = stage_count == 1;
    let has_merge_stage = stages.iter().enumerate().any(|(i, s)| match s {
        CopyStage::Assign(path_expr, value_expr) => {
            is_assign_merge_rhs(value_expr)
                || copies_key_listing(path_expr, value_expr, &stages[i + 1..])
                || reshape_presentation::assign_entries_rhs_supported(value_expr)
                || RebuiltCopy::of(value_expr).is_some()
        }
        CopyStage::AddSub(AssignOp::Add, _, value_expr) => is_assign_merge_rhs(value_expr),
        _ => false,
    });
    let track_values = !lone
        && (has_merge_stage
            || stages.iter().enumerate().any(|(i, s)| match s {
                CopyStage::AddSub(..) | CopyStage::Del(_) => true,
                CopyStage::Assign(p, v) => {
                    i > 0
                        && (has_negative_index(p) || has_negative_index(v) || has_dynamic_target(p))
                }
                CopyStage::Update(..) => false,
            }));
    let doc_has_aliases = track_values && tree_has_anchor_or_alias(pristine);
    let mut aliased_copies: Vec<Vec<MetaPathStep>> = Vec::new();
    let mut cur_value: Option<OwnedValue> = track_values.then(|| pristine_value.clone());
    let mut cur_tree: Option<CommentTree> = (!lone && has_merge_stage).then(|| pristine.clone());
    for (stage, item) in stages.iter().enumerate() {
        propagate_renamed_entries(
            expr,
            &stages,
            stage,
            value,
            (pristine_value, pristine),
            tree,
        );
        let (compound_op, path_expr, value_expr) = match item {
            CopyStage::Assign(path_expr, value_expr) => (None, *path_expr, *value_expr),
            CopyStage::AddSub(op, path_expr, value_expr) => (Some(*op), *path_expr, *value_expr),
            CopyStage::Update(_, filter_expr) => {
                if !matches!(strip_parens(filter_expr), Expr::Identity) {
                    cur_value = None;
                    cur_tree = None;
                }
                continue;
            }
            CopyStage::Del(path) => {
                let prev_val = cur_tree.is_some().then(|| cur_value.clone()).flatten();
                if cur_value
                    .as_mut()
                    .is_some_and(|v| del_owned_at(v, path).is_none())
                {
                    cur_value = None;
                    cur_tree = None;
                } else if let (Some(prev_val), Some(next_val), Some(prev_tree)) =
                    (prev_val, cur_value.as_ref(), cur_tree.take())
                {
                    let del_target = WriteTarget {
                        path: path.clone(),
                        kind: WriteKind::Del,
                        fresh: false,
                        copies: false,
                        stage: 0,
                        array_shape: ArrayWriteShape::None,
                        literal_keys: None,
                        spelled_keys: Vec::new(),
                    };
                    cur_tree = Some(reconcile_presentation(
                        &prev_val,
                        &prev_tree,
                        next_val,
                        &[del_target],
                    ));
                }
                continue;
            }
        };
        let stage_val: Option<&OwnedValue> = if track_values {
            cur_value.as_ref()
        } else if stage == 0 {
            Some(pristine_value)
        } else {
            None
        };
        let stage_tree = Some(if stage == 0 {
            pristine
        } else {
            cur_tree.as_ref().unwrap_or(tree)
        });
        let resolved_targets = resolve_stage_targets(path_expr, stage_val, stage_tree, true);
        let resolved_value = stage_val.and_then(|v| resolve_static_steps(value_expr, v, true));
        let value_expr = resolved_value.as_ref().unwrap_or(value_expr);
        let raw_targets = match &resolved_targets {
            Some((paths, _)) => Some(
                paths
                    .iter()
                    .filter_map(|p| alias_marks::path_steps_to_tree_steps(p))
                    .collect(),
            ),
            None => (matches!(strip_parens(path_expr), Expr::Identity)
                && (compound_op.is_some()
                    || copied_reads(value_expr, lone, &[Vec::new()]).is_some()))
            .then(|| vec![Vec::new()]),
        };
        let Some(raw_targets) = raw_targets else {
            if track_values {
                cur_value = None;
                cur_tree = None;
            }
            continue;
        };
        let reads = match compound_op {
            None => copied_reads(value_expr, lone, &raw_targets),
            Some(_) => static_nav_steps(value_expr).map(|steps| vec![steps]),
        };
        let mut stage_traced: Option<OwnedValue> = None;
        let mut self_mutated = false;
        if let Some(reads) = reads.as_deref() {
            let safe_count = if raw_targets.len() > 1 {
                safe_target_prefix(&raw_targets, reads)
            } else {
                raw_targets.len()
            };
            self_mutated = safe_count < raw_targets.len();
            let active_targets = &raw_targets[..safe_count];
            // Each read in turn, skipping one the document lacks, as yq writes each result of the
            // right side over the last (`.c = (.a, .nope)` is `.a`'s node).
            // Read before any target is written, as `(.c, .d) = .c` must copy what `.c` held going
            // in. If the finished source no longer matches any target, because a later stage rewrote
            // or deleted it (`.c += .b | .b = 9`) or a target replaced the node it was in
            // (`.a = .a.x`, `. = .a`, #10081), stage 0 falls back to the pristine node it read. So
            // does a later stage whose target did that, where no stage before wrote what it read.
            let mut sources: Option<Vec<(CommentTree, &OwnedValue)>> = reads
                .iter()
                .filter_map(|steps| {
                    let read = owned_value_at(value, &meta_path_of(steps))?;
                    Some(
                        comment_tree_at_path_mut(tree, steps)
                            .map(|node| (copy_source(node, steps), read)),
                    )
                })
                .collect();
            let has_matching_target = |srcs: &[(CommentTree, &OwnedValue)]| {
                srcs.last().is_some_and(|(_, read)| {
                    active_targets
                        .iter()
                        .any(|steps| owned_value_at(value, &meta_path_of(steps)) == Some(*read))
                })
            };
            let replaces_source = || {
                raw_targets.iter().any(|target| {
                    reads
                        .iter()
                        .any(|read| read.len() > target.len() && read.starts_with(target))
                })
            };
            let reads_pristine = if stage == 0 {
                !lone || self_mutated || replaces_source()
            } else {
                replaces_source() && written_apart(&stages[..stage], reads)
            };
            if reads_pristine && !sources.as_deref().is_some_and(has_matching_target) {
                sources = reads
                    .iter()
                    .filter_map(|steps| {
                        let read = owned_value_at(pristine_value, &meta_path_of(steps))?;
                        Some(
                            comment_tree_at_path(pristine, steps)
                                .map(|node| (copy_source(node, steps), read)),
                        )
                    })
                    .collect();
            }
            if let Some(sources) = sources {
                if let Some(&(_, read)) = sources.last() {
                    // Only the targets that still hold what was read take a copy, so a stage that
                    // copies nothing clones nothing. For `+=`/`-=`, only targets that were absent
                    // or `null` before this stage ran copy the source.
                    // A node copied onto itself (`.d = .d`) is left as it was, the anchors below
                    // it included, which a copy of it would not carry (#8612).
                    let onto_itself = |steps: &[TreeStep<'_>]| matches!(reads, [only] if meta_path_of(only) == meta_path_of(steps));
                    let later_replaces = |steps: &[TreeStep<'_>]| {
                        let target = meta_path_of(steps);
                        stages[stage + 1..].iter().any(|later| {
                            let CopyStage::Update(upd_path, upd_filter) = later else {
                                return false;
                            };
                            if matches!(strip_parens(upd_filter), Expr::Identity) {
                                return false;
                            }
                            write_regions(upd_path, None).is_none_or(|regions| {
                                regions.iter().any(|(prefix, _)| {
                                    let prefix = meta_path_of(prefix);
                                    prefix.len() <= target.len()
                                        && same_node_or_under(&prefix, &target)
                                })
                            })
                        })
                    };
                    let targets: Vec<_> = active_targets
                        .iter()
                        .filter(|steps| !onto_itself(steps) && !later_replaces(steps))
                        .filter(|steps| {
                            if compound_op.is_some() {
                                stage_val.is_some_and(|v| {
                                    owned_value_at(v, &meta_path_of(steps))
                                        .is_none_or(OwnedValue::is_null)
                                })
                            } else {
                                true
                            }
                        })
                        .filter(|steps| owned_value_at(value, &meta_path_of(steps)) == Some(read))
                        .collect();
                    for path_steps in targets {
                        if let Some(target) = comment_tree_at_path_or_create_mut(tree, path_steps) {
                            // What the target was before the write decides it, not the tree, which
                            // the write has already grown to the new value's shape. If an earlier
                            // stage nulled a target before `+=`/`-=`, treat it as a fresh null
                            // rather than its pristine non-null node.
                            let pristine_old = comment_tree_at_path(pristine, path_steps)
                                .zip(owned_value_at(pristine_value, &meta_path_of(path_steps)));
                            let old = if stage > 0 && compound_op.is_some() {
                                let cur_held = stage_val
                                    .and_then(|v| owned_value_at(v, &meta_path_of(path_steps)));
                                pristine_old.filter(|(_, pv)| Some(*pv) == cur_held)
                            } else {
                                pristine_old
                            };
                            let mut copied: Option<(CommentTree, &OwnedValue)> = None;
                            for (source, read) in &sources {
                                let (meta, old) = match &copied {
                                    None => (target.meta().clone(), old),
                                    Some((node, held)) => {
                                        (node.meta().clone(), Some((node, *held)))
                                    }
                                };
                                copied = Some((copied_node(meta, source, read, old), *read));
                            }
                            if let Some((mut copy, _)) = copied {
                                // A copied node takes the source value's own head and foot
                                // comments, each only where the copy has one (#9041, #9045). On a
                                // sequence item they live in `head_comment`/`foot_comment`; on a
                                // mapping value `head_comment`/`foot_comment` belong to its key
                                // (which stay) and the value's own live in `value_head`/`value_foot`.
                                let last = |lines: fn(&NodeMeta) -> &[String]| {
                                    sources
                                        .iter()
                                        .rev()
                                        .map(|(source, _)| lines(source.meta()))
                                        .find(|lines| !lines.is_empty())
                                };
                                if matches!(path_steps.last(), Some(TreeStep::Index(_))) {
                                    let head = last(NodeMeta::head_comment)
                                        .unwrap_or_else(|| copy.meta().head_comment())
                                        .to_vec();
                                    let foot = last(NodeMeta::foot_comment)
                                        .unwrap_or_else(|| copy.meta().foot_comment())
                                        .to_vec();
                                    *copy.meta_mut() = copy.meta().with_head_foot(head, foot);
                                } else {
                                    let head = last(NodeMeta::head_comment);
                                    let foot = last(NodeMeta::foot_comment);
                                    if head.is_some() || foot.is_some() {
                                        let mut meta = copy.meta().clone();
                                        if let Some(head) = head {
                                            meta = meta.with_value_head(head.to_vec());
                                        }
                                        if let Some(foot) = foot {
                                            meta = meta.with_value_foot(foot.to_vec());
                                        }
                                        *copy.meta_mut() = meta;
                                    }
                                }
                                if let Some((source, _)) = sources.last() {
                                    let at = meta_path_of(path_steps);
                                    copy_merge_record(
                                        expr,
                                        &stages[stage + 1..],
                                        &at,
                                        source,
                                        &mut copy,
                                    );
                                }
                                *target = copy;
                                copied_any = true;
                            }
                        } // patchcov: coverage tolerate-line reason="unreachable: the value at the target exists (checked above), and the tree stops short of it only at a leaf, which the lookup grows (#5249)"
                    }
                    if compound_op.is_none() && stage + 1 < stage_count {
                        if let Some((source, _)) = sources.last() {
                            for steps in active_targets.iter().filter(|s| !onto_itself(s)) {
                                copied_any |= copy_merging_node_written_below(
                                    expr,
                                    &stages[stage + 1..],
                                    steps,
                                    (source, read),
                                    value,
                                    (pristine_value, pristine),
                                    tree,
                                );
                            }
                        }
                    }
                }
            }
        } else if compound_op.is_none_or(|op| matches!(op, AssignOp::Add))
            && is_assign_merge_rhs(value_expr)
        {
            // #7070: a plain assignment (or `+=` into an absent/null target) whose right side is a
            // `+` / `*` merge (`.c = .a + null`, `.c = (.a + "z")`, `.c = .m + .absent`,
            // `.c = .a * null`): trace the right side's presentation against the pre-stage document
            // and copy it onto each target that still holds the traced container value. Skip a
            // non-empty target that is also read as an operand of the `+` / `*` chain
            // (`.a = .a + "z"`, `.a = null + .a`, `.a = (.a + "z") + "w"`), so `copied_node` does
            // not strip anchors declared on its existing elements.
            let mut read_paths = Vec::new();
            collect_arith_read_paths(value_expr, stage_val, &mut read_paths);
            let eligible: Vec<_> = raw_targets
                .iter()
                .filter(|steps| {
                    if compound_op.is_some() {
                        return stage_val.is_some_and(|v| {
                            owned_value_at(v, &meta_path_of(steps)).is_none_or(OwnedValue::is_null)
                        });
                    }
                    let target_path = meta_path_of(steps);
                    if !read_paths.iter().any(|p| p == &target_path) {
                        return true;
                    }
                    // An empty container target (`a: []` with `.a = .b + .a` or `.a = .a * .b`)
                    // has no element anchors to lose, and `copied_node` keeps any anchor on the
                    // container itself.
                    match stage_val.and_then(|v| owned_value_at(v, &target_path)) {
                        Some(OwnedValue::Array(items)) => items.is_empty(),
                        Some(OwnedValue::Object(fields)) => fields.is_empty(),
                        // A scalar has no elements, and its own anchor stays (#9037).
                        Some(_) => !lone,
                        None => false,
                    }
                })
                .collect();
            let need_advance = cur_tree.is_some() && stage + 1 < stage_count;
            if !eligible.is_empty() || need_advance {
                let traced = if stage == 0 {
                    reshape_presentation::trace(
                        value_expr,
                        &(pristine_value.clone(), pristine.clone()),
                    )
                } else if let (Some(cv), Some(ct)) = (cur_value.as_ref(), cur_tree.as_ref()) {
                    reshape_presentation::trace(value_expr, &(cv.clone(), ct.clone()))
                } else {
                    None
                };
                if let Some((traced_val, traced_tree)) = traced {
                    if need_advance {
                        stage_traced = Some(traced_val.clone());
                    }
                    // A lone scalar write is `propagate_arithmetic_write`'s; in a chain it is
                    // copied here, against the document the stage found (#9037).
                    if !lone || matches!(traced_val, OwnedValue::Array(_) | OwnedValue::Object(_)) {
                        for path_steps in eligible {
                            if owned_value_at(value, &meta_path_of(path_steps)) != Some(&traced_val)
                            {
                                continue;
                            }
                            if let Some(target) =
                                comment_tree_at_path_or_create_mut(tree, path_steps)
                            {
                                let pristine_old = comment_tree_at_path(pristine, path_steps)
                                    .zip(owned_value_at(pristine_value, &meta_path_of(path_steps)));
                                let old = if stage > 0 && compound_op.is_some() {
                                    let cur_held = stage_val
                                        .and_then(|v| owned_value_at(v, &meta_path_of(path_steps)));
                                    pristine_old.filter(|(_, pv)| Some(*pv) == cur_held)
                                } else {
                                    pristine_old
                                };
                                *target = copied_node(
                                    target.meta().clone(),
                                    &traced_tree,
                                    &traced_val,
                                    old,
                                );
                                copy_merge_record(
                                    expr,
                                    &stages[stage + 1..],
                                    &meta_path_of(path_steps),
                                    &traced_tree,
                                    target,
                                );
                            } // patchcov: coverage tolerate-line reason="unreachable: the value at the target exists (checked above), and the tree stops short of it only at a leaf, which the lookup grows (#5249)"
                        }
                    }
                }
            }
        } else if compound_op.is_none()
            && (reshape_presentation::assign_entries_rhs_supported(value_expr)
                || copies_key_listing(path_expr, value_expr, &stages[stage + 1..]))
        {
            let base = if stage == 0 {
                Some((pristine_value, pristine))
            } else {
                cur_value.as_ref().zip(cur_tree.as_ref())
            };
            if let Some(base) = base {
                stage_traced = propagate_assign_entries_rhs(
                    value_expr,
                    &raw_targets,
                    value,
                    pristine_value,
                    pristine,
                    base,
                    tree,
                );
            }
        } else if let Some(mapped) = (stage == 0
            && compound_op.is_none_or(|op| matches!(op, AssignOp::Add)))
        .then(|| {
            map_as_construction(value_expr, pristine)
                .or_else(|| hoisted_as_construction(value_expr, pristine))
        })
        .flatten()
        .filter(holds_nested_construction)
        {
            let source = Some((pristine_value, pristine));
            let later = &stages[1..];
            copied_any |= if compound_op.is_some() {
                propagate_added_copies(&mapped, &raw_targets, value, stage_val, source, later, tree)
            } else {
                propagate_built_copies(&mapped, &raw_targets, value, source, later, None, tree)
            };
        } else if let Some(copy) = compound_op
            .is_none()
            .then(|| RebuiltCopy::of(value_expr))
            .flatten()
        {
            let base = if stage == 0 {
                Some((pristine_value, pristine))
            } else {
                cur_value.as_ref().zip(cur_tree.as_ref())
            };
            stage_traced = base.and_then(|base| {
                let before = (pristine_value, pristine);
                let later = &stages[stage + 1..];
                propagate_rebuilt_copy(&copy, &raw_targets, later, value, before, base, tree)
            });
        } else if (compound_op.is_none()
            && (holds_nested_construction(value_expr)
                || (stage == 0 && !lone && raw_targets.len() == 1 && lists_nodes(value_expr))))
            || (matches!(compound_op, Some(AssignOp::Add))
                && matches!(strip_parens(value_expr), Expr::Array(_) | Expr::Object(_)))
        {
            let source = (stage == 0).then_some((pristine_value, pristine));
            let later = &stages[stage + 1..];
            copied_any |= if compound_op.is_some() {
                propagate_added_copies(
                    value_expr,
                    &raw_targets,
                    value,
                    stage_val,
                    source,
                    later,
                    tree,
                )
            } else {
                propagate_built_copies(value_expr, &raw_targets, value, source, later, None, tree)
            };
        }
        if compound_op.is_none() {
            if let Some(built) =
                stage_val.and_then(|held| self_added_construction(path_expr, value_expr, held))
            {
                copied_any |= propagate_added_copies(
                    built,
                    &raw_targets,
                    value,
                    stage_val,
                    (stage == 0).then_some((pristine_value, pristine)),
                    &stages[stage + 1..],
                    tree,
                );
            }
        }
        if stage + 1 < stage_count {
            let track_alias = doc_has_aliases && cur_value.is_some();
            if self_mutated
                || (track_alias
                    && (writes_through_pristine_alias(pristine, &raw_targets)
                        || raw_targets.iter().any(|t| {
                            let tm = meta_path_of(t);
                            aliased_copies
                                .iter()
                                .any(|ac| tm.len() > ac.len() && tm.starts_with(ac))
                        })))
            {
                cur_value = None;
                cur_tree = None;
            } else if track_alias
                && reads.as_deref().is_some_and(|rs| {
                    rs.iter().any(|r| {
                        comment_tree_at_path(pristine, r).is_some_and(contains_alias_mark)
                            || aliased_copies
                                .iter()
                                .any(|ac| meta_paths_overlap(&meta_path_of(r), ac))
                    })
                })
            {
                aliased_copies.extend(raw_targets.iter().map(|t| meta_path_of(t)));
            }
            advance_stage_state(
                (compound_op, path_expr, value_expr),
                &raw_targets,
                stage_traced.as_ref(),
                &mut cur_value,
                &mut cur_tree,
            );
        }
    }
    copied_any
}

/// Whether `path = value` writes a `[NAV | .[] | key]` listing that no stage of `later` writes over
/// or deletes at or above `path` (#9967): yq writes what such a stage puts there without the keys'
/// quoting (`.k = [.m[] | key] | .k = ["y"]`).
#[cold]
#[inline(never)]
fn copies_key_listing(path: &Expr, value: &Expr, later: &[CopyStage<'_>]) -> bool {
    if reshape_presentation::key_array_nav_parts(value).is_none() {
        return false;
    }
    if later.is_empty() {
        return true;
    }
    let Some(targets) = write_regions(path, None) else {
        return false;
    };
    let replaces = |written: &[MetaPathStep]| {
        targets.iter().any(|(target, _)| {
            let target = meta_path_of(target);
            written.len() <= target.len() && same_node_or_under(written, &target)
        })
    };
    !later.iter().any(|stage| match stage {
        CopyStage::Update(_, filter) if matches!(strip_parens(filter), Expr::Identity) => false,
        CopyStage::Assign(path, _) | CopyStage::AddSub(_, path, _) | CopyStage::Update(path, _) => {
            write_regions(path, None).is_none_or(|regions| {
                regions
                    .iter()
                    .any(|(written, _)| replaces(&meta_path_of(written)))
            })
        }
        CopyStage::Del(steps) => {
            meta_path_of_path_steps(steps).is_none_or(|written| replaces(&written))
        }
    })
}

/// Whether `expr` builds a sequence that is not made of literals alone. In a chain with a stage that
/// is no append, [`propagate_appended_copy_presentation`] leaves one of plain reads (#9171).
fn lists_nodes(expr: &Expr) -> bool {
    matches!(strip_parens(expr), Expr::Array(_)) && !is_closed_literal(expr)
}

/// Whether `expr` builds a mapping, or a sequence that holds another construction, arithmetic or a
/// member that writes (#9171). A sequence of plain reads (`[.b, .c]`) in a lone assignment is
/// [`propagate_appended_copy_presentation`]'s.
fn holds_nested_construction(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Object(_) => true,
        Expr::Array(items) => comma_items(items).into_iter().any(|item| {
            matches!(
                strip_parens(item),
                Expr::Array(_) | Expr::Object(_) | Expr::Arithmetic { .. }
            ) || split_written_member(item).is_some()
        }),
        _ => false,
    }
}

/// Split a member that writes to the nodes it names (`.u[] | .age += 1 | del(.tags)`) into the
/// navigation to them and the writes (#9171).
fn split_written_member(member: &Expr) -> Option<(Vec<&Expr>, Vec<&Expr>)> {
    let mut stages = Vec::new();
    flatten_pipe_stages(member, &mut stages);
    let reads = stages
        .iter()
        .rposition(|stage| !writes_inside_node(stage))?;
    let writes = stages.split_off(reads + 1);
    (!writes.is_empty()).then_some((stages, writes))
}

/// Whether `stage` deletes static paths of its input, or writes a scalar literal or `. OP literal`
/// to them, and so gives that one node back. Not where a path has a key that is no string
/// (`.["1"] = 5`): the replay does not quote one it creates.
pub(super) fn writes_inside_node(stage: &Expr) -> bool {
    let inside = |path: &Expr| {
        static_nav_targets(path, false).is_some_and(|targets| {
            targets.iter().all(|steps| {
                !steps.is_empty()
                    && !steps.iter().any(
                        |step| matches!(step, TreeStep::Key(key) if key_reads_as_non_string(key)),
                    )
            })
        })
    };
    let literal = |e: &Expr| matches!(strip_parens(e), Expr::Literal(_));
    match stage {
        Expr::Builtin(Builtin::Del(path)) => inside(path),
        Expr::Assign { path, value } | Expr::CompoundAssign { path, value, .. } => {
            inside(path) && literal(value)
        }
        Expr::Update { path, filter } => {
            inside(path)
                && match strip_parens(filter) {
                    Expr::Arithmetic { left, right, .. } => {
                        matches!(strip_parens(left), Expr::Identity) && literal(right)
                    }
                    other => literal(other),
                }
        }
        _ => false,
    }
}

/// `(NODES |= WRITES | [NODES, .b])`, as `hoist_inner_writes` leaves `[(NODES | WRITES), .b]`, with
/// the writes back in the member (#9171). Every read of `NODES` takes them: each is the node written
/// to, as in yq. `None` for any other right side, and in a document with an anchor or alias, which
/// [`written_nodes`] declines.
#[cold]
#[inline(never)]
fn hoisted_as_construction(value: &Expr, tree: &CommentTree) -> Option<Expr> {
    fn put_back(expr: &Expr, nodes: &[&Expr], writes: &[&Expr]) -> Expr {
        match strip_parens(expr) {
            Expr::Array(items) => {
                let items = comma_items(items).into_iter();
                let items = items.map(|item| put_back(item, nodes, writes)).collect();
                Expr::array(Expr::comma(items))
            }
            Expr::Object(entries) => {
                let entries = entries.iter().map(|entry| jq::ObjectEntry {
                    key: entry.key.clone(),
                    value: put_back(&entry.value, nodes, writes),
                });
                Expr::object(entries.collect())
            }
            member => {
                let mut stages = Vec::new();
                flatten_pipe_stages(member, &mut stages);
                if stages != nodes {
                    return member.clone();
                }
                Expr::pipe(nodes.iter().chain(writes).copied().cloned().collect())
            }
        }
    }
    let mut stages = Vec::new();
    flatten_pipe_stages(value, &mut stages);
    let [Expr::Update { path, filter }, built] = stages.as_slice() else {
        return None;
    };
    let (mut nodes, mut writes) = (Vec::new(), Vec::new());
    flatten_pipe_stages(path, &mut nodes);
    flatten_pipe_stages(filter, &mut writes);
    let known = writes.iter().all(|write| writes_inside_node(write));
    (known && !tree_has_anchor_or_alias(tree)).then(|| put_back(built, &nodes, &writes))
}

/// Each node of `doc` that `member` writes to, by its path, and what the writes make of it
/// (#9171). yq's result is that node, so it keeps its comments, quoting and style. Every write runs
/// on its own node alone, never on the document, so the cost is that of the nodes. `None` for any
/// other member, and in a document with an anchor or alias, through which a write reaches others.
#[cold]
#[inline(never)]
fn written_nodes(
    member: &Expr,
    (doc, nodes): (&OwnedValue, &CommentTree),
) -> Option<Vec<(Vec<MetaPathStep>, ResultWithComments)>> {
    let (reads, writes) = split_written_member(member)?;
    if tree_has_anchor_or_alias(nodes) {
        return None;
    }
    let reads = Expr::pipe(reads.into_iter().cloned().collect());
    // `.u[0, 1]` names its items without the document.
    let sliced = jq::walk::any_subexpr(&reads, &mut |e| {
        matches!(e, Expr::Slice { .. } | Expr::SliceExpr { .. })
    });
    expand_iterated_targets(&reads, doc, Some(nodes), false)
        .or_else(|| (!sliced).then(|| static_del_paths(&reads)).flatten())?
        .iter()
        .map(|path| {
            let read = meta_path_of_path_steps(path).filter(|read| !read.is_empty())?;
            let steps = meta_path_to_tree_steps(&read);
            let held = owned_value_at(doc, &read)?.clone();
            let mut node = copy_source(tree_node_at(nodes, &steps), &steps);
            let bare = node.meta().with_value_head(Vec::new());
            *node.meta_mut() = bare.with_value_foot(Vec::new());
            let written = writes.iter().try_fold((held, node), |pair, write| {
                reshape_presentation::trace(write, &pair)
            })?;
            Some((read, written))
        })
        .collect()
}

/// What fills a slot of a construction.
enum SlotFill<'e> {
    /// The node at these steps.
    Read(Vec<TreeStep<'e>>),
    /// A scalar computed from nodes, and the node yq computes it on, or a node written to (#9171).
    Computed(OwnedValue, CommentTree),
    /// A literal or another construction, which takes nothing from any node (#9171).
    New,
}

/// A slot of a construction (#2651).
struct BuiltSlot<'e> {
    /// Its steps under the constructed value.
    at: Vec<TreeStep<'e>>,
    fill: SlotFill<'e>,
    /// The path of the node it is, where a member writes to that node ([`written_nodes`]).
    written: Option<Vec<MetaPathStep>>,
    /// It is not in the first entry of the mappings around it, up to the nearest sequence: yq
    /// writes a flow mapping there in block style.
    unflow: bool,
}

/// Collect the slots of the construction `expr` onto `out`. Answers how `expr` fills a slot of the
/// construction around it: `Some(true)` with one value, `Some(false)` with none (a read of a node
/// `doc` lacks), `None` when that is not known. A mapping that repeats a key or computes one has no
/// slots, since yq merges the entries that meet there. `pristine` says `from` is the document before
/// the write, which a member that writes is replayed on.
fn built_slots<'e>(
    expr: &'e Expr,
    from: (&OwnedValue, &CommentTree),
    pristine: bool,
    at: &mut Vec<TreeStep<'e>>,
    unflow: bool,
    out: &mut Vec<BuiltSlot<'e>>,
) -> Option<bool> {
    let (doc, nodes) = from;
    let expr = strip_parens(expr);
    if matches!(expr, Expr::Literal(_) | Expr::Array(_) | Expr::Object(_)) && !at.is_empty() {
        out.push(BuiltSlot {
            at: at.clone(),
            fill: SlotFill::New,
            written: None,
            unflow,
        });
    }
    match expr {
        Expr::Literal(_) => Some(true),
        Expr::Array(items) => {
            let mut index = 0;
            for item in comma_items(items) {
                if let Some(nodes) = pristine.then(|| written_nodes(item, from)).flatten() {
                    for (read, (value, node)) in nodes {
                        at.push(TreeStep::Index(index));
                        out.push(BuiltSlot {
                            at: at.clone(),
                            fill: SlotFill::Computed(value, node),
                            written: Some(read),
                            unflow: false,
                        });
                        at.pop();
                        index += 1;
                    }
                    continue;
                }
                at.push(TreeStep::Index(index));
                let filled = built_slots(item, from, pristine, at, false, out);
                at.pop();
                match filled {
                    Some(true) => index += 1,
                    Some(false) => {}
                    // The items after it are at places that cannot be told.
                    None => break,
                }
            }
            Some(true)
        }
        Expr::Object(entries) => {
            let mut keys: Vec<&'e str> = Vec::with_capacity(entries.len());
            for entry in entries {
                match &entry.key {
                    ObjectKey::Literal(key) if !keys.contains(&key.as_str()) => keys.push(key),
                    _ => return None,
                }
            }
            let mut known = true;
            for (i, (key, entry)) in keys.into_iter().zip(entries).enumerate() {
                at.push(TreeStep::Key(key));
                let filled = built_slots(&entry.value, from, pristine, at, unflow || i > 0, out);
                at.pop();
                known &= filled == Some(true);
            }
            known.then_some(true)
        }
        sum @ Expr::Arithmetic { .. } => {
            let (value, node) = scalar_arithmetic_node(sum, doc, nodes)?;
            let mut left = sum;
            while let Expr::Arithmetic { left: operand, .. } = left {
                left = strip_parens(operand);
            }
            let mut node = copy_source(&node, &static_nav_steps(left).unwrap_or_default());
            let bare = node.meta().with_value_head(Vec::new());
            *node.meta_mut() = bare.with_value_foot(Vec::new());
            out.push(BuiltSlot {
                at: at.clone(),
                fill: SlotFill::Computed(value, node),
                written: None,
                unflow,
            });
            Some(true)
        }
        // The value of an entry: `{"k": (.u[0] | del(.age))}`.
        member if pristine && split_written_member(member).is_some() => {
            let mut nodes = written_nodes(member, from)?;
            let (read, (value, node)) = nodes.pop()?;
            if !nodes.is_empty() {
                return None;
            }
            out.push(BuiltSlot {
                at: at.clone(),
                fill: SlotFill::Computed(value, node),
                written: Some(read),
                unflow,
            });
            Some(true)
        }
        read => {
            let read = static_nav_steps(read).filter(|read| !read.is_empty())?;
            if owned_value_at(doc, &meta_path_of(&read)).is_none() {
                return Some(false);
            }
            out.push(BuiltSlot {
                at: at.clone(),
                fill: SlotFill::Read(read),
                written: None,
                unflow,
            });
            Some(true)
        }
    }
}

/// Whether one of the stages `later` may write the node at `at`, around it or inside it.
fn may_write_later(later: &[CopyStage<'_>], at: &[MetaPathStep]) -> bool {
    later.iter().any(|stage| {
        let path = match stage {
            CopyStage::Update(_, filter) if matches!(strip_parens(filter), Expr::Identity) => {
                return false;
            }
            CopyStage::Assign(path, _)
            | CopyStage::AddSub(_, path, _)
            | CopyStage::Update(path, _) => *path,
            CopyStage::Del(steps) => {
                return meta_path_of_path_steps(steps)
                    .is_none_or(|path| same_node_or_under(&path, at));
            }
        };
        write_regions(path, None).is_none_or(|regions| {
            regions
                .iter()
                .any(|(steps, _)| same_node_or_under(&meta_path_of(steps), at))
        })
    })
}

/// Leave `node` in the slot at `at` with its marks, comment and style, as the entry of a new
/// mapping: the comments around the old entry were its key's, which yq does not copy. `unflow` is
/// its value when yq writes a flow mapping there in block style.
fn keep_entry_node(node: &mut CommentTree, at: &[TreeStep<'_>], unflow: Option<&OwnedValue>) {
    if !matches!(at.last(), Some(TreeStep::Key(_))) {
        return;
    }
    let meta = node.meta();
    if !meta.head_comment().is_empty() || !meta.foot_comment().is_empty() {
        *node.meta_mut() = meta.with_head_foot(Vec::new(), Vec::new());
    }
    if let Some(value) = unflow {
        reshape_presentation::as_mapping_entry(1, value, node);
    }
}

/// Give each slot a construction fills from a document node (`.e = {"k": .b}`, `.e = [{"k": .b}]`)
/// that node's comment, quoting, tag and flow style (#2651), as yq's construction holds a copy of
/// the node. `source` is the document the reads saw, or `None` to read the finished one.
///
/// A slot is left as the reconcile made it unless it still holds the value its node had, and when a
/// later stage may write it. One that reads itself (`.g = {"k": .g.k}`) is the node it was, and one
/// that declares an anchor is what its aliases need, so both are kept ([`keep_entry_node`]). A copy
/// carries no anchor or alias mark: [`propagate_assign_alias_marks`] decides those.
///
/// A slot that no node fills (a literal, a nested construction) loses what the reconcile left there
/// of the item that was at its place, its comment above all (#9171).
///
/// `held` is the document a `+=` found: a sequence there keeps its items, and those of the
/// construction come after them (#9171).
#[cold]
#[inline(never)]
fn propagate_built_copies(
    built: &Expr,
    targets: &[Vec<TreeStep<'_>>],
    value: &OwnedValue,
    source: Option<(&OwnedValue, &CommentTree)>,
    later: &[CopyStage<'_>],
    held: Option<&OwnedValue>,
    tree: &mut CommentTree,
) -> bool {
    if targets.is_empty() {
        return false;
    }
    let doc = source.map_or(value, |(doc, _)| doc);
    let from = source.map_or(&*tree, |(_, nodes)| nodes);
    let mut slots = Vec::new();
    built_slots(
        built,
        (doc, from),
        source.is_some(),
        &mut Vec::new(),
        false,
        &mut slots,
    );
    // A member that writes to the sequence itself (`.b += [.b | del(.[0])]`) may change its length.
    let resized = |target: &[TreeStep<'_>]| {
        let target = meta_path_of(target);
        let mut written = slots.iter().filter_map(|slot| slot.written.as_ref());
        held.is_some() && written.any(|read| target.starts_with(read))
    };
    let targets: Vec<_> = targets.iter().filter(|target| !resized(target)).collect();
    // Every node is copied before a target is written, as `(.a, .b) = {"k": .a}` reads them.
    let nodes: Vec<_> = slots
        .into_iter()
        .filter_map(|slot| {
            let (held, mut node, from_key) = match &slot.fill {
                SlotFill::Read(read) => (
                    owned_value_at(doc, &meta_path_of(read))?.clone(),
                    copy_source(tree_node_at(from, read), read),
                    matches!(read.last(), Some(TreeStep::Key(_))),
                ),
                SlotFill::Computed(held, node) => (held.clone(), node.clone(), false),
                SlotFill::New => return Some((slot, None)),
            };
            if tree_has_any_mistagged_spelling(&node) {
                return None;
            }
            let is_alias = node.alias_name().is_some();
            strip_anchor_marks(&mut node);
            fit_copy_to_value(&mut node, &held);
            if matches!(slot.at.last(), Some(TreeStep::Key(_))) {
                // An alias is written as its name, so the style under it is its anchor's.
                let position = usize::from(slot.unflow && !is_alias);
                reshape_presentation::as_mapping_entry(position, &held, &mut node);
            } else if from_key {
                // `copy_source` made these the item's own head and foot.
                let meta = node.meta();
                if !meta.value_head().is_empty() || !meta.value_foot().is_empty() {
                    let meta = meta.with_value_head(Vec::new()).with_value_foot(Vec::new());
                    *node.meta_mut() = meta;
                }
            }
            Some((slot, Some((held, node))))
        })
        .collect();
    let mut copied = false;
    for target in targets {
        // An empty `{} # c` or `[] # c` that the query fills becomes a block collection without its
        // comment, as in [`propagate_appended_copy_presentation`]. One that `+=` fills hands it on.
        let target_path = meta_path_of(target);
        let filled = source.is_some()
            && held.is_none()
            && match (
                owned_value_at(doc, &target_path),
                owned_value_at(value, &target_path),
            ) {
                (Some(OwnedValue::Object(old)), Some(OwnedValue::Object(new))) => {
                    old.is_empty() && !new.is_empty()
                }
                (Some(OwnedValue::Array(old)), Some(OwnedValue::Array(new))) => {
                    old.is_empty() && !new.is_empty()
                }
                _ => false,
            };
        if filled && !nodes.is_empty() {
            if let Some(node) = comment_tree_at_path_mut(tree, target) {
                if node.style() == "flow" {
                    node.meta_mut().style = "";
                    node.meta_mut().comment = None;
                }
            }
        }
        let first = match held.and_then(|held| owned_value_at(held, &target_path)) {
            Some(OwnedValue::Array(items)) => items.len(),
            _ => 0,
        };
        for (slot, copy) in &nodes {
            let mut steps: Vec<TreeStep<'_>> = target.iter().chain(&slot.at).copied().collect();
            if let Some(TreeStep::Index(index)) = steps.get_mut(target.len()) {
                *index += first;
            }
            let path = meta_path_of(&steps);
            let Some((held, node)) = copy else {
                if !may_write_later(later, &path) {
                    if let Some(replaced) = comment_tree_at_path_mut(tree, &steps) {
                        if replaced.declared_anchor().is_none() && !replaced.meta().is_empty() {
                            *replaced.meta_mut() = NodeMeta::empty();
                            copied = true;
                        }
                    }
                }
                continue;
            };
            if owned_value_at(value, &path) != Some(held) || may_write_later(later, &path) {
                continue;
            }
            // A comment inside a flow collection cannot be written on its entry's line, unless the
            // node comes from that collection (`.u = [.u[] | .age += 1]`), which holds it already.
            let in_flow = (0..steps.len()).any(|depth| {
                comment_tree_at_path(tree, &steps[..depth])
                    .is_some_and(|around| around.style() == "flow")
            });
            let mut declared = DeclaredAnchorMeta::new();
            if let Some(kept) = comment_tree_at_path(tree, &steps) {
                collect_declared_anchors(None, kept, &mut declared);
            }
            let itself = matches!(&slot.fill, SlotFill::Read(read) if *read == steps);
            let stays = (slot.written.as_ref()).is_some_and(|read| read.starts_with(&target_path));
            if itself || !declared.is_empty() {
                if let Some(kept) = comment_tree_at_path_mut(tree, &steps) {
                    let block_entry = slot.unflow && !in_flow && !tree_has_anchor_or_alias(kept);
                    keep_entry_node(kept, &slot.at, block_entry.then_some(held));
                    copied = true;
                }
                continue;
            }
            if let Some(slot) = comment_tree_at_path_or_create_mut(tree, &steps) {
                *slot = node.clone();
                if in_flow && !stays {
                    slot.meta_mut().comment = None;
                }
                copied = true;
            }
        }
    }
    copied
}

/// The construction that `path = value` adds to a non-empty mapping or sequence of `doc`: that in
/// `.g = .g + {"n": .d}`, which yq evaluates as `.g += {"n": .d}` (#2651, #9171).
fn self_added_construction<'e>(path: &Expr, value: &'e Expr, doc: &OwnedValue) -> Option<&'e Expr> {
    let Expr::Arithmetic {
        op: ArithOp::Add,
        left,
        right,
        ..
    } = strip_parens(value)
    else {
        return None;
    };
    let built = strip_parens(right);
    if !matches!(built, Expr::Array(_) | Expr::Object(_)) || !same_static_node(path, left, doc) {
        return None;
    }
    let resolved = resolve_static_steps(path, doc, true);
    let steps = static_nav_steps(resolved.as_ref().unwrap_or(path))?;
    match owned_value_at(doc, &meta_path_of(&steps)) {
        Some(OwnedValue::Object(held)) if !held.is_empty() => Some(built),
        Some(OwnedValue::Array(held)) if !held.is_empty() => Some(built),
        _ => None,
    }
}

/// Whether no node of `tree` from the root to `steps` is an alias or holds a `<<` merge, through
/// which the one at `steps` may belong to another node.
fn reached_directly(tree: &CommentTree, steps: &[TreeStep<'_>]) -> bool {
    (0..=steps.len()).all(|depth| {
        comment_tree_at_path(tree, &steps[..depth])
            .is_none_or(|node| node.alias_name().is_none() && node.meta().merge_record().is_none())
    })
}

/// [`propagate_built_copies`] for `+=`, in the document `held` it found. A target that holds nothing
/// takes the construction itself (#2651), a sequence takes the items of one after its own (#9171),
/// and a mapping takes the entries of one ([`propagate_merged_entries`]).
#[cold]
#[inline(never)]
fn propagate_added_copies(
    built: &Expr,
    targets: &[Vec<TreeStep<'_>>],
    value: &OwnedValue,
    held: Option<&OwnedValue>,
    source: Option<(&OwnedValue, &CommentTree)>,
    later: &[CopyStage<'_>],
    tree: &mut CommentTree,
) -> bool {
    let Some(before) = held else {
        return false;
    };
    let lists = matches!(strip_parens(built), Expr::Array(_));
    let whole: Vec<_> = targets
        .iter()
        .filter(|steps| match owned_value_at(before, &meta_path_of(steps)) {
            None => true,
            Some(OwnedValue::Array(_)) => lists && reached_directly(tree, steps),
            Some(other) => other.is_null(),
        })
        .cloned()
        .collect();
    let copied = propagate_built_copies(built, &whole, value, source, later, held, tree);
    propagate_merged_entries(built, targets, value, held, source, later, tree) || copied
}

/// [`propagate_built_copies`] for a mapping added to the mapping a target already holds in `held`,
/// the document the write found (`.g += {"n": .d}`, #2651). yq replaces the value of a key that is
/// there and keeps the key, so the comments around that entry stay.
///
/// A target that is reached through an alias or holds a `<<` merge is left as the reconcile made
/// it: the entry may belong to another node. So is one with two entries of one key text, before the
/// write or after it (`1: a` beside `"1": 9`, #8161): the tree is keyed by that text and describes
/// the last of them, which is not always the one written, or still holds the other's comment.
#[cold]
#[inline(never)]
fn propagate_merged_entries(
    built: &Expr,
    targets: &[Vec<TreeStep<'_>>],
    value: &OwnedValue,
    held: Option<&OwnedValue>,
    source: Option<(&OwnedValue, &CommentTree)>,
    later: &[CopyStage<'_>],
    tree: &mut CommentTree,
) -> bool {
    let (Some(held), Expr::Object(entries)) = (held, strip_parens(built)) else {
        return false;
    };
    let merged: Vec<Vec<TreeStep<'_>>> = targets
        .iter()
        .filter(|steps| {
            let path = meta_path_of(steps);
            [held, value].into_iter().all(|doc| {
                matches!(
                    owned_value_at(doc, &path),
                    Some(OwnedValue::Object(fields)) if !fields.has_shadows()
                )
            }) && reached_directly(tree, steps)
        })
        .cloned()
        .collect();
    let mut keys: Vec<(Vec<TreeStep<'_>>, NodeMeta)> = Vec::new();
    for target in &merged {
        for entry in entries {
            let ObjectKey::Literal(key) = &entry.key else {
                continue;
            };
            let mut steps = target.clone();
            steps.push(TreeStep::Key(key));
            if let Some(meta) = comment_tree_at_path(tree, &steps).map(CommentTree::meta) {
                if !meta.head_comment().is_empty() || !meta.foot_comment().is_empty() {
                    let meta = meta.clone();
                    keys.push((steps, meta));
                }
            }
        }
    }
    let copied = propagate_built_copies(built, &merged, value, source, later, None, tree);
    for (steps, key) in &keys {
        if let Some(node) = comment_tree_at_path_mut(tree, steps) {
            let (head, foot) = (key.head_comment().to_vec(), key.foot_comment().to_vec());
            let meta = node.meta().with_head_foot_of(head, foot, key);
            *node.meta_mut() = meta;
        }
    }
    copied
}

/// Replay an assignment whose right side builds an entry or key list (`.r = (to_entries |
/// reverse)`, `.r = [to_entries]`, `.r = {"k": to_entries}`, #9258): yq vivifies an absent
/// target path as `null` before evaluating the right side.
#[cold]
#[inline(never)]
fn propagate_assign_entries_rhs(
    value_expr: &Expr,
    raw_targets: &[Vec<TreeStep<'_>>],
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    base: (&OwnedValue, &CommentTree),
    tree: &mut CommentTree,
) -> Option<OwnedValue> {
    let mut last_traced = None;
    for path_steps in raw_targets {
        let target_path = meta_path_of(path_steps);
        let Some(target_val) = owned_value_at(value, &target_path) else {
            continue;
        };
        let mut viv_val = base.0.clone();
        if owned_value_at(&viv_val, &target_path).is_none()
            && set_owned_at(
                &mut viv_val,
                &tree_steps_to_path_steps(path_steps),
                OwnedValue::Null,
            )
            .is_none()
        {
            continue; // patchcov: coverage tolerate-line reason="unreachable: `value` already holds a value at `target_path`, so vivifying it on `base` cannot fail through a scalar (#9258)"
        }
        let Some((_, traced_tree)) =
            reshape_presentation::trace(value_expr, &(viv_val, base.1.clone()))
                .filter(|(tv, _)| target_val == tv)
        else {
            continue;
        };
        if let Some(target) = comment_tree_at_path_or_create_mut(tree, path_steps) {
            let old = comment_tree_at_path(pristine, path_steps)
                .zip(owned_value_at(pristine_value, &target_path));
            *target = copied_node(target.meta().clone(), &traced_tree, target_val, old);
        } // patchcov: coverage tolerate-line reason="unreachable: the value at the target exists (checked above), and the tree stops short of it only at a leaf, which the lookup grows (#9258)"
        last_traced = Some(target_val.clone());
    }
    last_traced
}

/// A right side that reads a mapping or sequence at a static path and rebuilds it from its own nodes.
enum RebuiltCopy<'e> {
    /// A sequence, by `sort`, `reverse`, `unique`, a slice, a list of indexes or `-`.
    Items(SeqCopy<'e>),
    /// Either one, by `omit`, `pick`, `del`, `with_entries`, a scalar write, `+` or `*` (#6933).
    Members(MemberCopy<'e>),
}

impl<'e> RebuiltCopy<'e> {
    fn of(value: &'e Expr) -> Option<Self> {
        classify_seq_copy(value)
            .map(Self::Items)
            .or_else(|| classify_member_copy(value).map(Self::Members))
    }

    /// The path it reads.
    fn read(&self) -> &[TreeStep<'e>] {
        match self {
            Self::Items((read, _)) | Self::Members((read, _)) => read,
        }
    }

    /// What it makes of the document `doc`, whose nodes are `nodes`.
    fn rebuild(&self, doc: &OwnedValue, nodes: &CommentTree) -> Option<ResultWithComments> {
        match self {
            Self::Items(copy) => rebuilt_copy(copy, doc, nodes),
            Self::Members(copy) => members_copy(copy, doc, nodes),
        }
    }

    /// Whether it changes the node it reads too: yq's `.k = (.m | del(.x))` deletes `.m.x`.
    fn writes_source(&self) -> bool {
        matches!(self, Self::Members((_, stages)) if stages.iter().any(|stage| holds_a_write(stage)))
    }
}

/// Write the nodes of a mapping or sequence rebuilt from another one (`.k = (.d | sort)`,
/// `.k = .d[1:]`, `.k = .d - [5]`, `.k = (.m | omit(["x"]))`, #6933) onto each target that holds it,
/// and answer its value unless the document changed elsewhere too. A target the read overlaps
/// (`.d = (.d | sort)`) is the reconcile's, which keeps the anchors below it, or
/// [`propagate_renamed_entries`]'s. One that a stage of `later` deletes or builds anew from
/// literals has lost these nodes, even where the values are equal.
#[cold]
#[inline(never)]
fn propagate_rebuilt_copy(
    copy: &RebuiltCopy<'_>,
    raw_targets: &[Vec<TreeStep<'_>>],
    later: &[CopyStage<'_>],
    value: &OwnedValue,
    (pristine_value, pristine): (&OwnedValue, &CommentTree),
    (doc, nodes): (&OwnedValue, &CommentTree),
    tree: &mut CommentTree,
) -> Option<OwnedValue> {
    let read = meta_path_of(copy.read());
    let in_place = |steps: &[TreeStep<'_>]| meta_paths_overlap(&meta_path_of(steps), &read);
    // Nothing is written then, and no later stage needs the value.
    if later.is_empty() && raw_targets.iter().all(|steps| in_place(steps)) {
        return None;
    }
    let (built, node) = copy.rebuild(doc, nodes)?;
    for path_steps in raw_targets {
        let at = meta_path_of(path_steps);
        if in_place(path_steps)
            || !owned_value_at(value, &at).is_some_and(|held| values_align_eq(held, &built))
            || built_anew_later(later, &at)
        {
            continue;
        }
        let old =
            comment_tree_at_path(pristine, path_steps).zip(owned_value_at(pristine_value, &at));
        if let Some(target) = comment_tree_at_path_or_create_mut(tree, path_steps) {
            *target = copied_node(target.meta().clone(), &node, &built, old);
        } // patchcov: coverage tolerate-line reason="unreachable: the value at the target exists (checked above), and the tree stops short of it only at a leaf, which the lookup grows (#6933)"
    }
    (!copy.writes_source()).then_some(built)
}

/// Give the entries that `PATH |= with_entries(f)` or `PATH = (PATH | with_entries(f))` makes of a
/// mapping their own nodes where `f` writes a `.key` (#10162). The reconcile matches entries by key:
/// it finds no node for a renamed one, or that of another entry whose key it took. The mapping keeps
/// its own comments, tag and style.
///
/// Only for a fixed `PATH` below the root that no other stage writes at, above or below, and in a
/// document without an anchor, an alias or a `<<`, through which a node is in several places. Entries
/// of one key are told apart by their order alone, which a `sort_keys` in `expr` may have changed:
/// `stages` does not hold it.
#[cold]
#[inline(never)]
fn propagate_renamed_entries(
    expr: &Expr,
    stages: &[CopyStage<'_>],
    at: usize,
    value: &OwnedValue,
    (pristine_value, pristine): (&OwnedValue, &CommentTree),
    tree: &mut CommentTree,
) {
    let (path, rename, read) = match &stages[at] {
        CopyStage::Update(path, filter) => (*path, strip_parens(filter), None),
        CopyStage::Assign(path, rhs) if matches!(strip_parens(rhs), Expr::Pipe(_)) => {
            match classify_member_copy(rhs) {
                Some((read, parts)) if parts.len() == 1 => {
                    (*path, parts[0], Some(meta_path_of(&read)))
                }
                _ => return,
            }
        }
        _ => return,
    };
    if !renames_entries(rename)
        || tree_has_anchor_or_alias(pristine)
        || holds_alias_mark(pristine)
        || holds_merge_record(pristine)
    {
        return;
    }
    let resolved = resolve_static_steps(path, pristine_value, true);
    let Some(steps) = static_nav_steps(resolved.as_ref().unwrap_or(path)) else {
        return;
    };
    let target = meta_path_of(&steps);
    let Some(held @ OwnedValue::Object(_)) = owned_value_at(pristine_value, &target) else {
        return;
    };
    let alone = [steps.clone()];
    if steps.is_empty()
        || read.is_some_and(|read| read != target)
        || !written_apart(&stages[..at], &alone)
        || !written_apart(&stages[at + 1..], &alone)
        || comment_tree_at_path(pristine, &steps).is_none_or(|node| ends_in_empty_foot(held, node))
    {
        return;
    }
    let copy = (steps, vec![rename]);
    let Some((built, mut renamed)) = members_copy(&copy, pristine_value, pristine) else {
        return;
    };
    if !matches!(&built, OwnedValue::Object(entries) if !entries.is_empty())
        || !owned_value_at(value, &target).is_some_and(|now| values_align_eq(now, &built))
        || (writes_a_key_twice(&built)
            && jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::SortKeys(_))))
    {
        return;
    }
    if let Some(node) = comment_tree_at_path_mut(tree, &copy.0) {
        *renamed.meta_mut() = node.meta().clone();
        *node = renamed;
    }
}

/// Whether `filter` is a `with_entries` that writes a `.key` and that [`members_copy`] may replay.
fn renames_entries(filter: &Expr) -> bool {
    let Expr::Builtin(Builtin::WithEntries(body)) = filter else {
        return false;
    };
    let writes_key = jq::walk::any_subexpr(body, &mut |e| {
        let (Expr::Assign { path, .. }
        | Expr::Update { path, .. }
        | Expr::CompoundAssign { path, .. }) = e
        else {
            return false;
        };
        matches!(
            static_nav_steps(path).as_deref(),
            Some([TreeStep::Key("key")])
        )
    });
    writes_key && reshape_presentation::pure_tail_stage(filter)
}

/// Whether the last node in `value` is a null written as nothing with a comment under it, which
/// [`with_deleted_trailing_empty_foot`] gives to the document once the key above it is gone.
fn ends_in_empty_foot(mut value: &OwnedValue, mut tree: &CommentTree) -> bool {
    loop {
        let last = match value {
            OwnedValue::Object(entries) => {
                let last = entries.iter().last();
                last.map(|(key, item)| (item, tree.field(key)))
            }
            OwnedValue::Array(items) => items
                .last()
                .map(|item| (item, tree.at_index(items.len() - 1))),
            _ => {
                return value.is_null()
                    && tree.meta().spelling() == Some("")
                    && !tree.meta().foot_comment().is_empty();
            }
        };
        let Some(last) = last else {
            return false;
        };
        (value, tree) = last;
    }
}

/// Whether one of the stages `later` deletes the node at `at` or one around it, or writes a value
/// made of literals (`["a", "b"]`, `["a", .c]`, `{"k": .c}`) onto one of them. A write below it
/// (`.k[0] = "a"`) or one of the nodes it holds (`.k |= map(.)`) leaves the others.
fn built_anew_later(later: &[CopyStage<'_>], at: &[MetaPathStep]) -> bool {
    fn builds(rhs: &Expr) -> bool {
        is_closed_literal(rhs)
            || match strip_parens(rhs) {
                Expr::Object(_) => true,
                Expr::Array(items) => comma_items(items).into_iter().any(builds),
                _ => false,
            }
    }
    later.iter().any(|stage| {
        let (path, rhs) = match stage {
            CopyStage::Assign(path, rhs) | CopyStage::Update(path, rhs) => (*path, *rhs),
            CopyStage::AddSub(..) => return false,
            CopyStage::Del(steps) => {
                // An index from the end may name any item: the steps before it decide.
                let named: Vec<_> = steps
                    .iter()
                    .map_while(|step| meta_path_of_path_steps(std::slice::from_ref(step))?.pop())
                    .collect();
                return steps.len() <= at.len() && same_node_or_under(&named, at);
            }
        };
        builds(rhs)
            && write_regions(path, None).is_none_or(|regions| {
                regions.iter().any(|(steps, exact)| {
                    let around = meta_path_of(steps);
                    // `.k[] = 1` starts at `.k` and writes only below it.
                    around.len() < at.len() + usize::from(*exact) && same_node_or_under(&around, at)
                })
            })
    })
}

fn is_mul_expr(expr: &Expr) -> bool {
    matches!(expr, Expr::Arithmetic { op, .. } if matches!(op, ArithOp::Mul(_)))
}

/// Zero-allocation check for `*` merge writes so non-merge writes skip [`propagate_merge_write_keys`] (#9299).
pub(super) fn has_merge_write(expr: &Expr) -> bool {
    match strip_parens(expr) {
        Expr::Pipe(stages) => stages.iter().any(has_merge_write),
        Expr::CompoundAssign { op, .. } => matches!(op, AssignOp::Mul(_)),
        Expr::Assign { value, .. } => jq::walk::any_subexpr(value, &mut is_mul_expr),
        Expr::Update { filter, .. } => {
            let f = strip_parens(filter);
            is_mul_expr(f)
                || matches!(f, Expr::CompoundAssign { op, .. } if matches!(op, AssignOp::Mul(_)))
        }
        _ => false,
    }
}

/// The paths a stage writes, or the mapping keys it deletes; `None` for an unsupported stage. A path
/// with `[]` or a `select` is spelled out against the document, `doc` and `tree` (#2651).
fn static_stage_targets(
    stage: &Expr,
    doc: &OwnedValue,
    tree: &CommentTree,
) -> Option<Vec<Vec<MetaPathStep>>> {
    if let Expr::Builtin(Builtin::Del(deleted)) = strip_parens(stage) {
        return static_nav_targets(deleted, false)?
            .iter()
            .map(|steps| {
                let (last, parent) = steps.split_last()?;
                // An item taken out of a sequence moves the others, and `.["1"]` may name one.
                let moves_none = matches!(last, TreeStep::Key(_))
                    && !matches!(
                        owned_value_at(doc, &meta_path_of(parent)),
                        Some(OwnedValue::Array(_))
                    );
                moves_none.then(|| meta_path_of(steps))
            })
            .collect();
    }
    if jq::walk::any_subexpr(stage, &mut |e| {
        matches!(e, Expr::Builtin(Builtin::Del(_) | Builtin::DelPaths(_)))
    }) {
        return None;
    }
    let path = match strip_parens(stage) {
        Expr::Assign { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::Update { path, .. } => path.as_ref(),
        _ => return None,
    };
    if has_dynamic_target(path) {
        return expand_iterated_targets(path, doc, Some(tree), true)?
            .iter()
            .map(|steps| meta_path_of_path_steps(steps))
            .collect();
    }
    let resolved = resolve_static_steps(path, doc, true);
    let path = resolved.as_ref().unwrap_or(path);
    if matches!(strip_parens(path), Expr::Identity) {
        Some(vec![Vec::new()])
    } else {
        let targets = static_nav_targets_in(path, true, Some(doc))?;
        Some(targets.into_iter().map(|s| meta_path_of(&s)).collect())
    }
}

/// Whether `expr` may read any path written by `earlier` (conservative `true` for non-static reads).
fn rhs_may_read_written(expr: &Expr, doc: &OwnedValue, earlier: &[Vec<Vec<MetaPathStep>>]) -> bool {
    if is_closed_literal(expr) {
        return false;
    }
    let resolved = resolve_static_steps(expr, doc, true);
    let expr = resolved.as_ref().unwrap_or(expr);
    if let Some(steps) = static_nav_steps_in(expr, Some(doc)) {
        let p = meta_path_of(&steps);
        return earlier.iter().flatten().any(|t| meta_paths_overlap(&p, t));
    }
    match strip_parens(expr) {
        Expr::Arithmetic { left, right, .. } => {
            rhs_may_read_written(left, doc, earlier) || rhs_may_read_written(right, doc, earlier)
        }
        Expr::Array(items) => rhs_may_read_written(items, doc, earlier),
        Expr::Comma(items) => items
            .iter()
            .any(|item| rhs_may_read_written(item, doc, earlier)),
        Expr::Object(entries) => entries.iter().any(|entry| {
            !matches!(entry.key, ObjectKey::Literal(_))
                || rhs_may_read_written(&entry.value, doc, earlier)
        }),
        _ => true,
    }
}

/// Whether a path of `a` is, holds or lies below one of `b`.
fn target_sets_overlap(a: &[Vec<MetaPathStep>], b: &[Vec<MetaPathStep>]) -> bool {
    let others: std::collections::BTreeSet<&[MetaPathStep]> = b.iter().map(Vec::as_slice).collect();
    a.iter().any(|path| {
        let path = path.as_slice();
        // The paths below `path` sort right after it.
        others
            .range::<&[MetaPathStep], _>(path..)
            .next()
            .is_some_and(|other| other.starts_with(path))
            || (0..path.len()).any(|depth| others.contains(&path[..depth]))
    })
}

fn tree_has_key_meta(tree: &CommentTree) -> bool {
    match tree {
        CommentTree::Object(_, fs, ks) => !ks.is_empty() || fs.values().any(tree_has_key_meta),
        CommentTree::Array(_, items) => items.iter().any(tree_has_key_meta),
        CommentTree::Leaf(_) | CommentTree::Silent(_) => false,
    }
}

/// Overlay mapping-key presentation (`KeyMeta`) from `merged` onto `target` in place, keeping
/// `target`'s own node metadata, value presentation, and anchors intact (#9299).
#[cold]
#[inline(never)]
fn overlay_merged_keys(target: &mut CommentTree, merged: &CommentTree, value: &OwnedValue) {
    let materialize = matches!(target, CommentTree::Leaf(_) | CommentTree::Silent(_));
    if materialize && !tree_has_key_meta(merged) {
        return;
    }
    match (value, merged) {
        (OwnedValue::Object(members), CommentTree::Object(_, m_fields, m_keys)) => {
            if materialize {
                *target = CommentTree::object(target.take_meta(), IndexMap::new(), IndexMap::new());
            }
            if let CommentTree::Object(_, t_fields, t_keys) = target {
                for (k, v) in members {
                    if let Some(meta) = m_keys.get(k) {
                        *t_keys.entry_or_default(k.to_owned()) = meta.clone();
                    } else if let Some(slot) = t_keys.get_mut(k) {
                        *slot = KeyMeta::default();
                    }
                    if let Some(m_child) = m_fields.get(k) {
                        if let Some(t_child) = t_fields.get_mut(k) {
                            overlay_merged_keys(t_child, m_child, v);
                        } else if tree_has_key_meta(m_child) {
                            let mut fresh = CommentTree::empty();
                            overlay_merged_keys(&mut fresh, m_child, v);
                            t_fields.insert(k.to_owned(), fresh);
                        }
                    }
                }
            }
        }
        (OwnedValue::Array(items), CommentTree::Array(_, m_items)) => {
            if materialize {
                *target = CommentTree::array(target.take_meta(), Vec::new());
            }
            if let CommentTree::Array(_, t_items) = target {
                if t_items.len() < items.len() && tree_has_key_meta(merged) {
                    t_items.resize_with(items.len(), CommentTree::empty);
                }
                for ((item, t_c), m_c) in items.iter().zip(t_items.iter_mut()).zip(m_items.iter()) {
                    overlay_merged_keys(t_c, m_c, item);
                }
            }
        }
        _ => {}
    }
}

/// Overlay `*c` clobbered tags and comments from `merged` onto `target` in place (#6674).
#[cold]
#[inline(never)]
fn overlay_clobbered_tags(
    target: &mut CommentTree,
    merged: &CommentTree,
    value: &OwnedValue,
    clobber_root: bool,
) {
    let was_new = matches!(target, CommentTree::Leaf(_) | CommentTree::Silent(_));
    let sync = |dst: &mut CommentTree, src: &NodeMeta| {
        if (clobber_root || (was_new && dst.meta().tag().is_none()))
            && dst.meta().tag() != src.tag()
        {
            dst.set_meta(dst.meta().with_tag(src.tag().map(str::to_string)));
        }
    };
    let take_new = |dst: &mut CommentTree, src: &NodeMeta| {
        let mut meta = dst.take_meta();
        if src.style == "flow" {
            meta.style = "flow";
        }
        meta
    };
    match (value, merged) {
        (OwnedValue::Object(members), CommentTree::Object(m_meta, m_fields, _)) => {
            if was_new {
                *target =
                    CommentTree::object(take_new(target, m_meta), IndexMap::new(), IndexMap::new());
            }
            sync(target, m_meta);
            if let CommentTree::Object(_, t_fields, _) = target {
                for (k, v) in members {
                    if let Some(mc) = m_fields.get(k) {
                        let slot = t_fields
                            .entry(k.to_owned())
                            .or_insert_with(CommentTree::empty);
                        overlay_clobbered_tags(slot, mc, v, true);
                    }
                }
            }
        }
        (OwnedValue::Array(items), CommentTree::Array(m_meta, m_items)) => {
            if was_new {
                *target = CommentTree::array(take_new(target, m_meta), Vec::new());
            }
            sync(target, m_meta);
            if let CommentTree::Array(_, t_items) = target {
                t_items.resize_with(t_items.len().max(items.len()), CommentTree::empty);
                for ((item, tc), mc) in items.iter().zip(t_items.iter_mut()).zip(m_items.iter()) {
                    overlay_clobbered_tags(tc, mc, item, true);
                }
            }
        }
        (_, CommentTree::Leaf(m_meta))
            if target.meta().tag().is_some_and(is_custom_tag) || m_meta.tag().is_some() =>
        {
            let mut next = target
                .meta()
                .with_tag(m_meta.tag().map(str::to_string))
                .with_style(m_meta.style);
            if m_meta.comment.is_some() {
                next.comment.clone_from(&m_meta.comment);
            }
            target.set_meta(next);
        }
        _ => {}
    }
}

/// The operands of `LEFT * RIGHT` where the merge copies nodes as a plain `*` does, or, with
/// `only_new`, as `*n` does ([`overlay_new_entries`]). `*c` has [`overlay_clobbered_tags`].
fn merge_operands(expr: &Expr, only_new: bool) -> Option<(&Expr, &Expr)> {
    match strip_parens(expr) {
        Expr::Arithmetic {
            op: ArithOp::Mul(flags),
            left,
            right,
            ..
        } if flags.only_new == only_new
            && !flags.clobber_tags
            && !(only_new && (flags.only_existing || flags.deep_merge_arrays)) =>
        {
            Some((left.as_ref(), right.as_ref()))
        }
        _ => None,
    }
}

/// Give each entry of `added`, the right side of a `*` merge, the comment, quoting, tag and flow
/// style that `merged`, the traced merge, has for it (`.g *= {"n": .d}`, `.g *= .b`, #2651).
/// `before` is what `target` held and `value` what it holds now.
///
/// Where both sides hold a mapping the old node stays and its members are merged. Any other entry
/// is the merge's node, unless the old one says something the copy would lose
/// ([`says_what_a_copy_loses`]) or the new one holds an alias or a mis-tagged scalar. A mapping with
/// a `<<` merge or two entries of one key text (#8161) is left alone, as in
/// [`propagate_merged_entries`].
///
/// A block node merged with a flow one turns flow ([`turns_flow`], #9967): a mapping with members,
/// and a sequence with items that the merge replaces. A mapping that would lose a comment that way
/// ([`flow_drops_a_comment`]) stays block with everything below it.
#[cold]
#[inline(never)]
fn overlay_merged_nodes(
    target: &mut CommentTree,
    merged: &CommentTree,
    value: &OwnedValue,
    before: Option<&OwnedValue>,
    (added, added_tree): (&OwnedValue, &CommentTree),
) {
    let (OwnedValue::Object(members), CommentTree::Object(_, nodes, _), OwnedValue::Object(added)) =
        (value, merged, added)
    else {
        return;
    };
    let held = match before {
        Some(OwnedValue::Object(held)) => Some(held),
        _ => None,
    };
    if members.has_shadows()
        || matches!(held, Some(held) if held.has_shadows())
        || target.meta().merge_record().is_some()
    {
        return;
    }
    let mut added_tree = added_tree;
    if held.is_some_and(|held| !held.is_empty()) && turns_flow(merged, added_tree) {
        if flow_drops_a_comment(merged) {
            // No style for the nodes below to take.
            added_tree = CommentTree::shared_empty();
        } else {
            let mut meta = target.meta().with_style("flow");
            if merged.own().is_some() {
                meta.comment.clone_from(&merged.meta().comment);
            }
            target.set_meta(meta);
        }
    }
    let in_flow = target.style() == "flow";
    if matches!(target, CommentTree::Leaf(_) | CommentTree::Silent(_)) {
        *target = CommentTree::object(target.take_meta(), IndexMap::new(), IndexMap::new());
    }
    let CommentTree::Object(_, fields, _) = target else {
        return;
    };
    for (key, entry) in members {
        let (Some(node), Some(new)) = (nodes.get(key), added.get(key)) else {
            continue;
        };
        let slot = fields
            .entry(key.to_owned())
            .or_insert_with(CommentTree::empty);
        if slot.alias_name().is_some() || node.alias_name().is_some() {
            continue;
        }
        let old = held.and_then(|held| held.get(key));
        if matches!(
            (entry, old),
            (OwnedValue::Object(_), Some(OwnedValue::Object(inner))) if !inner.is_empty()
        ) {
            let own = node.meta();
            let (head, foot) = (own.head_comment().to_vec(), own.foot_comment().to_vec());
            let mut meta = slot.meta().with_head_foot_of(head, foot, own);
            // The line comment of a block mapping is its key's.
            if meta.style == "flow" && own.comment.is_some() {
                meta.comment.clone_from(&own.comment);
            }
            slot.set_meta(meta);
            overlay_merged_nodes(slot, node, entry, old, (new, added_tree.field(key)));
            continue;
        }
        if says_what_a_copy_loses(slot)
            || contains_alias_mark(node)
            || tree_has_any_mistagged_spelling(node)
        {
            continue;
        }
        let mut copy = node.clone();
        strip_anchor_marks(&mut copy);
        copy.clear_merge_records();
        fit_copy_to_value(&mut copy, entry);
        if !in_flow {
            unflow_merged_mappings(entry, &mut copy);
        }
        // Compared last: `*+` keeps the block sequence it adds the items to.
        if matches!(old, Some(OwnedValue::Array(items)) if !items.is_empty())
            && turns_flow(node, added_tree.field(key))
            && !flow_drops_a_comment(node)
            && entry == new
        {
            let flow = copy.meta().with_style("flow");
            copy.set_meta(flow);
        }
        if matches!(entry, OwnedValue::Array(_)) && copy.style() != "flow" {
            // A block sequence has no line of its own: yq moves the comment of the node it
            // replaced to a later line, as the reconcile does.
            let mut meta = copy.meta().clone();
            meta.comment.clone_from(&slot.meta().comment);
            copy.set_meta(meta);
        }
        *slot = copy;
    }
}

/// Give each entry that `added`, the right side of a `*n` merge, has and the target at `at` lacked
/// the comment, quoting, tag and flow style of its node in `added` (`.g *=n .defaults`,
/// `.items[] *=n .defaults`, #9967). The entries the target held stay as they are, down to those of
/// the mappings both sides hold.
#[cold]
#[inline(never)]
fn propagate_new_entries(
    at: &[MetaPathStep],
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    (added, nodes): &ResultWithComments,
    tree: &mut CommentTree,
) {
    let steps = meta_path_to_tree_steps(at);
    // Below an alias or a `<<` merge the entry may belong to another node. A comment cannot be
    // written on an entry's line inside a flow collection.
    let in_flow = (0..steps.len()).any(|depth| {
        comment_tree_at_path(tree, &steps[..depth]).is_some_and(|around| around.style() == "flow")
    });
    if in_flow || !reached_directly(tree, &steps) {
        return;
    }
    let (Some(now), Some(held)) = (
        owned_value_at(value, at),
        owned_value_at(pristine_value, at),
    ) else {
        return;
    };
    if let Some(target) = comment_tree_at_path_or_create_mut(tree, &steps) {
        overlay_new_entries(target, now, held, added, nodes);
    }
}

/// [`propagate_new_entries`] for the node `target`, which held `held` and holds `value` now. A flow
/// mapping with members is left alone, and so is an entry whose node a copy cannot carry
/// ([`says_what_a_copy_loses`]) or holds a mis-tagged scalar.
fn overlay_new_entries(
    target: &mut CommentTree,
    value: &OwnedValue,
    held: &OwnedValue,
    added: &OwnedValue,
    nodes: &CommentTree,
) {
    let (OwnedValue::Object(members), OwnedValue::Object(held), OwnedValue::Object(added)) =
        (value, held, added)
    else {
        return;
    };
    if members.has_shadows()
        || held.has_shadows()
        || added.has_shadows()
        || target.alias_name().is_some()
        || target.meta().merge_record().is_some()
        || nodes.meta().merge_record().is_some()
        || (target.style() == "flow" && !held.is_empty())
    {
        return;
    }
    if matches!(target, CommentTree::Leaf(_) | CommentTree::Silent(_)) {
        *target = CommentTree::object(target.take_meta(), IndexMap::new(), IndexMap::new());
    }
    let CommentTree::Object(_, fields, keys) = target else {
        return;
    };
    for (key, new) in added {
        let node = nodes.field(key);
        let Some(entry) = members.get(key) else {
            continue;
        };
        if let Some(old) = held.get(key) {
            if matches!(old, OwnedValue::Object(_)) && matches!(new, OwnedValue::Object(_)) {
                let slot = fields
                    .entry(key.to_owned())
                    .or_insert_with(CommentTree::empty);
                overlay_new_entries(slot, entry, old, new, node);
            }
            continue;
        }
        let plain_key = nodes.key_comment(key).is_none()
            && matches!(nodes.key_style(key), "" | KEY_STYLE_STRING)
            && nodes.key_tag(key).is_none();
        if (plain_key && node.says_nothing())
            || key == "<<"
            || nodes.key_anchor(key).is_some()
            || nodes.key_alias(key).is_some()
            || says_what_a_copy_loses(node)
            || tree_has_any_mistagged_spelling(node)
            || fields.get(key).is_some_and(says_what_a_copy_loses)
            || entry != new
        {
            continue;
        }
        let mut copy = node.clone();
        fit_copy_to_value(&mut copy, entry);
        as_new_entry(entry, &mut copy);
        fields.insert(key.to_owned(), copy);
        if let Some(meta) = nodes.key_meta(key) {
            *keys.entry_or_default(key.to_owned()) = new_key(key, meta);
        }
    }
}

/// Make `node`, a copy, the value of a key that a `*n` merge adds. yq creates each such mapping and
/// key anew: the lines around a key and on its own line are not copied, and a flow mapping with
/// members turns block. Its comment stays on the node, which yq prints on a later line. A mapping
/// with members also loses an explicit `!!map`, which only restates what yq creates, and keeps any
/// other tag. An empty mapping, and a sequence with all it holds, is assigned as it is.
fn as_new_entry(value: &OwnedValue, node: &mut CommentTree) {
    if node.says_nothing() {
        return;
    }
    let mut meta = node.meta().with_head_foot(Vec::new(), Vec::new());
    if let OwnedValue::Object(members) = value {
        meta = meta.with_value_head(Vec::new()).with_value_foot(Vec::new());
        if !members.is_empty() {
            if meta.style == "flow" {
                meta.style = "";
            }
            if matches!(meta.tag(), Some("!!map" | "tag:yaml.org,2002:map")) {
                meta = meta.with_tag(None);
            }
        }
    }
    node.set_meta(meta);
    if let (OwnedValue::Object(members), CommentTree::Object(_, nodes, keys)) = (value, node) {
        for (key, member) in members {
            if let Some(meta) = keys.get_mut(key) {
                *meta = new_key(key, meta);
            }
            if let Some(node) = nodes.get_mut(key) {
                as_new_entry(member, node);
            }
        }
    }
}

/// What the key `text` says that yq creates from one with `meta`, whose quoting and tag are not
/// copied: that it is a string, where the bare text would read as another type.
fn new_key(text: &str, meta: &KeyMeta) -> KeyMeta {
    let was_string = meta.is_quoted() || meta.is_block() || meta.is_tagged();
    if was_string && key_reads_as_non_string(text) {
        KeyMeta::new(None, false, KEY_STYLE_STRING).unwrap_or_default()
    } else {
        KeyMeta::default()
    }
}

/// Whether yq writes `merged`, a mapping or sequence that a `*` merge kept from its left side, in
/// flow style because `added`, the node merged into it, is in flow (#9967). The left node takes the
/// right one's style only where it has none of its own, and an explicit tag counts as one.
fn turns_flow(merged: &CommentTree, added: &CommentTree) -> bool {
    added.style() == "flow"
        && added.alias_name().is_none()
        && added.meta().merge_record().is_none()
        && merged.style().is_empty()
        && merged.meta().tag().is_none()
}

/// Whether `tree`, written in flow style, would lose a comment (#9967): one on a key's own line
/// (`resources: # limits` above a block mapping), a foot comment below an entry, or lines between a
/// key and its value. yq keeps the first as `{r:, # limits`, which it mostly cannot read back.
fn flow_drops_a_comment(tree: &CommentTree) -> bool {
    let below =
        |node: &CommentTree| !node.meta().foot_comment().is_empty() || flow_drops_a_comment(node);
    !tree.meta().value_head().is_empty()
        || !tree.meta().value_foot().is_empty()
        || match tree {
            CommentTree::Leaf(_) | CommentTree::Silent(_) => false,
            CommentTree::Array(_, items) => items.iter().any(below),
            CommentTree::Object(_, fields, keys) => {
                keys.iter()
                    .any(|(key, meta)| meta.shadow_count() > 0 || tree.key_comment(key).is_some())
                    || fields.values().any(below)
            }
        }
}

/// Whether `tree` holds an anchor or alias, on a node or a key, a `<<` merge or a repeated key,
/// none of which a copy carries: its aliases need the first, and `*+` keeps the items of the old
/// sequence with the others.
fn says_what_a_copy_loses(tree: &CommentTree) -> bool {
    tree.anchor_mark().is_some()
        || tree.meta().merge_record().is_some()
        || match tree {
            CommentTree::Leaf(_) | CommentTree::Silent(_) => false,
            CommentTree::Array(_, items) => items.iter().any(says_what_a_copy_loses),
            CommentTree::Object(_, fields, keys) => {
                fields.values().any(says_what_a_copy_loses)
                    || keys.iter().any(|(key, meta)| {
                        meta.shadow_count() > 0
                            || tree.key_anchor(key).is_some()
                            || tree.key_alias(key).is_some()
                    })
            }
        }
}

/// Write the non-empty flow mappings of `tree` in block style, down to the next sequence, as yq
/// does with one a `*` merge brings: it merges their members one by one into new mappings. Unlike
/// [`reshape_presentation::unflow_mappings`] this keeps the comment after the closing brace, which
/// yq prints on a later line.
fn unflow_merged_mappings(value: &OwnedValue, tree: &mut CommentTree) {
    let (OwnedValue::Object(members), CommentTree::Object(meta, nodes, _)) = (value, tree) else {
        return;
    };
    if meta.style == "flow" && !members.is_empty() {
        let block = meta.with_style("");
        meta.set(block);
    }
    for (key, node) in nodes.iter_mut() {
        if let Some(member) = members.get(key.as_str()) {
            unflow_merged_mappings(member, node);
        }
    }
}

/// The right side of `PATH += right` or `PATH = PATH + right`.
fn added_operand<'e>(stage: &'e Expr, doc: &OwnedValue) -> Option<&'e Expr> {
    match strip_parens(stage) {
        Expr::CompoundAssign {
            op: AssignOp::Add,
            value,
            ..
        } => Some(value.as_ref()),
        Expr::Assign { path, value } => match strip_parens(value) {
            Expr::Arithmetic {
                op: ArithOp::Add,
                left,
                right,
                ..
            } if same_static_node(path, left, doc) => Some(right.as_ref()),
            _ => None,
        },
        _ => None,
    }
}

/// The mapping of `doc` at `steps` and its node, unless it is read through an alias or a `<<` merge.
pub(super) fn mapping_read_at<'d>(
    steps: &[TreeStep<'_>],
    doc: &'d OwnedValue,
    tree: &'d CommentTree,
) -> Option<(&'d OwnedValue, &'d CommentTree)> {
    let read = owned_value_at(doc, &meta_path_of(steps))?;
    (matches!(read, OwnedValue::Object(_)) && reached_directly(tree, steps))
        .then(|| (read, tree_node_at(tree, steps)))
}

/// Give the entries that a write adds from a mapping of the document (`.a += .b`, `.a = .a + .b`)
/// the presentation of their nodes ([`propagate_added_entries`], #10145).
///
/// A stage is passed over where another one writes its target, where an earlier one writes what it
/// reads, and where it has several targets and one of them overlaps the read, which yq reads again
/// for each.
#[cold]
#[inline(never)]
fn propagate_added_reads(
    expr: &Expr,
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) {
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    let mut reads = Vec::new();
    for (idx, stage) in stages.iter().enumerate() {
        let Some(right) = added_operand(stage, pristine_value) else {
            continue;
        };
        let resolved = resolve_static_steps(right, pristine_value, true);
        let Some(steps) = static_nav_steps(resolved.as_ref().unwrap_or(right)) else {
            continue;
        };
        if let Some(read) = mapping_read_at(&steps, pristine_value, pristine) {
            reads.push((idx, meta_path_of(&steps), read));
        }
    }
    if reads.is_empty() {
        return;
    }
    let Some(targets): Option<Vec<_>> = stages
        .iter()
        .map(|stage| static_stage_targets(stage, pristine_value, pristine))
        .collect()
    else {
        return;
    };
    for (idx, path, read) in reads {
        let cur = &targets[idx];
        let writes_read =
            |written: &[Vec<MetaPathStep>]| written.iter().any(|at| meta_paths_overlap(at, &path));
        let clash = targets.iter().enumerate().any(|(other, written)| {
            other != idx
                && (target_sets_overlap(cur, written) || (other < idx && writes_read(written)))
        });
        if clash || (cur.len() > 1 && writes_read(cur)) {
            continue;
        }
        for at in cur.iter().filter(|at| **at != path) {
            let steps = meta_path_to_tree_steps(at);
            propagate_added_entries(&steps, value, pristine_value, read, tree);
        }
    }
}

/// Give each entry that `+` takes from `added`, a mapping whose node is `nodes`, into the mapping at
/// `steps` the comment, quoting, tag and style of its node (#10145). `value` is the document after
/// the write and `before` the one it found.
///
/// yq's `+` is shallow. An entry whose key is new comes with its key: the key's quoting, tag and
/// comments. Any other keeps its key with the comments around it and takes the new node whole, so
/// nothing of the old value stays. In a flow mapping the comments are left out: yq breaks the line
/// inside the braces for them.
///
/// Left alone are a target that is reached through an alias or holds a `<<` merge or two entries of
/// one key text (#8161), and an entry whose old or new node says something a copy would lose
/// ([`says_what_a_copy_loses`]) or holds a mis-tagged scalar.
#[cold]
#[inline(never)]
pub(super) fn propagate_added_entries(
    steps: &[TreeStep<'_>],
    value: &OwnedValue,
    before: &OwnedValue,
    (added, nodes): (&OwnedValue, &CommentTree),
    tree: &mut CommentTree,
) {
    let at = meta_path_of(steps);
    let (
        Some(OwnedValue::Object(members)),
        Some(OwnedValue::Object(held)),
        OwnedValue::Object(added),
    ) = (
        owned_value_at(value, &at),
        owned_value_at(before, &at),
        added,
    )
    else {
        return;
    };
    if members.has_shadows()
        || held.has_shadows()
        || added.has_shadows()
        || !reached_directly(tree, steps)
    {
        return;
    }
    let in_flow = (0..=steps.len()).any(|depth| {
        comment_tree_at_path(tree, &steps[..depth]).is_some_and(|around| around.style() == "flow")
    });
    let mut nodes = std::borrow::Cow::Borrowed(nodes);
    if in_flow {
        drop_tree_comments(nodes.to_mut());
    }
    let Some(target) = comment_tree_at_path_or_create_mut(tree, steps) else {
        return; // patchcov: coverage tolerate-line reason="unreachable: the value at the target is there (checked above), and the lookup grows a tree that stops short of it (#10145)"
    };
    if matches!(target, CommentTree::Leaf(_) | CommentTree::Silent(_)) {
        *target = CommentTree::object(target.take_meta(), IndexMap::new(), IndexMap::new());
    }
    let CommentTree::Object(_, fields, keys) = target else {
        return; // patchcov: coverage tolerate-line reason="unreachable: a mapping never has the tree of a sequence (#10145)"
    };
    for (key, new) in added {
        let node = nodes.field(key);
        let Some(entry) = members.get(key).filter(|entry| *entry == new) else {
            continue;
        };
        let replaces = held.contains_key(key);
        let key_meta = nodes.key_meta(key);
        if (!replaces && key_meta.is_none() && node.says_nothing())
            || key == "<<"
            || nodes.key_anchor(key).is_some()
            || nodes.key_alias(key).is_some()
            || says_what_a_copy_loses(node)
            || tree_has_any_mistagged_spelling(node)
            || fields.get(key).is_some_and(says_what_a_copy_loses)
        {
            continue;
        }
        let mut copy = node.clone();
        fit_copy_to_value(&mut copy, entry);
        if replaces {
            let old = (fields.get(key)).map_or_else(NodeMeta::empty, |old| old.meta().clone());
            let (head, foot) = (old.head_comment().to_vec(), old.foot_comment().to_vec());
            let meta = copy.meta().with_head_foot_of(head, foot, &old);
            copy.set_meta(meta);
        } else if let Some(meta) = key_meta {
            *keys.entry_or_default(key.to_owned()) = meta.clone();
        }
        fields.insert(key.to_owned(), copy);
    }
}

/// Drop every comment in `tree`, on its nodes and keys and on lines of their own.
fn drop_tree_comments(tree: &mut CommentTree) {
    if !tree.meta().is_empty() {
        let mut quiet = tree
            .meta()
            .with_head_foot(Vec::new(), Vec::new())
            .with_value_head(Vec::new())
            .with_value_foot(Vec::new());
        quiet.comment = None;
        tree.set_meta(quiet);
    }
    let commented: Vec<String> = match &*tree {
        CommentTree::Object(_, _, keys) => keys
            .iter()
            .filter(|(key, _)| tree.key_comment(key).is_some())
            .map(|(key, _)| key.clone())
            .collect(),
        _ => Vec::new(),
    };
    for key in &commented {
        tree.clear_key_comment(key);
    }
    match tree {
        CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
        CommentTree::Array(_, items) => items.iter_mut().for_each(drop_tree_comments),
        CommentTree::Object(_, fields, _) => fields.values_mut().for_each(drop_tree_comments),
    }
}

/// Apply the presentation of a `*` merge write onto its targets in `tree`: the keys (#9299), and
/// the entries where the target itself is what the merge starts from (#2651).
#[cold]
#[inline(never)]
fn propagate_merge_write_keys(
    expr: &Expr,
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) {
    use reshape_presentation as rp;
    use std::borrow::Cow;
    enum Stage<'a> {
        Assign(&'a Expr, &'a Expr),
        Mul(MergeFlags, &'a Expr),
        Update(Cow<'a, Expr>),
    }
    let mut stages = Vec::new();
    flatten_pipe_stages(expr, &mut stages);
    let Some(all_targets): Option<Vec<_>> = stages
        .iter()
        .map(|s| static_stage_targets(s, pristine_value, pristine))
        .collect()
    else {
        return;
    };
    let has_c = |e: &Expr| {
        jq::walk::any_subexpr(
            e,
            &mut |x| matches!(x, Expr::Arithmetic { op: ArithOp::Mul(f), .. } | Expr::CompoundAssign { op: AssignOp::Mul(f), .. } if f.clobber_tags),
        )
    };
    let input = std::cell::OnceCell::new();
    let trace_doc = |e: &Expr| {
        rp::trace(
            e,
            input.get_or_init(|| (pristine_value.clone(), pristine.clone())),
        )
    };
    // The right side of a `*n` merge. A read in place copies only the node it names, and a literal
    // has nothing for [`propagate_new_entries`].
    let read_new = |right: &Expr| {
        if is_closed_literal(right) {
            return None;
        }
        let Some(steps) = static_nav_steps(right) else {
            return trace_doc(right);
        };
        let read = owned_value_at(pristine_value, &meta_path_of(&steps))?;
        Some((read.clone(), tree_node_at(pristine, &steps).clone()))
    };
    // `added` is the right side of a merge that starts from the target itself.
    let overlay = |at: &[MetaPathStep],
                   (v, m): (&OwnedValue, &CommentTree),
                   t: &mut CommentTree,
                   added: Option<&ResultWithComments>,
                   c,
                   root| {
        if owned_value_at(value, at) == Some(v) {
            let steps = meta_path_to_tree_steps(at);
            // Below an alias or a `<<` merge the entry may belong to another node.
            let added = added.filter(|_| {
                (0..=steps.len()).all(|depth| {
                    comment_tree_at_path(t, &steps[..depth]).is_none_or(|node| {
                        node.alias_name().is_none() && node.meta().merge_record().is_none()
                    })
                })
            });
            if let Some(dst) = comment_tree_at_path_or_create_mut(t, &steps) {
                overlay_merged_keys(dst, m, v);
                if let Some((added, node)) = added {
                    let held = owned_value_at(pristine_value, at);
                    overlay_merged_nodes(dst, m, v, held, (added, node));
                    // `a: {k: 1} # ac` takes the comment of a flow mapping merged into it.
                    if dst.style() == "flow" && m.style() == "flow" && m.own().is_some() {
                        dst.meta_mut().comment.clone_from(&m.meta().comment);
                    }
                }
                if c {
                    overlay_clobbered_tags(dst, m, v, root);
                }
            }
        }
    };
    for (idx, stage) in stages.iter().enumerate() {
        let kind = match strip_parens(stage) {
            Expr::CompoundAssign {
                op: AssignOp::Mul(f),
                value: r,
                ..
            } => Stage::Mul(*f, r),
            Expr::Assign { path, value: r }
                if jq::walk::any_subexpr(r, &mut is_mul_expr)
                    && rp::merge_write_supported(r)
                    && !has_dynamic_target(path) =>
            {
                Stage::Assign(path, r)
            }
            Expr::Update { filter, .. } => {
                let mf =
                    match strip_parens(filter) {
                        f if is_mul_expr(f) => Cow::Borrowed(filter.as_ref()),
                        Expr::CompoundAssign {
                            op: AssignOp::Mul(f),
                            path: p,
                            value: r,
                        } if matches!(strip_parens(p), Expr::Identity) => Cow::Owned(
                            Expr::arithmetic(ArithOp::Mul(*f), Expr::Identity, (**r).clone()),
                        ),
                        _ => continue,
                    };
                if !rp::merge_write_supported(&mf) {
                    continue;
                }
                Stage::Update(mf)
            }
            _ => continue,
        };
        let rhs = match &kind {
            Stage::Assign(_, r) | Stage::Mul(_, r) => Some(*r),
            Stage::Update(_) => None,
        };
        let cur = &all_targets[idx];
        if stages.len() > 1 {
            let prev = &all_targets[..idx];
            let stale =
                idx > 0 && rhs.is_some_and(|r| rhs_may_read_written(r, pristine_value, prev));
            let clash = all_targets
                .iter()
                .enumerate()
                .any(|(j, other)| j != idx && target_sets_overlap(cur, other));
            if stale || clash {
                continue;
            }
        }
        let is_box = |at: &[MetaPathStep]| {
            matches!(
                owned_value_at(value, at),
                Some(OwnedValue::Object(_) | OwnedValue::Array(_))
            )
        };
        if !cur.iter().any(|at| is_box(at)) {
            continue;
        }
        let res = rhs.and_then(|r| resolve_static_steps(r, pristine_value, true));
        match kind {
            Stage::Assign(path, r) => {
                let traced = res.as_ref().unwrap_or(r);
                if let Some((v, m)) = trace_doc(traced) {
                    let right = |only_new| {
                        merge_operands(traced, only_new)
                            .filter(|(left, _)| same_static_node(path, left, pristine_value))
                            .map(|(_, right)| right)
                    };
                    let added = right(false).and_then(trace_doc);
                    let new = right(true).and_then(read_new);
                    for at in cur.iter().filter(|at| is_box(at)) {
                        overlay(at, (&v, &m), tree, added.as_ref(), has_c(r), false);
                        if let Some(new) = &new {
                            propagate_new_entries(at, value, pristine_value, new, tree);
                        }
                    }
                }
            }
            Stage::Mul(flags, r) => {
                let r = res.as_ref().unwrap_or(r);
                let merge_onto = |l: Expr| Expr::arithmetic(ArithOp::Mul(flags), l, r.clone());
                let onto_itself = merge_onto(Expr::Identity);
                let right = |only_new| {
                    merge_operands(&onto_itself, only_new)
                        .filter(|_| rp::merge_write_supported(&onto_itself))
                        .map(|(_, right)| right)
                };
                let added = right(false).and_then(trace_doc);
                // yq reads the right side again for each target, after the writes before it.
                let new = right(true)
                    .filter(|right| {
                        cur.len() == 1
                            || !rhs_may_read_written(
                                right,
                                pristine_value,
                                std::slice::from_ref(cur),
                            )
                    })
                    .and_then(read_new);
                if matches!(strip_parens(stage), Expr::CompoundAssign { path, .. } if has_dynamic_target(path))
                {
                    if let Some(new) = &new {
                        for at in cur.iter().filter(|at| is_box(at)) {
                            propagate_new_entries(at, value, pristine_value, new, tree);
                        }
                    }
                    // yq reads the right side again for each target, after the writes before it.
                    let Some(added) = added.as_ref().filter(|_| {
                        !rhs_may_read_written(r, pristine_value, std::slice::from_ref(cur))
                    }) else {
                        continue;
                    };
                    for at in cur.iter().filter(|at| is_box(at)) {
                        let Some(held) = owned_value_at(pristine_value, at) else {
                            continue;
                        };
                        let node = comment_tree_at_path(pristine, &meta_path_to_tree_steps(at))
                            .cloned()
                            .unwrap_or_else(CommentTree::empty);
                        // Not `trace_doc`, which copies the document for each target.
                        if let Some((v, m)) =
                            rp::merge_pair(&ArithOp::Mul(flags), (held.clone(), node), added)
                        {
                            overlay(at, (&v, &m), tree, Some(added), flags.clobber_tags, true);
                        }
                    }
                    continue;
                }
                for at in cur.iter().filter(|at| is_box(at)) {
                    let lhs = at
                        .is_empty()
                        .then_some(Expr::Identity)
                        .or_else(|| nav_expr_of(at));
                    if let Some((v, m)) = lhs
                        .map(merge_onto)
                        .filter(rp::merge_write_supported)
                        .and_then(|e| trace_doc(&e))
                    {
                        overlay(at, (&v, &m), tree, added.as_ref(), flags.clobber_tags, true);
                    }
                    if let Some(new) = &new {
                        propagate_new_entries(at, value, pristine_value, new, tree);
                    }
                }
            }
            Stage::Update(mf) => {
                let clobber_root = matches!(mf, Cow::Owned(_));
                let right = |only_new| {
                    merge_operands(&mf, only_new)
                        .filter(|(left, _)| matches!(strip_parens(left), Expr::Identity))
                        .map(|(_, right)| right)
                };
                let new_right = right(true).filter(|right| !is_closed_literal(right));
                let right = right(false);
                for at in cur.iter().filter(|at| is_box(at)) {
                    let sub_t = comment_tree_at_path(pristine, &meta_path_to_tree_steps(at))
                        .cloned()
                        .unwrap_or_else(CommentTree::empty);
                    let Some(sub) = owned_value_at(pristine_value, at).map(|v| (v.clone(), sub_t))
                    else {
                        continue;
                    };
                    if let Some((v, m)) = rp::trace(&mf, &sub) {
                        let added = right.and_then(|right| rp::trace(right, &sub));
                        overlay(at, (&v, &m), tree, added.as_ref(), has_c(&mf), clobber_root);
                    }
                    if let Some(new) = new_right.and_then(|right| rp::trace(right, &sub)) {
                        propagate_new_entries(at, value, pristine_value, &new, tree);
                    }
                }
            }
        }
    }
}

/// Whether `key` of the mapping whose node in the document is `node` comes from its `<<` alone.
fn is_inherited(node: &CommentTree, key: &str) -> bool {
    node.meta().merge_record().is_some_and(|record| {
        !record
            .slots
            .iter()
            .any(|slot| matches!(slot, MergeSlotRecord::Local(own) if own == key))
    })
}

/// The mapping literal that the write `write` merges into its target with `*` or `+`, and whether it
/// is `*`, which merges the mappings below it too.
fn merged_literal<'e>(write: &'e Expr, doc: &OwnedValue) -> Option<(bool, &'e Expr)> {
    let compound = |op: &AssignOp| match op {
        AssignOp::Mul(_) => Some(true),
        AssignOp::Add => Some(false),
        _ => None,
    };
    let arithmetic = |op: &ArithOp| match op {
        ArithOp::Mul(_) => Some(true),
        ArithOp::Add => Some(false),
        _ => None,
    };
    let is_input = |e: &Expr| matches!(strip_parens(e), Expr::Identity);
    let (deep, right): (bool, &Expr) = match strip_parens(write) {
        Expr::CompoundAssign { op, value, .. } => (compound(op)?, value),
        Expr::Update { filter, .. } => match strip_parens(filter) {
            Expr::CompoundAssign { op, path, value } if is_input(path) => (compound(op)?, value),
            Expr::Arithmetic {
                op, left, right, ..
            } if is_input(left) => (arithmetic(op)?, right),
            _ => return None,
        },
        Expr::Assign { path, value } => match strip_parens(value) {
            Expr::Arithmetic {
                op, left, right, ..
            } if same_static_node(path, left, doc) => (arithmetic(op)?, right),
            _ => return None,
        },
        _ => return None,
    };
    matches!(strip_parens(right), Expr::Object(_)).then_some((deep, right))
}

/// Forget the comment and style of each key that a lone write of a mapping literal (`.x *= {"s": 2}`,
/// `.x += {"s": 2}`) gives a mapping that had it from its `<<` alone (#10199).
///
/// yq appends such a key as a node of the mapping's own. The reconcile matches a key by its name,
/// and so gave it the presentation of the merge source's. A key that kept the value of the source
/// still folds into the `<<`, which takes an equal presentation, so it is left alone.
///
/// Left alone too are a target at or below an alias, an anchor or an inherited key, whose nodes
/// others repeat; several targets, which may write the source as well; and a key that is quoted for
/// its type.
#[cold]
#[inline(never)]
pub(super) fn forget_overridden_merge_members(
    expr: &Expr,
    value: &OwnedValue,
    (pristine_value, pristine): (&OwnedValue, &CommentTree),
    tree: &mut CommentTree,
) {
    if !is_lone_write(expr) {
        return;
    }
    let Some((deep, right)) = merged_literal(expr, pristine_value) else {
        return;
    };
    let Some(targets) = static_stage_targets(expr, pristine_value, pristine) else {
        return;
    };
    let ([target], Some((literal, nodes))) = (
        targets.as_slice(),
        reshape_presentation::closed_literal_pair(right),
    ) else {
        return;
    };
    let mut at = target.clone();
    let (mut literal, mut nodes) = (&literal, &nodes);
    loop {
        let steps = meta_path_to_tree_steps(&at);
        let own_node = (0..=steps.len()).all(|depth| {
            let node = tree_node_at(pristine, &steps[..depth]);
            node.alias_name().is_none()
                && node.declared_anchor().is_none()
                && !matches!(steps.get(depth), Some(TreeStep::Key(k)) if is_inherited(node, k))
        });
        let (
            true,
            OwnedValue::Object(written),
            Some(OwnedValue::Object(held)),
            Some(OwnedValue::Object(now)),
        ) = (
            own_node,
            literal,
            owned_value_at(pristine_value, &at),
            owned_value_at(value, &at),
        )
        else {
            return;
        };
        let node = tree_node_at(pristine, &steps);
        let overridden: Vec<&str> = written
            .keys()
            .filter(|key| is_inherited(node, key) && !key_reads_as_non_string(key))
            .filter(|key| match (held.get(*key), now.get(*key)) {
                (Some(old), Some(new)) => !new.identical(old),
                _ => false,
            })
            .collect();
        if !overridden.is_empty() {
            if let Some(CommentTree::Object(_, fields, keys)) =
                comment_tree_at_path_or_create_mut(tree, &steps)
            {
                for key in overridden {
                    // The literal's own node: bare, but for the keys it spells as strings (#9303).
                    fields.insert(key.to_owned(), nodes.field(key).clone());
                    if let Some(meta) = keys.get_mut(key) {
                        *meta = KeyMeta::default();
                    }
                }
            }
        }
        // A literal of one key writes nothing beside the mapping below it, such as its source.
        let mut entries = written.iter();
        let (true, Some((key, below)), None) = (deep, entries.next(), entries.next()) else {
            return;
        };
        at.push(MetaPathStep::Key(key.to_string()));
        nodes = nodes.field(key);
        literal = below;
    }
}

/// A write of scalar arithmetic (#9037): `.x = .k + .f`, `.k += .f`, `.k |= . + 1.5`. yq computes it
/// on a copy of the left operand and writes that node as `=` writes a copy, so `!!int 5 # k` plus
/// `1.5` is `!!float 6.5 # k` (`reshape_presentation::scalar_arithmetic_pair`). The write passes
/// left a bare node, or the target's own with the core tag the new value no longer has dropped.
fn propagate_arithmetic_write(
    expr: &Expr,
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) {
    let arith_op = |op: &AssignOp| match op {
        AssignOp::Add => Some(ArithOp::Add),
        AssignOp::Sub => Some(ArithOp::Sub),
        AssignOp::Mul(flags) => Some(ArithOp::Mul(*flags)),
        _ => None,
    };
    let (path, arith) = match strip_parens(expr) {
        Expr::Assign { path, value } => (path, std::borrow::Cow::Borrowed(&**value)),
        Expr::CompoundAssign { op, path, value } => {
            let Some(op) = arith_op(op) else { return };
            let arith = Expr::arithmetic(op, (**path).clone(), (**value).clone());
            (path, std::borrow::Cow::Owned(arith))
        }
        // `. OP literal`: what `|=` computes from the target alone.
        Expr::Update { path, filter } => match strip_parens(filter) {
            Expr::Arithmetic {
                op, left, right, ..
            } if matches!(**left, Expr::Identity) && is_closed_literal(right) => {
                let arith = Expr::arithmetic(*op, (**path).clone(), (**right).clone());
                (path, std::borrow::Cow::Owned(arith))
            }
            _ => return,
        },
        _ => return,
    };
    if !matches!(strip_parens(&arith), Expr::Arithmetic { .. }) {
        return;
    }
    let Some((computed, node)) = scalar_arithmetic_node(&arith, pristine_value, pristine) else {
        return;
    };
    for steps in static_nav_targets(path, true).unwrap_or_default() {
        let at = meta_path_of(&steps);
        if owned_value_at(value, &at) != Some(&computed) {
            continue;
        }
        if node.meta().is_empty() && comment_tree_at_path(tree, &steps).is_none() {
            continue;
        }
        let old = owned_value_at(pristine_value, &at).map(|v| (tree_node_at(pristine, &steps), v));
        if let Some(target) = comment_tree_at_path_or_create_mut(tree, &steps) {
            *target = copied_node(target.meta().clone(), &node, &computed, old);
        }
    }
}

/// The node at `steps`, returning the shared empty leaf for silent fields omitted in sparse trees.
pub(super) fn tree_node_at<'t>(
    mut tree: &'t CommentTree,
    steps: &[TreeStep<'_>],
) -> &'t CommentTree {
    for step in steps {
        tree = match step {
            TreeStep::Key(k) => tree.field(k),
            TreeStep::Index(i) => tree.at_index(*i),
        };
    }
    tree
}

/// The value and node of scalar arithmetic over static reads and literals of `value` (#9037), read
/// in place rather than from a copy of the document: `None` for any other shape or an absent read.
pub(super) fn scalar_arithmetic_node(
    expr: &Expr,
    value: &OwnedValue,
    tree: &CommentTree,
) -> Option<(OwnedValue, CommentTree)> {
    match strip_parens(expr) {
        Expr::Arithmetic {
            op, left, right, ..
        } => reshape_presentation::scalar_arithmetic_pair(
            op,
            &scalar_arithmetic_node(left, value, tree)?,
            &scalar_arithmetic_node(right, value, tree)?,
        ),
        read => reshape_presentation::closed_literal_pair(read).or_else(|| {
            let steps = static_nav_steps(read)?;
            let val = owned_value_at(value, &meta_path_of(&steps))?.clone();
            let node = tree_node_at(tree, &steps).clone();
            Some((val, node))
        }),
    }
}

/// The node a copy reads at `steps` (#9041, #9045). A mapping value's `head_comment` and
/// `foot_comment` are its key's, which a copy does not take; its own comments live in `value_head`
/// (deferred lines, #8783, or an earlier item copy, #9045) and `value_foot` (#9045). Normalising
/// them into `head_comment`/`foot_comment` lets every copy target read the source value's own
/// comments uniformly.
pub(super) fn copy_source(node: &CommentTree, steps: &[TreeStep<'_>]) -> CommentTree {
    let mut node = node.clone();
    let meta = node.meta();
    if matches!(steps.last(), Some(TreeStep::Index(_)))
        || meta.head_comment().is_empty()
            && meta.foot_comment().is_empty()
            && meta.value_head().is_empty()
            && meta.value_foot().is_empty()
    {
        return node;
    }
    let value_head = meta.value_head().to_vec();
    let value_foot = meta.value_foot().to_vec();
    *node.meta_mut() = meta.with_head_foot(value_head, value_foot);
    node
}

/// Advance the tracked pre-stage `(cur_value, cur_tree)` past one stage of a copy chain (#7070),
/// so a later merge-RHS stage (`.b = 1 | .c = .a + "z" | .a = [1]`) traces the document as that
/// stage actually saw it rather than the final mutated result.
fn advance_stage_state(
    (compound_op, path_expr, value_expr): (Option<&AssignOp>, &Expr, &Expr),
    raw_targets: &[Vec<TreeStep<'_>>],
    traced_rhs: Option<&OwnedValue>,
    cur_value: &mut Option<OwnedValue>,
    cur_tree: &mut Option<CommentTree>,
) {
    if cur_value.is_none() {
        *cur_tree = None;
        return;
    }
    let path_targets: Vec<Vec<PathStep>> = raw_targets
        .iter()
        .map(|steps| tree_steps_to_path_steps(steps))
        .collect();
    let prev_val = cur_tree.is_some().then(|| cur_value.clone()).flatten();
    let advanced = cur_value
        .as_mut()
        .is_some_and(|cur| match (compound_op, traced_rhs) {
            (None, Some(rhs)) => path_targets
                .iter()
                .all(|target| set_owned_at(cur, target, rhs.clone()).is_some()),
            (Some(op), Some(rhs)) => {
                let updates: Option<Vec<OwnedValue>> = path_targets
                    .iter()
                    .map(|target| apply_compound_op_owned(op, read_owned_at(cur, target), rhs))
                    .collect();
                updates.is_some_and(|updates| {
                    path_targets
                        .iter()
                        .zip(updates)
                        .all(|(target, next_val)| set_owned_at(cur, target, next_val).is_some())
                })
            }
            (None, None) => advance_owned_assign(cur, &path_targets, value_expr),
            (Some(op), None) => advance_owned_compound(cur, op, &path_targets, value_expr),
        });
    if !advanced {
        *cur_value = None;
        *cur_tree = None;
        return;
    }
    if let (Some(prev_val), Some(next_val), Some(prev_tree)) =
        (prev_val, cur_value.as_ref(), cur_tree.take())
    {
        let stage_expr = match compound_op {
            None => Expr::Assign {
                path: Box::new(path_expr.clone()),
                value: Box::new(value_expr.clone()),
            },
            Some(op) => Expr::CompoundAssign {
                op: *op,
                path: Box::new(path_expr.clone()),
                value: Box::new(value_expr.clone()),
            },
        };
        if let Some(stage_targets) = collect_write_targets(&stage_expr, Some(&prev_val)) {
            let mut next_tree =
                reconcile_presentation(&prev_val, &prev_tree, next_val, &stage_targets);
            propagate_assign_copied_presentation(
                &stage_expr,
                next_val,
                &prev_val,
                &prev_tree,
                &mut next_tree,
            );
            *cur_tree = Some(next_tree);
        }
    }
}

/// Whether `expr` is a `+` or `*` expression whose presentation [`reshape_presentation::trace`]
/// can replay as the right side of an assignment (`.c = .a + null`, `.c = (.a + "z")`, #7070).
pub(super) fn is_assign_merge_rhs(expr: &Expr) -> bool {
    matches!(
        strip_parens(expr),
        Expr::Arithmetic {
            op: ArithOp::Add | ArithOp::Mul(_),
            ..
        }
    ) && reshape_presentation::assign_rhs_supported(expr)
}

/// Collect every static navigation path read as an operand of a `+` / `*` chain (#7070).
fn collect_arith_read_paths(
    expr: &Expr,
    stage_val: Option<&OwnedValue>,
    out: &mut Vec<Vec<MetaPathStep>>,
) {
    match strip_parens(expr) {
        Expr::Arithmetic {
            op: ArithOp::Add | ArithOp::Mul(_),
            left,
            right,
            ..
        } => {
            collect_arith_read_paths(left, stage_val, out);
            collect_arith_read_paths(right, stage_val, out);
        }
        leaf => {
            let resolved = stage_val.and_then(|v| resolve_static_steps(leaf, v, true));
            if let Some(steps) = static_nav_steps(resolved.as_ref().unwrap_or(leaf)) {
                out.push(meta_path_of(&steps));
            }
        }
    }
}

/// Whether the paths `a` and `b` name the same node of `root`.
fn same_static_node(a: &Expr, b: &Expr, root: &OwnedValue) -> bool {
    let a_resolved = resolve_static_steps(a, root, true);
    let b_resolved = resolve_static_steps(b, root, true);
    match (
        static_nav_steps(a_resolved.as_ref().unwrap_or(a)),
        static_nav_steps(b_resolved.as_ref().unwrap_or(b)),
    ) {
        (Some(a), Some(b)) => meta_path_of(&a) == meta_path_of(&b),
        _ => false,
    }
}

/// Take from the copied node `node` what an appended `value` cannot be written with: a quote or
/// block style that would not read back as the same string, which yq's own copy can produce, and an
/// anchor on a key, which would be declared twice.
fn fit_copy_to_value(node: &mut CommentTree, value: &OwnedValue) {
    match value {
        OwnedValue::String(text) => {
            let breaks = text.contains(['\r', '\u{85}', '\u{2028}', '\u{2029}']);
            let unfit = match node.meta().style {
                "single" | "folded" => breaks || text.contains('\n'),
                "literal" => breaks,
                _ => false,
            };
            if unfit {
                node.meta_mut().style = "";
            }
        }
        OwnedValue::Array(items) => {
            if let CommentTree::Array(_, nodes) = node {
                for (node, item) in nodes.iter_mut().zip(items.iter()) {
                    fit_copy_to_value(node, item);
                }
            }
        }
        OwnedValue::Object(members) => {
            for (key, member) in members {
                node.clear_key_anchor(key);
                if let CommentTree::Object(_, fields, _) = node {
                    if let Some(node) = fields.get_mut(key) {
                        fit_copy_to_value(node, member);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Gives the elements a write appends from document nodes those nodes' presentation (#8711):
/// `.a += .c`, `.a += [.b, .c]` and their `.a = .a + ...` forms. yq appends a clone of each node, so
/// quoting and comments come with it. A node appended by itself, not as an item of a sequence, takes
/// the style of the target's first item -- a string its quoting, a mapping flow or block -- (#7070);
/// a number or boolean keeps its own, where yq would quote it into a string.
///
/// #8793: so are the items of a sequence an assignment builds (`.x = [.b, .b]`), from its first
/// slot, and each stage's of a pipe of appends (`.a += .c | .a += .b`). The stages may share a
/// target, but no target may lie inside another and no stage may read a node a stage writes, so
/// every read is the node as the document had it.
///
/// Beside a stage of another kind (`.a += .c | .x = 1`) the appends of a read are placed on their own
/// ([`appends_beside_writes`], #9171). The answer is `false` then: it says nothing of the other stage.
pub(super) fn propagate_appended_copy_presentation(
    expr: &Expr,
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) -> bool {
    let stages: Vec<&Expr> = match strip_parens(expr) {
        Expr::Pipe(parts) => parts.iter().map(strip_parens).collect(),
        lone => vec![lone],
    };
    let several = stages.len() > 1;
    let mut applied = false;
    propagate_appended_copy_presentation_inner(
        stages,
        value,
        pristine_value,
        pristine,
        tree,
        &mut applied,
    );
    if several && !applied {
        if let Some(appends) = appends_beside_writes(expr, pristine_value, pristine) {
            propagate_appended_copy_presentation_inner(
                appends,
                value,
                pristine_value,
                pristine,
                tree,
                &mut false,
            );
        }
    }
    applied
}

/// The stages of the pipe `expr` that append one node of the document to a sequence it holds
/// (`.a += .c`, `.a = .a + .c`), where each other stage is a write or a `del` that leaves those
/// sequences alone and writes no node a later append reads: what they append is then the document's
/// node, after the items the document's sequence has (#9171). `None` where there is none, where a
/// stage does not say what it writes, and in a document with an anchor or an alias, through which a
/// write may reach another node.
#[cold]
#[inline(never)]
fn appends_beside_writes<'e>(
    expr: &'e Expr,
    doc: &OwnedValue,
    nodes: &CommentTree,
) -> Option<Vec<&'e Expr>> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    // Each append with its position, target and read, and the position and region of each write.
    let mut appends = Vec::new();
    let mut writes: Vec<(usize, Vec<MetaPathStep>)> = Vec::new();
    for (at, stage) in stages.into_iter().map(strip_parens).enumerate() {
        if matches!(stage, Expr::Identity) {
            continue;
        }
        if let Some((target, read)) = appended_read(stage, doc) {
            appends.push((at, stage, target, read));
            continue;
        }
        if has_unfollowed_write(stage) {
            return None;
        }
        let path = match stage {
            Expr::Assign { path, .. }
            | Expr::CompoundAssign { path, .. }
            | Expr::AlternativeAssign { path, .. }
            | Expr::Update { path, .. }
            | Expr::Builtin(Builtin::Del(path)) => path.as_ref(),
            _ => return None,
        };
        // Up to the first index: a write to an item may take it out and move those after it.
        writes.extend(write_regions(path, None)?.iter().map(|(steps, _)| {
            let mut region = meta_path_of(steps);
            let keys = region
                .iter()
                .take_while(|step| matches!(step, MetaPathStep::Key(_)))
                .count();
            region.truncate(keys);
            (at, region)
        }));
    }
    if appends.is_empty() || writes.is_empty() || tree_has_anchor_or_alias(nodes) {
        return None;
    }
    // The text of a mis-tagged scalar is dropped after this pass where a write put it.
    let apart = appends.iter().all(|(at, _, target, read)| {
        let (target, source) = (meta_path_of(target), meta_path_of(read));
        writes.iter().all(|(when, region)| {
            !same_node_or_under(region, &target)
                && (when > at || !same_node_or_under(region, &source))
        }) && !comment_tree_at_path(nodes, read).is_some_and(tree_has_any_mistagged_spelling)
    });
    apart.then(|| appends.into_iter().map(|(_, stage, ..)| stage).collect())
}

/// The sequence of `doc` that `stage` appends one node to, and the node it reads.
fn appended_read<'e>(
    stage: &'e Expr,
    doc: &OwnedValue,
) -> Option<(Vec<TreeStep<'e>>, Vec<TreeStep<'e>>)> {
    let (path, read) = match stage {
        Expr::CompoundAssign {
            path,
            op: AssignOp::Add,
            value,
        } => (path.as_ref(), value.as_ref()),
        Expr::Assign { path, value } => match strip_parens(value) {
            Expr::Arithmetic {
                op: ArithOp::Add,
                left,
                right,
                ..
            } if same_static_node(path, left, doc) => (path.as_ref(), right.as_ref()),
            _ => return None,
        },
        _ => return None,
    };
    // A key or an index only the document can name (`.a[-1]`, `.m[1]` on a mapping) is declined. A
    // plain index into a sequence resolves to itself.
    let as_written = |expr: &'e Expr| {
        let steps = static_nav_steps(expr)?;
        let written = meta_path_of(&steps);
        let same = resolve_static_steps(expr, doc, true).is_none_or(|named| {
            static_nav_steps(&named).map(|steps| meta_path_of(&steps)) == Some(written)
        });
        same.then_some(steps)
    };
    let (target, read) = (as_written(path)?, as_written(read)?);
    let grows = matches!(
        owned_value_at(doc, &meta_path_of(&target)),
        Some(OwnedValue::Array(_))
    ) && owned_value_at(doc, &meta_path_of(&read)).is_some_and(|node| !node.is_null());
    grows.then_some((target, read))
}

fn propagate_appended_copy_presentation_inner(
    mut stages: Vec<&Expr>,
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
    applied: &mut bool,
) {
    let lone = stages.len() == 1;
    while stages.len() > 1
        && matches!(
            stages.last(),
            Some(Expr::Builtin(Builtin::Del(p)))
                if static_nav_steps(p).is_some_and(|s| matches!(s.last(), Some(TreeStep::Key(_))))
        )
    {
        stages.pop();
    }
    // Each stage's target, right side, and whether it writes the sequence from its first slot.
    let mut writes = Vec::with_capacity(stages.len());
    for stage in stages {
        let write = match stage {
            Expr::CompoundAssign {
                path,
                op: AssignOp::Add,
                value: right,
            } => (path.as_ref(), right.as_ref(), false),
            Expr::Assign { path, value: sum } => match strip_parens(sum) {
                Expr::Arithmetic {
                    op: ArithOp::Add,
                    left,
                    right,
                    ..
                } if same_static_node(path, left, pristine_value) => {
                    (path.as_ref(), right.as_ref(), false)
                }
                built @ Expr::Array(_) => (path.as_ref(), built, true),
                _ => return,
            },
            _ => return,
        };
        writes.push(write);
    }
    // A negative index or a spelled key names a node of the document as each stage finds it,
    // which only the first stage sees as it was.
    let resolved: Vec<_> = writes
        .iter()
        .map(|&(path, right, _)| {
            (
                resolve_static_steps(path, pristine_value, true),
                resolve_static_steps(right, pristine_value, true),
            )
        })
        .collect();
    if !lone && resolved.iter().any(|(p, r)| p.is_some() || r.is_some()) {
        return;
    }
    // The head and foot comments of a mapping's value are its key's, which yq does not clone.
    let node_at = |read: &[TreeStep<'_>]| {
        let value = owned_value_at(pristine_value, &meta_path_of(read))?;
        let mut node = comment_tree_at_path(pristine, read)?.clone();
        if matches!(read.last(), Some(TreeStep::Key(_))) {
            *node.meta_mut() = node.meta().with_head_foot(Vec::new(), Vec::new());
        }
        Some((value, node))
    };
    // Each stage's target, the reads it copies, each appended element's value and node, whether
    // it was appended by itself, and whether it writes from the first slot.
    let mut plans = Vec::with_capacity(writes.len());
    for (&(path_expr, right, from_start), (resolved_path, resolved_right)) in
        writes.iter().zip(&resolved)
    {
        let path_expr = resolved_path.as_ref().unwrap_or(path_expr);
        let right = strip_parens(resolved_right.as_ref().unwrap_or(right));
        let Some(steps) = static_nav_steps(path_expr) else {
            return;
        };
        // A literal item (`.x = [.b, 1]`) has no node to copy, so its slot stays as it is.
        let (reads, sources, alone): (_, Vec<Option<(&OwnedValue, CommentTree)>>, _) = match right {
            Expr::Array(items) => {
                let mut reads = Vec::new();
                let mut sources = Vec::new();
                for item in comma_items(items) {
                    if matches!(item, Expr::Literal(_)) {
                        sources.push(None);
                        continue;
                    }
                    let Some(read) = static_nav_steps(item) else {
                        return;
                    };
                    // An absent node (`.x = [.b, .zz]`) adds no item in yq mode.
                    if owned_value_at(pristine_value, &meta_path_of(&read)).is_none() {
                        continue;
                    }
                    let Some(source) = node_at(&read) else {
                        return;
                    };
                    sources.push(Some(source));
                    reads.push(read);
                }
                (reads, sources, false)
            }
            Expr::Literal(Literal::String(_)) if lone && !from_start => {
                let src = match owned_value_at(value, &meta_path_of(&steps)) {
                    Some(OwnedValue::Array(items)) => items.last(),
                    _ => None,
                }
                .map(|v| (v, CommentTree::empty()));
                (Vec::new(), vec![src], true)
            }
            _ => {
                // Of a comma, yq appends what its last result leaves.
                let Some(mut reads) = static_nav_targets(right, false) else {
                    return;
                };
                let Some(read) = reads.pop() else {
                    return;
                };
                let Some((read_value, node)) = node_at(&read) else {
                    return;
                };
                let (sources, alone) = match read_value {
                    OwnedValue::Array(items) => (
                        items
                            .iter()
                            .enumerate()
                            .map(|(i, item)| Some((item, node.at_index(i).clone())))
                            .collect(),
                        false,
                    ),
                    _ => (vec![Some((read_value, node))], true),
                };
                (vec![read], sources, alone)
            }
        };
        plans.push((steps, reads, sources, alone, from_start));
    }
    if !lone {
        let overlaps = |a: &[TreeStep<'_>], b: &[TreeStep<'_>]| {
            let (a, b) = (meta_path_of(a), meta_path_of(b));
            a.starts_with(&b) || b.starts_with(&a)
        };
        for (steps, ..) in &plans {
            for (other, reads, ..) in &plans {
                let unrelated = !overlaps(steps, other);
                if !(unrelated || meta_path_of(steps) == meta_path_of(other))
                    || reads.iter().any(|read| overlaps(read, steps))
                {
                    return;
                }
            }
        }
    }
    // Where each stage's elements go: after what its sequence held before it, or from the start.
    // A stage a later one rebuilds the sequence of (`.a += .c | .a = [.b]`) leaves nothing.
    let superseded: Vec<bool> = (0..plans.len())
        .map(|i| {
            plans[i + 1..]
                .iter()
                .any(|p| p.4 && meta_path_of(&p.0) == meta_path_of(&plans[i].0))
        })
        .collect();
    let mut held: Vec<(Vec<MetaPathStep>, usize)> = Vec::new();
    let mut slotted = Vec::with_capacity(plans.len());
    for ((steps, _, sources, alone, from_start), _) in
        plans.into_iter().zip(superseded).filter(|(_, s)| !s)
    {
        let at = meta_path_of(&steps);
        let earlier = held.iter().any(|(path, _)| *path == at);
        let start = if from_start {
            0
        } else if let Some((_, len)) = held.iter().find(|(path, _)| *path == at) {
            *len
        } else {
            let Some(OwnedValue::Array(old)) = owned_value_at(pristine_value, &at) else {
                return;
            };
            old.len()
        };
        let end = start + sources.len();
        match held.iter_mut().find(|(path, _)| *path == at) {
            Some((_, len)) => *len = end,
            None => held.push((at, end)),
        }
        slotted.push((steps, start, sources, alone, from_start, earlier));
    }
    for (at, len) in &held {
        if !matches!(owned_value_at(value, at), Some(OwnedValue::Array(new)) if new.len() == *len) {
            return;
        }
    }
    let rebuilt: Vec<Vec<MetaPathStep>> = slotted
        .iter()
        .filter(|(.., from_start, _)| *from_start)
        .map(|(steps, ..)| meta_path_of(steps))
        .collect();
    for (steps, start, sources, alone, from_start, earlier) in slotted {
        let at = meta_path_of(&steps);
        let Some(OwnedValue::Array(new)) = owned_value_at(value, &at) else {
            return;
        };
        let Some(added) = new.get(start..start + sources.len()) else {
            return;
        };
        if sources
            .iter()
            .zip(added)
            .any(|(source, a)| source.as_ref().is_some_and(|(v, _)| *v != a))
        {
            return;
        }
        // The sequence as this stage finds it: the document's, or what an earlier stage wrote.
        let found = if earlier {
            comment_tree_at_path(tree, &steps)
        } else {
            comment_tree_at_path(pristine, &steps)
        };
        // A comment inside a flow collection cannot be written on its element's line. A sequence
        // written from its first slot over a non-empty flow one stays flow (`.f = [.b]` over
        // `f: ['p']`); an empty one (`n: [] # nn`) becomes a block sequence without its comment.
        let old_items = match owned_value_at(pristine_value, &at) {
            Some(OwnedValue::Array(old)) => Some(old.len()),
            _ => None,
        };
        let written_flow = matches!(
            comment_tree_at_path(tree, &steps),
            Some(node @ CommentTree::Array(..)) if node.style() == "flow"
        );
        let flow = if from_start {
            written_flow && old_items.is_some_and(|len| len > 0)
        } else {
            start > 0 && found.is_some_and(|target| target.style() == "flow")
        };
        // No node for the target is a sequence with nothing to say: its first item is plain.
        let first_style = (!from_start && start > 0)
            .then(|| found.map_or("", |target| target.at_index(0).meta().style));
        // A sequence with no presentation of its own has no item nodes, nor may its parents.
        for depth in 0..=steps.len() {
            let prefix = &steps[..depth];
            let (Some(node), Some(held)) = (
                comment_tree_at_path_or_create_mut(tree, prefix),
                owned_value_at(value, &meta_path_of(prefix)),
            ) else {
                return;
            };
            unfold_members(node, held);
        }
        if from_start && written_flow && old_items == Some(0) && !sources.is_empty() {
            if let Some(node) = comment_tree_at_path_or_create_mut(tree, &steps) {
                node.meta_mut().style = "";
                node.meta_mut().comment = None;
            }
        }
        let mut steps = steps;
        for (slot, source) in (start..).zip(sources) {
            let Some((read, mut copy)) = source else {
                // A literal is written plain, not with the item it replaces.
                if from_start || rebuilt.contains(&at) {
                    steps.push(TreeStep::Index(slot));
                    if let Some(node) = comment_tree_at_path_or_create_mut(tree, &steps) {
                        *node = CommentTree::empty();
                    }
                    steps.pop();
                }
                continue;
            };
            strip_anchor_marks(&mut copy);
            if alone {
                match (read, first_style) {
                    (OwnedValue::String(_), Some(style)) => {
                        // yq writes the restyled string with no `!!str` of its own.
                        if copy.meta().tag() == Some("!!str") {
                            let meta = copy.take_meta();
                            *copy.meta_mut() = meta.with_tag(None);
                        }
                        copy.meta_mut().style = style;
                    }
                    // A mapping takes the collection style of the target's first item: flow after
                    // a `{..}` or `[..]`, block after a scalar or a block collection, and then
                    // its comment goes elsewhere. Into an empty sequence it keeps its own.
                    (OwnedValue::Object(_), Some(style)) => {
                        if style == "flow" {
                            copy.meta_mut().style = "flow";
                        } else {
                            copy.meta_mut().style = "";
                            copy.meta_mut().comment = None;
                        }
                    }
                    _ => {}
                }
            }
            if flow {
                copy.meta_mut().comment = None;
            }
            fit_copy_to_value(&mut copy, read);
            steps.push(TreeStep::Index(slot));
            if let Some(node) = comment_tree_at_path_or_create_mut(tree, &steps) {
                *node = copy;
            }
            steps.pop();
        }
    }
    *applied = true;
}

/// The items of a construction's comma (`[.b, 1, (.c, .d)]`), in order, parentheses dropped.
pub(super) fn comma_items(expr: &Expr) -> Vec<&Expr> {
    match strip_parens(expr) {
        Expr::Comma(items) => items.iter().flat_map(comma_items).collect(),
        item => vec![item],
    }
}

/// The reads a plain assignment's right side copies into its targets, in the order yq writes
/// them: the one static read, or, in a lone assignment, a comma of them (`.c = (.a, .b)`, #8071)
/// that reads no node a target writes, so every read is the node as the document had it.
fn copied_reads<'e>(
    value_expr: &'e Expr,
    lone: bool,
    targets: &[Vec<TreeStep<'_>>],
) -> Option<Vec<Vec<TreeStep<'e>>>> {
    if let Some(steps) = static_nav_steps(value_expr) {
        return Some(vec![steps]);
    }
    if !lone || jq::walk::any_subexpr(value_expr, &mut |e| matches!(e, Expr::Literal(_))) {
        return None;
    }
    let reads = static_nav_targets(value_expr, true)?;
    let overlaps = |a: &[MetaPathStep], b: &[MetaPathStep]| a.starts_with(b) || b.starts_with(a);
    let written: Vec<_> = targets.iter().map(|steps| meta_path_of(steps)).collect();
    reads
        .iter()
        .all(|read| {
            let read = meta_path_of(read);
            written.iter().all(|target| !overlaps(&read, target))
        })
        .then_some(reads)
}

/// Whether the stages `earlier` in a chain leave each node of `reads` as the document came in: they
/// name what they write, and none of it is at, above or below such a node.
fn written_apart(earlier: &[CopyStage<'_>], reads: &[Vec<TreeStep<'_>>]) -> bool {
    let reads: Vec<_> = reads.iter().map(|steps| meta_path_of(steps)).collect();
    let apart = |at: &[MetaPathStep]| !reads.iter().any(|read| same_node_or_under(at, read));
    earlier.iter().all(|stage| match stage {
        CopyStage::Assign(path, _) | CopyStage::AddSub(_, path, _) | CopyStage::Update(path, _) => {
            write_regions(path, None)
                .is_some_and(|regions| regions.iter().all(|(steps, _)| apart(&meta_path_of(steps))))
        }
        CopyStage::Del(steps) => meta_path_of_path_steps(steps).is_some_and(|at| apart(&at)),
    })
}

/// The node a plain assignment leaves at a target from a copy of `source`, the node that reads as
/// `read` (#5249, #5257): `meta` is the target's own as the write found it, and `old` the target's
/// node and value before the write, if it had one.
pub(super) fn copied_node(
    target_meta: NodeMeta,
    source: &CommentTree,
    read: &OwnedValue,
    old: Option<(&CommentTree, &OwnedValue)>,
) -> CommentTree {
    let mut copy = source.clone();
    strip_anchor_marks(&mut copy);
    let mut meta = target_meta;
    if source.meta().comment.is_some() {
        meta.comment.clone_from(&source.meta().comment);
    }
    if matches!(copy, CommentTree::Leaf(_)) {
        meta = copied_scalar_presentation(meta, source, read, old, false);
    } else {
        if copied_container_takes_style(&copy, source, old.map(|(tree, _)| tree)) {
            meta.style = source.meta().style;
            meta = copied_container_tag(meta, source, old);
        }
        // The target's own same-line comment stays beside a copy written on that line, as it
        // does beside a scalar (`c: [1] # tc`), unless the source brings its own.
        if meta.comment.is_none() && meta.style == "flow" {
            meta.comment = old
                .map(|(tree, _)| tree)
                .filter(|tree| matches!(tree, CommentTree::Leaf(_)) || tree.style() == "flow")
                .and_then(|tree| tree.meta().comment.clone());
        }
    }
    *copy.meta_mut() = meta;
    copy
}

/// Give `copy`, made from the mapping `source`, the `<<: *anchor` entries `source` was written with
/// (#2505): yq copies them as they stand (`.new = .web` over `web: {<<: *base}`). Only what may be
/// written: [`enforce_anchor_soundness`] writes the keys out instead where the anchor does not come
/// first, or where the text would not read back as the value.
///
/// Not when a stage of `later` may replace the copy, at `at`, and not for an `expr` that writes
/// metadata: `explode` leaves the merges it wrote out listed here, and a style or a comment set on
/// a merged key of the copy is the anchor's in yq.
fn copy_merge_record(
    expr: &Expr,
    later: &[CopyStage<'_>],
    at: &[MetaPathStep],
    source: &CommentTree,
    copy: &mut CommentTree,
) {
    if let Some(record) = source.meta().merge_record() {
        if only_written_below(later, at)
            && !jq::walk::any_subexpr(expr, &mut |e| matches!(e, Expr::MetaAssign { .. }))
        {
            copy.meta_mut().set_merge_record(record.clone());
        }
    }
}

/// The copy of a mapping with a `<<: *anchor` that the stages `later` go on to write below
/// (`.new = .web | .new.port = 9`, #2505): `source`, which read as `read`, brought to the value the
/// target at `steps` ends with. `before` is the document the filter found.
///
/// A member those stages add, and what a mapping or a sequence that they write whole holds, is left
/// as the reconcile made it: which of its nodes are new is not known here.
#[cold]
#[inline(never)]
fn copy_merging_node_written_below(
    expr: &Expr,
    later: &[CopyStage<'_>],
    steps: &[TreeStep<'_>],
    (source, read): (&CommentTree, &OwnedValue),
    value: &OwnedValue,
    before: (&OwnedValue, &CommentTree),
    tree: &mut CommentTree,
) -> bool {
    let at = meta_path_of(steps);
    let Some(now) = owned_value_at(value, &at) else {
        return false;
    };
    let (OwnedValue::Object(held), OwnedValue::Object(members)) = (read, now) else {
        return false;
    };
    // A key twice, or a `<<` that the anchor itself merges, is more than a member at a time.
    let plain = |map: &ObjectMap| !map.has_shadows() && !map.contains_key("<<");
    if source.meta().merge_record().is_none() || now == read || !plain(held) || !plain(members) {
        return false;
    }
    let old = comment_tree_at_path(before.1, steps).zip(owned_value_at(before.0, &at));
    let Some(target) = comment_tree_at_path_or_create_mut(tree, steps) else {
        return false; // patchcov: coverage tolerate-line reason="unreachable: the value at the target exists (checked above), and the tree stops short of it only at a leaf, which the lookup grows (#2505)"
    };
    let mut copy = copied_node(target.meta().clone(), source, read, old);
    copy_merge_record(expr, later, &at, source, &mut copy);
    {
        let mut meta = copy.meta_mut();
        let Some(record) = meta.merge_record_mut() else {
            return false;
        };
        record.slots.retain(|slot| match slot {
            MergeSlotRecord::Local(key) => members.contains_key(key),
            MergeSlotRecord::Merge(_) => true,
        });
    }
    // Whether a stage deletes the member `path` or, with `below`, something in it.
    let deletes = |path: &[MetaPathStep], below: bool| {
        later.iter().any(|stage| {
            matches!(stage, CopyStage::Del(steps) if meta_path_of_path_steps(steps)
                .is_some_and(|gone| gone.starts_with(path) && (below || gone.len() == path.len())))
        })
    };
    let mut node = reconcile_presentation(read, &copy, now, &[]);
    if let CommentTree::Object(_, nodes, keys) = &mut node {
        for (key, member) in members {
            let mut path = at.clone();
            path.push(MetaPathStep::Key(key.to_owned()));
            // A key deleted and written again is a new member.
            let copied = held.get(key).filter(|_| !deletes(&path, false));
            let containers = matches!(
                (copied, member),
                (Some(OwnedValue::Object(_)), OwnedValue::Object(_))
                    | (Some(OwnedValue::Array(_)), OwnedValue::Array(_))
            );
            let written_whole = || deletes(&path, true) || !only_written_below(later, &path);
            if copied.is_none() {
                nodes.insert(key.to_owned(), target.field(key).clone());
                if let Some(meta) = target.key_meta(key) {
                    *keys.entry_or_default(key.to_owned()) = meta.clone();
                }
            } else if containers && copied != Some(member) && written_whole() {
                // The node stays, with its comment and style, and what it holds is new.
                let mut whole = target.field(key).clone();
                if let Some(kept) = nodes.get(key) {
                    let mut meta = kept.meta().clone();
                    meta.clear_merge_record();
                    *whole.meta_mut() = meta;
                }
                nodes.insert(key.to_owned(), whole);
            }
        }
    }
    *target = node;
    true
}

/// Whether each stage of `later` leaves the node at `at` in place: it writes elsewhere, or a member
/// or an item below it other than a `<<`.
fn only_written_below(later: &[CopyStage<'_>], at: &[MetaPathStep]) -> bool {
    let below = |path: &[MetaPathStep]| {
        !same_node_or_under(path, at)
            || path
                .get(at.len())
                .is_some_and(|step| !matches!(step, MetaPathStep::Key(key) if key == "<<"))
    };
    later.iter().all(|stage| {
        let path = match stage {
            CopyStage::Update(_, filter) if matches!(strip_parens(filter), Expr::Identity) => {
                return true;
            }
            CopyStage::Assign(path, _)
            | CopyStage::AddSub(_, path, _)
            | CopyStage::Update(path, _) => *path,
            CopyStage::Del(steps) => {
                return meta_path_of_path_steps(steps).is_some_and(|path| below(&path));
            }
        };
        write_regions(path, None)
            .is_some_and(|regions| regions.iter().all(|(steps, _)| below(&meta_path_of(steps))))
    })
}

/// `expr` with the steps of its static navigation that only `root` can name resolved: each spelled
/// integer key ([`resolve_spelled_brackets`], #7999) and then each negative array index
/// ([`resolve_negative_indices`], #5407). `None` when it names neither.
pub(super) fn resolve_static_steps(expr: &Expr, root: &OwnedValue, for_copy: bool) -> Option<Expr> {
    let spelled = resolve_spelled_brackets(expr, root, for_copy);
    let named = spelled.as_ref().unwrap_or(expr);
    resolve_negative_indices(named, root).or(spelled)
}

/// `expr` with each spelled integer key of its static navigation (`.m[0x1]`, `.s[01]`, #7999)
/// replaced by the step it names in `root`, as the evaluator reads it: the field of its text on a
/// mapping, the index of its value anywhere else. For the comment and quoting copy (`for_copy`,
/// #8071) a plain index on a mapping (`.m[1]`) names the field of its text the same way, and a
/// comma may nest or hold a branch with no spelled key; the alias passes resolve only a flat comma
/// of spelled navigation, as before #8071. `None` when it holds none, or one is reached
/// through a step this walk does not follow (only fields, indexes and pipes, parentheses and a
/// comma of them are), which [`static_nav_steps`] then reads as the index of its value.
pub(super) fn resolve_spelled_brackets(
    expr: &Expr,
    root: &OwnedValue,
    for_copy: bool,
) -> Option<Expr> {
    /// `expr` rewritten, and the node it lands on (`None` past the document).
    fn walk<'v>(
        expr: &Expr,
        node: Option<&'v OwnedValue>,
        for_copy: bool,
    ) -> Option<(Expr, Option<&'v OwnedValue>)> {
        let child = |step: &Expr, node: Option<&'v OwnedValue>| match (step, node) {
            (Expr::Field(name), Some(OwnedValue::Object(fields))) => fields.get(name.as_str()),
            (Expr::Index { idx, .. }, Some(OwnedValue::Array(items))) => {
                items.get(resolved_index(*idx, items.len())?)
            }
            _ => None,
        };
        match expr {
            Expr::Identity => Some((Expr::Identity, node)),
            // An index on a mapping is the key of its text, as a spelled key is (`.m[1]`, #8071).
            Expr::Index { idx, key: None }
                if for_copy && *idx >= 0 && matches!(node, Some(OwnedValue::Object(_))) =>
            {
                let step = Expr::Field(idx.to_string());
                let next = child(&step, node);
                Some((step, next))
            }
            Expr::Field(_) | Expr::Index { .. } => Some((expr.clone(), child(expr, node))),
            Expr::Paren(inner) => walk(inner, node, for_copy).map(|(e, at)| (Expr::paren(e), at)),
            Expr::Pipe(stages) => {
                let mut out = Vec::with_capacity(stages.len());
                let mut at = node;
                for stage in stages {
                    let (e, next) = walk(stage, at, for_copy)?;
                    out.push(e);
                    at = next;
                }
                Some((Expr::pipe(out), at))
            }
            Expr::IndexExpr { .. } => {
                let (target, step, at) = if let Some((target, text)) = expr.literal_bracket_key() {
                    let (target, at) = walk(target, node, for_copy)?;
                    (target, Expr::Field(text.to_string()), at)
                } else {
                    let (target, idx, text) = expr.spelled_int_bracket()?;
                    let (target, at) = walk(target, node, for_copy)?;
                    let step = match at {
                        Some(OwnedValue::Object(_)) => Expr::Field(text.to_string()),
                        _ => Expr::index(idx),
                    };
                    (target, step, at)
                };
                let next = child(&step, at);
                let resolved = if matches!(target, Expr::Identity) {
                    step
                } else {
                    Expr::pipe(vec![target, step])
                };
                Some((resolved, next))
            }
            _ => None,
        }
    }
    /// `expr` resolved when it is a comma of navigation, parenthesized or not and nested or not: a
    /// comma has no one node to continue from, so it is only taken whole, at the top
    /// (`(.m[0x1], (.m[01], .m[1])) = ...`). A branch with no spelled key is kept as it is written
    /// (`(.m[0x1], 1) = ...`, #8071): what it names is judged where it is read. Both only for the
    /// copy; otherwise every branch is walked, so a nested comma or a literal leaves it unresolved.
    fn top(expr: &Expr, root: &OwnedValue, for_copy: bool) -> Option<Expr> {
        match expr {
            Expr::Paren(inner) if matches!(**inner, Expr::Comma(_) | Expr::Paren(_)) => {
                top(inner, root, for_copy).map(Expr::paren)
            }
            Expr::Comma(items) => {
                let resolved = items
                    .iter()
                    .map(|item| match (for_copy, has_spelled(item, for_copy)) {
                        (true, true) => top(item, root, for_copy),
                        (true, false) => Some(item.clone()),
                        (false, _) => walk(item, Some(root), for_copy).map(|(e, _)| e),
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(Expr::Comma(resolved))
            }
            _ => walk(expr, Some(root), for_copy).map(|(e, _)| e),
        }
    }
    fn has_spelled(expr: &Expr, for_copy: bool) -> bool {
        jq::walk::any_subexpr(expr, &mut |e| {
            e.static_bracket_target().is_some()
                || (for_copy && matches!(e, Expr::Index { idx, key: None } if *idx >= 0))
        })
    }
    if !has_spelled(expr, for_copy) {
        return None;
    }
    top(expr, root, for_copy)
}

/// Whether any target writes at an anchor declaration or strictly under an anchor/alias/merge
/// in `pristine`, so a non-alias-aware `cur_value` snapshot can no longer predict array lengths.
pub(super) fn writes_through_pristine_alias(
    pristine: &CommentTree,
    targets: &[Vec<TreeStep<'_>>],
) -> bool {
    targets.iter().any(|steps| {
        (0..steps.len()).any(|d| {
            comment_tree_at_path(pristine, &steps[..d]).is_some_and(|n| {
                n.anchor_mark().is_some()
                    || n.meta().merge_record().is_some()
                    || is_tree_merge_key(n)
            })
        }) || comment_tree_at_path(pristine, steps)
            .is_some_and(|n| matches!(n.anchor_mark(), Some(AnchorMark::Declares(_))))
    })
}

/// `expr` with each negative array index of its static navigation counted from the end of the
/// array in `root`, or `None` when it names none or one cannot be resolved (#5407).
///
/// Only a chain of fields and indices is read (`.a[-1]`, `.a.b[-2]`, a comma or parenthesis of
/// them); anything else stops the walk, and a negative index past it stays negative, which
/// [`static_nav_steps`] then declines.
fn resolve_negative_indices(expr: &Expr, root: &OwnedValue) -> Option<Expr> {
    match expr {
        Expr::Index { idx, .. } if *idx < 0 => match root {
            OwnedValue::Array(items) => Some(Expr::index(resolve_index(*idx, items.len())? as i64)),
            _ => None,
        },
        Expr::Paren(inner) => {
            resolve_negative_indices(inner, root).map(|e| Expr::Paren(Box::new(e)))
        }
        Expr::Comma(items) => {
            let resolved: Vec<Option<Expr>> = items
                .iter()
                .map(|item| resolve_negative_indices(item, root))
                .collect();
            resolved.iter().any(Option::is_some).then(|| {
                Expr::Comma(
                    items
                        .iter()
                        .zip(resolved)
                        .map(|(item, new)| new.unwrap_or_else(|| item.clone()))
                        .collect(),
                )
            })
        }
        Expr::Pipe(stages) => {
            let mut current = Some(root);
            let mut changed = false;
            let mut out = Vec::with_capacity(stages.len());
            for stage in stages {
                match stage {
                    Expr::Field(name) => {
                        current = match current {
                            Some(OwnedValue::Object(map)) => map.get(name.as_str()),
                            _ => None,
                        };
                        out.push(stage.clone());
                    }
                    Expr::Index { idx, .. } => {
                        let array = match current {
                            Some(OwnedValue::Array(items)) => Some(items),
                            _ => None,
                        };
                        if *idx < 0 {
                            let len = i64::try_from(array?.len()).ok()?;
                            let resolved = len.checked_add(*idx).filter(|i| *i >= 0)?;
                            out.push(Expr::Index {
                                idx: resolved,
                                key: None,
                            });
                            current =
                                array.and_then(|items| items.get(usize::try_from(resolved).ok()?));
                            changed = true;
                        } else {
                            current =
                                array.and_then(|items| items.get(usize::try_from(*idx).ok()?));
                            out.push(stage.clone());
                        }
                    }
                    other => {
                        current = None;
                        out.push(other.clone());
                    }
                }
            }
            changed.then(|| Expr::Pipe(out.into()))
        }
        _ => None,
    }
}

/// Whether the run's filter [`is_one_copy`]. One flag for the run, as `-P` is.
///
/// A copied date is written plain only then (#10051). After it, nothing but the text says what the
/// node is, so a string that another stage writes there (`.a = .b | .a = "2025-01-01"`), or one that
/// an earlier stage wrote where the copy reads, would print as a date.
pub(super) static ONE_COPY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Whether `expr` is one copy or one `*` merge of nodes as the document, the environment or the
/// filter's own literals spell them, and nothing else: `.a = .b`, `.a = env(X)`, `.a *= .b`,
/// `.a * .b`, `select(fi == 0) * select(fi == 1)` or `. as $i ireduce ({}; . * $i)`. The targets of
/// one `=` from a read may be picked as it runs (`.a[].b = .c`, `(.a[] | select(.b == 1)) = .c`), and
/// so may the read (`.a = (.b // .c)`): each target still takes one node of the document, and a
/// literal that `//` falls back to is marked as a string.
pub(super) fn is_one_copy(expr: &Expr) -> bool {
    fn literal(expr: &Expr) -> bool {
        is_closed_literal(expr)
            && !jq::walk::any_subexpr(expr, &mut |e| matches!(e, Expr::Arithmetic { .. }))
    }
    fn node(expr: &Expr) -> bool {
        match strip_parens(expr) {
            Expr::Builtin(Builtin::EnvObject(_)) => true,
            Expr::Object(entries) => entries.iter().all(|e| {
                let named = match &e.key {
                    ObjectKey::Literal(_) => true,
                    ObjectKey::Expr(key) => literal(key),
                    ObjectKey::Bare => false,
                };
                named && node(&e.value)
            }),
            read => static_nav_steps(read).is_some() || literal(read),
        }
    }
    // The documents of a run, told apart by `fi`, `di` and the like.
    fn document(expr: &Expr) -> bool {
        matches!(strip_parens(expr), Expr::Builtin(Builtin::Select(test))
            if matches!(strip_parens(test), Expr::Compare { left, right, .. }
                if matches!(**left, Expr::Builtin(_)) && literal(right)))
    }
    fn merge(expr: &Expr) -> Option<(&Expr, &Expr)> {
        match strip_parens(expr) {
            Expr::Arithmetic {
                op: ArithOp::Mul(_),
                left,
                right,
                ..
            } => Some((left, right)),
            _ => None,
        }
    }
    // A target `expand_iterated_targets` can name: navigation, `.[]` and a `select` that only reads.
    fn target(expr: &Expr) -> bool {
        match expr {
            Expr::Paren(inner) | Expr::Optional(inner) => target(inner),
            Expr::Pipe(stages) => stages.iter().all(target),
            Expr::Comma(items) => items.iter().all(target),
            Expr::Iterate => true,
            Expr::Builtin(Builtin::Select(test)) => is_pure_target_expr(test),
            step => static_nav_steps(step).is_some(),
        }
    }
    fn read(expr: &Expr) -> bool {
        match strip_parens(expr) {
            Expr::Alternative(left, right) => {
                (read(left) || literal(left)) && (read(right) || literal(right))
            }
            nav => static_nav_steps(nav).is_some(),
        }
    }
    match strip_parens(expr) {
        Expr::Assign { path, value } if target(path) && read(value) => true,
        Expr::Assign { path, value }
        | Expr::CompoundAssign {
            op: AssignOp::Mul(_),
            path,
            value,
        } => static_nav_targets(path, false).is_some() && node(value),
        Expr::Update { path, filter } => {
            static_nav_targets(path, false).is_some()
                && matches!(strip_parens(filter), Expr::Builtin(Builtin::EnvObject(_)))
        }
        Expr::Reduce {
            input,
            init,
            update,
            ..
        } => {
            matches!(**input, Expr::Identity)
                && literal(init)
                && merge(update).is_some_and(|(left, right)| {
                    matches!(left, Expr::Identity) && matches!(right, Expr::Var(_))
                })
        }
        other => merge(other).is_some_and(|(left, right)| {
            (node(left) || document(left)) && (node(right) || document(right))
        }),
    }
}

/// The type yq gives a scalar with no tag of its own: a plain one is what its text reads as
/// (`2024-06-01` is a `!!timestamp` and `0b11` an `!!int`, which the value holds as strings,
/// #10051). A quoted one, and one the filter wrote (`TimeMark::Text`), is the value's type.
///
/// Only in a run of [`ONE_COPY`]; the value's type in any other.
pub(super) fn untagged_scalar_type(value: &OwnedValue, style: &str) -> &'static str {
    match value {
        OwnedValue::String(text)
            if style.is_empty()
                && text.time_mark() != jq::TimeMark::Text
                && ONE_COPY.load(std::sync::atomic::Ordering::Relaxed) =>
        {
            go_yaml_resolved_tag(text)
        }
        _ => core_tag_of(value),
    }
}

/// What a scalar copied by a plain assignment takes of the source's quoting and explicit tag
/// (#5257), given the target as it was before the write. `meta` is the target's meta as the
/// write left it (its own comment, and the quoting and tag it kept).
///
/// go-yaml's `Set` takes the source's style when the target is new, is not a scalar, is written
/// plain with no tag, or changes type (`str` to `int`), and otherwise keeps its own, so
/// `.c = .b` over `c: "old"` stays double-quoted whatever `b` was and over `c: old` becomes
/// `b`'s `'q'`. The tag is the source's, except that a custom tag on the target stays
/// (`!foo old` takes `b: x` as `!foo x`). A custom tag does not count towards the type: it is
/// the type of the text, as for an untagged scalar.
pub(super) fn copied_scalar_presentation(
    meta: NodeMeta,
    source: &CommentTree,
    read: &OwnedValue,
    old: Option<(&CommentTree, &OwnedValue)>,
    clobber_tags: bool,
) -> NodeMeta {
    fn scalar_type<'a>(tree: &'a CommentTree, value: &OwnedValue) -> &'a str {
        match tree.meta().tag() {
            Some(tag) if !is_custom_tag(tag) => tag,
            Some(_) if matches!(value, OwnedValue::String(_)) => {
                value.as_str().map_or("!!str", go_yaml_resolved_tag)
            }
            _ => tree
                .meta()
                .spelling()
                .and_then(succinctly::jq::yq_bad_int_spelling)
                .unwrap_or_else(|| untagged_scalar_type(value, tree.meta().style)),
        }
    }
    let old_scalar = old.filter(|(tree, value)| {
        matches!(tree, CommentTree::Leaf(_))
            && !matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_))
    });
    let source_type = scalar_type(source, read);
    let takes_style = match old_scalar {
        None => true,
        Some((tree, value)) => copy_takes_style(
            tree.meta().style.is_empty() && tree.meta().tag().is_none(),
            scalar_type(tree, value),
            source_type,
        ),
    };
    fn bad(m: &NodeMeta) -> Option<&str> {
        m.spelling()
            .filter(|s| succinctly::jq::yq_bad_int_spelling(s).is_some())
    }
    let src_bad = bad(source.meta());
    // The write saw the value change type and dropped the target's quoting and core tag, which a
    // source of the target's own type leaves: `!!timestamp "2020-01-01"` takes `2024-06-01` as
    // `!!timestamp "2024-06-01"` (#10051).
    let typed_by_text = source.meta().tag().is_none() && source_type != core_tag_of(read);
    let mut meta = meta;
    if let (false, true, Some((t, _))) =
        (takes_style, src_bad.is_some() || typed_by_text, old_scalar)
    {
        meta = meta
            .with_style(t.meta().style)
            .with_tag(t.meta().tag().map(str::to_string));
    }
    let tag = copied_tag_with_clobber(
        old_custom_tag(old),
        source.meta().tag(),
        meta.tag(),
        takes_style,
        clobber_tags,
        source_type,
    )
    .map(str::to_string);
    let meta = if takes_style {
        let m = meta.with_style(source.meta().style);
        if src_bad.is_some() || bad(&m).is_some() {
            m.with_spelling(src_bad.map(str::to_string))
        } else {
            m
        }
    } else {
        meta
    };
    meta.with_tag(tag)
}

/// Whether go-yaml's `Set` takes the source scalar's style: the target is written plain with no
/// tag, or the copy changes its type.
pub(super) fn copy_takes_style(
    target_is_plain: bool,
    target_type: &str,
    source_type: &str,
) -> bool {
    target_is_plain || target_type != source_type
}

/// The explicit tag a copy over a scalar leaves: a custom tag on the target stays, a custom one on
/// the source comes across whatever the quoting does, and a core one only rides along with the
/// style that spells it, so the target otherwise keeps `kept`.
pub(super) fn copied_tag<'a>(
    target_custom: Option<&'a str>,
    source: Option<&'a str>,
    kept: Option<&'a str>,
    takes_style: bool,
) -> Option<&'a str> {
    match (target_custom, source) {
        (Some(tag), _) => Some(tag),
        (None, Some(tag)) if is_custom_tag(tag) => Some(tag),
        (None, tag) if takes_style => tag,
        (None, _) => kept,
    }
}

pub(super) fn copied_tag_with_clobber<'a>(
    target_custom: Option<&'a str>,
    source: Option<&'a str>,
    kept: Option<&'a str>,
    takes_style: bool,
    clobber_tags: bool,
    source_resolved_type: &'a str,
) -> Option<&'a str> {
    if clobber_tags && target_custom.is_some() {
        match source {
            Some(tag) if is_custom_tag(tag) => Some(tag),
            tag if takes_style => tag,
            tag => tag.or(Some(source_resolved_type)),
        }
    } else {
        copied_tag(target_custom, source, kept, takes_style)
    }
}

/// A custom tag on the target node as it was before the write, which a copy leaves in place.
fn old_custom_tag<'a>(old: Option<(&'a CommentTree, &OwnedValue)>) -> Option<&'a str> {
    old.and_then(|(tree, _)| tree.meta().tag())
        .filter(|tag| is_custom_tag(tag))
}

/// Whether a container copied by a plain assignment takes the source's style and tag, as opposed
/// to keeping the target's own (#5257). Same rule as for a scalar: the source's when the target
/// is new, an alias, empty, of another kind or of another type (a tag names a container's type),
/// or is block-styled with no tag; so a flow `[1]` over a plain block `c` is flow, over
/// `c: !!seq` with its block layout it is block, and over a flow `c` it is flow.
fn copied_container_takes_style(
    copy: &CommentTree,
    source: &CommentTree,
    old: Option<&CommentTree>,
) -> bool {
    // A `Silent` tree never reaches a plain assignment's copy: the snapshot is not collapsed
    // for one (`assign_reads_tree_by_shape`).
    let kind = match copy {
        CommentTree::Array(..) => "!!seq",
        CommentTree::Object(..) => "!!map",
        CommentTree::Leaf(_) | CommentTree::Silent(_) => return false,
    };
    let non_empty_of_kind = |old: &CommentTree| match (old, copy) {
        (CommentTree::Array(_, items), CommentTree::Array(..)) => !items.is_empty(),
        (CommentTree::Object(_, fields, _), CommentTree::Object(..)) => !fields.is_empty(),
        _ => false,
    };
    match old {
        Some(old) if old.alias_name().is_none() && non_empty_of_kind(old) => {
            old.meta().tag().unwrap_or(kind) != source.meta().tag().unwrap_or(kind)
                || (old.meta().style.is_empty() && old.meta().tag().is_none())
        }
        _ => true,
    }
}

/// The tag a container copied by a plain assignment takes (#5257): the source's, unless the
/// target already carried a custom tag, which stays (`c: !bar [9]` takes `b: [1]` as `!bar [1]`).
fn copied_container_tag(
    meta: NodeMeta,
    source: &CommentTree,
    old: Option<(&CommentTree, &OwnedValue)>,
) -> NodeMeta {
    let tag = old_custom_tag(old).or_else(|| source.meta().tag());
    meta.with_tag(tag.map(str::to_string))
}

/// Drop every anchor declaration and alias mark at or under `node`.
fn strip_anchor_marks(node: &mut CommentTree) {
    if node.anchor_mark().is_some() {
        node.meta_mut().clear_alias_mark();
    }
    node.clear_own_key_anchors(false);
    match node {
        CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
        CommentTree::Array(_, items) => items.iter_mut().for_each(strip_anchor_marks),
        CommentTree::Object(_, fields, keys) => {
            fields.values_mut().for_each(strip_anchor_marks);
            for km in keys.values_mut() {
                km.shadows_mut().iter_mut().for_each(strip_anchor_marks);
            }
        }
    }
}
