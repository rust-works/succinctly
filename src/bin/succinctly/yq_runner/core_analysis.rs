//! What [`evaluate_yaml_cursor_core`] works out about a program before it evaluates it: the
//! document's aliases, the metadata writes, and which nodes a write touches.
//!
//! The write analysis has two halves, [`Rewrites`] and [`WriteAnalysis`], because the core enters
//! the alias table between them: the first must not see it, and the second must.

use super::*;

/// The document before evaluation, for the alias table.
pub(super) struct AliasContext {
    pub(super) pristine: OwnedValue,
    pub(super) groups: Vec<alias_identity::AliasGroup>,
    pub(super) merged: Vec<jq::MergedMember>,
    pub(super) merged_mappings: Vec<jq::MergedMapping>,
    /// [`deletes_before_it_writes`] holds, and nothing follows the last `del` (#9310).
    pub(super) ends_in_del: bool,
}

impl AliasContext {
    /// The context of the document at `cursor`, whose value is `pristine`, for a run of `expr`.
    pub(super) fn new<W: AsRef<[u64]> + Clone>(
        pristine: OwnedValue,
        cursor: YamlCursor<'_, W>,
        expr: &Expr,
    ) -> Self {
        let mut gives_back = deletes_before_it_writes(expr);
        let (merged, mut merged_mappings) = if gives_back.is_some() {
            succinctly::yaml::collect_merge_info_with_overridden(cursor)
        } else {
            succinctly::yaml::collect_merge_info(cursor)
        };
        if gives_back
            .as_ref()
            .is_some_and(|run| !run.writes_beside_merges(&pristine, &merged_mappings))
        {
            gives_back = None;
            for mapping in &mut merged_mappings {
                mapping.overridden.clear();
            }
        }
        Self {
            pristine,
            groups: collect_alias_groups(cursor),
            merged,
            merged_mappings,
            ends_in_del: gives_back.is_some_and(|run| run.ends_in_del),
        }
    }

    /// The table the evaluator's write entry points read.
    pub(super) fn table(&self) -> alias_identity::AliasTable {
        alias_identity::AliasTable::from_groups(self.groups.clone())
            .with_merged(self.merged.clone())
            .with_merged_mappings(self.merged_mappings.clone())
            .with_pristine(self.pristine.clone())
    }
}

/// A program whose `del` of a `<<` can give back the values it overrode with no write undone
/// (#9310), if the document agrees ([`Self::writes_beside_merges`]).
struct DelRun<'e> {
    /// The keys of the document that it writes before its last `del`.
    written: Vec<&'e str>,
    /// Whether nothing follows the last `del`.
    ends_in_del: bool,
}

impl DelRun<'_> {
    /// Whether no early write can reach a mapping with a `<<`: each is to a scalar or a new key of
    /// the document, whose root merges nothing. An alias to a mapping reads as that mapping here.
    fn writes_beside_merges(&self, doc: &OwnedValue, mappings: &[jq::MergedMapping]) -> bool {
        if self.written.is_empty() {
            return true;
        }
        let OwnedValue::Object(fields) = doc else {
            return false;
        };
        let holds_nodes =
            |v: &OwnedValue| matches!(v, OwnedValue::Object(_) | OwnedValue::Array(_));
        !mappings.iter().any(|mm| mm.mapping.is_empty())
            && !self
                .written
                .iter()
                .any(|key| fields.get(key).is_some_and(holds_nodes))
    }
}

/// The key that `stage` writes in its input, if it is no more than `.key = literal` (or `|=`, `+=`
/// and its kin).
fn literal_key_write(stage: &Expr) -> Option<&str> {
    let (path, value) = match stage {
        Expr::Assign { path, value } | Expr::CompoundAssign { path, value, .. } => (path, value),
        Expr::Update { path, filter } => (path, filter),
        _ => return None,
    };
    match (strip_parens(path), strip_parens(value)) {
        (Expr::Field(key), Expr::Literal(_)) if key != "<<" => Some(key.as_str()),
        _ => None,
    }
}

