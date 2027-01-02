//! The passes over the results of [`evaluate_yaml_cursor_core`] that are functions, in the order it
//! calls them. Each runs once per call, over every result.

use super::*;

/// What the passes after a write compare a result with, and the filter as they read it.
#[derive(Clone, Copy)]
pub(super) struct WriteView<'a> {
    /// The document before the write.
    pub(super) pristine_value: &'a OwnedValue,
    pub(super) pristine_tree: &'a CommentTree,
    /// The filter with a copying fold read as one write.
    pub(super) written: &'a Expr,
    pub(super) pass_expr: &'a Expr,
    pub(super) drop_expr: &'a Expr,
    pub(super) pristine_var_copies: &'a [PristineVarCopy],
    pub(super) alias_groups: &'a [alias_identity::AliasGroup],
    /// The results were reconciled a stage at a time.
    pub(super) staged: bool,
}

/// What [`settle_soundness`] reads besides the results.
#[derive(Clone, Copy)]
pub(super) struct SoundnessInputs<'a> {
    pub(super) expr: &'a Expr,
    pub(super) has_aliases: bool,
    /// A replayed tree holds an `*alias` mark or a merge record.
    pub(super) replay_needs_soundness: bool,
    pub(super) replay_origin: Option<&'a ReplayOrigin>,
    pub(super) sort_keys: bool,
}

/// Make every alias slot and merged member agree again with the position that was written.
pub(super) fn sync_alias_values(
    docs: &mut [ResultWithComments],
    pristine: &OwnedValue,
    groups: &[alias_identity::AliasGroup],
    merged: &[jq::MergedMember],
    detached: Option<&alias_identity::DetachedTables>,
) {
    for (value, _comments) in docs.iter_mut() {
        let merged = detached.map_or(merged, |d| &d.merged);
        sync_merged_members(value, pristine, merged);
        let groups = detached.map_or(groups, |d| &d.groups);
        sync_aliased_paths(value, pristine, groups);
    }
}

/// Copy the source's trailing comment and flow style through a plain assignment from a static
/// read (#5249). It comes before [`carry_alias_marks`] and carries no anchor mark of its own,
/// so that pass stays the one place an alias mark is decided.
///
/// Returns whether every appended copy kept its presentation, which [`carry_spellings`] reads.
pub(super) fn carry_copied_presentation(
    docs: &mut [ResultWithComments],
    view: WriteView<'_>,
) -> bool {
    let WriteView {
        pristine_value,
        pristine_tree: pristine,
        pass_expr,
        pristine_var_copies,
        staged,
        ..
    } = view;
    let mut appended_all = true;
    for (value, comments) in docs.iter_mut() {
        if !staged {
            propagate_assign_copied_presentation(
                pass_expr,
                value,
                pristine_value,
                pristine,
                comments,
            );
            forget_overridden_merge_members(pass_expr, value, (pristine_value, pristine), comments);
        }
        // After a stage-by-stage reconcile too: it checks each slot against the value (#8793).
        appended_all &= propagate_appended_copy_presentation(
            pass_expr,
            value,
            pristine_value,
            pristine,
            comments,
        );
        if !pristine_var_copies.is_empty() {
            apply_pristine_var_copies(
                pristine_var_copies,
                value,
                pristine_value,
                pristine,
                comments,
            );
        }
    }
    appended_all
}

/// Propagate an alias mark through a plain assignment whose value is a
/// static read of an aliased node (#2497): see
/// `propagate_assign_alias_marks`'s own doc comment for the full
/// rationale. Gated on `presentation_sync_ctx` (exactly "there is a
/// reconciled `CommentTree` here worth revisiting") and `has_aliases`
/// (mirroring [`settle_soundness`]'s gate, the only
/// thing that can act on a mark this pass sets or clears): an
/// alias-free document has no `Aliases` mark anywhere to copy or drop,
/// so there is nothing for this pass to do. Must run after
/// `reconcile_presentation` has produced each result document's tree
/// (via the core's `no_comments`/`owned_with_comments`) and before
/// [`settle_soundness`], which is what actually decides
/// whether the mark this pass adds is safe to keep.
pub(super) fn carry_alias_marks(
    docs: &mut [ResultWithComments],
    view: WriteView<'_>,
    self_deletes: bool,
    rebased_groups: &[alias_identity::RebasedAliasGroup],
) {
    let WriteView {
        pristine_value,
        pristine_tree,
        pass_expr,
        pristine_var_copies,
        alias_groups,
        staged,
        ..
    } = view;
    for (value, comments) in docs.iter_mut() {
        if self_deletes && !rebased_groups.is_empty() && !staged {
            restore_rebased_alias_marks(pass_expr, value, pristine_tree, comments, rebased_groups);
        }
        propagate_assign_alias_marks(
            pass_expr,
            value,
            Some((pristine_value, pristine_tree)),
            alias_groups,
            comments,
        );
        if !pristine_var_copies.is_empty() {
            apply_pristine_var_copy_aliases(
                pristine_var_copies,
                value,
                pristine_value,
                pristine_tree,
                comments,
            );
        }
    }
}

