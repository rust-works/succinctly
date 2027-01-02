//! The presentation [`evaluate_yaml_cursor_core`] replays onto a result after the evaluation: the
//! tree of a construction or a reshape of reads, and what yq prints before the document.

use super::*;

/// The largest document a `pick` or an `omit` replays the presentation of (#5003, #6906). The
/// replay converts the whole document with its comments, where the plain route reads only what is
/// picked: on a 10 MB document that was 2.7x the time and 3x the memory for the same output. Past
/// this size they print their result without the comments and styles of the nodes they kept, as
/// they did before.
///
/// A `map` that builds around a key (`map({"k": key})`, #5450) is bounded the same way.
const PICK_REPLAY_MAX_BYTES: usize = 1 << 20;

/// What [`replay_presentation`] reads besides the results and the document.
#[derive(Clone, Copy)]
pub(super) struct ReplayInputs<'a> {
    pub(super) expr: &'a Expr,
    pub(super) need_comments: bool,
    pub(super) keep_merge_tree: bool,
    pub(super) keeps_scalar_tree: bool,
    pub(super) has_aliases: bool,
    pub(super) alias_ctx: Option<&'a AliasContext>,
    pub(super) alias_groups: &'a [alias_identity::AliasGroup],
}

/// What [`replay_presentation`] found besides the tree it gave the result.
pub(super) struct Replay {
    /// The document's own tree, where the replay read it.
    pub(super) document_tree: Option<CommentTree>,
    /// What the trees the replay read said, where it gave the result a tree with an `*alias`
    /// mark (#8273).
    pub(super) origin: Option<ReplayOrigin>,
    /// Whether the replay produced a tree carrying an `*alias` mark or a `<<: *anchor` merge
    /// record that needs anchor/merge soundness validation when the outer input has no aliases
    /// (#8273, #8281).
    pub(super) needs_soundness: bool,
    /// Whether the replay's tree can hold a comment a write moved off its line (#7230).
    pub(super) reconciles: bool,
}