/// The [`DelRun`] of `expr`, where every `del` runs on the document as it was read, but for earlier
/// deletions and writes of one key of the document.
///
/// Lists what may run, so anything else answers `None`: up to the last `del`, navigation, `select`
/// and, while the input is still the document, [`literal_key_write`]; after it, writes of plain
/// values that do not name a `<<`, `select` and `sort_keys`.
fn deletes_before_it_writes(expr: &Expr) -> Option<DelRun<'_>> {
    use Expr::{Arithmetic, Assign, CompoundAssign, Field, MetaAssign, Update};
    let is_del = |e: &Expr| matches!(e, Expr::Builtin(Builtin::Del(_) | Builtin::DelPaths(_)));
    let reads = |e: &Expr| {
        use Expr::{Comma, Compare, Identity, Index, IndexExpr, Iterate, Optional, Paren, Pipe};
        matches!(
            e,
            Field(_) | Identity | Index { .. } | Iterate | IndexExpr { .. } | Optional(_)
        ) || matches!(
            e,
            Paren(_) | Pipe(_) | Comma(_) | Expr::Literal(_) | Compare { .. }
        )
    };
    let deletes = |e: &Expr| match e {
        Expr::Builtin(builtin) => matches!(builtin, Builtin::Del(_) | Builtin::Select(_)),
        Update { filter, .. } => {
            let filter = strip_parens(filter);
            is_del(filter) || matches!(filter, Update { .. })
        }
        other => reads(other),
    };
    let writes = |e: &Expr| match e {
        Field(name) => name != "<<",
        Expr::Literal(Literal::String(text)) => text.as_str() != "<<",
        Assign { .. }
        | Update { .. }
        | CompoundAssign { .. }
        | MetaAssign { .. }
        | Arithmetic { .. }
        | Expr::RecursiveDescent
        | Expr::Builtin(Builtin::Select(_) | Builtin::SortKeys(_)) => true,
        other => reads(other),
    };
    let stages = match strip_parens(expr) {
        Expr::Pipe(stages) => &stages[..],
        one => core::slice::from_ref(one),
    };
    let holds =
        |stage: &Expr, pred: &dyn Fn(&Expr) -> bool| jq::walk::any_subexpr(stage, &mut |e| pred(e));
    let last = stages.iter().rposition(|stage| holds(stage, &is_del))?;
    let (before, after) = stages.split_at(last + 1);
    let mut written = Vec::new();
    let mut at_document = true;
    for stage in before.iter().map(strip_parens) {
        if let Some(key) = literal_key_write(stage).filter(|_| at_document) {
            written.push(key);
        } else if holds(stage, &|e| !deletes(e)) {
            return None;
        } else {
            at_document &= matches!(
                stage,
                Update { .. } | Expr::Builtin(Builtin::Del(_) | Builtin::Select(_))
            );
        }
    }
    (!after.iter().any(|stage| holds(stage, &|e| !writes(e)))).then_some(DelRun {
        written,
        ends_in_del: after.is_empty(),
    })
}

/// Whether `expr` contains a `*` merge that can reach aliases or `<<` merged members (#8193).
pub(super) fn has_merge_mul(expr: &Expr, has_merges: bool, any_flag: bool) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(e, Expr::Arithmetic { op: ArithOp::Mul(f), right, .. }
        if f.only_existing
            || f.append_arrays
            || (any_flag && *f != MergeFlags::default())
            || (has_merges
                && !matches!(
                    strip_parens(right),
                    Expr::Literal(Literal::Int(_) | Literal::Float(_))
                )))
    })
}

