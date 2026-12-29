//! Which scalars keep their source text after a write, and which copy another node's.

use super::*;

/// Carry a scalar's source spelling through a plain assignment whose value is a static read
/// of it (#2875): `.c = .a` on `a:` (or `a: ~`, `a: True`, `a: 0x1F`) writes `c:` (`c: ~`,
/// `c: True`, `c: 0x1F`), because go-yaml's `Set` copies the whole source node, text and all,
/// where the value alone reads back as `null`, `true`, `31`.
///
/// The same provenance gap [`propagate_assign_alias_marks`] closes for an alias mark: the
/// reconciled tree knows nothing about the write's *source* path, so a target that is new or
/// rewritten has no spelling of its own. Only the spelling is copied here, not the rest of the
/// node's presentation (quoting, flow style, a trailing comment), which `yq` copies as well and
/// which is a wider gap of its own. The spelling is kept only while it still names the value the
/// target now holds, the check the writer applies again when it prints. The source is read from
/// the finished tree, so a source a *later* stage rewrites (`.c = .a | .a = 5`) has no spelling
/// left to copy and its target prints the plain value. A mis-tagged scalar's text is read from the
/// document as it came in unless an earlier stage wrote there, so it survives that (#8770). `original`
/// and `expr` are those of [`drop_replaced_tagged_text`].
pub(super) fn propagate_assign_spellings(
    original: &Expr,
    expr: &Expr,
    value: &OwnedValue,
    pristine_value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
) {
    // Every step below reads from and writes to the document root, so a stage that navigates
    // first (`.x | .c = .a`) or filters (`select(..)`) would copy from the wrong node.
    let Some(stages) = collect_copy_chain(expr) else {
        return;
    };
    let track_values = stages.len() > 1
        && stages
            .iter()
            .any(|s| matches!(s, CopyStage::AddSub(..) | CopyStage::Del(_)));
    let mut cur_value: Option<OwnedValue> = track_values.then(|| pristine_value.clone());
    let has_text = tree_has_any_mistagged_spelling(pristine);
    // Every target that took a copy: a later write there clears the text the copy brought.
    let mut copies: Vec<Vec<MetaPathStep>> = Vec::new();
    // What the stages so far wrote or deleted, `None` once one does not say: a copy of anything else
    // reads the document as it came in, whatever a later stage does to the source. A write through an
    // alias reaches a node its path does not name.
    let mut written_paths: Option<Vec<Vec<MetaPathStep>>> = has_text.then(Vec::new);
    // What the writes nested in the stages so far name. They do not reach the result here, so no text is
    // read there. Those `expr` is without, in a bound value or a right side evaluated ahead of this pass
    // (`. as $r | .x = $r.d | .n = (.x[0] = null | 1)`), may be anywhere in the chain.
    let mut nested: Vec<&Expr> = Vec::new();
    let mut nested_known =
        !has_text || original == expr || bound_write_paths(original, &mut nested);
    let bound = nested.len();
    let has_aliases = has_text && tree_has_anchor_or_alias(pristine);
    for stage in stages {
        let (compound_op, path_expr, value_expr, update_filter) = match stage {
            CopyStage::Assign(path_expr, value_expr) => (None, path_expr, Some(value_expr), None),
            CopyStage::AddSub(op, path_expr, value_expr) => {
                (Some(op), path_expr, Some(value_expr), None)
            }
            CopyStage::Update(path_expr, filter_expr) => (None, path_expr, None, Some(filter_expr)),
            CopyStage::Del(path) => {
                written_paths = written_paths.and_then(|mut paths| {
                    paths.push(meta_path_of_path_steps(&path)?);
                    Some(paths)
                });
                if cur_value
                    .as_mut()
                    .is_some_and(|v| del_owned_at(v, &path).is_none())
                {
                    cur_value = None;
                }
                continue;
            }
        };
        let stage_val: Option<&OwnedValue> = if track_values {
            cur_value.as_ref()
        } else {
            Some(pristine_value)
        };
        let mut copied = false;
        let before = nested.len();
        nested_known = nested_known
            && (!has_text
                || (nested_write_paths(path_expr, &mut nested)
                    && value_expr.map_or_else(
                        || !update_filter.is_some_and(holds_a_write),
                        |v| nested_write_paths(v, &mut nested),
                    )));
        for path in &nested[before..] {
            drop_overwritten_copies(path, None, value, pristine, tree, &mut copies);
        }
        if update_filter.is_some_and(|f| matches!(strip_parens(f), Expr::Identity)) {
            continue;
        }
        let targets = static_nav_targets_in(path_expr, false, Some(value));
        let onto_itself = compound_op.is_none()
            && value_expr.is_some_and(|v| strip_parens(path_expr) == strip_parens(v));
        if has_text && !copies.is_empty() && !onto_itself {
            let merged = compound_op.zip(value_expr);
            drop_overwritten_copies(path_expr, merged, value, pristine, tree, &mut copies);
        }
        // The text of mis-tagged scalars, as the copy at this stage read it.
        let copy_text = |tree: &mut CommentTree, target: &[MetaPathStep], read: &[TreeStep<'_>]| {
            let was = meta_path_in(pristine_value, read);
            if nested
                .iter()
                .any(|path| may_write(path, value, &meta_path_in(value, read)))
            {
                drop_text_at(tree, std::iter::once(target.to_vec()));
                return;
            }
            let untouched = written_paths
                .as_ref()
                .is_some_and(|paths| !overlaps(paths, &was));
            let source = if untouched {
                tagged_text_source(pristine_value, pristine, &was)
            } else {
                tagged_text_source(value, tree, &meta_path_in(value, read))
            };
            copy_tagged_text(value, tree, target, source);
        };
        if let (Some(path_steps), Some(value_steps)) = (
            static_nav_steps_in(path_expr, Some(value)),
            value_expr.and_then(|v| static_nav_steps_in(v, Some(value))),
        ) {
            let target_empty = compound_op.is_none()
                || stage_val.is_some_and(|v| {
                    owned_value_at(v, &meta_path_in(v, &path_steps)).is_none_or(OwnedValue::is_null)
                });
            if target_empty {
                copied = true;
                let (target, read) = (
                    meta_path_in(value, &path_steps),
                    meta_path_in(value, &value_steps),
                );
                let source_steps = value_steps.clone();
                let path_steps = meta_path_to_tree_steps(&target);
                let value_steps = meta_path_to_tree_steps(&read);
                // The target is a copy of the source node, so it takes the source's spelling or,
                // when the source has none, none at all: `.c = .a | .c = .b` leaves `c` as `b`
                // was written.
                if let (Some(source), Some(written)) = (
                    comment_tree_at_path_mut(tree, &value_steps).map(|node| node.meta().clone()),
                    owned_value_at(value, &target),
                ) {
                    let spelling = source
                        .spelling()
                        .filter(|spelling| spelling_names_value(spelling, written))
                        .or_else(|| tagged_spelling(&source, written))
                        .map(str::to_string);
                    // The value is there (checked above), so a tree that stops short of it (a key
                    // the write created under a new mapping) is grown to reach it.
                    if let Some(node @ CommentTree::Leaf(_)) =
                        comment_tree_at_path_or_create_mut(tree, &path_steps)
                    {
                        let meta = node.meta().with_spelling(spelling);
                        *node.meta_mut() = meta;
                    }
                }
                // Not under the source above: a later stage may have deleted it (`.x = .d | del(.d)`).
                if has_text {
                    copy_text(tree, &target, &source_steps);
                    copies.push(target);
                }
            }
        }
        // A scalar written outright is a new node, without the text an earlier stage copied there
        // (`.n = .c | .n += null`, #8770).
        if !copied && update_filter.is_none() {
            for steps in targets.iter().flatten() {
                let target = meta_path_in(value, steps);
                if let Some(node @ CommentTree::Leaf(_)) =
                    comment_tree_at_path_mut(tree, &meta_path_to_tree_steps(&target))
                {
                    drop_tagged_text(node);
                }
                // A comma of targets (`(.x, .y) = .d`) takes a copy each.
                if let (true, None, Some(read)) = (
                    has_text,
                    compound_op,
                    value_expr.and_then(|v| static_nav_steps_in(v, Some(value))),
                ) {
                    copy_text(tree, &target, &read);
                    copies.push(target);
                }
            }
        }
        if has_text {
            match (&targets, &mut written_paths) {
                (Some(targets), Some(paths)) if !has_aliases => {
                    paths.extend(targets.iter().map(|steps| meta_path_in(value, steps)));
                }
                _ => written_paths = None,
            }
        }
        if cur_value.is_some() {
            let (Some(targets), Some(value_expr)) =
                (static_nav_targets(path_expr, false), value_expr)
            else {
                cur_value = None;
                continue;
            };
            let path_targets: Vec<Vec<PathStep>> = targets
                .iter()
                .map(|steps| tree_steps_to_path_steps(steps))
                .collect();
            if cur_value.as_mut().is_some_and(|v| match compound_op {
                None => !advance_owned_assign(v, &path_targets, value_expr),
                Some(op) => !advance_owned_compound(v, op, &path_targets, value_expr),
            }) {
                cur_value = None;
            }
        }
    }
    if nested_known {
        for path in &nested[..bound] {
            drop_overwritten_copies(path, None, value, pristine, tree, &mut copies);
        }
    } else {
        drop_text_at(tree, copies.iter());
    }
}