/// Carry a scalar's source spelling through a write (#2875). Not gated on `has_aliases`, since a
/// document with no alias in it still holds `a:` and `a: ~`.
pub(super) fn carry_spellings(
    docs: &mut [ResultWithComments],
    view: WriteView<'_>,
    appended_all: bool,
) {
    let WriteView {
        pristine_value,
        pristine_tree,
        written,
        pass_expr,
        drop_expr,
        pristine_var_copies,
        staged,
        ..
    } = view;
    let unfollowed = has_unfollowed_write(written);
    for (value, comments) in docs.iter_mut() {
        if !staged || unfollowed {
            if !appended_all || unfollowed {
                drop_replaced_tagged_text(written, drop_expr, Some(pristine_value), comments);
            }
            propagate_assign_spellings(
                written,
                pass_expr,
                value,
                pristine_value,
                pristine_tree,
                comments,
            );
        }
        if !pristine_var_copies.is_empty() {
            apply_pristine_var_copy_spellings(
                pristine_var_copies,
                value,
                pristine_value,
                pristine_tree,
                comments,
            );
        }
    }
}

/// #8721: drop merge records on mappings whose `<<` key was deleted (`del(.y["<<"])`,
/// `delpaths`, `(.y) |= del(.["<<"])`), even when all merged keys had local overrides.
pub(super) fn clear_merge_records(
    docs: &mut [ResultWithComments],
    cleared_merges: &[Vec<OwnedValue>],
) {
    if !cleared_merges.is_empty() {
        for (_value, comments) in docs.iter_mut() {
            for path in cleared_merges {
                let steps: Option<Vec<TreeStep<'_>>> = path
                    .iter()
                    .map(|step| match step {
                        OwnedValue::String(k) => Some(TreeStep::Key(k.as_str())),
                        OwnedValue::Int(i) => usize::try_from(*i).ok().map(TreeStep::Index),
                        _ => None,
                    })
                    .collect();
                if let Some(steps) = steps {
                    if let Some(node) = comment_tree_at_path_mut(comments, &steps) {
                        node.meta_mut().clear_merge_record();
                    }
                }
            }
        }
    }
}