/// Whether evaluating `expr` can write through an alias, so that it needs an [`AliasContext`].
pub(super) fn needs_alias_context<W: AsRef<[u64]> + Clone>(
    expr: &Expr,
    cursor: YamlCursor<'_, W>,
    has_aliases: bool,
    alias_sensitive: bool,
) -> bool {
    let has_merges = succinctly::yaml::may_hold_merge_keys(cursor);
    if !has_aliases {
        return has_merges
            && (has_merge_mul(expr, true, false)
                || jq::walk::any_subexpr(expr, &mut |e| {
                    matches!(
                        e,
                        Expr::CompoundAssign {
                            op: AssignOp::Mul(_),
                            ..
                        }
                    )
                }))
            && aliases_expand_within_bounds(&cursor);
    }
    let before_reads = !alias_sensitive && writes_before_reads(expr);
    let branching_alias_write = !alias_sensitive
        && !before_reads
        && (alias_identity::is_branching_alias_write(expr)
            || navigated_write_may_share(expr, cursor)
            || has_merge_mul(expr, has_merges, false)
            || alias_identity::copied_or_bound_alias_write(expr)
                .is_some_and(|src| src.is_none_or(|s| answers_hold_an_alias(s, cursor, true))))
        && aliases_expand_within_bounds(&cursor);
    alias_sensitive || before_reads || branching_alias_write
}

/// What the evaluation did to the alias table.
pub(super) struct AliasOutcome {
    pub(super) rebased: bool,
    pub(super) rebased_groups: Vec<alias_identity::RebasedAliasGroup>,
    pub(super) cleared_merges: Vec<Vec<OwnedValue>>,
    pub(super) trimmed_merges: Vec<(Vec<OwnedValue>, Vec<usize>)>,
    pub(super) restored_members: Vec<alias_identity::RestoredMember>,
    /// #9000, #9001: a write that replaced a container above an anchor or a merge source took the
    /// sharing apart.
    pub(super) detached: Option<alias_identity::DetachedTables>,
}

impl AliasOutcome {
    /// Read the installed table, so it must be called before the guard that holds it is dropped.
    pub(super) fn read() -> Self {
        Self {
            rebased: alias_identity::was_rebased(),
            rebased_groups: alias_identity::rebased_groups(),
            cleared_merges: alias_identity::cleared_merges(),
            trimmed_merges: alias_identity::trimmed_merge_lists(),
            restored_members: alias_identity::restored_members(),
            detached: alias_identity::detached_tables(),
        }
    }
}