/// Give a construction or a reshape of reads the presentation of the nodes it reads.
///
/// #3615: only containers need source style: the core strips it from bare
/// scalar results later. Trace after evaluation so errors and scalar computations
/// pay no presentation snapshot cost. The source cursor is immutable.
/// The allowlist excludes effects and context-sensitive expressions.
/// The generic evaluator owns semantics, including typed/duplicate keys;
/// a mismatching trace must not supply a guessed tree.
pub(super) fn replay_presentation<W: AsRef<[u64]> + Clone>(
    docs: &mut [ResultWithComments],
    cursor: YamlCursor<'_, W>,
    inputs: ReplayInputs<'_>,
) -> Replay {
    let ReplayInputs {
        expr,
        need_comments,
        keep_merge_tree,
        keeps_scalar_tree,
        has_aliases,
        alias_ctx,
        alias_groups,
    } = inputs;
    let mut reconciles = false;
    let mut replay_origin: Option<ReplayOrigin> = None;
    let mut replay_needs_soundness = false;
    let mut document_tree: Option<CommentTree> = None;
    let top_object = docs.len() == 1 && matches!(docs[0].0, OwnedValue::Object(_));
    let unbound = (need_comments || keep_merge_tree)
        .then(|| reshape_presentation::unbind_read_vars(expr, top_object))
        .flatten();
    let expr = unbound.as_ref().unwrap_or(expr);
    let written = need_comments
        .then(|| reshape_presentation::key_build_as_written(expr))
        .flatten();
    let expr = written.as_ref().unwrap_or(expr);
    if (need_comments || keep_merge_tree) && reshape_presentation::navigation_construction(expr) {
        // #865: a construction of plain reads is replayed from the nodes it names.
        if docs.len() == 1
            && (keeps_scalar_tree
                || matches!(docs[0].0, OwnedValue::Array(_) | OwnedValue::Object(_)))
        {
            if let Some((traced, tree)) =
                reshape_presentation::trace_navigation_construction(expr, &cursor)
            {
                if docs[0].0 == traced
                    || reshape_presentation::matches_listed_keys(&docs[0].0, &traced, &tree)
                {
                    docs[0].1 = tree;
                    if holds_write(expr) {
                        reconciles = true;
                    }
                }
            }
        }
    } else if need_comments && reshape_presentation::computed_key_construction(expr) {
        // #9171: `{(.s): .n}` takes its key's quoting and comment from the nodes it reads.
        if docs.len() == 1 && matches!(docs[0].0, OwnedValue::Object(_)) {
            if let Some((traced, tree)) =
                reshape_presentation::trace_computed_key_construction(expr, &cursor)
            {
                if docs[0].0 == traced {
                    docs[0].1 = tree;
                    reconciles = true;
                }
            }
        }
    } else if ((need_comments && reshape_presentation::needed(expr))
        || (!need_comments && keep_merge_tree && reshape_presentation::needed_for_merge_tree(expr))
        || (need_comments
            && cursor.text().len() <= PICK_REPLAY_MAX_BYTES
            && reshape_presentation::replays_key_build(expr, &cursor)))
        && (cursor.text().len() <= PICK_REPLAY_MAX_BYTES
            || !reshape_presentation::contains_pick(expr))
        && docs.len() == 1
        && (keeps_scalar_tree || matches!(docs[0].0, OwnedValue::Array(_) | OwnedValue::Object(_)))
    {
        let mut input =
            to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor)).ok();
        // #10295: a `null` document that a write makes a mapping keeps its own comments, `---` and
        // anchor, which the result has from the write itself: the replay starts from a bare mapping.
        let written_root = input
            .as_ref()
            .filter(|(value, _)| value.is_null() && reshape_presentation::writes_field_paths(expr))
            .map(|_| docs[0].1.meta().clone());
        // #5053: a `map` of the document's node answers a new one, but passes an empty one through.
        if let Some((value, tree)) = input.as_mut() {
            if is_filled(value)
                && is_filled(&docs[0].0)
                && reshape_presentation::maps_the_document_node(expr)
            {
                // Otherwise yq reads the comment at the top as the first item's.
                let read_apart = !cursor.index().after_bom()
                    && !FRONT_MATTER_AFTER_BOM.load(std::sync::atomic::Ordering::Relaxed)
                    && HEADER_PREPROCESS.load(std::sync::atomic::Ordering::Relaxed);
                reshape_presentation::drop_document_comments(tree, read_apart);
            }
        }
        let _trace_alias_guard = alias_ctx.map(|ctx| alias_identity::enter(ctx.table()));
        let reshaped = input
            .as_ref()
            .and_then(|input| reshape_presentation::trace_with_aliases(expr, input, alias_groups))
            // #5450: yq spells a merge key inside a built node its own way (`"<<": *a`).
            .filter(|(_, tree)| {
                !reshape_presentation::is_key_build(expr) || !holds_merge_record(tree)
            });
        drop(_trace_alias_guard);
        if let Some((traced, mut tree)) = reshaped {
            if docs[0].0 == traced
                || reshape_presentation::matches_listed_keys(&docs[0].0, &traced, &tree)
            {
                // #8273, #8281: a replay can carry `*alias` marks or `<<: *anchor` merge
                // records from a `load`ed document even when the outer input has no
                // aliases; run anchor/merge soundness whenever the replayed tree holds
                // either. `ReplayOrigin` is still consulted for key aliases when no
                // arithmetic/merge operator ran and no anchor name is redeclared.
                if need_comments && !has_aliases {
                    let has_alias = holds_alias_mark(&tree);
                    if has_alias && !computes(expr) {
                        let mut sources: Vec<ResultWithComments> = loaded_files(expr)
                            .iter()
                            .filter_map(|name| load_document_pair(name))
                            .collect();
                        sources.extend(input.iter().cloned());
                        replay_origin = ReplayOrigin::new(&sources, &tree);
                    }
                    if has_alias || holds_merge_record(&tree) {
                        replay_needs_soundness = true;
                    }
                }
                if let Some(meta) = written_root {
                    *tree.meta_mut() = meta;
                }
                docs[0].1 = tree;
                reconciles = true;
            }
        }
        // #7081: the document's own tree, for what yq prints before it, is the one just read.
        document_tree = input.map(|(_, tree)| tree);
    }
    Replay {
        document_tree,
        origin: replay_origin,
        needs_soundness: replay_needs_soundness,
        reconciles,
    }
}

/// Whether `value` is a mapping or a sequence with something in it.
fn is_filled(value: &OwnedValue) -> bool {
    match value {
        OwnedValue::Array(items) => !items.is_empty(),
        OwnedValue::Object(fields) => !fields.is_empty(),
        _ => false,
    }
}