/// Whether a write to `path` may reach the node at `node`, inside it or around it.
fn may_write(path: &Expr, value: &OwnedValue, node: &[MetaPathStep]) -> bool {
    write_regions(path, Some(value)).is_none_or(|regions| {
        regions
            .iter()
            .any(|(steps, _)| same_node_or_under(&meta_path_in(value, steps), node))
    })
}

/// The paths of the writes nested in the filter as written, in a bound value (`(.x[0] = null) as $q | ..`)
/// or in a stage's path or right side, onto `out`. `false` when one does not start at the document.
fn bound_write_paths<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) -> bool {
    match expr {
        Expr::Paren(inner) | Expr::Optional(inner) => bound_write_paths(inner, out),
        Expr::Pipe(stages) => stages.iter().all(|stage| bound_write_paths(stage, out)),
        Expr::As { expr, body, .. } => {
            nested_write_paths(expr, out) && bound_write_paths(body, out)
        }
        Expr::Assign { path, value } | Expr::CompoundAssign { path, value, .. } => {
            nested_write_paths(path, out) && nested_write_paths(value, out)
        }
        _ => !has_unfollowed_write(expr),
    }
}

/// The paths of the writes in `expr`, read at the document root, onto `out`; `false` when one of them
/// does not start there (`.x | .[0] = null`).
fn nested_write_paths<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) -> bool {
    if !holds_a_write(expr) {
        return true;
    }
    match expr {
        Expr::Paren(inner) | Expr::Optional(inner) => nested_write_paths(inner, out),
        Expr::Comma(branches) => branches.iter().all(|e| nested_write_paths(e, out)),
        Expr::Pipe(stages) => {
            let last = stages.iter().rposition(holds_a_write).unwrap_or(0);
            stages[..last].iter().all(is_write_chain)
                && stages[..=last].iter().all(|e| nested_write_paths(e, out))
        }
        Expr::Assign { path, value }
        | Expr::CompoundAssign { path, value, .. }
        | Expr::AlternativeAssign { path, value } => {
            out.push(path);
            nested_write_paths(path, out) && nested_write_paths(value, out)
        }
        Expr::Update { path, .. } | Expr::Builtin(Builtin::Del(path)) => {
            out.push(path);
            nested_write_paths(path, out)
        }
        Expr::As { expr, body, .. } => {
            nested_write_paths(expr, out) && nested_write_paths(body, out)
        }
        _ => false,
    }
}

/// Forget the text an earlier copy of the chain brought to a node the write to `path` replaces, so that
/// none is printed over an equal new value (`.x = .d | .x[0] = null`, #8770). `copies` are the targets so
/// far, and `merged` the operator and right side of a `+=` or `-=`. A path that names its nodes only when it
/// runs (`.x[]`, `.x[-1]`) may have replaced any under the steps it starts with.
fn drop_overwritten_copies(
    path: &Expr,
    merged: Option<(&AssignOp, &Expr)>,
    value: &OwnedValue,
    pristine: &CommentTree,
    tree: &mut CommentTree,
    copies: &mut Vec<Vec<MetaPathStep>>,
) {
    let Some(regions) = write_regions(path, Some(value)) else {
        drop_text_at(tree, copies.drain(..));
        return;
    };
    for (steps, exact) in regions {
        let target = meta_path_in(value, &steps);
        // Through an anchor or alias the write reaches each position that shares the node.
        if passes_anchor_or_alias(pristine, &target) {
            let shared = copies
                .iter()
                .filter(|copy| passes_anchor_or_alias(pristine, copy));
            drop_text_at(tree, shared);
        }
        if !copies.iter().any(|copy| same_node_or_under(copy, &target)) {
            continue;
        }
        match (
            written_node(tree, &meta_path_to_tree_steps(&target), false),
            merged.filter(|_| exact),
        ) {
            (Some((CommentTree::Array(..), true)), Some((AssignOp::Add, added)))
                if matches!(strip_parens(added), Expr::Array(_)) => {}
            (Some((CommentTree::Object(_, fields, _), true)), Some((AssignOp::Add, added)))
                if literal_object_keys(added).is_some() =>
            {
                for key in literal_object_keys(added).into_iter().flatten() {
                    if let Some(field) = fields.get_mut(key) {
                        drop_tagged_text(field);
                    }
                }
            }
            (Some((node, true)), _) => drop_tagged_text(node),
            // An item the path does not name once the sequence may have grown (`.x["-1"]`).
            (Some((_, false)), _) => {
                let reached = copies
                    .iter()
                    .filter(|copy| same_node_or_under(copy, &target));
                drop_text_at(tree, reached);
            }
            (None, _) => {}
        }
    }
}