/// Resolve every `PATH <slot> = value` / `PATH <slot> |= filter` (#798) in `expr`.
///
/// This happens before evaluation begins, starting from the pristine
/// document and re-evaluating each earlier pipe stage to reach the
/// document each write actually sees -- comment/style/anchor never
/// depend on which result document is being produced (unlike a real
/// `set_path` write), so there's exactly one answer to compute
/// regardless of how many results `expr` yields, and computing it now
/// lets a validation failure (`unknown style bogus`) suppress the whole
/// result the same way the core's own `sink.materialize` early returns
/// already do, matching real yq's own "error, no document
/// printed" contract for this case.
///
/// `None` is a write that was refused and reported.
pub(super) fn meta_writes<W: AsRef<[u64]> + Clone>(
    expr: &Expr,
    cursor: YamlCursor<'_, W>,
    presentation_sync_ctx: Option<&ResultWithComments>,
    sink: &mut ErrorSink,
    need_comments: bool,
    has_aliases: bool,
    allow_nav_meta_fallthrough: bool,
) -> Option<Vec<ResolvedMetaWrite>> {
    match presentation_sync_ctx {
        Some((pristine, pristine_tree))
            if need_comments || writes_tag(expr) || writes_explode(expr) =>
        {
            let cursor_eval = |query: &Expr, sink: &mut ErrorSink| -> Option<Vec<OwnedValue>> {
                let before = sink.report_count();
                let route = CoreRoute::inner(None);
                let results =
                    evaluate_yaml_cursor_core(cursor, query, sink, false, false, false, route)
                        .ok()?;
                (sink.report_count() == before && sink.halted().is_none())
                    .then(|| results.into_iter().map(|(v, _)| v).collect())
            };
            resolve_meta_assign_writes_with_cursor(
                expr,
                pristine,
                || {
                    has_aliases
                        || cursor.index().has_explicit_tags()
                        || succinctly::yaml::may_hold_merge_keys(cursor)
                },
                Some(pristine_tree),
                Some(&cursor_eval as CursorEval<'_>),
                sink,
            )
        }
        Some(_) => Some(Vec::new()),
        // A route that keeps no comments of its own (several results, a constructed value, a
        // bind) cannot place a head, foot or `comments` write, and before #2796 raised for them
        // from the evaluator: say so instead of printing without it. A route with no use for
        // comments at all (`-o json`) has nothing to lose.
        None if need_comments && writes_head_foot_or_comments(expr) => {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(
                    "head_comment/foot_comment/comments = ... is only supported as a top-level \
                     pipe stage of a plain write (#2796)",
                ),
                &no_location(),
            );
            None
        }
        // The same refusal for a write behind a navigation (#2679) that
        // `evaluate_yaml_cursor` did not take (a path to one existing node whose write reads no
        // context of its own): `.[] | .b line_comment = "x"` places the comment on a node of a
        // *navigated* subtree, which this route has no tree for, and it was dropped without a
        // word -- the outcome #798's own triage ruled out. Only that shape: a write that a
        // later stage replaces (`.a style = "double" | .a + 1`) has nothing to lose.
        None if need_comments
            && !allow_nav_meta_fallthrough
            && meta_write_behind_navigation(expr) =>
        {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(
                    "metadata assignment (line_comment/style/anchor = ...) is not supported \
                     behind a navigation that is not a path to one existing node (`.a.b`, \
                     `.[0]`), one that reads the node's own context (`key`, `path`, `line`, a \
                     comment), a document with an alias in it, or a stage that calls a \
                     `def` (#2679)",
                ),
                &no_location(),
            );
            None
        }
        // `tag =` has a value effect even under `-o json`, so a route that places no metadata
        // write (a comma, a construction, a bind) refuses it too (#2796).
        None if writes_tag(expr) => {
            sink.report(
                DiagStyle::Yq,
                &EvalError::new(
                    "tag = ... is only supported as a top-level pipe stage of a plain write \
                     (#2796)",
                ),
                &no_location(),
            );
            None
        }
        None if !has_aliases
            && !cursor.index().has_explicit_tags()
            && !succinctly::yaml::may_hold_merge_keys(cursor)
            && has_raising_empty_meta_write(expr) =>
        {
            generic_to_owned_cursor::<YqSemantics, _>(&cursor)
                .ok()
                .is_none_or(|root_val| check_empty_list_meta_writes(expr, &root_val, sink))
                .then(Vec::new)
        }
        None => Some(Vec::new()),
    }
}

/// The program as the presentation passes read it, which is not always as it was written.
pub(super) struct Rewrites<'e> {
    expr: &'e Expr,
    fold_write: Option<Expr>,
    resolved_del: Option<Expr>,
    resolved_chain: Option<ResolvedAssignChain>,
    /// [`name_writes_beside_del`], which [`WriteAnalysis`] alone reads (#9672).
    named_writes: Option<Expr>,
    /// [`name_writes_beside_moves`], for the array rewrites of [`WriteAnalysis`] (#5431).
    moved_writes: Option<MovedWrites>,
}