/// Carry what yq prints before the document to a result that keeps it.
///
/// #7081: what yq prints before the document (the comments above it and an explicit `---`, and the
/// root's head comment) comes with the result of an entries operator over the whole document,
/// whether or not the replay above could place the rest of its comments. Not after a byte-order
/// mark, where yq reads the comments above the first node as that node's (#6762, #7084): their
/// place in an entries result is the first entry's (#7089).
/// #7240: so does a `sort`, `reverse` or `unique` of the document's own sequence, which yq reorders
/// in place (the streaming route's `stream_reordered_sequence_head`).
/// #7099: so do `map`, `map_values` and `omit` over a scalar or null document, whose result is a
/// scalar or the `[]` a null becomes.
/// #5053: and so does a pipe of such stages with writes below the root before, between or after them.
/// #10295: a `null` document that `. * {...}` makes a mapping keeps all the comments around it.
pub(super) fn carry_leading_presentation<W: AsRef<[u64]> + Clone>(
    docs: &mut [ResultWithComments],
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    need_comments: bool,
    document_tree: &mut Option<CommentTree>,
) {
    if !need_comments || docs.len() != 1 || cursor.index().synthesized_empty() {
        return;
    }
    carry_document_foot(&mut docs[0], cursor, expr);
    let scalar_root = !matches!(
        cursor.value(),
        YamlValue::Mapping(_) | YamlValue::Sequence(_)
    );
    if scalar_root
        && matches!(docs[0].0, OwnedValue::Object(_))
        && reshape_presentation::merges_into_document(expr)
    {
        carry_null_merge_comments(&mut docs[0], cursor);
        return;
    }
    let scalar_map_op = reshape_presentation::carries_scalar_document_leading(expr);
    if scalar_root
        && scalar_map_op
        && matches!(&docs[0].0, OwnedValue::Array(items) if items.is_empty())
    {
        carry_null_map_presentation(&mut docs[0].1, cursor, document_tree);
        return;
    }
    if FRONT_MATTER_AFTER_BOM.load(std::sync::atomic::Ordering::Relaxed)
        && scalar_root
        && scalar_map_op
    {
        *docs[0].1.meta_mut() = docs[0]
            .1
            .meta()
            .with_preamble(None)
            .with_head_foot(Vec::new(), Vec::new());
        return;
    }
    let root_kind = reshape_presentation::root_construction_leading(expr);
    let shadowed_doc_merge = root_kind
        == Some(reshape_presentation::RootConstructionKind::ShadowedFirstKey)
        && DocumentCursor::document_index(&cursor) != Some(0)
        && matches!(cursor.value(), YamlValue::Mapping(_))
        && matches!(docs[0].0, OwnedValue::Object(_));
    let shadowed_root_leading = root_kind
        == Some(reshape_presentation::RootConstructionKind::ShadowedFirstKey)
        && (DocumentCursor::document_index(&cursor) == Some(0) || shadowed_doc_merge);
    let scalar_document_leading = (scalar_map_op || root_kind.is_some()) && scalar_root;
    // Read from the index first: a pipe of writes may not have the document's tree at hand.
    let pipes_header = !scalar_root
        && (DocumentCursor::document_has_standalone_comments(&cursor)
            || DocumentCursor::prints_header_marker(&cursor))
        && reshape_presentation::pipes_the_document_node(expr, true);
    if !cursor.index().after_bom()
        && !FRONT_MATTER_AFTER_BOM.load(std::sync::atomic::Ordering::Relaxed)
        && docs[0].1.meta().preamble().is_none()
        && (reshape_presentation::carries_document_leading(expr)
            || reshape_presentation::carries_map_values_or_omit_leading(expr)
            || matches!(split_reorder_read(expr), Some((None, _)))
            || pipes_header
            || scalar_document_leading
            || shadowed_root_leading)
        && (scalar_document_leading
            || shadowed_root_leading
            || matches!(docs[0].0, OwnedValue::Array(_) | OwnedValue::Object(_)))
    {
        if document_tree.is_none() {
            *document_tree =
                to_owned_with_comments_pruned::<_, YqSemantics>(&cursor.value(), Some(&cursor))
                    .ok()
                    .map(|(_, tree)| tree);
        }
        if let Some(root) = document_tree.as_ref() {
            reshape_presentation::carry_document_leading(&mut docs[0].1, root);
        }
        let extra_head = if !docs[0].1.meta().head_comment().is_empty()
            || !DocumentCursor::document_has_standalone_comments(&cursor)
        {
            Vec::new()
        } else if scalar_document_leading
            && DocumentCursor::document_index(&cursor) != Some(0)
            && (matches!(docs[0].0, OwnedValue::Array(_) | OwnedValue::Object(_))
                || WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst))
        {
            DocumentCursor::head_comment_raw(&cursor)
        } else if let (true, OwnedValue::Object(map), Some(root)) =
            (shadowed_doc_merge, &docs[0].0, document_tree.as_ref())
        {
            map.iter().next().map_or_else(Vec::new, |(k, _)| {
                if docs[0].1.field(k).meta().head_comment().is_empty() {
                    root.field(k).meta().head_comment().to_vec()
                } else {
                    Vec::new()
                }
            })
        } else {
            Vec::new()
        };
        if !extra_head.is_empty() {
            let foot = docs[0].1.meta().foot_comment().to_vec();
            *docs[0].1.meta_mut() = docs[0].1.meta().with_head_foot(extra_head, foot);
        }
    }
}