/// [`drop_tagged_text`] at each of `paths`.
fn drop_text_at<P: std::borrow::Borrow<Vec<MetaPathStep>>>(
    tree: &mut CommentTree,
    paths: impl Iterator<Item = P>,
) {
    for path in paths {
        if let Some(node) = comment_tree_at_path_mut(tree, &meta_path_to_tree_steps(path.borrow()))
        {
            drop_tagged_text(node);
        }
    }
}

/// Whether an anchor or alias is on `path` in `tree`, its last node included.
fn passes_anchor_or_alias(tree: &CommentTree, path: &[MetaPathStep]) -> bool {
    let steps = meta_path_to_tree_steps(path);
    (0..=steps.len()).any(|n| {
        comment_tree_at_path(tree, &steps[..n]).is_some_and(|node| node.anchor_mark().is_some())
    })
}

/// The value and node at `path`, when a mis-tagged scalar is in it.
fn tagged_text_source<'v>(
    value: &'v OwnedValue,
    tree: &CommentTree,
    path: &[MetaPathStep],
) -> Option<(&'v OwnedValue, CommentTree)> {
    let node = comment_tree_at_path(tree, &meta_path_to_tree_steps(path))
        .filter(|node| tree_has_any_mistagged_spelling(node))?;
    Some((owned_value_at(value, path)?, node.clone()))
}

/// The part of [`propagate_assign_spellings`] for mis-tagged scalars (`.x[0] = .d` on
/// `d: [!!null zzz]`, #8770): their text in `source`, the value and node the copy read, where the target
/// still holds that value.
fn copy_tagged_text(
    value: &OwnedValue,
    tree: &mut CommentTree,
    target: &[MetaPathStep],
    source: Option<(&OwnedValue, CommentTree)>,
) {
    if let (Some((held, source)), Some(written), Some(node)) = (
        source,
        owned_value_at(value, target),
        comment_tree_at_path_mut(tree, &meta_path_to_tree_steps(target)),
    ) {
        if held == written {
            copy_spellings_recursive(&source, written, node);
        }
    }
}

/// Whether `path` names one of `paths`, or a node inside or around one.
pub(super) fn overlaps(paths: &[Vec<MetaPathStep>], path: &[MetaPathStep]) -> bool {
    paths.iter().any(|at| same_node_or_under(at, path))
}

/// Whether one of two paths names the other's node or one around it. A key and an index may name the same
/// node (`.m[3]`, `.d["-1"]`), so they count as equal.
pub(super) fn same_node_or_under(a: &[MetaPathStep], b: &[MetaPathStep]) -> bool {
    a.iter().zip(b).all(|steps| match steps {
        (MetaPathStep::Key(a), MetaPathStep::Key(b)) => a == b,
        (MetaPathStep::Index(a), MetaPathStep::Index(b)) => a == b,
        _ => true,
    })
}

/// Whether `meta` holds a mis-tagged `!!bool`, `!!null`, `!!int`, or `!!float` scalar spelling
/// whose text does not resolve to a value of that tag's type (`!!bool maybe`, `!!null zzz`,
/// `!!int -0`), or for `!!float` resolves to an integer (`!!float 0x1F`, #9286).
fn node_has_mistagged_spelling(meta: &NodeMeta) -> bool {
    let Some(tag) = meta.tag() else {
        return false;
    };
    if !matches!(tag, "!!bool" | "!!null" | "!!int" | "!!float") {
        return false;
    }
    meta.spelling().is_some_and(|spelling| {
        let resolved = resolve_plain_yq(spelling);
        match tag {
            "!!bool" => !matches!(resolved, ResolvedScalar::Bool(_)),
            "!!null" => !matches!(resolved, ResolvedScalar::Null),
            "!!int" => !matches!(resolved, ResolvedScalar::Int(_)),
            "!!float" => matches!(resolved, ResolvedScalar::Int(_)) || spelling == "-0",
            _ => false,
        }
    })
}

/// Whether any node in `tree` carries a mis-tagged scalar spelling (#8770).
pub(super) fn tree_has_any_mistagged_spelling(tree: &CommentTree) -> bool {
    node_has_mistagged_spelling(tree.meta())
        || match tree {
            CommentTree::Array(_, items) => items.iter().any(tree_has_any_mistagged_spelling),
            CommentTree::Object(_, fields, _) => {
                fields.values().any(tree_has_any_mistagged_spelling)
            }
            CommentTree::Leaf(_) | CommentTree::Silent(_) => false,
        }
}

/// Whether any node in `tree` carries an untagged non-canonical null (`""`/`~`/`Null`/`NULL`) or
/// an explicit `!!null` tag with a non-canonical spelling (#9215).
pub(super) fn tree_null_spellings(tree: &CommentTree) -> (bool, bool) {
    let meta = tree.meta();
    let untagged = meta.tag().is_none()
        && meta.style.is_empty()
        && matches!(meta.spelling(), Some("" | "~" | "Null" | "NULL"));
    let explicit = meta.tag() == Some("!!null") && meta.spelling().is_some_and(|sp| sp != "null");
    let fold = |acc: (bool, bool), ch: &CommentTree| {
        let (un, ex) = tree_null_spellings(ch);
        (acc.0 || un, acc.1 || ex)
    };
    match tree {
        CommentTree::Array(_, items) => items.iter().fold((untagged, explicit), fold),
        CommentTree::Object(_, fields, _) => fields.values().fold((untagged, explicit), fold),
        CommentTree::Leaf(_) | CommentTree::Silent(_) => (untagged, explicit),
    }
}