impl<'e> Rewrites<'e> {
    /// Resolve the rewrites of `expr`. Must run before the evaluation's alias table is entered.
    pub(super) fn resolve<W: AsRef<[u64]> + Clone>(
        expr: &'e Expr,
        cursor: YamlCursor<'_, W>,
        presentation_sync_ctx: Option<&ResultWithComments>,
        alias_sync_ctx: Option<&AliasContext>,
        int_keys_slice: &[Vec<OwnedValue>],
        need_comments: bool,
        has_aliases: bool,
    ) -> Self {
        let alias_groups = alias_sync_ctx.map_or(&[][..], |ctx| ctx.groups.as_slice());
        // #9166: a fold that copies document nodes is read by the passes as the one write that
        // copies them all, and (#9219) a reshape through `parent` as the reshape of that sequence. Not beside a `<<`, through which a path reaches another mapping's node.
        let fold_write = presentation_sync_ctx
            .filter(|_| need_comments && !succinctly::yaml::may_hold_merge_keys(cursor))
            .and_then(|(pristine_value, tree)| {
                fold_copies::as_one_write(expr, pristine_value, tree)
                    .or_else(|| parent_reshape_as_one_write(expr, pristine_value, tree))
            });
        let mut rewrites = Self {
            expr,
            fold_write,
            resolved_del: None,
            resolved_chain: None,
            named_writes: None,
            moved_writes: None,
        };

        // #9215: `with(P; del(Q))` is read as `del(P | Q)`, where the nodes that go can be told.
        // Not beside a `<<`, nor in a document with an alias unless every write stays clear of it
        // (#5431): a path may reach another node through either.
        if let Some(pristine) = presentation_sync_ctx.filter(|_| {
            need_comments
                && rewrites.fold_write.is_none()
                && !succinctly::yaml::may_hold_merge_keys(cursor)
        }) {
            let (pristine_value, tree) = pristine;
            if let Some(lifted) = lift_scoped_dels(expr, pristine_value) {
                let resolved =
                    resolve_data_dels(&lifted, cursor, pristine, has_aliases, alias_sync_ctx);
                let read = resolved.as_ref().unwrap_or(&lifted);
                if follows_lifted_dels(read)
                    && (!has_aliases || writes_clear_of_aliases(read, tree, &[]))
                    && collect_write_targets_with_aliases_and_int_keys(
                        read,
                        Some(pristine_value),
                        alias_groups,
                        int_keys_slice,
                    )
                    .is_some()
                {
                    rewrites.fold_write = Some(lifted);
                }
            }
        }

        // #9967: `with(P; .k = .j)` is read as `P.k = P.j`, whose nodes the copy passes can tell. Not
        // beside a `del` that moves items, nor over a mis-tagged scalar, whose text a write in an
        // update gives up in its own way.
        if let Some((pristine_value, tree)) = presentation_sync_ctx.filter(|_| {
            need_comments && !has_aliases && !succinctly::yaml::may_hold_merge_keys(cursor)
        }) {
            let written = rewrites.written();
            let scoped = lift_scoped_copies(written, pristine_value)
                .filter(|_| !may_move_items(written) && !tree_has_any_mistagged_spelling(tree));
            // #10073: `P |= map([.])` as `P = (P | map([.]))`. Only of the program itself, for
            // which the core took a whole snapshot, with what was lifted after it (#10081).
            let wrap = |expr: &Expr| lift_leading_wrap(expr, pristine_value, tree);
            let unchanged = rewrites.fold_write.is_none();
            let wrapped = unchanged.then(|| wrap(expr)).flatten();
            let lifted = match (scoped, wrapped) {
                (Some(scoped), Some(_)) => Some(wrap(&scoped).unwrap_or(scoped)),
                (scoped, wrapped) => scoped.or(wrapped),
            };
            if lifted.is_some() {
                rewrites.fold_write = lifted;
            }
        }

        // A value operand that is computed but still names one node (`.b // 0`, `select(true)`) or
        // runs under `as` bindings (#5249, #8516, #8742) is resolved into static reads for staged
        // reconciliation and the core's three presentation passes. Resolved before `alias_identity`
        // is entered so probes run without mutating alias-sync state; skipped when `!need_comments`
        // (e.g. `-o=json`) because no presentation is emitted.
        rewrites.resolved_del =
            presentation_sync_ctx
                .filter(|_| need_comments)
                .and_then(|pristine| {
                    resolve_data_dels(
                        rewrites.written(),
                        cursor,
                        pristine,
                        has_aliases,
                        alias_sync_ctx,
                    )
                });
        rewrites.resolved_chain = if need_comments {
            presentation_sync_ctx.and_then(|(pristine_value, pristine)| {
                resolve_computed_assign_value(
                    rewrites.analysed(),
                    pristine_value,
                    pristine,
                    alias_groups,
                    int_keys_slice,
                    succinctly::yaml::may_hold_merge_keys(cursor),
                )
            })
        } else {
            None
        };
        // #5431: `.env = [.env[] | select(..)] | .env += ["D=4"]` is matched a stage at a time.
        let filters_first = rewrites.resolved_chain.is_some()
            && presentation_sync_ctx.is_some_and(|(pristine_value, tree)| {
                let read = rewrites.analysed();
                let merged = alias_sync_ctx.map_or(&[][..], |ctx| ctx.merged_mappings.as_slice());
                starts_by_filtering(read, pristine_value, tree, int_keys_slice)
                    && (!has_aliases || writes_clear_of_aliases(read, tree, merged))
            });
        if filters_first {
            rewrites.resolved_chain = None;
        }
        // Not in a document with an alias or a `<<`, through which a path reaches another node.
        if let Some((pristine_value, tree)) = presentation_sync_ctx.filter(|_| {
            need_comments && !has_aliases && !succinctly::yaml::may_hold_merge_keys(cursor)
        }) {
            rewrites.named_writes =
                name_writes_beside_del(rewrites.drop_expr(), pristine_value, int_keys_slice);
            rewrites.moved_writes =
                name_writes_beside_moves(rewrites.pass_expr(), pristine_value, tree);
        }
        rewrites
    }