/// Give the result of a filter that keeps the document's node the document's own foot comment
/// (#5053), which no replayed entry or item holds. A foot the replay placed stays.
fn carry_document_foot<W: AsRef<[u64]> + Clone>(
    result: &mut ResultWithComments,
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
) {
    let (value, tree) = result;
    let container_root = matches!(
        cursor.value(),
        YamlValue::Mapping(_) | YamlValue::Sequence(_)
    );
    if !matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_))
        || !tree.meta().foot_comment().is_empty()
        || !DocumentCursor::is_document_content(&cursor)
        || !DocumentCursor::document_has_standalone_comments(&cursor)
        || !reshape_presentation::keeps_document_foot(expr, container_root)
    {
        return;
    }
    let foot = DocumentCursor::foot_comment_raw(&cursor);
    if !foot.is_empty() {
        let head = tree.meta().head_comment().to_vec();
        *tree.meta_mut() = tree.meta().with_head_foot(head, foot);
    }
}

/// Gives the mapping that `. * {...}` makes of a `null` document what stands around that document: the
/// comments above and below it and its `---`, as `.a = 1` keeps them (#10295). The mapping the filter
/// built has none of its own, and yq drops the document's anchor.
#[cold]
#[inline(never)]
fn carry_null_merge_comments<W: AsRef<[u64]> + Clone>(
    result: &mut ResultWithComments,
    cursor: YamlCursor<'_, W>,
) {
    let (merged, tree) = result;
    if let Ok((document, own)) =
        to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor))
    {
        let around = with_later_scalar_root_comments(&cursor, &document, &own, merged, own.clone());
        let meta = around.meta();
        *tree.meta_mut() = tree
            .meta()
            .with_head_foot_of(
                meta.head_comment().to_vec(),
                meta.foot_comment().to_vec(),
                meta,
            )
            .with_preamble(meta.preamble().map(str::to_string));
    }
}

/// Preserves a null document's anchor, line comment, foot comment, and head/preamble on the `[]`
/// that `map` and `map_values` turn it into (#7099).
#[cold]
#[inline(never)]
fn carry_null_map_presentation<W: AsRef<[u64]> + Clone>(
    rebuilt: &mut CommentTree,
    cursor: YamlCursor<'_, W>,
    document_tree: &mut Option<CommentTree>,
) {
    let standalone = DocumentCursor::document_has_standalone_comments(&cursor);
    let foot = if standalone {
        DocumentCursor::foot_comment_raw(&cursor)
    } else {
        Vec::new()
    };
    let mut meta = NodeMeta::empty().with_style("flow");
    meta.comment = DocumentCursor::joined_line_comments_raw(&cursor);
    meta.anchor = DocumentCursor::anchor(&cursor).map(|a| AnchorMark::Declares(a.to_string()));
    if DocumentCursor::document_index(&cursor) == Some(0)
        && !cursor.index().after_bom()
        && !FRONT_MATTER_AFTER_BOM.load(std::sync::atomic::Ordering::Relaxed)
    {
        if document_tree.is_none() {
            *document_tree =
                to_owned_with_comments_pruned::<_, YqSemantics>(&cursor.value(), Some(&cursor))
                    .ok()
                    .map(|(_, t)| t);
        }
        if let Some(root) = document_tree.as_ref() {
            meta = meta
                .with_head_foot_of(root.meta().head_comment().to_vec(), foot, root.meta())
                .with_preamble(root.meta().preamble().map(str::to_string));
        }
    } else if standalone {
        meta = meta.with_head_foot(DocumentCursor::head_comment_raw(&cursor), foot);
    }
    *rebuilt.meta_mut() = meta;
}