/// Whether `expr` is a bare single-stage exact-index sequence reshape (`|= reverse`, `|= .[S:E]`,
/// `= (.d | reverse)`, `= (.d | .[S:E])`), where [`array_sources`] aligns every element by exact
/// index without value matching (#8770, #9215).
fn is_bare_exact_array_reshape(expr: &Expr, tree: &CommentTree) -> bool {
    let target_is_array = |path: &Expr| {
        if matches!(strip_parens(path), Expr::Identity) {
            matches!(tree, CommentTree::Array(..))
        } else {
            static_nav_steps(path).is_some_and(|steps| {
                matches!(
                    comment_tree_at_path(tree, &steps),
                    Some(CommentTree::Array(..))
                )
            })
        }
    };
    match strip_parens(expr) {
        Expr::Optional(inner) => is_bare_exact_array_reshape(inner, tree),
        Expr::Update { path, filter } => {
            ArrayWriteShape::of_reshape(filter).is_reshape() && target_is_array(path)
        }
        Expr::Assign { path, value } => {
            ArrayWriteShape::of_self_reshape(path, value).is_reshape() && target_is_array(path)
        }
        _ => false,
    }
}

/// Forget the text of a mis-tagged `!!bool` or `!!null` scalar (#8524, #8770) wherever `expr` may
/// have replaced the node with an equal value, which the reconcile cannot tell from leaving it
/// alone: `.c = $x` writes `false` over a `c: !!bool maybe` that was false already. Only the writes
/// listed here are known to leave the other nodes be (or, for bare `|= reverse` / `|= .[S:E]`,
/// align by exact index); after anything else no text is kept. `expr` is `original` as the
/// reconcile reads it, without its `as` bindings, so a write inside one of those is only in
/// `original`.
pub(super) fn drop_replaced_tagged_text(
    original: &Expr,
    expr: &Expr,
    pristine: Option<&OwnedValue>,
    tree: &mut CommentTree,
) {
    if !tree_has_any_mistagged_spelling(tree)
        || (!has_unfollowed_write(original) && is_bare_exact_array_reshape(original, tree))
    {
        return;
    }
    // What a write replaced is looked up in the result's tree by the write's own path. That finds
    // another node once a `del` has moved elements, and misses the anchor's node that a write
    // through an alias changes. A spelled key (`.m[0x2]`) loses its spelling in those steps, and
    // the spelling is what names a mapping's key. After two item writes with one of them in a
    // `with`, the reconcile may have matched a grown sequence's items by value, one off.
    let item_writes = item_write_count(expr);
    let precise = !may_move_items(expr)
        && (item_writes < 2 || !has_update_by_writes(expr))
        && !tree_has_anchor_or_alias(tree)
        && !has_unfollowed_write(original)
        && !jq::walk::any_subexpr(expr, &mut |e| e.spelled_int_bracket().is_some());
    // A lone write whose path names its nodes only when it runs (`.d[.n] = 5`, `.m[] = .z`), an
    // append, or a `P |= . // rhs` update, optionally beside `sort_keys` or inside a static
    // `with(P; ..)` (#9215, #9219).
    if precise {
        if let Some(pristine) = pristine {
            if drop_text_at_computed_targets(expr, pristine, tree) {
                return;
            }
        }
    }
    let mode = match item_writes {
        _ if !precise => TextDrop::Coarse,
        1 => TextDrop::LoneItem,
        _ => TextDrop::Precise,
    };
    drop_replaced_tagged_text_walk(expr, tree, mode);
}

/// The path of `expr` where it is `P += [x]` or `P |= . + [x]`.
pub(super) fn append_path(expr: &Expr) -> Option<&Expr> {
    match strip_parens(expr) {
        Expr::CompoundAssign {
            path,
            op: AssignOp::Add,
            value,
        } if matches!(strip_parens(value), Expr::Array(_)) => Some(path.as_ref()),
        Expr::Update { path, filter }
            if matches!(
                strip_parens(filter),
                Expr::Arithmetic { op: ArithOp::Add, left, right, .. }
                    if matches!(strip_parens(left), Expr::Identity)
                        && matches!(strip_parens(right), Expr::Array(_))
            ) =>
        {
            Some(path.as_ref())
        }
        _ => None,
    }
}

/// The nodes a write to `path`, which goes through `parent`, replaces in `pristine`: where assigning
/// a marker to `path` leaves it. `path(P)` names nothing through `parent` outside a write (#9219), so
/// the write itself is asked. A node inside another one named may be left out. No nodes where the
/// marker lands nowhere, `None` when the write cannot be run.
#[cold]
#[inline(never)]
pub(super) fn parent_write_targets(
    path: &Expr,
    pristine: &OwnedValue,
) -> Option<Vec<Vec<MetaPathStep>>> {
    fn marked(
        value: &OwnedValue,
        marker: &OwnedValue,
        at: &mut Vec<MetaPathStep>,
        out: &mut Vec<Vec<MetaPathStep>>,
    ) {
        match value {
            OwnedValue::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    at.push(MetaPathStep::Index(i));
                    marked(item, marker, at, out);
                    at.pop();
                }
            }
            OwnedValue::Object(fields) => {
                for (key, field) in fields {
                    at.push(MetaPathStep::Key(key.to_string()));
                    marked(field, marker, at, out);
                    at.pop();
                }
            }
            _ if value == marker => out.push(at.clone()),
            _ => {}
        }
    }
    const MARKER: &str = "succinctly-9219-marker";
    let write = Expr::Assign {
        path: Box::new(path.clone()),
        value: Box::new(Expr::Literal(Literal::String(MARKER.into()))),
    };
    let [written] = <[OwnedValue; 1]>::try_from(evaluate_input_quiet(pristine, &write)?).ok()?;
    let mut targets = Vec::new();
    marked(
        &written,
        &OwnedValue::String(MARKER.into()),
        &mut Vec::new(),
        &mut targets,
    );
    Some(targets)
}

/// Whether `path` reads `parent` anywhere.
pub(super) fn reads_parent(path: &Expr) -> bool {
    jq::walk::contains_builtin(path, |b| matches!(b, Builtin::Parent | Builtin::ParentN(_)))
}