    /// The filter with a copying fold read as one write, and a `del` in a `with` as one from the root.
    pub(super) fn written(&self) -> &Expr {
        self.fold_write.as_ref().unwrap_or(self.expr)
    }

    /// [`Self::written`] for the passes that look for writes outside its stages.
    ///
    /// Once the `del`s are resolved, a binding the parser put around them for their index keys is left
    /// out (#5431): its source repeats the writes of the pipe to read a key, and replaces no node.
    pub(super) fn written_stages(&self) -> &Expr {
        let written = self.written();
        if self.resolved_del.is_some() {
            peel_yq_key_context_binds(written).1
        } else {
            written
        }
    }

    /// [`Self::written`] with the `del`s that depend on the document's data resolved.
    fn analysed(&self) -> &Expr {
        self.resolved_del.as_ref().unwrap_or_else(|| self.written())
    }

    /// [`Self::analysed`] with computed right sides and `as` bindings resolved.
    pub(super) fn pass_expr(&self) -> &Expr {
        self.resolved_chain
            .as_ref()
            .map_or_else(|| self.analysed(), |r| &r.expr)
    }

    /// [`Self::pass_expr`] as [`drop_replaced_tagged_text`] reads it.
    pub(super) fn drop_expr(&self) -> &Expr {
        self.resolved_chain
            .as_ref()
            .map_or_else(|| self.analysed(), ResolvedAssignChain::drop_expr)
    }

    /// The filters to ask for a chain of stages, in turn (#9672).
    ///
    /// Where [`Self::pass_expr`] names the targets of a computed write and gives none, the form
    /// before may still be replayed behind a `del` (`del(.d[0]) | .[.K] = 5`).
    fn chain_exprs(&self) -> [Option<&Expr>; 3] {
        [
            Some(self.pass_expr()),
            self.resolved_chain
                .as_ref()
                .and_then(|r| r.unnamed.as_ref()),
            self.named_writes.as_ref(),
        ]
    }

    /// The copies of document nodes that `as` bindings carry.
    pub(super) fn pristine_var_copies(&self) -> &[PristineVarCopy] {
        self.resolved_chain
            .as_ref()
            .map_or(&[][..], |r| r.pristine_copies.as_slice())
    }
}