/// Give each own member that a deleted `<<` had overridden its own comments and style, and its
/// key's, in place of the merge source's (#9310), unless a later `del` changed its value.
#[cold]
#[inline(never)]
pub(super) fn carry_restored_members<W: AsRef<[u64]> + Clone>(
    docs: &mut [ResultWithComments],
    cursor: YamlCursor<'_, W>,
    restored: &[alias_identity::RestoredMember],
) {
    for (path, own) in restored {
        let node_at = |node: usize| cursor.index().cursor_at(node, cursor.text());
        let (key_node, value_node) = (node_at(own.nodes.0), node_at(own.nodes.1));
        let read = value_node.value();
        let tree = to_owned_with_comments::<_, YqSemantics>(&read, Some(&value_node));
        let (Ok((_, mut tree)), Some((OwnedValue::String(key), mapping))) =
            (tree, path.split_last())
        else {
            continue;
        };
        // A member's standalone comments are its key's.
        *tree.meta_mut() = tree.meta().with_head_foot(
            DocumentCursor::head_comment_raw(&key_node),
            DocumentCursor::foot_comment_raw(&key_node),
        );
        let comment = DocumentCursor::joined_line_comments_raw(&key_node);
        let value_absent = comment.is_some()
            && DocumentValue::is_null(&read)
            && DocumentValue::as_str(&read).is_none_or(|text| text.is_empty());
        let style = DocumentCursor::style(&key_node);
        let tag = DocumentCursor::explicit_tag_of_non_alias(&key_node).map(str::to_string);
        let key_meta = KeyMeta::with_properties(comment, value_absent, style, None, tag);
        for (value, comments) in docs.iter_mut() {
            let node =
                mapping
                    .iter()
                    .try_fold((&*value, comments), |node, step| match (node, step) {
                        (
                            (OwnedValue::Object(held), CommentTree::Object(_, trees, _)),
                            OwnedValue::String(k),
                        ) => held.get(k.as_str()).zip(trees.get_mut(k.as_str())),
                        (
                            (OwnedValue::Array(held), CommentTree::Array(_, trees)),
                            OwnedValue::Int(i),
                        ) => {
                            let i = usize::try_from(*i).ok()?;
                            held.get(i).zip(trees.get_mut(i))
                        }
                        _ => None,
                    });
            let Some((OwnedValue::Object(held), CommentTree::Object(_, trees, keys))) = node else {
                continue;
            };
            if held
                .get(key.as_str())
                .is_some_and(|v| v.identical(&own.value))
            {
                trees.insert(key.to_string(), tree.clone());
                *keys.entry_or_default(key.to_string()) = key_meta.clone().unwrap_or_default();
            }
        }
    }
}

/// Drop from a merge list each source the evaluator took out of it, or all of them.
pub(super) fn trim_merge_lists(
    docs: &mut [ResultWithComments],
    trimmed_merges: &[(Vec<OwnedValue>, Vec<usize>)],
) {
    if !trimmed_merges.is_empty() {
        for (_, comments) in docs.iter_mut() {
            for (path, indices) in trimmed_merges {
                let steps: Option<Vec<_>> = path
                    .iter()
                    .map(|s| {
                        s.as_str()
                            .map(TreeStep::Key)
                            .or_else(|| usize::try_from(s.as_i64()?).ok().map(TreeStep::Index))
                    })
                    .collect();
                if let Some(mut meta) = steps
                    .as_deref()
                    .and_then(|s| comment_tree_at_path_mut(comments, s))
                    .map(CommentTree::meta_mut)
                {
                    if let Some(MergeSlotRecord::Merge(e)) = meta.merge_record_mut().and_then(|r| {
                        r.slots
                            .iter_mut()
                            .find(|s| matches!(s, MergeSlotRecord::Merge(e) if e.is_sequence))
                    }) {
                        if indices.is_empty() {
                            e.anchors.clear();
                        } else {
                            let n = e.anchors.len();
                            for &i in indices.iter().rev().filter(|&&i| i < n) {
                                e.anchors.remove(i);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Strip any `*alias` a document can no longer resolve, and any `<<: *anchor` merge likewise.
/// `printed` says the documents are printed as YAML here, which resolves dropped `<<` aliases.
pub(super) fn settle_soundness(
    docs: &mut [ResultWithComments],
    printed: bool,
    ctx: SoundnessInputs<'_>,
) {
    let SoundnessInputs {
        expr,
        has_aliases,
        replay_needs_soundness,
        replay_origin,
        sort_keys,
    } = ctx;
    let settle =
        |value: &mut OwnedValue, comments: &mut CommentTree, origin: Option<&ReplayOrigin>| {
            if printed {
                enforce_anchor_soundness_printed(value, comments, sort_keys, origin);
            } else {
                enforce_anchor_soundness_from(value, comments, sort_keys, origin);
            }
        };
    if has_aliases || writes_alias(expr) {
        for (value, comments) in docs.iter_mut() {
            settle(value, comments, None);
        }
    } else if replay_needs_soundness {
        // #8273, #8281: validate `*alias` marks (consulting `replay_origin` for key
        // aliases when available, and falling back to full anchor soundness after
        // arithmetic/merge operators or redeclared anchors) and recorded `<<: *anchor`
        // merges on a replayed document even when the outer input has no aliases.
        for (value, comments) in docs.iter_mut() {
            settle(value, comments, replay_origin);
        }
    }
}