/// Whether running `path` again over the document as it came in may name other nodes than the write
/// did: it reads input, the clock, chance or another file, or presentation, which that copy lacks.
pub(super) fn rereads_differently(path: &Expr) -> bool {
    jq::walk::contains_builtin(path, |b| {
        matches!(
            b,
            Builtin::Shuffle
                | Builtin::Now
                | Builtin::Load(..)
                | Builtin::Input
                | Builtin::Inputs
                | Builtin::InputLineNumber
                | Builtin::InputFilename
                | Builtin::Filename
                | Builtin::FileIndex
                | Builtin::DocumentIndex
                | Builtin::EvalExpr(..)
                | Builtin::System(..)
                | Builtin::Tag
                | Builtin::Anchor
                | Builtin::Alias
                | Builtin::Style
                | Builtin::Line
                | Builtin::Column
                | Builtin::LineComment
                | Builtin::HeadComment
                | Builtin::FootComment
                | Builtin::AtOffset(..)
                | Builtin::AtPosition(..)
        )
    })
}

/// `(.d[0] | parent) |= reverse` (or `|= .[S:E]`) as the presentation passes read it, `.d |= reverse`,
/// so that each item's text, tag and comments move with it as yq moves them (#9219). Only where the
/// path is static up to the `parent`, names an item that is there, and the document has mis-tagged
/// scalars and no anchor or alias.
#[cold]
#[inline(never)]
pub(super) fn parent_reshape_as_one_write(
    expr: &Expr,
    root: &OwnedValue,
    tree: &CommentTree,
) -> Option<Expr> {
    let Expr::Update { path, filter } = strip_parens(expr) else {
        return None;
    };
    let Expr::Pipe(stages) = strip_parens(path) else {
        return None;
    };
    let (last, below) = stages.split_last()?;
    if !matches!(strip_parens(last), Expr::Builtin(Builtin::Parent))
        || !ArrayWriteShape::of_reshape(filter).is_reshape()
        || !tree_has_any_mistagged_spelling(tree)
        || tree_has_anchor_or_alias(tree)
    {
        return None;
    }
    let mut steps = Vec::new();
    if !below
        .iter()
        .all(|stage| push_static_nav_steps(stage, None, &mut steps))
    {
        return None;
    }
    let child = meta_path_of(&steps);
    owned_value_at(root, &child)?;
    let (_, parent) = child.split_last()?;
    if !matches!(owned_value_at(root, parent), Some(OwnedValue::Array(_))) {
        return None;
    }
    Some(Expr::Update {
        path: Box::new(nav_expr_of(parent)?),
        filter: filter.clone(),
    })
}

/// If `expr` is one non-passthrough stage optionally surrounded by `.` and `sort_keys(...)`
/// stages, return that stage and the document it sees (with any leading `sort_keys` applied to
/// `pristine`).
#[cold]
#[inline(never)]
fn lone_stage_through_sort_keys<'e, 'v>(
    expr: &'e Expr,
    pristine: &'v OwnedValue,
) -> Option<(&'e Expr, std::borrow::Cow<'v, OwnedValue>)> {
    let mut stages = Vec::new();
    flatten_plain_pipe(expr, &mut stages);
    let mut lone: Option<usize> = None;
    for (idx, stage) in stages.iter().enumerate() {
        if matches!(
            strip_parens(stage),
            Expr::Identity | Expr::Builtin(Builtin::SortKeys(_))
        ) {
            continue;
        }
        if lone.is_some() {
            return None;
        }
        lone = Some(idx);
    }
    let at = lone?;
    let mut doc = std::borrow::Cow::Borrowed(pristine);
    for stage in &stages[..at] {
        if matches!(strip_parens(stage), Expr::Builtin(Builtin::SortKeys(_))) {
            if rereads_differently(stage) {
                return None;
            }
            let [next] = <[OwnedValue; 1]>::try_from(evaluate_input_quiet(&doc, stage)?).ok()?;
            doc = std::borrow::Cow::Owned(next);
        }
    }
    Some((strip_parens(stages[at]), doc))
}

/// [`drop_replaced_tagged_text`] for `expr` a single write (optionally beside `sort_keys` or inside
/// `with(P; ..)` for `.` or a single static `P`) over `pristine`, the document it reads: appends to
/// sequences replace nothing, `P |= . // rhs` leaves truthy targets untouched, and a computed path
/// forgets the text only at the nodes `path(P)` names (or [`parent_write_targets`] when `P` reads
/// `parent`). `false` when `expr` is not such a write or its nodes cannot be named, which leaves
/// the text to the walk.
#[cold]
#[inline(never)]
fn drop_text_at_computed_targets(
    expr: &Expr,
    pristine: &OwnedValue,
    tree: &mut CommentTree,
) -> bool {
    let Some((stage, doc)) = lone_stage_through_sort_keys(expr, pristine) else {
        return false;
    };
    // `with(P; f)` where `P` is `.` or a single static path writes under `P` what `f` alone does.
    // `has_unfollowed_write` already excludes `parent` inside `f`.
    let (prefix, write, in_with) = match stage {
        Expr::Update { path, filter }
            if is_write_chain(filter) && !matches!(strip_parens(filter), Expr::Identity) =>
        {
            let steps = if matches!(strip_parens(path), Expr::Identity) {
                Vec::new()
            } else {
                let Some(steps) = static_nav_steps(path) else {
                    return false;
                };
                steps
            };
            (steps, strip_parens(filter), true)
        }
        other => (Vec::new(), other, false),
    };
    let path = match write {
        Expr::Assign { path, value } if strip_parens(path) == strip_parens(value) => return false,
        Expr::Update { filter, .. } if matches!(strip_parens(filter), Expr::Identity) => {
            return false;
        }
        Expr::Assign { path, .. }
        | Expr::Update { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::AlternativeAssign { path, .. } => path,
        _ => return false,
    };
    let (sub_doc, sub_tree) = if prefix.is_empty() {
        (doc.as_ref(), tree)
    } else {
        let Some(sub_doc) = owned_value_at(&doc, &meta_path_in(&doc, &prefix)) else {
            return false;
        };
        let Some((sub_tree, true)) = written_node(tree, &prefix, false) else {
            return false;
        };
        (sub_doc, sub_tree)
    };
    let is_append = append_path(write).is_some();
    let alt_update = matches!(
        write,
        Expr::Update { filter, .. }
            if matches!(
                strip_parens(filter),
                Expr::Alternative(left, _) if matches!(strip_parens(left), Expr::Identity)
            )
    );
    // An append to static sequences replaces nothing.
    if is_append {
        if let Some(static_targets) = tagged_text_targets(path) {
            if static_targets.iter().all(|steps| {
                matches!(
                    comment_tree_at_path_mut(sub_tree, steps),
                    Some(CommentTree::Array(..))
                )
            }) {
                return true;
            }
        }
    }
    if (!alt_update && tagged_text_targets(path).is_some()) || rereads_differently(path) {
        return false;
    }
    let through_parent = reads_parent(path);
    let targets = if through_parent {
        parent_write_targets(path, sub_doc)
    } else if write_regions(path, None).is_some() {
        let named = Expr::Builtin(Builtin::Path(Box::new((**path).clone())));
        evaluate_input_quiet(sub_doc, &named).and_then(|found| {
            found
                .iter()
                .map(|found| meta_path_from_value(found, sub_doc))
                .collect()
        })
    } else {
        None
    };
    let Some(targets) = targets else {
        return false;
    };
    // A `with` reconciles an array's items by value, so writes that overwrite one and grow the
    // sequence (`with(.; .[(0, 3)] = 5)`) can move another item's presentation onto a target.
    let touches_array = matches!(sub_tree, CommentTree::Array(..))
        || targets.iter().any(|target| {
            target
                .iter()
                .any(|step| matches!(step, MetaPathStep::Index(_)))
        });
    if in_with && targets.len() > 1 && touches_array {
        return false;
    }
    // An append to sequences through `parent` replaces nothing, as with a static path.
    if through_parent
        && is_append
        && targets.iter().all(|target| {
            matches!(
                written_node(sub_tree, &meta_path_to_tree_steps(target), false),
                Some((CommentTree::Array(..), true))
            )
        })
    {
        return true;
    }
    for target in &targets {
        if alt_update && owned_value_at(sub_doc, target).is_some_and(OwnedValue::is_truthy) {
            continue;
        }
        if let Some((node, _)) = written_node(sub_tree, &meta_path_to_tree_steps(target), false) {
            drop_tagged_text(node);
        }
    }
    true
}

/// How [`drop_replaced_tagged_text_walk`] follows a write.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TextDrop {
    /// Only a plain `=` or `|=` of one static path; any other write gives up the whole tree's text.
    Coarse,
    /// Every write of static paths, by the node each one names.
    Precise,
    /// The same, where one sequence item at most is written, so an index from the end still names it.
    LoneItem,
}