/// Which nodes a write touches, and the stages it is reconciled in when once is not enough.
pub(super) struct WriteAnalysis<'e> {
    pub(super) write_targets: Vec<WriteTarget>,
    pub(super) chained_stages: Option<Vec<ChainStage<'e>>>,
    pub(super) array_rewrite_stages: Option<(Vec<&'e Expr>, &'e [KeepFlowWindow])>,
}

impl<'e> WriteAnalysis<'e> {
    /// Analyse the program behind `rewrites`. Must run while the alias table is entered.
    pub(super) fn of(
        rewrites: &'e Rewrites<'_>,
        presentation_sync_ctx: Option<&ResultWithComments>,
        alias_groups: &[alias_identity::AliasGroup],
        merged_mappings: &[jq::MergedMapping],
        int_keys_slice: &[Vec<OwnedValue>],
        has_aliases: bool,
    ) -> Self {
        // Which paths this write actually touches (#870), resolved from the AST alone. Computed
        // only when there is a pristine tree to reconcile against at all, so a plain read pays
        // nothing; `None` (a non-static path) reconciles exactly as it did before #870.
        // #8234: a write whose right side yq never reads leaves the document as `PATH = null` does,
        // so where its own targets cannot be told (a right side that is no literal, past a `[]`),
        // the nodes it creates are those of that write (`.r["0"][] = error("m")` creates the string
        // key `"0"`). Asked under the alias table, as the evaluator asks it.
        let write_targets = presentation_sync_ctx
            .and_then(|(pristine, _)| {
                collect_write_targets_with_aliases_and_int_keys(
                    rewrites.analysed(),
                    Some(pristine),
                    alias_groups,
                    int_keys_slice,
                )
                .or_else(|| {
                    let placeholder = jq::yq_unread_rhs_write(rewrites.expr, pristine)?;
                    collect_write_targets_with_aliases_and_int_keys(
                        &placeholder,
                        Some(pristine),
                        alias_groups,
                        int_keys_slice,
                    )
                })
                .or_else(|| {
                    collect_write_targets_with_aliases_and_int_keys(
                        rewrites.named_writes.as_ref()?,
                        Some(pristine),
                        alias_groups,
                        int_keys_slice,
                    )
                })
                .or_else(|| {
                    // #10079: a `select` on the way to a sequence whose items the update moves.
                    if has_aliases || !merged_mappings.is_empty() {
                        return None;
                    }
                    let target = selected_sequence_target(rewrites.analysed(), pristine)?;
                    Some(vec![target])
                })
            })
            .unwrap_or_default();
        // #5431: a pipe that stays clear of every alias is matched as in a document without any.
        // Asked only once there are stages to match: it walks the nodes the pipe writes.
        let clear = std::cell::OnceCell::new();
        let in_stages = || {
            !has_aliases
                || *clear.get_or_init(|| {
                    presentation_sync_ctx.is_some_and(|(_, tree)| {
                        writes_clear_of_aliases(rewrites.pass_expr(), tree, merged_mappings)
                    })
                })
        };
        // #7231: a chain that writes one node twice is reconciled a stage at a time, the
        // presentation a copy brings included (the core's `staged` then keeps the whole-query copy
        // pass from running). For a document with aliases, whose writes the evaluator redirects
        // through them, only a chain that copies a node and writes below the copy, clear of every
        // alias (#9135), or one that copies none and is clear of them (#5431).
        let chained_stages = presentation_sync_ctx
            .and_then(|_| {
                let mut exprs = rewrites.chain_exprs().into_iter().flatten();
                exprs.find_map(|expr| chained_write_stages(expr, &write_targets))
            })
            .filter(|stages| {
                in_stages()
                    || (!(alias_groups.is_empty() && merged_mappings.is_empty())
                        && copies_clear_of_aliases(stages, alias_groups, merged_mappings).is_some())
            });
        // #5431: stage-by-stage reconcile when a pipe writes an array, or modifies or deletes inside
        // it, and then rewrites that array whole (prepend, append, reverse, sort, ...), or writes
        // inside an array whose items it has moved.
        let array_rewrite_stages = presentation_sync_ctx
            // The pipe is evaluated to look at the nodes it adds, which must not happen under
            // the alias table.
            .filter(|_| !has_aliases || !brings_nodes(rewrites.pass_expr()))
            .and_then(|(pristine, tree)| {
                let (expr, keep_flow) = match rewrites.moved_writes.as_ref() {
                    Some(moved) => (&moved.expr, moved.keep_flow.as_slice()),
                    None => (rewrites.pass_expr(), &[][..]),
                };
                array_rewrite_pipe(expr, pristine, tree, int_keys_slice)
                    .map(|stages| (stages, keep_flow))
                    .or_else(|| {
                        // #9215: a chain replayed above keeps the text of mis-tagged scalars.
                        if chained_stages.is_some() {
                            return None;
                        }
                        tagged_text_pipe(rewrites.pass_expr(), tree).map(|stages| (stages, &[][..]))
                    })
            })
            .filter(|_| in_stages());
        Self {
            write_targets,
            chained_stages,
            array_rewrite_stages,
        }
    }
}

/// Whether yq prints copies of nodes for `expr`, never a node of the document itself (#9696).
///
/// A construction, `+`, `*`, a variable and the entries builtins copy what they hold, and what
/// follows works on the copy, but for `parent` and a decoded document. An alias in a copy still
/// names the document's node, which yq's JSON encoder explodes only as it prints that node.
/// `explode` changes the document's nodes first, so a program with one is not followed.
pub(super) fn prints_copies(expr: &Expr) -> bool {
    copies_nodes(expr) && !writes_explode(expr)
}

fn copies_nodes(expr: &Expr) -> bool {
    let leaves_the_copy = |stage: &Expr| {
        jq::walk::contains_builtin(stage, |b| {
            matches!(
                b,
                Builtin::Parent
                    | Builtin::ParentN(_)
                    | Builtin::Load(..)
                    | Builtin::EnvObject(_)
                    | Builtin::FromYaml
            )
        })
    };
    match strip_parens(expr) {
        Expr::Array(_)
        | Expr::Object(_)
        | Expr::Var(_)
        | Expr::Slice { .. }
        | Expr::SliceExpr { .. }
        | Expr::Arithmetic {
            op: ArithOp::Add | ArithOp::Mul(_),
            ..
        }
        | Expr::Builtin(
            Builtin::Pick(_)
            | Builtin::Map(_)
            | Builtin::ToEntries
            | Builtin::WithEntries(_)
            | Builtin::Flatten,
        ) => true,
        // `omit([])` and `flatten(0)` have nothing to do, and answer the node itself.
        Expr::Builtin(Builtin::Omit(keys)) => matches!(
            strip_parens(keys),
            Expr::Array(items) if !matches!(&**items, Expr::Comma(none) if none.is_empty())
        ),
        Expr::Builtin(Builtin::FlattenDepth(depth)) => matches!(
            strip_parens(depth),
            Expr::Literal(Literal::Int(depth) | Literal::NumberLiteral(NumberRepr::Int(depth), _))
                if *depth != 0
        ),
        // `. *= {..}` replaces the root by the merged copy.
        Expr::CompoundAssign {
            op: AssignOp::Add | AssignOp::Mul(_),
            path,
            ..
        } => matches!(strip_parens(path), Expr::Identity),
        Expr::As { body, .. } => copies_nodes(body),
        Expr::Comma(branches) => branches.iter().all(copies_nodes),
        Expr::Pipe(stages) => stages
            .iter()
            .rposition(copies_nodes)
            .is_some_and(|at| !stages.iter().skip(at + 1).any(leaves_the_copy)),
        _ => false,
    }
}