/// Whether a `del` in `expr` may remove a sequence's item and so move the ones after it: any but
/// one of static paths that each end in a key no sequence has.
pub(super) fn may_move_items(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        let Expr::Builtin(Builtin::Del(path)) = e else {
            return false;
        };
        static_nav_targets(path, false).is_none_or(|targets| {
            !targets.iter().all(|steps| {
                matches!(steps.last(), Some(TreeStep::Key(k)) if jq::yq_parse_int64(k).is_none())
            })
        })
    })
}

/// How many nodes the writes and `del`s of `expr` name through a sequence item or a key yq can read
/// as one. Only static paths are counted: a lone computed write is handled by
/// [`drop_text_at_computed_targets`] (which has its own `with` guard), and any other gives up all
/// text under the steps it starts with.
fn item_write_count(expr: &Expr) -> usize {
    let mut count = 0;
    jq::walk::any_subexpr(expr, &mut |e| {
        let path = match e {
            Expr::Assign { path, .. }
            | Expr::Update { path, .. }
            | Expr::CompoundAssign { path, .. }
            | Expr::AlternativeAssign { path, .. }
            | Expr::Builtin(Builtin::Del(path)) => path,
            _ => return false,
        };
        let is_item = |step: &TreeStep<'_>| match step {
            TreeStep::Index(_) => true,
            TreeStep::Key(key) => jq::yq_parse_int64(key).is_some(),
        };
        let targets = tagged_text_targets(path).unwrap_or_default();
        count += targets
            .iter()
            .filter(|steps| steps.iter().any(is_item))
            .count();
        false
    });
    count
}

/// Whether `expr` holds a write that [`drop_replaced_tagged_text_walk`] does not follow: one in a
/// right-hand side (`.n += (.t = null | 1)`), a path, a bound value (`(.t = null) as $x | ..`), a
/// metadata write or a `sort_keys`. yq applies each of them to the document. The arms are the walk's:
/// what it gives up everything for needs no answer here.
pub(super) fn has_unfollowed_write(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) | Expr::Optional(inner) | Expr::Array(inner) => {
            has_unfollowed_write(inner)
        }
        Expr::Pipe(stages) => stages.iter().any(has_unfollowed_write),
        Expr::Comma(branches) => branches.iter().any(has_unfollowed_write),
        Expr::As { expr, body, .. } => holds_a_write(expr) || has_unfollowed_write(body),
        Expr::YqAsWithOuter(b) => {
            holds_a_write(&b.expr) || holds_a_write(&b.outer) || has_unfollowed_write(&b.body)
        }
        Expr::Assign { path, value }
        | Expr::CompoundAssign { path, value, .. }
        | Expr::AlternativeAssign { path, value } => holds_a_write(path) || holds_a_write(value),
        // A filter that is writes is walked into; any other gives up all of its target.
        Expr::Update { path, filter } => {
            let body = match strip_parens(filter) {
                Expr::Builtin(Builtin::Map(inner)) => inner.as_ref(),
                other => other,
            };
            holds_a_write(path)
                || if is_write_chain(body) {
                    has_unfollowed_write(body)
                        || jq::walk::contains_builtin(body, |b| {
                            matches!(b, Builtin::Parent | Builtin::ParentN(_))
                        })
                } else {
                    holds_a_write(filter)
                }
        }
        Expr::Builtin(Builtin::Del(path)) => holds_a_write(path),
        Expr::MetaAssign { .. } | Expr::Builtin(Builtin::SortKeys(_)) => holds_a_write(expr),
        _ => false,
    }
}

/// Whether `expr` writes a value, or deletes a node, anywhere in it.
pub(super) fn holds_a_write(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Assign { .. }
                | Expr::Update { .. }
                | Expr::CompoundAssign { .. }
                | Expr::AlternativeAssign { .. }
                | Expr::Builtin(Builtin::Del(_) | Builtin::DelPaths(_) | Builtin::SetPath(..))
        )
    })
}

/// Whether `expr` has an update whose filter is itself writes (`with(P; .a = 1)`).
pub(super) fn has_update_by_writes(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(e, Expr::Update { filter, .. }
            if is_write_chain(filter) && !matches!(strip_parens(filter), Expr::Identity))
    })
}

/// Whether `tree` declares an anchor or holds an alias anywhere.
pub(super) fn tree_has_anchor_or_alias(tree: &CommentTree) -> bool {
    tree.anchor_mark().is_some()
        || match tree {
            CommentTree::Array(_, items) => items.iter().any(tree_has_anchor_or_alias),
            CommentTree::Object(_, fields, _) => fields.values().any(tree_has_anchor_or_alias),
            CommentTree::Leaf(_) | CommentTree::Silent(_) => false,
        }
}

/// The node a write to `steps` replaces, and whether the steps reach it. `.d["0"]` names an item,
/// and `.m[1]` the mapping's key `1` (not `0x1` or `01`, which yq compares as text). An item counted
/// from the end (`.d["-1"]`) is looked up only where this is the one item written (`lone`):
/// otherwise the sequence may have grown since, and the sequence is the answer, with everything
/// under it, as a `!!null` is for any step into it. `None` where the result has no such node, or the
/// steps go into another scalar, which yq ignores. What a write added is there, with the text of a
/// node an earlier `del` removed if the reconcile matched the two.
fn written_node<'t>(
    tree: &'t mut CommentTree,
    steps: &[TreeStep<'_>],
    lone: bool,
) -> Option<(&'t mut CommentTree, bool)> {
    let Some((step, rest)) = steps.split_first() else {
        return Some((tree, true));
    };
    let at = match (&*tree, step) {
        (CommentTree::Object(_, fields, _), TreeStep::Key(key)) => fields.get_index_of(*key)?,
        (CommentTree::Object(_, fields, _), TreeStep::Index(i)) => {
            fields.get_index_of(i.to_string().as_str())?
        }
        (CommentTree::Array(..), TreeStep::Index(i)) => *i,
        (CommentTree::Array(_, items), TreeStep::Key(key)) => {
            let at = match jq::yq_parse_int64(key) {
                Some(i) if i >= 0 || lone => resolved_index(i, items.len()),
                _ => return Some((tree, false)),
            };
            at?
        }
        (CommentTree::Leaf(_) | CommentTree::Silent(_), _) => {
            return (tree.meta().tag() == Some("!!null")).then_some((tree, false));
        }
    };
    let node = match tree {
        CommentTree::Object(_, fields, _) => fields.get_index_mut(at)?.1,
        CommentTree::Array(_, items) => items.get_mut(at)?,
        CommentTree::Leaf(_) | CommentTree::Silent(_) => return None,
    };
    written_node(node, rest, lone)
}

/// The nodes a write to `path` replaces, the document root (no steps) included; `None` when the
/// path does not say which.
pub(super) fn tagged_text_targets(path: &Expr) -> Option<Vec<Vec<TreeStep<'_>>>> {
    if matches!(strip_parens(path), Expr::Identity) {
        return Some(vec![Vec::new()]);
    }
    static_nav_targets(path, false)
}

/// Where in `value` the write to `path` happens: the steps of each node it names, with `true`, or those
/// `path` starts with when the rest only goes down from there (`.x` of `.x[]`, `.x[-1]` and
/// `.x[] | select(..)`), with `false`. `None` when it may be anywhere.
pub(super) fn write_regions<'e>(
    path: &'e Expr,
    value: Option<&OwnedValue>,
) -> Option<Vec<(Vec<TreeStep<'e>>, bool)>> {
    match path {
        Expr::Paren(inner) => write_regions(inner, value),
        Expr::Comma(branches) => {
            let mut regions = Vec::new();
            for branch in branches {
                regions.extend(write_regions(branch, value)?);
            }
            Some(regions)
        }
        _ => {
            let mut steps = Vec::new();
            let exact = push_leading_steps(path, value, &mut steps)?;
            Some(vec![(steps, exact)])
        }
    }
}

/// Push the steps `path` starts with: `Some(true)` for all of it, `Some(false)` where the rest stays at or
/// under the node reached, `None` otherwise (`.x | parent`).
fn push_leading_steps<'e>(
    path: &'e Expr,
    value: Option<&OwnedValue>,
    out: &mut Vec<TreeStep<'e>>,
) -> Option<bool> {
    let before = out.len();
    if matches!(path, Expr::Identity) || push_static_nav_steps(path, value, out) {
        return Some(true);
    }
    out.truncate(before);
    match path {
        Expr::Paren(inner) | Expr::Optional(inner) => push_leading_steps(inner, value, out),
        Expr::Pipe(stages) => {
            for (i, stage) in stages.iter().enumerate() {
                if !push_leading_steps(stage, value, out)? {
                    return stages[i + 1..].iter().all(stays_under).then_some(false);
                }
            }
            Some(true)
        }
        Expr::IndexExpr { target, .. } | Expr::SliceExpr { target, .. } => {
            push_leading_steps(target, value, out).map(|_| false)
        }
        _ => stays_under(path).then_some(false),
    }
}

/// Whether every node `path` names is the one it starts from or under it.
fn stays_under(path: &Expr) -> bool {
    match path {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::RecursiveDescentWithKeys
        | Expr::Builtin(Builtin::Select(_)) => true,
        Expr::IndexExpr { target, .. } | Expr::SliceExpr { target, .. } => stays_under(target),
        Expr::Paren(inner) | Expr::Optional(inner) => stays_under(inner),
        Expr::Pipe(stages) => stages.iter().all(stays_under),
        Expr::Comma(branches) => branches.iter().all(stays_under),
        _ => false,
    }
}

/// The keys `value` names when it is an object built from literal keys alone: what `+=` and `*=`
/// may replace in the mapping they merge it into.
fn literal_object_keys(value: &Expr) -> Option<Vec<&str>> {
    let Expr::Object(entries) = strip_parens(value) else {
        return None;
    };
    entries
        .iter()
        .map(|entry| match &entry.key {
            ObjectKey::Literal(key) => Some(key.as_str()),
            _ => None,
        })
        .collect()
}

/// Whether `expr` is nothing but writes, `sort_keys` and `.`, so that as the body of `with(P; expr)`
/// (an update of `P`) it changes the node at `P` in place and never replaces it with something it
/// read. A `del` here moves no items ([`may_move_items`]).
pub(super) fn is_write_chain(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => is_write_chain(inner),
        Expr::Pipe(stages) => stages.iter().all(is_write_chain),
        Expr::Assign { .. }
        | Expr::Update { .. }
        | Expr::CompoundAssign { .. }
        | Expr::AlternativeAssign { .. }
        | Expr::MetaAssign { .. }
        | Expr::Identity
        | Expr::Builtin(Builtin::Del(_) | Builtin::SortKeys(_)) => true,
        _ => false,
    }
}

/// [`drop_replaced_tagged_text`]'s walk of `expr`.
fn drop_replaced_tagged_text_walk(expr: &Expr, tree: &mut CommentTree, mode: TextDrop) {
    match expr {
        Expr::Paren(inner) | Expr::Optional(inner) | Expr::Array(inner) => {
            drop_replaced_tagged_text_walk(inner, tree, mode);
        }
        Expr::Pipe(stages) => {
            for stage in stages {
                drop_replaced_tagged_text_walk(stage, tree, mode);
            }
        }
        Expr::Comma(branches) => {
            for branch in branches {
                drop_replaced_tagged_text_walk(branch, tree, mode);
            }
        }
        Expr::As { body, .. } => drop_replaced_tagged_text_walk(body, tree, mode),
        Expr::YqAsWithOuter(b) => drop_replaced_tagged_text_walk(&b.body, tree, mode),
        Expr::Assign { path, value } if strip_parens(path) == strip_parens(value) => {}
        Expr::Update { filter, .. } if matches!(strip_parens(filter), Expr::Identity) => {}
        Expr::Assign { path, .. } | Expr::Update { path, .. } if mode == TextDrop::Coarse => {
            match static_nav_steps(path) {
                Some(steps) => {
                    if let Some(node) = comment_tree_at_path_mut(tree, &steps) {
                        drop_tagged_text(node);
                    }
                }
                None => drop_tagged_text(tree),
            }
        }
        Expr::Assign { path, .. }
        | Expr::Update { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::AlternativeAssign { path, .. }
            if mode != TextDrop::Coarse =>
        {
            let Some(targets) = tagged_text_targets(path) else {
                // A path that names its nodes only when it runs (`.d[.n]`, `.m[]`) replaces some of
                // those under the steps it starts with and none elsewhere (#9215); where it does not
                // start from the document at all, any node.
                match write_regions(path, None) {
                    Some(regions) => {
                        for (steps, _) in regions {
                            if let Some((node, _)) = written_node(tree, &steps, false) {
                                drop_tagged_text(node);
                            }
                        }
                    }
                    None => drop_tagged_text(tree),
                }
                return;
            };
            for steps in targets {
                let Some((node, reached)) = written_node(tree, &steps, mode == TextDrop::LoneItem)
                else {
                    continue;
                };
                match (expr, node) {
                    (_, node) if !reached => drop_tagged_text(node),
                    (Expr::Update { filter, .. }, node) if is_write_chain(filter) => {
                        drop_replaced_tagged_text_walk(filter, node, mode);
                    }
                    (
                        Expr::CompoundAssign {
                            op: AssignOp::Add | AssignOp::Mul(_),
                            value,
                            ..
                        },
                        CommentTree::Object(_, fields, _),
                    ) if literal_object_keys(value).is_some() => {
                        for key in literal_object_keys(value).into_iter().flatten() {
                            if let Some(field) = fields.get_mut(key) {
                                drop_tagged_text(field);
                            }
                        }
                    }
                    (_, node) => drop_tagged_text(node),
                }
            }
        }
        // A deleted key that is in the result was written again, as a new node.
        Expr::Builtin(Builtin::Del(path)) if mode != TextDrop::Coarse => {
            for steps in static_nav_targets(path, false).into_iter().flatten() {
                if let Some((node, true)) = written_node(tree, &steps, false) {
                    drop_tagged_text(node);
                }
            }
        }
        Expr::Identity | Expr::MetaAssign { .. } | Expr::Builtin(Builtin::Del(_)) => {}
        Expr::Builtin(Builtin::SortKeys(arg))
            if arg.as_deref().is_none_or(|e| !holds_a_write(e)) => {}
        read if static_nav_steps(read).is_some() => {}
        _ => drop_tagged_text(tree),
    }
}

/// [`drop_replaced_tagged_text`] for `tree` and everything under it. A spelling that does name a
/// value of its tag's type (`!!bool True`) is left to the rules every spelling follows.
pub(super) fn drop_tagged_text(tree: &mut CommentTree) {
    if node_has_mistagged_spelling(tree.meta()) {
        let meta = tree.meta().with_spelling(None);
        *tree.meta_mut() = meta;
    }
    match tree {
        CommentTree::Array(_, items) => items.iter_mut().for_each(drop_tagged_text),
        CommentTree::Object(_, fields, _) => fields.values_mut().for_each(drop_tagged_text),
        _ => {}
    }
}

/// Internal `NodeMeta::style` marker set by [`unwrap_bare_scalar_tree`] when an unwrapped root
/// `!!bool`/`!!null`/`!!int` scalar carries source text that does not resolve to its value without
/// the tag (`!!bool maybe`, `!!null zzz`, `!!int -0`, #8770). Lets [`write_result`] print the raw
/// text after `--unwrapScalar=true` drops the tag.
pub(super) const VALUE_STYLE_UNWRAPPED_TAGGED: &str = "unwrapped-tagged";

/// Rebuild a bare scalar result's `CommentTree` for `--unwrapScalar=true` (the default): drops
/// anchor, tag, quote/block style, and foot comments while keeping its source spelling (including
/// a mis-tagged `!!bool`/`!!null`/`!!int -0` scalar's text, #8770). When `keep_root_header` is
/// true, keeps the document's leading head comment and preamble (`---`).
pub(super) fn unwrap_bare_scalar_tree(
    value: &OwnedValue,
    comments: &mut CommentTree,
    keep_root_header: bool,
) {
    if matches!(value, OwnedValue::Object(_) | OwnedValue::Array(_)) {
        return;
    }
    let source = comments.meta().clone();
    let plain_spelling = source
        .spelling()
        .filter(|spelling| spelling_names_value(spelling, value));
    let (spelling, style) = match plain_spelling {
        Some(spelling) => (Some(spelling.to_string()), ""),
        None => match tagged_spelling(&source, value) {
            Some(spelling) => (Some(spelling.to_string()), VALUE_STYLE_UNWRAPPED_TAGGED),
            None => (None, ""),
        },
    };
    let mut meta = NodeMeta::from_comment_and_style(comments.own().map(str::to_string), style)
        .with_spelling(spelling);
    if keep_root_header {
        let head = source.head_comment().to_vec();
        let preamble = source.preamble().map(str::to_string);
        meta = meta
            .with_head_foot_of(head, Vec::new(), &source)
            .with_preamble(preamble);
    }
    *comments = CommentTree::leaf(meta);
}

/// Whether `expr` is nothing but plain `=` assignments run at the document root: assignments
/// piped into one another, optionally parenthesised or ended by an identity.
pub(super) fn is_plain_assign_chain(expr: &Expr) -> bool {
    match expr {
        Expr::Assign { .. } => true,
        Expr::Paren(inner) | Expr::Optional(inner) => is_plain_assign_chain(inner),
        Expr::Pipe(stages) => stages
            .iter()
            .all(|stage| matches!(stage, Expr::Identity) || is_plain_assign_chain(stage)),
        _ => false,
    }
}
