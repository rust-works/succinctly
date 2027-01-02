//! Bounded provenance for inexpensive YAML reshaping filters (#3615).
//!
//! This is a presentation pass, not an alternative evaluator. Only pure,
//! single-output shapes are replayed, and the caller checks the resulting
//! value against the authoritative generic result before using its tree.

use super::{
    collect_write_targets, copied_scalar_presentation, copied_tag_with_clobber, copy_takes_style,
    core_tag_of, go_yaml_resolved_tag, is_closed_literal, is_custom_tag, is_quoted_string_style,
    reconcile_presentation, record_wearer, resolve_plain_yq, untagged_scalar_type, CommentTree,
    Expr, IndexMap, KeyCounts, NodeMeta, NumberRepr, ObjectMap, OwnedValue, ResolvedScalar,
    ResultWithComments,
};
use indexmap::IndexSet;
use std::borrow::Cow;
use std::collections::HashMap;
use succinctly::jq::document::{
    empty_elements_tail_gap_ok, empty_fields_tail_gap_ok, DistinctKeyCursors, DocumentCursor,
    DocumentElements, DocumentFields, DocumentValue,
};
use succinctly::jq::eval_generic::{
    attach_dash_comment, comment_tree_matching, string_key_note, to_owned_with_comments,
    to_owned_with_comments_pruned, AnchorMark, KeyMap, KeyMeta, LazyElem, MetaBox,
    KEY_STYLE_PLAIN_MERGE, KEY_STYLE_STRING,
};
use succinctly::jq::{
    yq_array_sub_indices, yq_cursor_json_int_error_msg_at_depth, yq_lower_omit_keys_meta,
    yq_omit_sequence_index, EvalSemantics, YqScalarNode, YqSemantics,
};
use succinctly::jq::{
    ArithOp, AssignOp, Builtin, EvalError, KeyNote, KeyNotes, Literal, LoadKind, MergeFlags,
    MetaSlot, ObjectEntry, ObjectKey, StringPart, MAX_VALUE_TREE_DEPTH,
};
use succinctly::yaml::{is_non_specific_tag, reported_tag};

/// Whether yq's key listing folds a repeated key into one (it does not: both are listed).
const COLLAPSE: bool = YqSemantics::COLLAPSE_DUPLICATE_KEYS;

/// A deliberately small allowlist: no variables, I/O, clock/random functions, path registers, user
/// functions or control effects. The environment is read only by `env(NAME)`, whose value the
/// evaluator decoded from the same text.
pub(super) fn supported(expr: &Expr) -> bool {
    if is_closed_literal(expr) {
        return true;
    }
    match expr {
        Expr::Identity | Expr::Field(_) | Expr::Index { .. } => true,
        // A spelled integer key (`.m[0x1]`, #7999) or literal bracket key (`.m[~]`, #4136).
        Expr::IndexExpr { .. } => expr.static_bracket_target().is_some_and(supported),
        Expr::Paren(inner) => supported(inner),
        // #8140: the value writes of a split comma target may go past a slice, and (#10119) that of a
        // split `...` target goes through a `..`.
        Expr::Pipe(parts) => {
            built_collection_write_pipe(parts)
                || parts.iter().enumerate().all(|(i, part)| {
                    supported(part)
                        || ((sliced_write(part) || descended_write(part))
                            && parts.iter().any(split_rename))
                        || (literal_fan_out(part).is_some() && parts.iter().any(root_merge))
                        || (entry_selection(part) && after_entry_list(parts, i))
                        || (key_listing_seq_op(part)
                            && (after_key_listing(parts, i) || after_entry_list(parts, i)))
                })
        }
        Expr::Arithmetic {
            op, left, right, ..
        } => plain_op(op) && operand_supported(left) && operand_supported(right),
        Expr::Builtin(
            Builtin::Keys | Builtin::KeysUnsorted | Builtin::ToEntries | Builtin::FromEntries,
        ) => true,
        Expr::Builtin(Builtin::WithEntries(f)) => supported(f) || select_prefix(f).is_some(),
        Expr::Builtin(Builtin::Map(f)) => {
            supported(f)
                || select_prefix(f).is_some()
                || is_key_expr(f)
                || (pure_condition(f) && super::builds_bool(f))
        }
        Expr::Array(_) => key_array_nav_parts(expr).is_some(),
        Expr::Builtin(Builtin::MapValues(f)) => supported(f),
        Expr::Builtin(Builtin::SortBy(f)) => supported(f) || sort_key_filter(f),
        Expr::Builtin(Builtin::GroupBy(f)) => supported(f),
        Expr::Builtin(Builtin::Sort | Builtin::Flatten | Builtin::Pivot) => true,
        Expr::Builtin(Builtin::SortKeys(Some(path))) => sort_keys_path_ok(path),
        Expr::Builtin(Builtin::Del(path)) => static_del_path(path),
        Expr::Builtin(Builtin::FlattenDepth(depth)) => is_closed_literal(depth),
        // Paths given as a literal or pure computed keys (such as `[(length - 1)]`, `[]`,
        // non-array/mapping keys, and styled key literals) for `pick` and `omit` (#8266, #8262).
        Expr::Builtin(Builtin::Pick(paths) | Builtin::Omit(paths)) => {
            is_closed_literal(paths) || omit_keys_supported(paths)
        }
        // #5439: `load("f.yaml")` of a literal name is the file's document with its own presentation,
        // read as the evaluator reads it.
        Expr::Builtin(Builtin::Load(file, LoadKind::Document)) => {
            matches!(&**file, Expr::Literal(Literal::String(_)))
        }
        // #8009: `env(NAME)` decodes the variable's text as `load` decodes a file.
        Expr::Builtin(Builtin::EnvObject(_) | Builtin::FromYaml) => true,
        // `. *= X`/`. += X` at root; field compound writes inside `with_entries`/`map` (#9171).
        Expr::CompoundAssign { op, path, value } => {
            supported(value)
                && if matches!(unwrap_paren_expr(path), Expr::Identity) {
                    compound_as_arithmetic(op).is_some_and(|op| plain_op(&op))
                } else {
                    static_path(path)
                }
        }
        Expr::Assign { path, value } => static_path(path) && supported(value),
        // #6089: a key rename, whose target is a path and whose new name is a supported expression.
        // #8140: the rename half of a split comma target names a path per branch.
        Expr::MetaAssign {
            target,
            slot: MetaSlot::KeyName,
            value,
            ..
        } => {
            target
                .key_node_prefix()
                .is_some_and(|prefix| match &prefix {
                    Expr::Comma(keys)
                        if target.is_split_key_rename() || target.is_pure_key_comma_rename() =>
                    {
                        keys.iter()
                            .all(|key| rename_target(key) || sliced_path(key))
                    }
                    path => rename_target(path),
                })
                && new_name_supported(value)
        }
        Expr::Update { path, filter } => static_path(path) && supported(filter),
        _ => false,
    }
}

/// Whether the replay may run `expr` as the new name of a key rename: anything [`supported`], and
/// the string builtins yq has for building a name out of the old one (#10120). Each reads only its
/// input and closed or equally pure arguments.
fn new_name_supported(expr: &Expr) -> bool {
    if supported(expr) {
        return true;
    }
    match expr {
        Expr::Paren(inner) => new_name_supported(inner),
        Expr::Pipe(parts) => parts.iter().all(new_name_supported),
        Expr::Arithmetic {
            op, left, right, ..
        } => plain_op(op) && new_name_supported(left) && new_name_supported(right),
        // `ToString` is what yq's `\(..)` slot ends in (#6092).
        Expr::Builtin(Builtin::Upcase | Builtin::Downcase | Builtin::ToString)
        | Expr::Format(_) => true,
        Expr::Builtin(Builtin::Split(sep) | Builtin::Join(sep)) => is_closed_literal(sep),
        Expr::Builtin(Builtin::Sub(re, replacement)) => {
            is_closed_literal(re) && new_name_supported(replacement)
        }
        Expr::StringInterpolation(parts) => parts.iter().all(|part| match part {
            StringPart::Literal(_) => true,
            StringPart::Expr(inner) => new_name_supported(inner),
        }),
        _ => false,
    }
}

/// Like [`supported`], also admitting an object construction (`{"a": .b}`, `{"1": .a.k}`) as an
/// arithmetic operand without hijacking `{...} | to_entries` from `source_presentation` (#9299).
fn operand_supported(expr: &Expr) -> bool {
    match super::strip_parens(expr) {
        Expr::Object(entries) => entries.iter().all(|entry| {
            (matches!(&entry.key, ObjectKey::Literal(_))
                || matches!(&entry.key, ObjectKey::Expr(key) if is_closed_literal(key)))
                && operand_supported(&entry.value)
        }),
        other => supported(other),
    }
}

/// Put the head comment of `original` (a mapping's tree) on `rebuilt`, the mapping a rewrite of it
/// produced, keeping the mark of being the header read before the first document (#6674).
fn restore_head(rebuilt: &mut CommentTree, original: &CommentTree) {
    *rebuilt.meta_mut() = rebuilt.meta().with_head_foot_of(
        original.meta().head_comment().to_vec(),
        Vec::new(),
        original.meta(),
    );
}

/// Whether `expr` only reorders or drops items of the list it reads: `reverse`, a `sort_by` of a
/// pure test, a slice, or a `del` of literal indexes and slices (#6674).
fn entry_selection(expr: &Expr) -> bool {
    fn dropped(path: &Expr) -> bool {
        match path {
            Expr::Paren(inner) => dropped(inner),
            Expr::Index { .. } | Expr::Slice { .. } => true,
            Expr::Comma(parts) => parts.iter().all(dropped),
            _ => false,
        }
    }
    match expr {
        Expr::Paren(inner) => entry_selection(inner),
        Expr::Builtin(Builtin::Reverse) | Expr::Slice { .. } => true,
        Expr::Builtin(Builtin::SortBy(f)) => pure_condition(f),
        Expr::Builtin(Builtin::Del(path)) => dropped(path),
        _ => false,
    }
}

/// An [`entry_selection`] that yq applies to the list it is given (`reverse`, `sort_by`, `del`); a
/// slice answers a new one.
fn edits_entries_in_place(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => edits_entries_in_place(inner),
        Expr::Slice { .. } => false,
        other => entry_selection(other),
    }
}

/// Whether stage `i` of a pipe reads a list an earlier `to_entries` or `keys` built, whose items
/// keep their nodes through a reorder or a drop, whatever takes the list after it (#9240).
fn after_entry_list(parts: &[Expr], i: usize) -> bool {
    parts[..i].iter().any(|part| {
        matches!(
            part,
            Expr::Builtin(Builtin::ToEntries | Builtin::Keys | Builtin::KeysUnsorted)
        )
    })
}

/// Whether `expr` is `key` (possibly parenthesized) (#5450).
fn is_key_expr(expr: &Expr) -> bool {
    matches!(unwrap_paren_expr(expr), Expr::Builtin(Builtin::Key))
}

/// `f`, a list or mapping built from `key` and static reads of a member (`{"k": key, "v": .}`), as
/// the same build over that member's `to_entries` entry (`{"k": .key, "v": .value}`); `None` for
/// any other body (#5450).
#[cold]
#[inline(never)]
fn build_over_entry(f: &Expr) -> Option<Expr> {
    fn operand(e: &Expr) -> Option<Expr> {
        let e = unwrap_paren_expr(e);
        if is_key_expr(e) {
            Some(Expr::Field("key".to_string()))
        } else if is_closed_literal(e) {
            Some(e.clone())
        } else if static_path(e) {
            Some(Expr::pipe(vec![
                Expr::Field("value".to_string()),
                e.clone(),
            ]))
        } else {
            build_over_entry(e)
        }
    }
    match unwrap_paren_expr(f) {
        Expr::Array(inner) => array_operands(inner)
            .into_iter()
            .map(operand)
            .collect::<Option<Vec<_>>>()
            .map(|operands| Expr::array(Expr::Comma(operands))),
        Expr::Object(entries) => entries
            .iter()
            .map(|entry| match &entry.key {
                ObjectKey::Literal(_) => Some(ObjectEntry {
                    key: entry.key.clone(),
                    value: operand(&entry.value)?,
                }),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(Expr::Object),
        _ => None,
    }
}

fn reads_key(expr: &Expr) -> bool {
    succinctly::jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::Key))
}

/// The condition and the body of `f`, a `select(c) | body` (#5450).
fn selected_body(f: &Expr) -> Option<(&Expr, &Expr)> {
    if !matches!(unwrap_paren_expr(f), Expr::Pipe(_)) {
        return None;
    }
    let mut stages = Vec::new();
    flatten_pipe(f, &mut stages);
    match stages.as_slice() {
        [Expr::Builtin(Builtin::Select(cond)), body] => Some((&**cond, *body)),
        _ => None,
    }
}

/// `cond`, a test of a member that may read its `key` (`.on and key != "a"`), as the same test of
/// that member's `to_entries` entry (`(.value | .on) and .key != "a"`); `None` where `key` is read
/// of something other than the member itself (`.p | key`) (#5450).
fn condition_over_entry(cond: &Expr) -> Option<Expr> {
    let side = |e: &Expr| condition_over_entry(e).map(Box::new);
    match cond {
        _ if is_closed_literal(cond) => Some(cond.clone()),
        _ if !reads_key(cond) => Some(Expr::pipe(vec![
            Expr::Field("value".to_string()),
            cond.clone(),
        ])),
        Expr::Paren(inner) => condition_over_entry(inner),
        Expr::Builtin(Builtin::Key) => Some(Expr::Field("key".to_string())),
        Expr::And(l, r) => Some(Expr::And(side(l)?, side(r)?)),
        Expr::Or(l, r) => Some(Expr::Or(side(l)?, side(r)?)),
        Expr::Compare { op, left, right } => Some(Expr::Compare {
            op: *op,
            left: side(left)?,
            right: side(right)?,
        }),
        // `key | test("^a")`: the later stages read the key's text.
        Expr::Pipe(stages) => {
            let (first, rest) = stages.split_first()?;
            if rest.iter().any(reads_key) {
                return None;
            }
            let mut over = vec![condition_over_entry(first)?];
            over.extend(rest.iter().cloned());
            Some(Expr::pipe(over))
        }
        _ => None,
    }
}

/// The body `f` of a `map` over a mapping, as the body of the same `map` over its `to_entries`
/// entries: a [`build_over_entry`], or `select(c)` and then such a build or `key` (#5450).
#[cold]
#[inline(never)]
fn map_body_over_entry(f: &Expr) -> Option<Expr> {
    let Some((cond, body)) = selected_body(f) else {
        return build_over_entry(f);
    };
    let cond = condition_over_entry(cond).filter(pure_select_condition)?;
    let body = if is_key_expr(body) {
        Expr::Field("key".to_string())
    } else {
        build_over_entry(body)?
    };
    Some(Expr::pipe(vec![
        Expr::Builtin(Builtin::Select(Box::new(cond))),
        body,
    ]))
}

/// Whether `f` is a [`map_body_over_entry`] body that reads `key` (#5450).
fn builds_around_key(f: &Expr) -> bool {
    matches!(
        unwrap_paren_expr(f),
        Expr::Array(_) | Expr::Object(_) | Expr::Pipe(_)
    ) && reads_key(f)
        && map_body_over_entry(f).is_some()
}

/// Whether `f`, the body of a `map` over `to_entries`, builds from static reads of the entry, behind
/// a `select` of a pure test or not (#5450).
fn builds_from_entry(f: &Expr) -> bool {
    let body = match selected_body(f) {
        Some((cond, body)) if pure_select_condition(cond) => body,
        Some(_) => return false,
        None => f,
    };
    !is_closed_literal(body) && !reads_key(f) && build_over_entry(body).is_some()
}

/// If `expr` builds a list or mapping around each key of a mapping (#5450), the static path to that
/// mapping, and whether the body reads `key` itself: `NAV | map({"k": key})` and
/// `NAV |= map({"k": key})` do, `NAV | to_entries | map({"k": .key})` does not. A `select` may stand
/// before the build, and `map(select(c) | key)` lists the keys it keeps. Static reads may follow the
/// two reading forms. [`supported`] admits none of these, so its callers (the encoders and the
/// sequence writes among them) keep the routes they had.
fn key_build_target(expr: &Expr) -> Option<(Vec<&Expr>, bool)> {
    let mut stages = Vec::new();
    if let Expr::Update { path, filter } = unwrap_paren_expr(expr) {
        flatten_pipe(path, &mut stages);
        let builds = matches!(unwrap_paren_expr(filter), Expr::Builtin(Builtin::Map(f))
            if builds_around_key(f));
        // The paths the replay of a `|= map(f)` writes to.
        let written =
            matches!(unwrap_paren_expr(path), Expr::Identity) || field_chain(path).is_some();
        return (builds && written).then_some((stages, true));
    }
    flatten_pipe(expr, &mut stages);
    let at = stages.iter().position(|stage| !static_path(stage))?;
    let tail = stages.split_off(at);
    let (around_key, rest) = match tail.as_slice() {
        [Expr::Builtin(Builtin::Map(f)), rest @ ..] if builds_around_key(f) => (true, rest),
        [Expr::Builtin(Builtin::ToEntries), Expr::Builtin(Builtin::Map(f)), rest @ ..]
            if builds_from_entry(f) =>
        {
            (false, rest)
        }
        _ => return None,
    };
    rest.iter()
        .copied()
        .all(static_path)
        .then_some((stages, around_key))
}

/// `expr`, a read [`key_build_target`] admits once the `map` it holds is put back as written (#5450).
/// `map(select(c) | [key])` is parsed as the list of members and then `map(.)`
/// ([`succinctly::jq::is_yq_map_over_the_list`]), for yq's `[[]]` where no member passes `c`: the
/// replay answers `[]` there, which is not the evaluator's value, and is dropped.
pub(super) fn key_build_as_written(expr: &Expr) -> Option<Expr> {
    if !matches!(unwrap_paren_expr(expr), Expr::Pipe(_)) {
        return None;
    }
    let mut stages = Vec::new();
    flatten_pipe(expr, &mut stages);
    let at = stages
        .windows(2)
        .position(|pair| succinctly::jq::is_yq_map_over_the_list(pair[0], pair[1]))?;
    let Expr::If { then_branch, .. } = stages[at] else {
        return None; // patchcov: coverage tolerate-line reason="unreachable: is_yq_map_over_the_list requires If"
    };
    let Expr::Array(list) = &**then_branch else {
        return None; // patchcov: coverage tolerate-line reason="unreachable: is_yq_map_over_the_list requires Array"
    };
    let mut members = Vec::new();
    flatten_pipe(list, &mut members);
    let (Expr::Iterate, body) = members.split_first()? else {
        return None;
    };
    let body = Expr::pipe(body.iter().copied().cloned().collect());
    let mut written: Vec<Expr> = stages[..at].iter().copied().cloned().collect();
    written.push(Expr::Builtin(Builtin::Map(Box::new(body))));
    written.extend(stages[at + 2..].iter().copied().cloned());
    Some(Expr::pipe(written)).filter(is_key_build)
}

/// Whether `expr` is a build around each key of a mapping ([`key_build_target`]).
pub(super) fn is_key_build(expr: &Expr) -> bool {
    key_build_target(expr).is_some()
}

/// Whether the replay can follow the key build `expr` over the document `root` (#5450), read off
/// the document's keys so that a build it would decline never converts the document. It follows one
/// over a non-empty mapping whose keys are all strings. A build that reads `key` also needs each
/// key once (`map` lists a repeated one once, `to_entries` each time) and no merge key, whose
/// members `map` lists in place of `<<`.
#[cold]
#[inline(never)]
pub(super) fn replays_key_build<C: DocumentCursor>(expr: &Expr, root: &C) -> bool {
    let Some((nav, around_key)) = key_build_target(expr) else {
        return false;
    };
    let from = Landed {
        node: Some(*root),
        element: false,
    };
    let Some(node) = nav
        .into_iter()
        .try_fold(from, |at, step| land(step, at))
        .and_then(|at| at.node)
    else {
        return false;
    };
    if node.is_alias() || (around_key && node.mapping_merge_record().is_some()) {
        return false;
    }
    let Some(fields) = node.value().as_object() else {
        return false;
    };
    let mut keys = 0;
    for (key, _) in DistinctKeyCursors::new(&fields, false) {
        if key.type_name() != "string" {
            return false;
        }
        keys += 1;
    }
    keys > 0 && (!around_key || DistinctKeyCursors::new(&fields, true).count() == keys)
}

/// If `expr` is `[NAV | .[] | key]` for an optional static navigation `NAV`, return `NAV` (#5450).
pub(super) fn key_array_nav_parts(expr: &Expr) -> Option<Vec<&Expr>> {
    let Expr::Array(inner) = unwrap_paren_expr(expr) else {
        return None;
    };
    let mut parts = Vec::new();
    flatten_pipe(inner, &mut parts);
    let key = parts.pop()?;
    let iter = parts.pop()?;
    (is_key_expr(key)
        && matches!(unwrap_paren_expr(iter), Expr::Iterate)
        && parts.iter().copied().all(static_path))
    .then_some(parts)
}

/// Whether `expr` is `map(key)` or `[NAV | .[] | key]` (#5450).
pub(super) fn is_key_listing_stage(expr: &Expr) -> bool {
    matches!(unwrap_paren_expr(expr), Expr::Builtin(Builtin::Map(f)) if is_key_expr(f))
        || key_array_nav_parts(expr).is_some()
}

/// Whether stage `i` of a pipe follows a key-node listing stage (#5450).
fn after_key_listing(parts: &[Expr], i: usize) -> bool {
    parts[..i].iter().any(is_key_listing_stage)
}

/// Sequence stages replayed on a key-node listing while keeping each key's presentation (#5450).
fn key_listing_seq_op(expr: &Expr) -> bool {
    match unwrap_paren_expr(expr) {
        Expr::Builtin(Builtin::Reverse | Builtin::Sort | Builtin::Unique) | Expr::Slice { .. } => {
            true
        }
        Expr::Builtin(Builtin::SortBy(f) | Builtin::UniqueBy(f)) => pure_condition(f),
        _ => false,
    }
}

/// Whether `expr` is a pure key-node listing query whose single-document `--eval-all` result
/// matches the plain per-document route (#5450).
pub(super) fn is_key_listing_query(expr: &Expr) -> bool {
    fn has_listing(expr: &Expr) -> bool {
        match unwrap_paren_expr(expr) {
            Expr::Pipe(parts) => parts.iter().any(has_listing),
            Expr::Arithmetic {
                op: ArithOp::Add,
                left,
                right,
                ..
            } => has_listing(left) || has_listing(right),
            other => is_key_listing_stage(other),
        }
    }
    has_listing(expr) && pure_tail_stage(expr) && !expr_mutates(expr)
}

/// Reorder, deduplicate, or slice a key-node sequence from `map(key)` or `[.[] | key]` (#5450).
#[cold]
#[inline(never)]
fn reorder_or_dedup_key_seq(expr: &Expr, input: &ResultWithComments) -> Option<ResultWithComments> {
    let (OwnedValue::Array(items), tree) = input else {
        return None;
    };
    let positions: Vec<usize> = match unwrap_paren_expr(expr) {
        Expr::Slice { .. } => return selected_entries(expr, input),
        Expr::Builtin(Builtin::Reverse) => (0..items.len()).rev().collect(),
        Expr::Builtin(op)
            if matches!(op, Builtin::Sort | Builtin::Unique)
                || matches!(op, Builtin::SortBy(f) | Builtin::UniqueBy(f) if pure_condition(f)) =>
        {
            let OwnedValue::Array(out) = evaluated(expr, &input.0)? else {
                return None; // patchcov: coverage tolerate-line reason="unreachable: sort/unique on an Array always returns an Array (#5450)"
            };
            let mut unclaimed: IndexMap<Cow<'_, str>, Vec<usize>> = IndexMap::new();
            for (i, item) in items.iter().enumerate() {
                unclaimed.entry(listed_key_text(item)?).or_default().push(i);
            }
            out.iter()
                .map(|item| {
                    let held = unclaimed.get_mut(&*listed_key_text(item)?)?;
                    let at = held.iter().position(|&i| items.get(i) == Some(item))?;
                    Some(held.remove(at))
                })
                .collect::<Option<Vec<_>>>()?
        }
        _ => return None,
    };
    let values = positions
        .iter()
        .map(|&i| items.get(i).cloned())
        .collect::<Option<Vec<_>>>()?;
    let trees = positions
        .into_iter()
        .map(|i| tree.at_index(i).clone())
        .collect();
    let mut meta = tree.meta().clone();
    // yq's `reverse`, `unique` and `unique_by` answer a new sequence, without the source's anchor
    // or custom tag; its `sort` and `sort_by` reorder the source's own node.
    if matches!(
        unwrap_paren_expr(expr),
        Expr::Builtin(Builtin::Reverse | Builtin::Unique | Builtin::UniqueBy(_))
    ) {
        meta.clear_alias_mark();
        if meta.tag().is_some() {
            meta = meta.with_tag(Some("!!seq".to_string()));
        }
    }
    Some((
        OwnedValue::Array(values.into()),
        CommentTree::array(meta, trees),
    ))
}

/// [`reorder_or_dedup_key_seq`] over a list of scalars read through `keys` or `to_entries`: the
/// listed keys, `map(.value)`, or one entry's own list (#5450). Declines where two items share a
/// text and could carry distinct YAML types or spellings (e.g. `"1"` beside `1` from `keys`, or
/// an alias / spelled scalar), so one item can never take another's node.
#[cold]
#[inline(never)]
fn reorder_listed_keys(expr: &Expr, input: &ResultWithComments) -> Option<ResultWithComments> {
    let (OwnedValue::Array(items), tree) = input else {
        return None;
    };
    if !key_listing_seq_op(expr) {
        return None;
    }
    let texts: Vec<Cow<'_, str>> = items.iter().map(listed_key_text).collect::<Option<_>>()?;
    let mut counts: IndexMap<&str, usize> = IndexMap::new();
    for text in &texts {
        *counts.entry(text.as_ref()).or_insert(0) += 1;
    }
    let safe_duplicates = items
        .iter()
        .zip(&texts)
        .enumerate()
        .all(|(i, (item, text))| {
            if counts.get(text.as_ref()).is_none_or(|&n| n <= 1) {
                return true;
            }
            let node = tree.at_index(i);
            let meta = node.meta();
            if meta.spelling().is_some() || node.alias_name().is_some() {
                return false;
            }
            match item {
                OwnedValue::String(s) => {
                    let tag_ok = match meta.tag() {
                        None | Some("!!str") => true,
                        Some(tag) => is_custom_tag(tag),
                    };
                    tag_ok
                        && (is_quoted_string_style(meta.style)
                            || matches!(meta.style, "literal" | "folded")
                            || meta.tag() == Some("!!str")
                            || matches!(resolve_plain_yq(s), ResolvedScalar::Str))
                }
                _ => meta.tag().is_none(),
            }
        });
    safe_duplicates
        .then(|| reorder_or_dedup_key_seq(expr, input))
        .flatten()
}

/// Build the key-node metadata carried by `keys`, `to_entries`, `map(key)`, and `[.[] | key]`
/// (#5469, #5450).
fn key_node_meta(own_key: &CommentTree, key: &str, typed: bool) -> NodeMeta {
    let raw_style = own_key.key_style(key);
    let (entry_style, fallback_tag) = if raw_style == KEY_STYLE_PLAIN_MERGE {
        ("", Some("!!merge"))
    } else {
        (raw_style, None)
    };
    let mut key_meta = NodeMeta::from_comment_and_style(None, entry_style).with_tag(
        own_key
            .key_tag(key)
            .filter(|t| !typed && !succinctly::yaml::is_non_specific_tag(t))
            .or(fallback_tag)
            .map(str::to_string),
    );
    key_meta.anchor = own_key
        .key_anchor(key)
        .map(|n| AnchorMark::Declares(n.to_string()))
        .or_else(|| {
            own_key
                .key_alias(key)
                .map(|n| AnchorMark::Aliases(n.to_string()))
        });
    key_meta.comment = own_key.key_comment(key).map(str::to_string);
    key_meta
}

/// Key-node sequence for `map(key)` (`is_map = true`) or `[.[] | key]` over a mapping (#5450).
#[cold]
#[inline(never)]
fn key_nodes_pair(input: &ResultWithComments, is_map: bool) -> Option<ResultWithComments> {
    let (OwnedValue::Object(members), tree) = input else {
        return None;
    };
    if members.is_empty() {
        return None;
    }
    let mut values = Vec::with_capacity(members.len());
    let mut trees = Vec::with_capacity(members.len());
    for key in members.keys() {
        let mut key_meta = key_node_meta(tree, key, false);
        let vm = tree.field(key).meta();
        if !vm.head_comment().is_empty() || !vm.foot_comment().is_empty() {
            key_meta =
                key_meta.with_head_foot(vm.head_comment().to_vec(), vm.foot_comment().to_vec());
        }
        values.push(OwnedValue::string(key));
        trees.push(CommentTree::leaf(key_meta));
    }
    let meta = if is_map {
        mapped_mapping_meta(tree)
    } else {
        NodeMeta::empty()
    };
    Some((
        OwnedValue::Array(values.into()),
        CommentTree::array(meta, trees),
    ))
}

/// What the sequence a `map` builds takes from the mapping it reads: its style, and `!!seq` for a
/// tagged one.
fn mapped_mapping_meta(tree: &CommentTree) -> NodeMeta {
    let meta = NodeMeta::from_comment_and_style(None, tree.style());
    if tree
        .meta()
        .tag()
        .is_some_and(|t| !succinctly::yaml::is_non_specific_tag(t))
    {
        meta.with_tag(Some("!!seq".to_string()))
    } else {
        meta
    }
}

/// `map(f)` over a mapping for a body that [`builds_around_key`]: the same build over the mapping's
/// entries, whose `key` is the key's own node (#5450). [`replays_key_build`] says which mappings
/// this is asked of.
#[cold]
#[inline(never)]
fn key_builds_pair(
    f: &Expr,
    input: &ResultWithComments,
    depth: usize,
) -> Option<ResultWithComments> {
    let entries = trace_at_depth(&Expr::Builtin(Builtin::ToEntries), input, &[], depth + 1)?;
    let (value, mut built) = trace_map_seq(&map_body_over_entry(f)?, &entries, depth, true)?;
    *built.meta_mut() = mapped_mapping_meta(&input.1);
    Some((value, built))
}

/// The list [`entry_selection`] `expr` leaves of `input`, each item keeping the node it had (#6674).
fn selected_entries(expr: &Expr, input: &ResultWithComments) -> Option<ResultWithComments> {
    let (value, tree) = input;
    let OwnedValue::Array(items) = value else {
        return None;
    };
    let positions = if matches!(unwrap_paren_expr(expr), Expr::Builtin(Builtin::SortBy(_))) {
        sorted_positions(expr, value, items)?
    } else {
        // `reverse`, a slice and `del` never look at an item, so over the list of positions they
        // answer where each item they keep came from, equal items included.
        let indexes = OwnedValue::Array(
            (0..items.len())
                .map(|i| OwnedValue::Int(i as i64))
                .collect::<Vec<_>>()
                .into(),
        );
        let OwnedValue::Array(kept) = evaluated(expr, &indexes)? else {
            return None;
        };
        kept.iter()
            .map(|position| position.to_json().parse::<usize>().ok())
            .collect::<Option<Vec<_>>>()?
    };
    let mut values = Vec::with_capacity(positions.len());
    let mut trees = Vec::with_capacity(positions.len());
    for position in positions {
        values.push(items.get(position)?.clone());
        trees.push(tree.at_index(position).clone());
    }
    Some((
        OwnedValue::Array(values.into()),
        CommentTree::array(NodeMeta::empty(), trees),
    ))
}

/// The text of the mapping key that `keys` or `to_entries` lists as `key`: a number key is a number
/// there (#6547), and a tree finds a key's presentation by its text, the document's own (`01`, not
/// `1`). `None` for a collection.
fn listed_key_text(key: &OwnedValue) -> Option<Cow<'_, str>> {
    match key {
        OwnedValue::String(text) => Some(Cow::Borrowed(text.as_ref())),
        OwnedValue::Array(_) | OwnedValue::Object(_) => None,
        scalar => Some(Cow::Owned(succinctly::jq::yq_node_scalar_text(scalar))),
    }
}

/// Where each item of the `sort_by` `expr` of `value`, the list `items`, came from. An item is
/// looked for among those of its own `key`, in their order: the sort is stable, so equal items
/// stay in it.
fn sorted_positions(expr: &Expr, value: &OwnedValue, items: &[OwnedValue]) -> Option<Vec<usize>> {
    let OwnedValue::Array(sorted) = evaluated(expr, value)? else {
        return None;
    };
    fn key_of(item: &OwnedValue) -> Option<Cow<'_, str>> {
        match item {
            OwnedValue::Object(entry) => listed_key_text(entry.get("key")?),
            _ => None,
        }
    }
    let mut unclaimed: IndexMap<Cow<'_, str>, Vec<usize>> = IndexMap::new();
    for (i, item) in items.iter().enumerate() {
        unclaimed.entry(key_of(item)?).or_default().push(i);
    }
    sorted
        .iter()
        .map(|item| {
            let held = unclaimed.get_mut(&*key_of(item)?)?;
            let at = held.iter().position(|&i| items.get(i) == Some(item))?;
            Some(held.remove(at))
        })
        .collect()
}

/// A leading `select(c)` whose `c` is a pure test, plus any supported tail stages (#6674, #9171).
fn select_prefix(f: &Expr) -> Option<(&Expr, Option<Expr>)> {
    select_prefix_before(f, supported)
}

/// [`select_prefix`] before stages that each pass `stage_ok`.
fn select_prefix_before(
    f: &Expr,
    stage_ok: impl Fn(&Expr) -> bool,
) -> Option<(&Expr, Option<Expr>)> {
    if let Some(cond) = select_condition(f) {
        return Some((cond, None));
    }
    let Expr::Pipe(parts) = unwrap_paren_expr(f) else {
        return None;
    };
    let (first, rest) = parts.split_first()?;
    // A condition that reads a type keeps entries as they are; a build from them is not followed.
    let cond = select_condition(first).filter(|cond| !reads_type(cond))?;
    (!rest.is_empty() && rest.iter().all(stage_ok)).then(|| {
        let tail = match rest {
            [single] => single.clone(),
            many => Expr::pipe(many.to_vec()),
        };
        (cond, Some(tail))
    })
}

/// The condition of a `select(c)` filter whose `c` is a pure test of the item, or `None` for any
/// other filter (#6674). `map(select(c))` and `with_entries(select(c))` keep each item that passes
/// as it is, so its comments, spelling and style come with it; the condition only decides which.
fn select_condition(f: &Expr) -> Option<&Expr> {
    match f {
        Expr::Builtin(Builtin::Select(cond))
            if pure_select_condition(cond) || pure_type_condition(cond) =>
        {
            Some(cond)
        }
        Expr::Paren(inner) => select_condition(inner),
        _ => None,
    }
}

/// Whether `expr` reads a node's `tag`, `type` or `kind`.
fn reads_type(expr: &Expr) -> bool {
    succinctly::jq::walk::contains_builtin(expr, |b| {
        matches!(b, Builtin::Tag | Builtin::Type | Builtin::Kind)
    })
}

/// Whether a `map` or a `with_entries` somewhere in `expr` is a `select` that reads a type. One in the
/// target of a key rename (`(.m[] | select(type == "!!int") | key) = "n"`, #8132) is not: the
/// replay reads what the rename changed and never runs it.
fn selects_by_type(expr: &Expr) -> bool {
    succinctly::jq::walk::contains_builtin(expr, |b| {
        matches!(b, Builtin::Map(f) | Builtin::WithEntries(f)
            if select_condition(f).is_some_and(reads_type))
    })
}

/// Whether every filter of `expr` that [`selects_by_type`] runs on the entries of a mapping or sequence
/// of the document, in a `with_entries` or in a `map` after `to_entries` (#10166). Nothing but
/// navigation and such filters may stand before it, so that each entry's value still is the node it
/// was in the document, whose type its comment tree tells.
fn types_read_off_the_document(expr: &Expr) -> bool {
    let mut stages = Vec::new();
    flatten_pipe(expr, &mut stages);
    let Some(last) = stages.iter().rposition(|stage| selects_by_type(stage)) else {
        return true;
    };
    let mut listed = false;
    stages[..=last].iter().all(|stage| {
        let entries = listed;
        match stage {
            Expr::Builtin(Builtin::ToEntries) => {
                listed = true;
                !entries
            }
            Expr::Builtin(Builtin::FromEntries) => {
                listed = false;
                entries
            }
            Expr::Builtin(Builtin::Map(f)) => entries && select_condition(f).is_some(),
            Expr::Builtin(Builtin::WithEntries(f)) => !entries && select_condition(f).is_some(),
            _ => !entries && static_path(stage),
        }
    })
}

/// Where the reads of a condition over an entry have got to (#10166).
#[derive(Clone, Copy)]
enum Place<'a> {
    /// The `{key, value}` entry, or `None` where only the condition's shape is asked about.
    Entry(Option<(&'a OwnedValue, &'a CommentTree)>),
    /// A node of the document.
    Node(&'a OwnedValue, &'a CommentTree),
    /// A field that is not there: yq's `tag`, `type` and `kind` answer nothing for it.
    Absent,
    /// A node of the document, where only the condition's shape is asked about.
    Any,
}

impl Place<'_> {
    /// Where the static read `stage` leads; `None` for any other stage, for the entry's `key` and
    /// for what an alias or a merge brings in.
    fn step(self, stage: &Expr) -> Option<Self> {
        let key = match stage {
            Expr::Identity => return Some(self),
            Expr::Paren(inner) => return self.step(inner),
            Expr::Pipe(stages) => {
                return stages.iter().try_fold(self, Place::step);
            }
            Expr::Field(key) => key.as_str(),
            _ => return None,
        };
        match self {
            Self::Entry(None) => (key == "value").then_some(Self::Any),
            Self::Entry(Some((OwnedValue::Object(entry), tree))) if key == "value" => {
                Some(Self::Node(entry.get(key)?, tree.field(key)))
            }
            Self::Entry(_) => None,
            Self::Any | Self::Absent => Some(self),
            Self::Node(_, tree) if tree.alias_name().is_some() => None,
            Self::Node(OwnedValue::Object(fields), tree) => {
                if fields.has_copied_merge()
                    || fields.has_shadows()
                    || fields.contains_key("<<")
                    || tree.meta().has_validated_merge()
                {
                    return None;
                }
                Some(
                    fields
                        .get(key)
                        .map_or(Self::Absent, |value| Self::Node(value, tree.field(key))),
                )
            }
            Self::Node(value, _) => is_scalar(value).then_some(Self::Absent),
        }
    }

    /// What `getter` (`tag`, `type` or `kind`) answers here, as the evaluator reads it off the
    /// node: `""` and `alias` for an alias, an explicit tag as yq reports it, and the type of the
    /// text for a plain scalar (`2024-01-01` is a `!!timestamp`). `None` where the value the
    /// evaluator holds has another type than its text.
    fn answer(self, getter: &Builtin) -> Option<String> {
        let kind = matches!(getter, Builtin::Kind);
        let (value, tree) = match self {
            Self::Entry(_) | Self::Any => {
                return Some(if kind { "map" } else { "!!map" }.to_string());
            }
            Self::Absent => return None, // patchcov: coverage tolerate-line reason="unreachable: a pipe that reads a type of an absent field is answered as empty (#10166)"
            Self::Node(value, tree) => (value, tree),
        };
        if tree.alias_name().is_some() {
            return Some(if kind { "alias" } else { "" }.to_string());
        }
        if kind {
            let name = match value {
                OwnedValue::Array(_) => "seq",
                OwnedValue::Object(_) => "map",
                _ => "scalar",
            };
            return Some(name.to_string());
        }
        let meta = tree.meta();
        if let Some(tag) = meta.tag().filter(|tag| !is_non_specific_tag(tag)) {
            return Some(reported_tag(tag));
        }
        let core = core_tag_of(value);
        if !is_scalar(value) || (core == "!!str" && !meta.style.is_empty()) {
            return Some(core.to_string());
        }
        let read = match meta.spelling() {
            Some(text) => go_yaml_resolved_tag(text),
            None => go_yaml_resolved_tag(&succinctly::jq::yq_node_scalar_text(value)),
        };
        (read == core || (core == "!!str" && read == "!!timestamp")).then(|| read.to_string())
    }
}

/// `cond` read at `at`, with each `tag`, `type` and `kind` replaced by its answer there (#10166):
/// the replay runs a condition on a copy of the item, which has no tags and no aliases. `None`
/// where a getter reads something [`Place`] does not follow.
#[cold]
#[inline(never)]
fn with_types_answered(cond: &Expr, at: Option<Place<'_>>) -> Option<Expr> {
    if !reads_type(cond) {
        return Some(cond.clone());
    }
    let side = |e: &Expr| with_types_answered(e, at).map(Box::new);
    Some(match cond {
        Expr::Builtin(getter @ (Builtin::Tag | Builtin::Type | Builtin::Kind)) => {
            Expr::Literal(Literal::String(at?.answer(getter)?.into()))
        }
        Expr::Builtin(Builtin::Select(inner)) => Expr::Builtin(Builtin::Select(side(inner)?)),
        Expr::Paren(inner) => Expr::Paren(side(inner)?),
        Expr::And(l, r) => Expr::And(side(l)?, side(r)?),
        Expr::Or(l, r) => Expr::Or(side(l)?, side(r)?),
        Expr::Compare { op, left, right } => Expr::Compare {
            op: *op,
            left: side(left)?,
            right: side(right)?,
        },
        Expr::Pipe(stages) => {
            let mut at = at;
            let mut answered = Vec::with_capacity(stages.len());
            for stage in stages {
                if matches!(at, Some(Place::Absent)) && reads_type(stage) {
                    return Some(Expr::Builtin(Builtin::Empty));
                }
                answered.push(with_types_answered(stage, at)?);
                at = at.and_then(|at| at.step(stage));
            }
            Expr::pipe(answered)
        }
        _ => return None,
    })
}

/// Whether `cond` is a [`pure_select_condition`] of an entry but for the `tag`, `type` and `kind`
/// it reads of the entry, its value or a field below that (#10166).
fn pure_type_condition(cond: &Expr) -> bool {
    reads_type(cond)
        && with_types_answered(cond, Some(Place::Entry(None)))
            .is_some_and(|cond| pure_select_condition(&cond))
}

/// Pure item predicates replayed by `map(select(c))` and `with_entries(select(c))` (#6674):
/// extends [`pure_condition`] with value-only read-only operators and string/case builtins that
/// never depend on cursor metadata, merge keys, key tags, or formatting (no variables, I/O, clock,
/// `tostring`/`length`/`keys`/`has`/`contains`/`inside`/`tonumber`, or writes).
fn pure_select_condition(expr: &Expr) -> bool {
    match expr {
        Expr::And(l, r) | Expr::Or(l, r) | Expr::Alternative(l, r) => {
            pure_select_condition(l) && pure_select_condition(r)
        }
        Expr::Not => true,
        Expr::Compare { left, right, .. } => {
            pure_select_condition(left) && pure_select_condition(right)
        }
        Expr::Arithmetic {
            op: ArithOp::Add | ArithOp::Sub | ArithOp::Div | ArithOp::Mod,
            left,
            right,
            ..
        } => pure_select_condition(left) && pure_select_condition(right),
        Expr::Arithmetic {
            op: ArithOp::Mul(flags),
            left,
            right,
            ..
        } if *flags == MergeFlags::default() => {
            pure_select_condition(left) && pure_select_condition(right)
        }
        Expr::Negate(inner) | Expr::Paren(inner) | Expr::Optional(inner) | Expr::Array(inner) => {
            pure_select_condition(inner)
        }
        Expr::Pipe(parts) => parts.iter().all(pure_select_condition),
        Expr::Comma(parts) => parts.iter().all(pure_select_condition),
        Expr::Builtin(
            Builtin::AsciiDowncase
            | Builtin::AsciiUpcase
            | Builtin::Downcase
            | Builtin::Upcase
            | Builtin::Empty
            | Builtin::Length
            | Builtin::Keys
            | Builtin::KeysUnsorted
            | Builtin::ToString
            | Builtin::ToNumber,
        ) => true,
        Expr::Builtin(
            Builtin::Startswith(arg)
            | Builtin::Endswith(arg)
            | Builtin::Test(arg)
            | Builtin::Has(arg)
            | Builtin::Contains(arg),
        ) => pure_select_condition(arg),
        Expr::Builtin(Builtin::TestFlags(re, flags)) => {
            pure_select_condition(re) && pure_select_condition(flags)
        }
        Expr::Identity | Expr::Field(_) | Expr::Index { .. } => true,
        Expr::IndexExpr { .. } => expr
            .static_bracket_target()
            .is_some_and(pure_select_condition),
        _ => is_closed_literal(expr),
    }
}

/// A test the replay may run on an item: field and index reads, closed literals, comparisons and
/// `and`/`or`/`not` over them. Nothing here reads a variable, the environment or the clock, so
/// running it on a copy of the item has no effect beyond its answer.
fn pure_condition(expr: &Expr) -> bool {
    match expr {
        Expr::And(l, r) | Expr::Or(l, r) => pure_condition(l) && pure_condition(r),
        Expr::Not => true,
        Expr::Compare { left, right, .. } => pure_condition(left) && pure_condition(right),
        Expr::Paren(inner) => pure_condition(inner),
        Expr::Pipe(parts) => parts.iter().all(pure_condition),
        // Reads of the item and closed literals; a write or a rebuilding builtin is not a test.
        Expr::Identity | Expr::Field(_) | Expr::Index { .. } => true,
        Expr::IndexExpr { .. } => expr.static_bracket_target().is_some_and(pure_condition),
        _ => is_closed_literal(expr),
    }
}

/// A `sort_by` filter that reads the entry's own `key` (#6099): `key`, `key | f`, a comma of those
/// and of supported filters. A `key` below another step is not one, and stays unsupported.
fn sort_key_filter(f: &Expr) -> bool {
    match f {
        Expr::Builtin(Builtin::Key) => true,
        Expr::Paren(inner) => sort_key_filter(inner),
        Expr::Pipe(parts) => match parts.split_first() {
            Some((first, rest)) => {
                sort_key_filter(first)
                    && rest.iter().all(|stage| {
                        supported(stage)
                            || matches!(
                                stage,
                                Expr::Builtin(Builtin::Length | Builtin::Tag | Builtin::Type)
                            )
                    })
            }
            None => false,
        },
        Expr::Comma(parts) => parts.iter().all(|p| supported(p) || sort_key_filter(p)),
        _ => false,
    }
}

/// Whether `op` is one whose result tree is built by [`merge_tree`]: `+`, a plain `*`, and a `*`
/// with any combination of the merge flags `+`, `?`, `n`, `d` or `c` (#6900, #6674).
fn plain_op(_op: &ArithOp) -> bool {
    true
}

/// Whether `value` is a scalar: not a sequence or a mapping.
fn is_scalar(value: &OwnedValue) -> bool {
    !matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_))
}

/// The explicit tag of the scalar an arithmetic operator computes from the node `left` and the
/// operand `right` (#9025). yq computes it on a copy of the left node, which keeps that node's
/// tagged style, and retags the copy for the result: a string built from a left that is not one
/// (`!!int 5 + "a"`, `!!int 5 * "a"`) takes the right operand's tag, a custom left tag (`!foo`) stays
/// on a number, and a core one becomes the result's type, a quotient's always `!!float`
/// (`!!int 4 / 2` is `!!float 2`). A core tag prints only where the left node was tagged, a custom
/// one always. Keeping the left's core tag instead wrote `!!int 6.5` and `!!bool truea`, which yq
/// cannot read back or reads as another value.
fn arithmetic_tag(
    op: &ArithOp,
    left: &NodeMeta,
    right: &NodeMeta,
    left_value: &OwnedValue,
    result: &OwnedValue,
) -> Option<String> {
    const STR: &str = "!!str";
    let left_tag = left.tag();
    if core_tag_of(result) == STR && core_tag_of(left_value) != STR {
        // A repetition from a plain number takes the string node's tagged style (#9027).
        let repeat = matches!(op, ArithOp::Mul(_)) && left.style.is_empty();
        return match right.tag() {
            Some(tag) if is_custom_tag(tag) => Some(tag.to_string()),
            right_tag => {
                (left_tag.is_some() || (repeat && right_tag.is_some())).then(|| STR.to_string())
            }
        };
    }
    match left_tag {
        // A custom tag stays, and so does `!!timestamp`, which a duration moves
        // (`!!timestamp 2020-01-01T00:00:00Z + "1h"` is still one). Every other core tag is the
        // result's type: `!!binary aGk= + "x"` and `!!merge x + "y"` are `!!str`.
        Some(tag) if is_custom_tag(tag) || tag == "!!timestamp" => Some(tag.to_string()),
        Some(_) if *op == ArithOp::Div => Some("!!float".to_string()),
        Some(_) => Some(core_tag_of(result).to_string()),
        None => None,
    }
}

/// The node a scalar `+`, `-`, `*`, `/` or `%` computes (#9027): yq computes each on a copy of the
/// left node, which keeps its comments and style (`5 # a` plus `2 # b` is `7 # a`). A repetition
/// (`"q" * 3`, `3 * "q"`) then takes the string node's comments, and its style where the left node
/// has neither a style nor a tag (`UpdateAttributesFrom`, to which an explicit tag is a style).
fn arithmetic_scalar_meta(
    op: &ArithOp,
    (lv, lt): &ResultWithComments,
    (rv, rt): &ResultWithComments,
) -> NodeMeta {
    let string = match (op, lv, rv) {
        (ArithOp::Mul(_), OwnedValue::String(_), _) => lt,
        (ArithOp::Mul(_), _, OwnedValue::String(_)) => rt,
        _ if !lv.is_null() => return lt.meta().with_spelling(None),
        _ => return lt.meta().clone(),
    };
    let mut meta = if lt.meta().tag().is_some() {
        assigned_comments(lt.meta(), string.meta())
    } else {
        assigned_scalar(lt.meta(), string.meta())
    };
    if matches!(rv, OwnedValue::String(_)) && !matches!(lv, OwnedValue::String(_)) {
        // The string node's anchor replaces the number's (`&na 3 * "t"` declares none).
        meta.anchor = rt
            .declared_anchor()
            .map(|name| AnchorMark::Declares(name.into()));
    }
    meta
}

/// `left OP right` over two scalar operands and the node yq computes it on (#9037), as
/// `entry_pair_opt` builds it: `None` for a container, a null left operand or an operator
/// [`plain_op`] does not replay.
pub(super) fn scalar_arithmetic_pair(
    op: &ArithOp,
    l: &ResultWithComments,
    r: &ResultWithComments,
) -> Option<ResultWithComments> {
    if !plain_op(op) || !is_scalar(&l.0) || !is_scalar(&r.0) || l.0 == OwnedValue::Null {
        return None;
    }
    let sum = Expr::arithmetic(
        *op,
        Expr::tracked_value(l.0.clone()),
        Expr::tracked_value(r.0.clone()),
    );
    let result = evaluated(&sum, &OwnedValue::Null).filter(is_scalar)?;
    let tag = arithmetic_tag(op, l.1.meta(), r.1.meta(), &l.0, &result);
    let meta = arithmetic_scalar_meta(op, l, r).with_tag(tag);
    Some((result, CommentTree::leaf(meta)))
}

/// A closed literal's value, with no node of its own: [`built_tree`].
pub(super) fn closed_literal_pair(expr: &Expr) -> Option<ResultWithComments> {
    is_closed_literal(expr)
        .then(|| evaluated(expr, &OwnedValue::Null))
        .flatten()
        .map(|value| {
            let tree = built_tree(&value, &non_string_keys(expr), 0);
            (value, tree)
        })
}

/// The texts of the keys `expr` spells as a number, a boolean or null (`{1: 4}`, `{(1+1): 4}`),
/// which yq writes bare where it quotes `{"1": 4}`. The value holds only the text of either.
fn non_string_keys(expr: &Expr) -> IndexSet<String> {
    let mut texts = IndexSet::new();
    succinctly::jq::walk::any_subexpr(expr, &mut |e| {
        if let Expr::Object(entries) = e {
            for entry in entries {
                let ObjectKey::Expr(key) = &entry.key else {
                    continue;
                };
                // A key written `~` or `Null` is held as its text (#8182), unmarked where a string
                // the filter spells is marked as one (#4136).
                if let Expr::Literal(Literal::String(text)) = key.as_ref() {
                    if text.time_mark() != succinctly::jq::TimeMark::Text {
                        texts.insert(text.to_string());
                    }
                    continue;
                }
                if let Some(value) = evaluated(key, &OwnedValue::Null)
                    .filter(|value| !matches!(value, OwnedValue::String(_)))
                {
                    let alone = Expr::Object(vec![ObjectEntry {
                        key: ObjectKey::Expr(Box::new(Expr::tracked_value(value))),
                        value: Expr::Literal(Literal::Null),
                    }]);
                    if let Some(OwnedValue::Object(map)) = evaluated(&alone, &OwnedValue::Null) {
                        texts.extend(map.keys().map(str::to_string));
                    }
                }
            }
        }
        false
    });
    texts
}

/// The tree of a value the filter built: no comments or styles, and every mapping key outside
/// `bare` marked as the string it is, so that a merge which takes the key writes `"1"` and not `1`
/// (#9303).
fn built_tree(value: &OwnedValue, bare: &IndexSet<String>, depth: usize) -> CommentTree {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return CommentTree::empty();
    }
    match value {
        OwnedValue::Array(items) => CommentTree::array(
            NodeMeta::empty(),
            items
                .iter()
                .map(|v| built_tree(v, bare, depth + 1))
                .collect(),
        ),
        OwnedValue::Object(map) => {
            let mut fields = IndexMap::new();
            let mut keys = IndexMap::new();
            for (key, v) in map {
                fields.insert(key.to_owned(), built_tree(v, bare, depth + 1));
                if !bare.contains(key) {
                    mark_string_key(&mut keys, key);
                }
            }
            CommentTree::object(NodeMeta::empty(), fields, keys)
        }
        _ => CommentTree::empty(),
    }
}

/// Mark `key` as a string the filter built, quoted where it would read back as another type.
fn mark_string_key(keys: &mut IndexMap<String, KeyMeta>, key: &str) {
    if let Some(meta) = KeyMeta::new(None, false, KEY_STYLE_STRING) {
        keys.insert(key.to_owned(), meta);
    }
}

/// The arithmetic a compound assignment writes back (`+=` is `+`, `*=` is `*` with its flags): the two
/// that merge nodes, whose result keeps the presentation of the nodes they merge.
fn compound_as_arithmetic(op: &AssignOp) -> Option<ArithOp> {
    match op {
        AssignOp::Add => Some(ArithOp::Add),
        AssignOp::Mul(flags) => Some(ArithOp::Mul(*flags)),
        _ => None,
    }
}

/// The merge flags of `op`: those of a `*`, none for anything else.
fn merge_flags(op: &ArithOp) -> MergeFlags {
    match op {
        ArithOp::Mul(flags) => *flags,
        _ => MergeFlags::default(),
    }
}

/// Whether `expr` replays a `pick` or an `omit`. The replay reads the presentation of the whole
/// document, where the plain route reads what is kept, so the caller bounds it by the document's
/// size (#5003, #6906).
pub(super) fn contains_pick(expr: &Expr) -> bool {
    match expr {
        Expr::Builtin(Builtin::Pick(_) | Builtin::Omit(_)) => true,
        Expr::Paren(inner) => contains_pick(inner),
        Expr::Pipe(parts) => parts.iter().any(contains_pick),
        Expr::Update { filter, .. } => contains_pick(filter),
        _ => false,
    }
}

/// yq prints a non-empty flow mapping read into a constructed mapping as a block once it is not
/// the first entry, and so every mapping nested in it by mappings (`{"a": .a, "c": .c}` over
/// `c: {k: {z: 1}, w: [1]}` is `c:` / `  k:` / `    z: 1` / `  w: [1]`): a sequence keeps its own
/// style, and what it holds. An empty `{}` stays flow (#865).
pub(super) fn unflow_mappings(value: &OwnedValue, tree: &mut CommentTree) {
    let (OwnedValue::Object(fields), CommentTree::Object(meta, children, _)) = (value, tree) else {
        return;
    };
    if meta.style == "flow" && !fields.is_empty() {
        // The comment that trailed the closing brace has no place in a block mapping: yq drops it.
        let mut unflowed = meta.with_style("");
        unflowed.comment = None;
        meta.set(unflowed);
    }
    for (key, child) in children.iter_mut() {
        if let Some(field) = fields.get(key.as_str()) {
            unflow_mappings(field, child);
        }
    }
}

/// The standalone comment above a node belongs to the key that introduces it (or to the document),
/// not to the node, so a node taken into a construction leaves it behind; its foot stays (#865).
fn drop_head_comment(tree: &mut CommentTree) {
    if !tree.meta().head_comment().is_empty() {
        let kept = tree
            .meta()
            .with_head_foot(Vec::new(), tree.meta().foot_comment().to_vec());
        tree.set_meta(kept);
    }
}

/// The operands of `[...]`: the branches of a top-level comma, or the one expression.
fn array_operands(inner: &Expr) -> Vec<&Expr> {
    match inner {
        Expr::Comma(parts) => parts.iter().collect(),
        // `[(a, b)]` is `[a, b]` (#5429).
        Expr::Paren(inner) if matches!(**inner, Expr::Comma(_) | Expr::Paren(_)) => {
            array_operands(inner)
        }
        other => vec![other],
    }
}

/// The member a key rename names (#6089): a path of fields, indexes, literal brackets and
/// iterations. The tree is read off what the write changed, not off this path, so it may fan out
/// where a write's own target may not.
fn rename_target(expr: &Expr) -> bool {
    /// A bracket key that is a literal: a spelled integer (#7999), or `true`, `null`, a float
    /// (#8070), all of which name a member of a mapping by their text.
    fn literal_key(key: &Expr) -> bool {
        match key {
            Expr::Paren(inner) => literal_key(inner),
            Expr::Literal(_) => true,
            _ => false,
        }
    }
    match expr {
        Expr::Identity
        | Expr::Field(_)
        | Expr::Index { .. }
        | Expr::Slice { .. }
        | Expr::Iterate
        | Expr::RecursiveDescent
        | Expr::Builtin(Builtin::Parent) => true,
        Expr::Builtin(Builtin::ParentN(n)) => super::is_numeric_parent_arg(n),
        Expr::Builtin(Builtin::Select(cond)) => {
            super::super::m2_gate::is_rename_select_condition(cond)
        }
        Expr::IndexExpr { target, key } => literal_key(key) && rename_target(target),
        Expr::Pipe(parts) => parts.iter().all(rename_target),
        Expr::Paren(inner) | Expr::Optional(inner) => rename_target(inner),
        _ => false,
    }
}

/// The rename half of a comma target the parser split into a rename and value writes (#8140), or a
/// pipe or parenthesis that holds one.
fn split_rename(expr: &Expr) -> bool {
    match expr {
        Expr::MetaAssign {
            target,
            slot: MetaSlot::KeyName,
            ..
        } => target.is_split_key_rename() || target.is_pure_key_comma_rename(),
        Expr::Pipe(parts) => parts.iter().any(split_rename),
        Expr::Paren(inner) => split_rename(inner),
        _ => false,
    }
}

/// A value write of a split comma target past a slice (#8140): `PATH = LITERAL` or `PATH |=
/// LITERAL`, `PATH` a [`sliced_path`].
fn sliced_write(expr: &Expr) -> bool {
    match expr {
        Expr::Assign { path, value }
        | Expr::Update {
            path,
            filter: value,
        } => sliced_path(path) && is_closed_literal(value),
        _ => false,
    }
}

/// The value write of a split `...` target (#10119): `PATH = LITERAL` or `PATH |= LITERAL`, `PATH` a
/// [`rename_target`] that goes through a `..`.
fn descended_write(expr: &Expr) -> bool {
    match expr {
        Expr::Assign { path, value }
        | Expr::Update {
            path,
            filter: value,
        } => {
            is_closed_literal(value)
                && rename_target(path)
                && succinctly::jq::walk::any_subexpr(path, &mut |e| {
                    matches!(e, Expr::RecursiveDescent)
                })
        }
        _ => false,
    }
}

/// A chain of fields, indexes and slices with a slice in it (#8140): a write or a rename past the
/// slice lands on yq's copy of the slice's result, so it leaves the document's nodes, and their
/// presentation, as they were.
fn sliced_path(expr: &Expr) -> bool {
    fn steps(expr: &Expr, sliced: &mut bool) -> bool {
        match expr {
            Expr::Field(_) | Expr::Index { .. } => true,
            Expr::Slice { .. } => {
                *sliced = true;
                true
            }
            Expr::Pipe(parts) => parts.iter().all(|part| steps(part, sliced)),
            Expr::Paren(inner) => steps(inner, sliced),
            _ => false,
        }
    }
    let mut sliced = false;
    steps(expr, &mut sliced) && sliced
}

/// The steps of a [`sliced_path`] before its first slice, or `None` where there are none.
fn before_slice(expr: &Expr) -> Option<Expr> {
    fn steps(expr: &Expr, out: &mut Vec<Expr>) -> bool {
        match expr {
            Expr::Slice { .. } => false,
            Expr::Pipe(parts) => parts.iter().all(|part| steps(part, out)),
            Expr::Paren(inner) => steps(inner, out),
            step => {
                out.push(step.clone());
                true
            }
        }
    }
    let mut out = Vec::new();
    steps(expr, &mut out);
    (!out.is_empty()).then(|| Expr::pipe(out))
}

fn static_path(expr: &Expr) -> bool {
    match expr {
        Expr::Identity | Expr::Field(_) | Expr::Index { .. } => true,
        // A spelled integer key (#7999) or literal bracket key (#4136).
        Expr::IndexExpr { .. } => expr.static_bracket_target().is_some_and(static_path),
        Expr::Pipe(parts) => parts.iter().all(static_path),
        Expr::Paren(inner) => static_path(inner),
        _ => false,
    }
}

/// The path and the literal of a `=` or `|=` that writes a closed literal to the nodes a `.[]`, a
/// `,` or a pure `select` on the way names (`.l[] = 3`, `(.l[] | select(. == 1)) |= 3`, #10127).
/// `None` for a static path.
fn literal_fan_out(expr: &Expr) -> Option<(&Expr, &Expr)> {
    fn readable(path: &Expr) -> bool {
        match path {
            Expr::Paren(inner) => readable(inner),
            Expr::Pipe(stages) => stages.iter().all(readable),
            Expr::Comma(branches) => branches.iter().all(readable),
            Expr::Iterate => true,
            Expr::Builtin(Builtin::Select(cond)) => pure_condition(cond),
            other => static_path(other),
        }
    }
    let (Expr::Assign {
        path,
        value: literal,
    }
    | Expr::Update {
        path,
        filter: literal,
    }) = unwrap_paren_expr(expr)
    else {
        return None;
    };
    (is_closed_literal(literal) && !static_path(path) && readable(path))
        .then_some((path.as_ref(), literal.as_ref()))
}

/// Whether `stage` is a `+` or `*` with the document on the left (`. * {"z": 1}`).
fn root_merge(stage: &Expr) -> bool {
    matches!(
        unwrap_paren_expr(stage),
        Expr::Arithmetic { op: ArithOp::Add | ArithOp::Mul(_), left, .. }
            if matches!(unwrap_paren_expr(left), Expr::Identity)
    )
}

/// Whether `expr` is `. style = "flow"`.
fn is_root_flow_style_assign(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::MetaAssign {
            target,
            slot: MetaSlot::Style,
            value,
            is_update: false,
        } if matches!(super::strip_parens(target), Expr::Identity)
            && matches!(
                super::strip_parens(value),
                Expr::Literal(Literal::String(s)) if s == "flow"
            )
    )
}

/// Split a `keys` (or `<static_path> | keys`) pipe, optionally followed by `. style = "flow"`,
/// into `(static_path_stages, flow)` (#4913).
fn keys_pipe_parts(expr: &Expr) -> Option<(Vec<&Expr>, bool)> {
    let mut stages = Vec::new();
    flatten_pipe(expr, &mut stages);
    let flow = stages
        .last()
        .copied()
        .is_some_and(is_root_flow_style_assign);
    if flow {
        stages.pop();
    }
    if !matches!(stages.pop(), Some(Expr::Builtin(Builtin::KeysUnsorted))) {
        return None;
    }
    stages
        .iter()
        .copied()
        .all(static_path)
        .then_some((stages, flow))
}

/// The stages of a pipe in order, through parentheses and nested pipes.
fn flatten_pipe<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match expr {
        Expr::Paren(inner) => flatten_pipe(inner, out),
        Expr::Pipe(parts) => parts.iter().for_each(|part| flatten_pipe(part, out)),
        other => out.push(other),
    }
}

/// Split a `to_entries` (or `<static_path> | to_entries`) pipe, followed by any number of
/// [`entry_selection`] stages, into the path and those stages (#9240).
fn entries_pipe_parts(expr: &Expr) -> Option<(Vec<&Expr>, Vec<&Expr>)> {
    let mut stages = Vec::new();
    flatten_pipe(expr, &mut stages);
    let at = stages
        .iter()
        .position(|stage| matches!(stage, Expr::Builtin(Builtin::ToEntries)))?;
    let tail = stages.split_off(at + 1);
    stages.pop();
    (stages.iter().copied().all(static_path) && tail.iter().copied().all(entry_selection))
        .then_some((stages, tail))
}

/// The entries `to_entries` lists of a document node, each with its key's and value's presentation
/// as a bare `to_entries` prints them, after the selections `tail` (#9240). An alias node is the
/// plain route's, as for `keys`.
fn node_entries_pair<C: DocumentCursor>(
    node: &C,
    tail: &[&Expr],
    depth: usize,
) -> Option<ResultWithComments> {
    if node.is_alias() {
        return None;
    }
    let mut pair = trace_at_depth(
        &Expr::Builtin(Builtin::ToEntries),
        &node_pair(node).ok()?,
        &[],
        depth + 1,
    )?;
    for stage in tail {
        pair = selected_entries(stage, &pair)?;
    }
    Some(pair)
}

/// A pure post-construction stage that [`trace_at_depth`] can replay over the constructed value
/// without reading files or the environment (`[.c | keys] | .[0]`, `{"x": (.c | keys)} | .x`,
/// `[.c | keys] | .[0] | map(.)`, #5469).
pub(super) fn pure_tail_stage(expr: &Expr) -> bool {
    supported(expr)
        && !selects_by_type(expr)
        && !mentions_env(expr)
        && !succinctly::jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::Load(..)))
}

/// Whether `expr` is a pure expression [`trace`] can safely replay as the right side of an
/// assignment (`.c = .a + null`, `.c = (.a + "z")`, #7070): no variables, environment reads,
/// file loads, `pick`/`omit` whole-document walks, or mutating subexpressions.
pub(super) fn assign_rhs_supported(expr: &Expr) -> bool {
    pure_tail_stage(expr)
        && !succinctly::jq::walk::contains_builtin(expr, |b| {
            matches!(b, Builtin::Pick(_) | Builtin::Omit(_))
        })
        && !expr_mutates(expr)
}

/// [`assign_rhs_supported`] for a `*` merge that a write stores, whose operands may also build a
/// sequence (`.g *= {"o": [.d]}`, #2651). A read of one has its own route, so [`supported`], which
/// the reads share, still refuses it.
pub(super) fn merge_write_supported(expr: &Expr) -> bool {
    fn operand(expr: &Expr) -> bool {
        assign_rhs_supported(expr)
            || match super::strip_parens(expr) {
                Expr::Arithmetic {
                    op: ArithOp::Mul(_),
                    left,
                    right,
                    ..
                } => operand(left) && operand(right),
                Expr::Object(entries) => entries.iter().all(|entry| {
                    matches!(&entry.key, ObjectKey::Literal(_)) && operand(&entry.value)
                }),
                Expr::Array(inner) => array_operands(inner)
                    .into_iter()
                    .all(|item| iterated_static_target(item).is_some() || operand(item)),
                _ => false,
            }
    }
    match super::strip_parens(expr) {
        merge @ Expr::Arithmetic {
            op: ArithOp::Mul(_),
            ..
        } => operand(merge),
        other => assign_rhs_supported(other),
    }
}

/// Single-doc pure `map` write whose `--eval-all` answer matches per-document (#7018).
pub(super) fn is_single_doc_map_write(expr: &Expr) -> bool {
    match unwrap_paren_expr(expr) {
        Expr::Assign { path, value } => {
            static_path(path)
                && succinctly::jq::walk::contains_builtin(value, |b| matches!(b, Builtin::Map(_)))
                && assign_entries_rhs_supported(value)
        }
        Expr::Update { path, filter } => {
            static_path(path) && is_map(filter) && pure_tail_stage(filter) && !expr_mutates(filter)
        }
        _ => false,
    }
}

/// Whether `expr` is a pure entry-list, key-list, or `pick` expression (optionally wrapped in
/// `[...]` or `{...}`) whose presentation [`trace`] can replay as the right side of an
/// assignment (`.r = (to_entries | reverse)`, `.r = [to_entries]`, `.r = {"k": to_entries}`,
/// `.c = pick(["a"])`, #9258, #5003).
pub(super) fn assign_entries_rhs_supported(expr: &Expr) -> bool {
    fn shape_ok(expr: &Expr) -> bool {
        match super::strip_parens(expr) {
            Expr::Array(inner) => array_operands(inner).into_iter().all(shape_ok),
            Expr::Object(entries) => entries
                .iter()
                .all(|entry| matches!(&entry.key, ObjectKey::Literal(_)) && shape_ok(&entry.value)),
            other => pure_tail_stage(other) && !expr_mutates(other) && omit_is_rooted(other),
        }
    }
    succinctly::jq::walk::contains_builtin(expr, |b| {
        matches!(
            b,
            Builtin::ToEntries
                | Builtin::Keys
                | Builtin::KeysUnsorted
                | Builtin::Pick(_)
                | Builtin::Map(_)
        )
    }) && shape_ok(expr)
}

/// Index `k` where a pipe `parts` splits into a `keys`-bearing navigation construction
/// (`parts[..=k]`) followed by one or more pure supported stages (`parts[k + 1..]`, #5469),
/// without allocating or cloning. Non-`keys` staged constructions (`[.] | .[0]`,
/// `{"a": .a} | .b = 1`) stay on their existing routes (#7081, #865).
fn staged_navigation_construction_split(parts: &[Expr]) -> Option<usize> {
    if parts.len() < 2 {
        return None;
    }
    let k = parts.iter().position(|part| !static_path(part))?;
    if k + 1 >= parts.len()
        || !navigation_construction(&parts[k])
        || !succinctly::jq::walk::contains_builtin(&parts[k], |b| {
            matches!(b, Builtin::Keys | Builtin::KeysUnsorted)
        })
    {
        return None;
    }
    parts[k + 1..].iter().all(pure_tail_stage).then_some(k)
}

/// Split a pipe whose leading part is a navigation construction (optionally preceded by static
/// navigation steps) and whose remaining stages are pure supported reshapes (#5469):
/// `[.c | keys] | .[0]`, `{"x": (.c | keys)} | .x`, `.c | [keys] | .[0]`.
fn split_staged_navigation_construction(expr: &Expr) -> Option<(Expr, &[Expr])> {
    let Expr::Pipe(parts) = expr else {
        return None;
    };
    let k = staged_navigation_construction_split(parts)?;
    let prefix = if k == 0 {
        parts[0].clone()
    } else {
        Expr::Pipe(parts[..=k].to_vec().into())
    };
    Some((prefix, &parts[k + 1..]))
}

/// `. OP literal`: a stage that carries scalar arithmetic on (#9037).
fn literal_arithmetic_stage(stage: &Expr) -> bool {
    matches!(unwrap_paren_expr(stage), Expr::Arithmetic { left, right, .. }
        if matches!(**left, Expr::Identity) && matches!(unwrap_paren_expr(right), Expr::Literal(_)))
}

/// Whether `expr` is a construction whose every entry is a static read of the document, a literal,
/// the length of a static read, arithmetic on such entries or a construction of those (#865),
/// optionally followed by pure supported stages (`[.c | keys] | .[0]`, #5469). Such a
/// construction is replayed from the nodes it names ([`trace_navigation_construction`]), not
/// from a presentation tree of the whole document: the cost is that of the nodes it reads.
pub(super) fn navigation_construction(expr: &Expr) -> bool {
    fn entry(expr: &Expr) -> bool {
        match expr {
            Expr::Paren(inner) => entry(inner),
            Expr::Arithmetic { left, right, .. } => entry(left) && entry(right),
            Expr::Pipe(parts) => {
                if keys_pipe_parts(expr).is_some() || entries_pipe_parts(expr).is_some() {
                    true
                } else if let Some((Expr::Builtin(Builtin::Length), path)) = parts.split_last() {
                    path.iter().all(static_path)
                } else {
                    // `.k + .f | . + 1` (#9037).
                    let arithmetic_tail = matches!(
                        parts.first().map(unwrap_paren_expr),
                        Some(Expr::Arithmetic { .. })
                    ) && entry(&parts[0])
                        && parts[1..].iter().all(literal_arithmetic_stage);
                    arithmetic_tail
                        || static_path(expr)
                        || static_or_slice_path(expr, false).is_some()
                        || navigation_construction(expr)
                }
            }
            // `[keys]`: the keys of the node the construction reads (#5469), `[to_entries]` its
            // entries (#9240).
            Expr::Builtin(Builtin::KeysUnsorted | Builtin::ToEntries) => true,
            _ => is_closed_literal(expr) || static_path(expr) || navigation_construction(expr),
        }
    }
    match expr {
        // `.c | [.]`: the construction reads the node the path lands on; `[.c | keys] | .[0]`
        // replays pure stages over the constructed result (#5469).
        Expr::Pipe(parts) => {
            staged_navigation_construction_split(parts).is_some()
                || static_or_slice_path(expr, false) == Some(true)
                || match parts.split_last() {
                    Some((last, path)) => {
                        !path.is_empty()
                            && path.iter().all(static_path)
                            && navigation_construction(last)
                    }
                    None => false,
                }
        }
        Expr::Paren(inner) => navigation_construction(inner),
        // `.a[1:]`: the elements of a sequence a slice keeps are its own nodes (#5429).
        Expr::Slice { .. } => true,
        // `[.a] + [.b]` (#5429): the sum of constructions, at least one of them a construction.
        Expr::Arithmetic { left, right, .. } => {
            (navigation_construction(left) || navigation_construction(right))
                && entry(left)
                && entry(right)
        }
        Expr::Object(entries) => {
            !is_closed_literal(expr)
                && entries
                    .iter()
                    .all(|e| matches!(e.key, ObjectKey::Literal(_)) && entry(&e.value))
        }
        Expr::Array(inner) => {
            !is_closed_literal(expr)
                && array_operands(inner).iter().all(|e| {
                    entry(e)
                        || comma_arith_branches(e)
                            .is_some_and(|branches| branches.iter().all(entry))
                        || iterated_arithmetic(e, &entry)
                })
        }
        _ => false,
    }
}

/// The single computations a comma stream in the operands of arithmetic makes (#9171), in yq's
/// order (the left operand's branches outermost): `(a, b) + (c, d)`, `((a, b) + c) * d`, and the
/// literal stages of `(a, b) | . + 1`. `None` where no comma reaches an operand, for a stage that
/// is not one, and for a product too large to replay.
fn comma_arith_branches(expr: &Expr) -> Option<Vec<Expr>> {
    /// The most results of a two-sided product that are replayed, each on its own.
    const MAX_PRODUCT: usize = 256;

    fn fans_out(expr: &Expr) -> bool {
        match unwrap_paren_expr(expr) {
            Expr::Comma(_) => true,
            Expr::Arithmetic { left, right, .. } => fans_out(left) || fans_out(right),
            Expr::Pipe(stages) => stages.first().is_some_and(fans_out),
            _ => false,
        }
    }
    fn expand(expr: &Expr) -> Option<Vec<Expr>> {
        match unwrap_paren_expr(expr) {
            Expr::Comma(parts) => {
                let mut branches = Vec::with_capacity(parts.len());
                for part in parts {
                    branches.extend(expand(part)?);
                }
                Some(branches)
            }
            Expr::Arithmetic {
                op, left, right, ..
            } if plain_op(op) => {
                let (ls, rs) = (expand(left)?, expand(right)?);
                if ls.len() > 1 && rs.len() > 1 && ls.len() * rs.len() > MAX_PRODUCT {
                    return None;
                }
                let pairs = ls.iter().flat_map(|l| rs.iter().map(move |r| (l, r)));
                Some(
                    pairs
                        .map(|(l, r)| Expr::arithmetic(*op, l.clone(), r.clone()))
                        .collect(),
                )
            }
            Expr::Pipe(stages) if fans_out(expr) => {
                let (first, rest) = stages.split_first()?;
                let mut branches = expand(first)?;
                for stage in rest {
                    let Expr::Arithmetic { op, right, .. } = unwrap_paren_expr(stage) else {
                        return None;
                    };
                    if !literal_arithmetic_stage(stage) {
                        return None;
                    }
                    branches = branches
                        .into_iter()
                        .map(|branch| Expr::arithmetic(*op, branch, (**right).clone()))
                        .collect();
                }
                Some(branches)
            }
            _ => Some(vec![expr.clone()]),
        }
    }
    let computed = matches!(
        unwrap_paren_expr(expr),
        Expr::Arithmetic { .. } | Expr::Pipe(_)
    );
    (computed && fans_out(expr)).then(|| expand(expr)).flatten()
}

/// Split `.a[].b | TAIL` into the reads that pass through at least one `[]` and the stages after
/// them (#9171).
fn iterated_reads(expr: &Expr) -> Option<(Vec<&Expr>, Vec<&Expr>)> {
    let mut reads = Vec::new();
    flatten_pipe(expr, &mut reads);
    let end = reads
        .iter()
        .position(|stage| !matches!(stage, Expr::Iterate) && !static_path(stage))
        .unwrap_or(reads.len());
    let tail = reads.split_off(end);
    reads
        .iter()
        .any(|stage| matches!(stage, Expr::Iterate))
        .then_some((reads, tail))
}

/// Whether `expr` computes one value from each node an iteration names (#9171): `.a[] + X`, or
/// `.a[] | STAGE` where the stage holds arithmetic. `entry` says which operands and stages are
/// replayed. A stage without arithmetic keeps its nodes on the route it has.
fn iterated_arithmetic(expr: &Expr, entry: &dyn Fn(&Expr) -> bool) -> bool {
    if let Expr::Arithmetic {
        op, left, right, ..
    } = unwrap_paren_expr(expr)
    {
        // The left operand first: `entry(right)` has already been asked by the caller where the left
        // does not iterate, and asking again at each level of `[1 + [1 + ...]]` is exponential.
        return plain_op(op)
            && (iterated_reads(left).is_some_and(|(_, tail)| tail.is_empty())
                || iterated_arithmetic(left, entry))
            && entry(right);
    }
    let Some((_, tail)) = iterated_reads(expr).filter(|(_, tail)| !tail.is_empty()) else {
        return false;
    };
    let tail = Expr::pipe(tail.into_iter().cloned().collect());
    succinctly::jq::walk::any_subexpr(&tail, &mut |e| matches!(e, Expr::Arithmetic { .. }))
        && entry(&tail)
}

/// The nodes the reads of [`iterated_reads`] land on, in document order. An absent node or a
/// `null` has no members; iterating any other scalar is for the plain route to answer.
fn iterated_nodes<C: DocumentCursor>(reads: &[&Expr], root: &C) -> Option<Vec<Landed<C>>> {
    let mut nodes = vec![Landed {
        node: Some(*root),
        element: false,
    }];
    for &step in reads {
        let mut next = Vec::with_capacity(nodes.len());
        for at in nodes {
            if !matches!(step, Expr::Iterate) {
                next.push(land(step, at)?);
                continue;
            }
            let Some(node) = at.node else {
                continue;
            };
            let value = node.value();
            if let Some(elements) = value.as_array() {
                next.extend(elements.collect_cursors().into_iter().map(|c| Landed {
                    node: Some(c),
                    element: true,
                }));
            } else if let Some(mut fields) = value.as_object() {
                while let Some((_, member, rest)) = fields.uncons_cursors() {
                    next.push(Landed {
                        node: Some(member),
                        element: false,
                    });
                    fields = rest;
                }
            } else if !value.is_null() {
                return None;
            }
        }
        nodes = next;
    }
    Some(nodes)
}

/// The results of an expression for which [`iterated_arithmetic`] holds, each from the node it is
/// computed on. As in yq, a node the left operand does not find gives no result, unless it finds
/// none at all, which the plain route answers. `None` too for
/// a document with no presentation to keep, whose nodes are not read a second time.
fn iterated_pairs<C: DocumentCursor>(
    expr: &Expr,
    root: &C,
    depth: usize,
) -> Option<Vec<ResultWithComments>> {
    if depth >= MAX_VALUE_TREE_DEPTH || !root.document_may_hold_presentation() {
        return None;
    }
    if let Expr::Arithmetic {
        op, left, right, ..
    } = unwrap_paren_expr(expr)
    {
        let (right, right_absent) = entry_pair_opt(right, root, depth + 1)?;
        let lefts = match iterated_reads(left) {
            Some((reads, tail)) if tail.is_empty() => iterated_nodes(&reads, root)?
                .iter()
                .filter(|at| at.node.is_some())
                .map(landed_pair)
                .collect::<Option<Vec<_>>>()?,
            _ => iterated_pairs(left, root, depth + 1)?,
        };
        if lefts.is_empty() || (right_absent && *op != ArithOp::Add) {
            return None;
        }
        if right_absent {
            return Some(lefts);
        }
        return lefts
            .iter()
            .map(|left| arithmetic_pair(op, left, &right, depth))
            .collect();
    }
    let (reads, tail) = iterated_reads(expr)?;
    let tail = Expr::pipe(tail.into_iter().cloned().collect());
    iterated_nodes(&reads, root)?
        .iter()
        .map(|at| entry_pair(&tail, at.node.as_ref()?, depth + 1))
        .collect()
}

/// Classify a static read or literal-slice path (#9171): `Some(true)` ends in a slice,
/// `Some(false)` lands on one node, `None` otherwise.
fn static_or_slice_path(expr: &Expr, in_slice: bool) -> Option<bool> {
    match expr {
        Expr::Identity => Some(in_slice),
        Expr::Paren(inner) => static_or_slice_path(inner, in_slice),
        Expr::Field(_) if !in_slice => Some(false),
        Expr::Index { .. } => Some(false),
        Expr::Slice { .. } => Some(true),
        Expr::Pipe(parts) => parts
            .iter()
            .try_fold(in_slice, |s, p| static_or_slice_path(p, s)),
        _ => None,
    }
}

/// Unbind leading read-only `as` bindings (`E as $v | ... | BODY`) when each bound RHS is a
/// static read, slice, literal, or scalar arithmetic (including static navigation shifts) (#9171).
pub(super) fn unbind_read_vars(expr: &Expr, top_object: bool) -> Option<Expr> {
    let has_as = matches!(unwrap_paren_expr(expr), Expr::As { .. })
        || matches!(
            unwrap_paren_expr(expr),
            Expr::Pipe(ps) if ps.iter().any(|p| matches!(unwrap_paren_expr(p), Expr::As { .. }))
        );
    has_as
        .then(|| unbind_read_vars_cold(expr, top_object))
        .flatten()
}

#[cold]
#[inline(never)]
fn unbind_read_vars_cold(expr: &Expr, top_object: bool) -> Option<Expr> {
    let (mut bindings, mut prefix, mut tail): (Vec<(&str, Expr)>, Vec<Expr>, &[Expr]) =
        (Vec::new(), Vec::new(), &[]);
    let mut cur = unwrap_paren_expr(expr);
    loop {
        match cur {
            Expr::As {
                expr: rhs,
                var,
                body,
            } => {
                let resolved = sub_read_vars(rhs, &bindings, &prefix)?;
                if !bind_read_rhs_ok(&resolved) {
                    return None;
                }
                bindings.push((var.as_str(), resolved));
                cur = unwrap_paren_expr(body);
            }
            Expr::Pipe(parts) => {
                let n = parts.iter().take_while(|p| static_path(p)).count();
                let Some(rest) = parts.get(n..).filter(|r| n > 0 && !r.is_empty()) else {
                    break;
                };
                if !((rest.len() == 1 && matches!(unwrap_paren_expr(&rest[0]), Expr::As { .. }))
                    || (!bindings.is_empty()
                        && contains_var(&rest[0])
                        && !rest[1..].iter().any(contains_var)))
                {
                    break;
                }
                prefix.extend(parts[..n].iter().filter(|p| !p.is_pure_identity()).cloned());
                cur = unwrap_paren_expr(&rest[0]);
                if rest.len() > 1 {
                    tail = &rest[1..];
                    break;
                }
            }
            _ => break,
        }
    }
    if bindings.is_empty() {
        return None;
    }
    let head = sub_read_vars(cur, &bindings, &prefix)?;
    let unbound = if tail.is_empty() {
        head
    } else {
        Expr::pipe(std::iter::once(head).chain(tail.iter().cloned()).collect())
    };
    // Top-level mapping `+` / `*` stays on `#6933`'s `source_presentation` route.
    let top_obj_merge = top_object
        && matches!(
            unwrap_paren_expr(&unbound),
            Expr::Arithmetic {
                op: ArithOp::Add | ArithOp::Mul(_),
                ..
            }
        );
    (!top_obj_merge
        && (navigation_construction(&unbound)
            || computed_key_construction(&unbound)
            || needed(&unbound)))
    .then_some(unbound)
}

fn contains_var(expr: &Expr) -> bool {
    succinctly::jq::walk::any_subexpr(expr, &mut |e| matches!(e, Expr::Var(_)))
}

fn bind_read_rhs_ok(expr: &Expr) -> bool {
    match unwrap_paren_expr(expr) {
        Expr::Arithmetic {
            op, left, right, ..
        } => plain_op(op) && bind_read_rhs_ok(left) && bind_read_rhs_ok(right),
        other => {
            is_closed_literal(other)
                || static_path(other)
                || static_or_slice_path(other, false).is_some()
        }
    }
}

fn sub_read_vars(expr: &Expr, bindings: &[(&str, Expr)], prefix: &[Expr]) -> Option<Expr> {
    match expr {
        Expr::Var(name) => bindings
            .iter()
            .rev()
            .find(|(k, _)| *k == name.as_str())
            .map(|(_, val)| Expr::paren(val.clone())),
        Expr::Literal(_) => Some(expr.clone()),
        Expr::Identity if prefix.is_empty() => Some(Expr::Identity),
        Expr::Field(_) | Expr::Index { .. } => {
            if prefix.is_empty() {
                return Some(expr.clone());
            }
            let mut out = prefix.to_vec();
            out.push(expr.clone());
            Some(Expr::pipe(out))
        }
        Expr::Paren(inner) => sub_read_vars(inner, bindings, prefix).map(Expr::paren),
        Expr::Array(inner) => {
            sub_read_vars(inner, bindings, prefix).map(|e| Expr::Array(Box::new(e)))
        }
        Expr::Comma(items) => items
            .iter()
            .map(|e| sub_read_vars(e, bindings, prefix))
            .collect::<Option<Vec<_>>>()
            .map(Expr::Comma),
        Expr::Object(entries) => entries
            .iter()
            .map(|e| {
                let key = match &e.key {
                    ObjectKey::Literal(_) => e.key.clone(),
                    ObjectKey::Expr(k) => {
                        ObjectKey::Expr(Box::new(sub_read_vars(k, bindings, prefix)?))
                    }
                    ObjectKey::Bare => return None,
                };
                Some(ObjectEntry {
                    key,
                    value: sub_read_vars(&e.value, bindings, prefix)?,
                })
            })
            .collect::<Option<Vec<_>>>()
            .map(Expr::Object),
        Expr::Arithmetic {
            op, left, right, ..
        } => Some(Expr::arithmetic(
            *op,
            sub_read_vars(left, bindings, prefix)?,
            sub_read_vars(right, bindings, prefix)?,
        )),
        Expr::Pipe(parts) => {
            let (first, rest) = parts.split_first()?;
            if rest.iter().any(contains_var) {
                return None;
            }
            let mut out = Vec::with_capacity(parts.len());
            out.push(sub_read_vars(first, bindings, prefix)?);
            out.extend(rest.iter().cloned());
            Some(Expr::pipe(out))
        }
        other if !contains_var(other) && (prefix.is_empty() || is_closed_literal(other)) => {
            Some(other.clone())
        }
        _ => None,
    }
}

type SlicedLand<C> = (Landed<C>, Option<(usize, usize)>);

/// Follow a path containing literal slices (`.a[1:]`, `.a[1:] | .[0]`, `.a[1:] | .[1:] | .[0]`).
fn land_sliced<C: DocumentCursor>(expr: &Expr, root: &C) -> Option<SlicedLand<C>> {
    let (mut node, mut element, mut slice) = (Some(*root), false, None);
    let mut stages = Vec::new();
    flatten_pipe(expr, &mut stages);
    for stage in stages {
        match unwrap_paren_expr(stage) {
            Expr::Slice { start, end, .. } => {
                let elems = node?.value().as_array()?;
                let (base, len) = slice.map_or_else(|| (0, elems.len()), |(lo, hi)| (lo, hi - lo));
                let r = succinctly::jq::literal_slice_range(*start, *end, len);
                slice = Some((base + r.start, base + r.end));
            }
            Expr::Index { idx, .. } if slice.is_some() => {
                let (lo, hi) = slice.take()?;
                let elems = node?.value().as_array()?;
                let len = i64::try_from(hi - lo).ok()?;
                let at = if *idx < 0 { len + *idx } else { *idx };
                node = usize::try_from(at)
                    .ok()
                    .filter(|&i| i < hi - lo)
                    .and_then(|i| elems.get_cursor(lo + i));
                element = true;
            }
            step => {
                let at = land(step, Landed { node, element })?;
                (node, element) = (at.node, at.element);
            }
        }
    }
    Some((Landed { node, element }, slice))
}

fn land_sliced_pair<C: DocumentCursor>(
    expr: &Expr,
    root: &C,
) -> Option<(ResultWithComments, bool)> {
    let (at, slice) = land_sliced(expr, root)?;
    let Some((lo, hi)) = slice else {
        let absent = at.node.is_none() && !at.element;
        return Some((landed_pair(&at)?, absent));
    };
    let cursors = at.node?.value().as_array()?.collect_cursors();
    let mut values = Vec::with_capacity(hi - lo);
    let mut trees = Vec::with_capacity(hi - lo);
    for node in cursors.get(lo..hi)? {
        let (v, t) = node_pair_as(node, true).ok()?;
        values.push(v);
        trees.push(t);
    }
    let arr = OwnedValue::Array(values.into_iter().collect());
    Some(((arr, CommentTree::array(NodeMeta::empty(), trees)), false))
}

/// What a static read lands on: the node, or `None` for a position the document does not hold.
struct Landed<C> {
    node: Option<C>,
    /// The last step was an index: the node is an element of a sequence, whose standalone comments
    /// are its own, where a mapping member's are its key's.
    element: bool,
}

/// Follow the static path `expr` from `from`. `None` is a path this does not read, or a step
/// that is not a node of the shape it expects (the plain route decides those).
fn land<C: DocumentCursor>(expr: &Expr, from: Landed<C>) -> Option<Landed<C>> {
    match expr {
        Expr::Identity => Some(from),
        Expr::Paren(inner) => land(inner, from),
        Expr::Pipe(parts) => parts.iter().try_fold(from, |at, part| land(part, at)),
        Expr::Field(name) => {
            let Some(node) = from.node else {
                return Some(Landed {
                    node: None,
                    element: false,
                });
            };
            if node.value().is_null() {
                return Some(Landed {
                    node: None,
                    element: false,
                });
            }
            let found = node.value().as_object()?.find_cursor(name).ok()?;
            Some(Landed {
                node: found,
                element: false,
            })
        }
        Expr::Index { idx, .. } => {
            let Some(node) = from.node else {
                return Some(Landed {
                    node: None,
                    element: false,
                });
            };
            let elements = node.value().as_array()?;
            let len = i64::try_from(elements.len()).ok()?;
            let at = if *idx < 0 { len + *idx } else { *idx };
            let found = usize::try_from(at)
                .ok()
                .filter(|i| i64::try_from(*i).is_ok_and(|i| i < len))
                .and_then(|i| elements.get_cursor(i));
            Some(Landed {
                node: found,
                element: true,
            })
        }
        // #7999/#4136: a literal bracket key is a field; a spelled integer key is the field of
        // its text on a mapping, the index of its value on a sequence.
        Expr::IndexExpr { .. } => {
            if let Some((target, text)) = expr.literal_bracket_key() {
                let at = land(target, from)?;
                return land(&Expr::Field(text.to_string()), at);
            }
            let (target, idx, text) = expr.spelled_int_bracket()?;
            let at = land(target, from)?;
            let is_mapping = at
                .node
                .as_ref()
                .is_some_and(|node| node.value().as_object().is_some());
            let step = if is_mapping {
                Expr::Field(text.to_string())
            } else {
                Expr::index(idx)
            };
            land(&step, at)
        }
        _ => None,
    }
}

/// The value and presentation of one landed read: an absent position is `null` with none, as yq
/// reads it.
fn landed_pair<C: DocumentCursor>(at: &Landed<C>) -> Option<ResultWithComments> {
    let Some(node) = &at.node else {
        return Some((OwnedValue::Null, CommentTree::empty()));
    };
    node_pair_as(node, at.element).ok()
}

/// A document node taken into a constructed sequence (#5429): its value and the presentation it
/// carries there, as [`landed_pair`] reads a node a construction names. `element` is whether the
/// node is an element of a sequence, whose standalone comments are its own, where a mapping
/// member's are its key's.
pub(super) fn node_pair<C: DocumentCursor>(node: &C) -> Result<ResultWithComments, EvalError> {
    let element = node
        .document_parent()
        .is_some_and(|parent| parent.value().as_array().is_some());
    node_pair_as(node, element)
}

fn node_pair_as<C: DocumentCursor>(
    node: &C,
    element: bool,
) -> Result<ResultWithComments, EvalError> {
    node_pair_with(
        node,
        element,
        to_owned_with_comments::<_, YqSemantics>,
        false,
    )
}

/// [`node_pair`] with one word for each subtree that says nothing
/// ([`to_owned_with_comments_pruned`], #6880), for a caller that only prints the tree (ADR-0030
/// P2, #5429): a node's plain subtrees cost no tree nodes. When `keep_root_header` is true and
/// `node` is a document's own root content, its header comment is kept for top-level output
/// (`{"x": .} | .x`, `[.] | .[0]`, #7099).
pub(super) fn node_pair_pruned<C: DocumentCursor>(
    node: &C,
    keep_root_header: bool,
) -> Result<ResultWithComments, EvalError> {
    let element = node
        .document_parent()
        .is_some_and(|parent| parent.value().as_array().is_some());
    // A `- # comment` above a block collection is put on its first member, which a collapsed
    // (silent) tree has no node for: that element is walked whole.
    let convert = if element && node.dash_wrapper_comment().is_some() {
        to_owned_with_comments::<_, YqSemantics>
    } else {
        to_owned_with_comments_pruned::<_, YqSemantics>
    };
    node_pair_with(node, element, convert, keep_root_header)
}

/// Fast path for [`node_pair_pruned`] when the caller already holds `item` and only wants its
/// presentation tree (`Part of #8992`). Falls back for scalars, dash comments, or declined nodes.
pub(super) fn node_tree_matching<C: DocumentCursor>(
    node: &C,
    item: &OwnedValue,
    keep_root_header: bool,
) -> Option<CommentTree> {
    if !matches!(item, OwnedValue::Object(_) | OwnedValue::Array(_)) {
        return None;
    }
    let element = node
        .document_parent()
        .is_some_and(|parent| parent.value().as_array().is_some());
    if element && node.dash_wrapper_comment().is_some() {
        return None;
    }
    let mut tree = comment_tree_matching(node, item)?;
    if !(element || keep_root_header && node.is_document_content()) {
        drop_head_comment(&mut tree);
    }
    Some(tree)
}

fn node_pair_with<C: DocumentCursor>(
    node: &C,
    element: bool,
    convert: fn(&C::Value, Option<&C>) -> Result<ResultWithComments, EvalError>,
    keep_root_header: bool,
) -> Result<ResultWithComments, EvalError> {
    let (value, mut tree) = convert(&node.value(), Some(node))?;
    // A mapping member's standalone comments live on its key, which a construction does not carry:
    // `d:` / `  x: 2` / `# f` read as `[.d]` leaves `# f` (the key's foot) behind, while a comment
    // inside the container (`  # f`) is a foot of one of its own keys and rides in the tree (#865).
    // A document root returned as the top-level result keeps its header comment (#7099), and
    // behind a byte-order mark yq sets no header aside, so a scalar root's leading comment stays
    // with the copy in a constructed collection (`[.]` over `# lead` / `5` is `# lead` / `- 5`,
    // `{"x": .}` is `x: 5` / `# lead`, #7089).
    if element {
        if node.document_has_standalone_comments() {
            // A sequence element keeps the standalone comments around it, which the walk of a lone
            // scalar clears (#5429, #8484).
            let head = node.head_comment_raw();
            let foot = node.foot_comment_raw();
            if !head.is_empty() || !foot.is_empty() {
                let kept_head = if head.is_empty() {
                    tree.meta().head_comment().to_vec()
                } else {
                    head
                };
                let kept_foot = if foot.is_empty() {
                    tree.meta().foot_comment().to_vec()
                } else {
                    foot
                };
                *tree.meta_mut() = tree.meta().with_head_foot(kept_head, kept_foot);
            }
        }
        // #4231, #8484: a sequence item's `- # comment` above a nested value rides on the dash
        // wrapper, which a walk of the element cursor alone does not attach. On an alias item
        // (`- # d2\n  *one`), the comment sits above the item rather than inside the target.
        if let Some(comment) = node.dash_wrapper_comment() {
            tree = if node.is_alias() {
                attach_dash_comment(tree, &OwnedValue::Null, comment)
            } else {
                attach_dash_comment(tree, &value, comment)
            };
        }
    } else {
        let keep_head = (keep_root_header && node.is_document_content())
            || (!tree.meta().head_comment().is_empty()
                && is_scalar(&value)
                && node.is_first_document_content()
                && node.follows_byte_order_mark());
        if !keep_head {
            drop_head_comment(&mut tree);
        }
    }
    Ok((value, tree))
}

/// A `keys` result (#5469) built from the mapping's key nodes: each key's value, typed as its node
/// is (#10064), and one leaf per key with the key node's own presentation, so `&k key`, `!!str t`,
/// a quoted `"1"` and an alias key `*a` print as yq prints them. A plain `<<` takes the `!!merge`
/// tag yq gives a merge key. `None` if a key node fails to convert (the plain route decides those).
pub(super) fn keys_pair<F: DocumentFields>(
    fields: &F,
    collapse: bool,
) -> Option<ResultWithComments> {
    let (values, trees) = key_list(fields, collapse)?;
    Some((
        OwnedValue::Array(values.into_iter().collect()),
        CommentTree::array(NodeMeta::empty(), trees),
    ))
}

/// The error yq's JSON encoder raises on a `keys` result that lists a number it cannot parse
/// (`12345678901234567890: a`), as its text is already lost in the listed value (#7141, #10064).
#[cold]
pub(super) fn keys_json_int_error<F: DocumentFields>(
    fields: &F,
    collapse: bool,
) -> Option<EvalError> {
    fn of_key<C: DocumentCursor>(key: &C) -> Option<String> {
        yq_cursor_json_int_error_msg_at_depth::<C::Value>(key, 2)
    }
    DistinctKeyCursors::new(fields, collapse)
        .find_map(|(_, key)| of_key(&key))
        .map(EvalError::decode_failure)
}

/// `keys` of a document node: a mapping's key nodes ([`keys_pair`]), or a sequence's indices,
/// which carry no presentation. An unexploded alias node has no keys in yq (#7111).
pub(super) fn node_keys_pair<C: DocumentCursor>(node: &C) -> Option<ResultWithComments> {
    if node.is_alias() {
        return None;
    }
    let value = node.value();
    if let Some(fields) = value.as_object_listed() {
        empty_fields_tail_gap_ok(&fields, Some(node)).ok()?;
        return keys_pair(&fields, COLLAPSE);
    }
    let elements = value.as_array()?;
    empty_elements_tail_gap_ok(&elements, Some(node)).ok()?;
    let len = elements.len_checked().ok()?;
    Some((
        OwnedValue::Array((0..len).map(|i| OwnedValue::Int(i as i64)).collect()),
        CommentTree::array(NodeMeta::empty(), vec![CommentTree::empty(); len]),
    ))
}

/// One `keys` write resolved from the live document cursor (#5469): the target path where the
/// write lands (`[]` for the root `. |= keys` / `. = ...`), the value written there, the
/// presentation tree built from the mapping's key nodes (or a construction over them), and
/// whether the RHS explicitly asked for flow style (`keys | . style = "flow"`).
pub(super) struct KeysWriteOverlay {
    pub target: Vec<super::MetaPathStep>,
    pub value: OwnedValue,
    pub tree: CommentTree,
    pub explicit_flow: bool,
}

fn has_complex_key(value: &OwnedValue) -> bool {
    matches!(
        value,
        OwnedValue::Array(items)
            if items
                .iter()
                .any(|item| matches!(item, OwnedValue::Array(_) | OwnedValue::Object(_)))
    )
}

/// Static target path for a `keys` write (`[]` for root `.`, `[Key("c")]` for `.c`,
/// `[Key("arr"), Index(0)]` for `.arr[0]`), or `None` for any dynamic/negative/non-static path.
fn static_target_steps(expr: &Expr) -> Option<Vec<super::MetaPathStep>> {
    fn push(expr: &Expr, out: &mut Vec<super::MetaPathStep>) -> bool {
        match expr {
            Expr::Identity => true,
            Expr::Paren(inner) => push(inner, out),
            Expr::Field(name) => {
                out.push(super::MetaPathStep::Key(name.clone()));
                true
            }
            Expr::Index { idx, .. } if *idx >= 0 => {
                let Ok(index) = usize::try_from(*idx) else {
                    return false;
                };
                out.push(super::MetaPathStep::Index(index));
                true
            }
            Expr::IndexExpr { target, .. } => {
                if let Some((_, name)) = expr.literal_bracket_key() {
                    if !matches!(**target, Expr::Identity) && !push(target, out) {
                        return false;
                    }
                    out.push(super::MetaPathStep::Key(name.to_string()));
                    true
                } else {
                    false
                }
            }
            Expr::Pipe(parts) => parts.iter().all(|part| push(part, out)),
            _ => false,
        }
    }
    let mut out = Vec::new();
    push(expr, &mut out).then_some(out)
}

fn paths_overlap(a: &[super::MetaPathStep], b: &[super::MetaPathStep]) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

pub(super) fn land_meta_path<C: DocumentCursor>(
    root: &C,
    steps: &[super::MetaPathStep],
) -> Option<C> {
    let mut at = *root;
    if at.is_alias() {
        return None;
    }
    for step in steps {
        at = match step {
            super::MetaPathStep::Key(name) => at.value().as_object()?.find_cursor(name).ok()??,
            super::MetaPathStep::Index(idx) => at.value().as_array()?.get_cursor(*idx)?,
        };
        if at.is_alias() {
            return None;
        }
    }
    Some(at)
}

/// Whether an `Expr::Assign` target can be written on `root`: `Some(true)` if the target already
/// exists (with no alias on any intermediate step), `Some(false)` if it will be vivified purely
/// as mapping keys, or `None` if it steps through a scalar, an out-of-bounds index, or an
/// intermediate alias.
fn target_write_status<C: DocumentCursor>(
    root: &C,
    target: &[super::MetaPathStep],
) -> Option<bool> {
    let mut at = *root;
    if at.is_alias() {
        return None;
    }
    for (i, step) in target.iter().enumerate() {
        let is_last = i + 1 == target.len();
        match step {
            super::MetaPathStep::Key(name) => {
                let fields = at.value().as_object()?;
                match fields.find_cursor(name).ok()? {
                    Some(child) => {
                        if !is_last && child.is_alias() {
                            return None;
                        }
                        at = child;
                    }
                    None => {
                        return target[i + 1..]
                            .iter()
                            .all(|s| matches!(s, super::MetaPathStep::Key(_)))
                            .then_some(false);
                    }
                }
            }
            super::MetaPathStep::Index(idx) => {
                let elements = at.value().as_array()?;
                let child = elements.get_cursor(*idx)?;
                if !is_last && child.is_alias() {
                    return None;
                }
                at = child;
            }
        }
    }
    Some(true)
}

/// Collect every document path read by a `navigation_construction` `expr` rooted at `base`, plus
/// the subset of paths on which `keys` runs, so [`resolve_keys_writes`] can verify disjointness
/// from prior writes/vivifications and decline complex keys.
fn collect_construction_reads(
    expr: &Expr,
    base: &[super::MetaPathStep],
    reads: &mut Vec<Vec<super::MetaPathStep>>,
    keys_sources: &mut Vec<Vec<super::MetaPathStep>>,
) -> bool {
    let extend_path = |rel: &[super::MetaPathStep]| {
        let mut full = Vec::with_capacity(base.len() + rel.len());
        full.extend_from_slice(base);
        full.extend_from_slice(rel);
        full
    };
    match expr {
        Expr::Paren(inner) => collect_construction_reads(inner, base, reads, keys_sources),
        _ if is_closed_literal(expr) => true,
        Expr::Builtin(Builtin::KeysUnsorted) => {
            let full = base.to_vec();
            reads.push(full.clone());
            keys_sources.push(full);
            true
        }
        Expr::Slice { .. } => {
            reads.push(base.to_vec());
            true
        }
        Expr::Arithmetic { left, right, .. } => {
            collect_construction_reads(left, base, reads, keys_sources)
                && collect_construction_reads(right, base, reads, keys_sources)
        }
        Expr::Array(inner) => array_operands(inner)
            .into_iter()
            .all(|op| collect_construction_reads(op, base, reads, keys_sources)),
        Expr::Object(entries) => entries
            .iter()
            .all(|e| collect_construction_reads(&e.value, base, reads, keys_sources)),
        Expr::Pipe(parts) => {
            if let Some((path, _)) = keys_pipe_parts(expr) {
                let mut rel = Vec::new();
                for stage in path {
                    let Some(steps) = static_target_steps(stage) else {
                        return false;
                    };
                    rel.extend(steps);
                }
                let full = extend_path(&rel);
                reads.push(full.clone());
                keys_sources.push(full);
                true
            } else if let Some((Expr::Builtin(Builtin::Length), path)) = parts.split_last() {
                let mut rel = Vec::new();
                for stage in path {
                    let Some(steps) = static_target_steps(stage) else {
                        return false;
                    };
                    rel.extend(steps);
                }
                reads.push(extend_path(&rel));
                true
            } else if static_path(expr) {
                let Some(rel) = static_target_steps(expr) else {
                    return false;
                };
                reads.push(extend_path(&rel));
                true
            } else if let Some((prefix, _)) = split_staged_navigation_construction(expr) {
                collect_construction_reads(&prefix, base, reads, keys_sources)
            } else if let Some((last, path)) = parts.split_last() {
                let mut rel = Vec::new();
                for stage in path {
                    let Some(steps) = static_target_steps(stage) else {
                        return false;
                    };
                    rel.extend(steps);
                }
                let nested_base = extend_path(&rel);
                collect_construction_reads(last, &nested_base, reads, keys_sources)
            } else {
                false
            }
        }
        _ if static_path(expr) => {
            let Some(rel) = static_target_steps(expr) else {
                return false;
            };
            reads.push(extend_path(&rel));
            true
        }
        _ => false,
    }
}

/// Evaluate a `keys`-bearing write RHS against the live document cursor `root` (starting at
/// `base_steps` — the target path for `|=`, or `[]` for `=`), returning `(value, tree,
/// explicit_flow)` when safe to substitute.
fn keys_rhs_pair<C: DocumentCursor>(
    rhs: &Expr,
    root: &C,
    base_steps: &[super::MetaPathStep],
    target_steps: &[super::MetaPathStep],
    target_exists: bool,
    prior_modified: &[Vec<super::MetaPathStep>],
) -> Option<(OwnedValue, CommentTree, bool)> {
    if let Some((path, flow)) = keys_pipe_parts(rhs) {
        let mut source_steps = base_steps.to_vec();
        for stage in path {
            source_steps.extend(static_target_steps(stage)?);
        }
        if prior_modified
            .iter()
            .any(|p| paths_overlap(p, &source_steps))
        {
            return None;
        }
        if !target_exists && target_steps.starts_with(&source_steps) {
            return None;
        }
        let source = land_meta_path(root, &source_steps)?;
        let (value, mut tree) = node_keys_pair(&source)?;
        if has_complex_key(&value) {
            return None;
        }
        if flow {
            tree.meta_mut().style = "flow";
        }
        return Some((value, tree, flow));
    }
    if navigation_construction(rhs)
        && succinctly::jq::walk::contains_builtin(rhs, |b| {
            matches!(b, Builtin::Keys | Builtin::KeysUnsorted)
        })
    {
        let mut reads = Vec::new();
        let mut keys_sources = Vec::new();
        if !collect_construction_reads(rhs, base_steps, &mut reads, &mut keys_sources)
            || keys_sources.is_empty()
        {
            return None;
        }
        if reads
            .iter()
            .any(|r| prior_modified.iter().any(|p| paths_overlap(p, r)))
        {
            return None;
        }
        if !target_exists && reads.iter().any(|r| target_steps.starts_with(r)) {
            return None;
        }
        for ks in &keys_sources {
            let source = land_meta_path(root, ks)?;
            let (kv, _) = node_keys_pair(&source)?;
            if has_complex_key(&kv) {
                return None;
            }
        }
        let base_cursor = land_meta_path(root, base_steps)?;
        let (value, tree) = trace_navigation_construction(rhs, &base_cursor)?;
        return Some((value, tree, false));
    }
    None
}

/// Whether `expr` contains any assignment, deletion, or in-place reordering builtin.
fn expr_mutates(expr: &Expr) -> bool {
    succinctly::jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Assign { .. }
                | Expr::Update { .. }
                | Expr::CompoundAssign { .. }
                | Expr::AlternativeAssign { .. }
                | Expr::MetaAssign { .. }
                | Expr::Builtin(
                    Builtin::Del(_)
                        | Builtin::SetPath(..)
                        | Builtin::DelPaths(_)
                        | Builtin::SortKeys(_)
                )
        )
    })
}

/// Collect static target paths (allowing both key and index steps) from a single path or a
/// comma-grouped path expression.
fn collect_comma_target_paths(expr: &Expr, out: &mut Vec<Vec<super::MetaPathStep>>) -> bool {
    match expr {
        Expr::Paren(inner) => collect_comma_target_paths(inner, out),
        Expr::Comma(parts) => parts.iter().all(|p| collect_comma_target_paths(p, out)),
        _ => {
            let Some(steps) = static_target_steps(expr) else {
                return false;
            };
            out.push(steps);
            true
        }
    }
}

/// Static pure-key paths modified by a pipe stage ahead of a `keys` write, or `None` if the stage
/// may shift array indices, mutate aliased containers, or touch unknown paths.
fn prior_stage_modifications(
    stage: &Expr,
    has_aliases: bool,
) -> Option<Vec<Vec<super::MetaPathStep>>> {
    fn collect_comma_key_paths(expr: &Expr, out: &mut Vec<Vec<super::MetaPathStep>>) -> bool {
        let before = out.len();
        if !collect_comma_target_paths(expr, out) {
            return false;
        }
        out[before..].iter().all(|steps| {
            !steps.is_empty()
                && steps
                    .iter()
                    .all(|s| matches!(s, super::MetaPathStep::Key(_)))
        })
    }
    match stage {
        Expr::Paren(inner) => prior_stage_modifications(inner, has_aliases),
        Expr::Identity | Expr::Builtin(Builtin::Debug | Builtin::DebugMsg(_)) => Some(Vec::new()),
        Expr::Builtin(Builtin::Select(cond)) => (!expr_mutates(cond)).then(Vec::new),
        Expr::Builtin(Builtin::Del(arg)) => {
            let mut paths = Vec::new();
            if !collect_comma_key_paths(arg, &mut paths) {
                return None;
            }
            if has_aliases && paths.iter().any(|p| p.len() != 1) {
                return None;
            }
            Some(paths)
        }
        Expr::Assign { path, .. }
        | Expr::Update { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::AlternativeAssign { path, .. } => {
            if has_aliases {
                return None;
            }
            let mut paths = Vec::new();
            collect_comma_key_paths(path, &mut paths).then_some(paths)
        }
        _ => None,
    }
}

/// Drop any earlier `KeysWriteOverlay` whose target is overwritten, deleted, or potentially
/// mutated by a later non-`keys` stage in the same pipe (#5469). Non-`KeyName` metadata writes
/// (e.g. `.c style = "flow"`) and pure pass-through stages leave overlays intact.
fn invalidate_overlays_for_stage(
    stage: &Expr,
    has_aliases: bool,
    overlays: &mut Vec<KeysWriteOverlay>,
) {
    if overlays.is_empty() {
        return;
    }
    match stage {
        Expr::Paren(inner) => invalidate_overlays_for_stage(inner, has_aliases, overlays),
        Expr::Identity | Expr::Builtin(Builtin::Debug | Builtin::DebugMsg(_)) => {}
        Expr::Builtin(Builtin::Select(cond)) if !expr_mutates(cond) => {}
        Expr::MetaAssign { slot, .. } if *slot != MetaSlot::KeyName => {}
        Expr::Builtin(Builtin::Del(path))
        | Expr::Assign { path, .. }
        | Expr::Update { path, .. }
        | Expr::CompoundAssign { path, .. }
        | Expr::AlternativeAssign { path, .. } => {
            let mut paths = Vec::new();
            if collect_comma_target_paths(path, &mut paths)
                && (!has_aliases || paths.iter().all(|p| p.len() == 1))
            {
                overlays.retain(|ov| !paths.iter().any(|p| paths_overlap(&ov.target, p)));
            } else {
                overlays.clear();
            }
        }
        _ => overlays.clear(),
    }
}

/// Whether `expr` may yield zero outputs (so an enclosing `. |= (expr)` would keep the original
/// document untouched, making any inner `KeysWriteOverlay` unsafe to apply by value match, #5469).
fn may_yield_empty(expr: &Expr) -> bool {
    succinctly::jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Builtin(Builtin::Select(_) | Builtin::Empty)
                | Expr::If { .. }
                | Expr::Try { .. }
                | Expr::Optional(_)
                | Expr::Iterate
                | Expr::RecursiveDescent
                | Expr::RecursiveDescentWithKeys
                | Expr::FuncCall { .. }
                | Expr::DefCall { .. }
        )
    })
}

/// Resolve a single write stage (`Expr::Update` or `Expr::Assign`) whose RHS computes `keys` of
/// an untouched document node (#5469), returning the rewritten stage and its overlay(s).
fn resolve_single_keys_write<C: DocumentCursor>(
    stage: &Expr,
    root: &C,
    has_aliases: bool,
    prior_modified: &[Vec<super::MetaPathStep>],
) -> Option<(Expr, Vec<KeysWriteOverlay>)> {
    match stage {
        Expr::Paren(inner) => resolve_single_keys_write(inner, root, has_aliases, prior_modified),
        Expr::Update { path, filter } => {
            let bare_path = super::strip_parens(path);
            if matches!(bare_path, Expr::Identity) {
                if let Some((value, tree, explicit_flow)) =
                    keys_rhs_pair(filter, root, &[], &[], true, prior_modified)
                {
                    let rewritten = Expr::Update {
                        path: path.clone(),
                        filter: Box::new(Expr::tracked_value(value.clone())),
                    };
                    return Some((
                        rewritten,
                        vec![KeysWriteOverlay {
                            target: Vec::new(),
                            value,
                            tree,
                            explicit_flow,
                        }],
                    ));
                }
                if prior_modified.is_empty() && !may_yield_empty(filter) {
                    let (rewritten, overlays) = resolve_keys_writes(filter, root, has_aliases)?;
                    return Some((
                        Expr::Update {
                            path: path.clone(),
                            filter: Box::new(rewritten),
                        },
                        overlays,
                    ));
                }
                return None;
            }
            if let Expr::Comma(branches) = bare_path {
                if branches.is_empty() {
                    return None;
                }
                let mut branch_steps = Vec::with_capacity(branches.len());
                for branch in branches {
                    let steps = static_target_steps(branch)?;
                    if steps.is_empty()
                        || prior_modified.iter().any(|p| paths_overlap(p, &steps))
                        || branch_steps
                            .iter()
                            .any(|prev: &Vec<super::MetaPathStep>| paths_overlap(prev, &steps))
                        || land_meta_path(root, &steps).is_none()
                    {
                        return None;
                    }
                    branch_steps.push(steps);
                }
                let mut rewritten_stages = Vec::with_capacity(branches.len());
                let mut overlays = Vec::with_capacity(branches.len());
                for (branch, steps) in branches.iter().zip(branch_steps) {
                    let (value, tree, explicit_flow) =
                        keys_rhs_pair(filter, root, &steps, &steps, true, prior_modified)?;
                    rewritten_stages.push(Expr::Update {
                        path: Box::new(branch.clone()),
                        filter: Box::new(Expr::tracked_value(value.clone())),
                    });
                    overlays.push(KeysWriteOverlay {
                        target: steps,
                        value,
                        tree,
                        explicit_flow,
                    });
                }
                return Some((Expr::Pipe(rewritten_stages.into()), overlays));
            }
            let target_steps = static_target_steps(path)?;
            if prior_modified
                .iter()
                .any(|p| paths_overlap(p, &target_steps))
                || land_meta_path(root, &target_steps).is_none()
            {
                return None;
            }
            let (value, tree, explicit_flow) = keys_rhs_pair(
                filter,
                root,
                &target_steps,
                &target_steps,
                true,
                prior_modified,
            )?;
            let rewritten = Expr::Update {
                path: path.clone(),
                filter: Box::new(Expr::tracked_value(value.clone())),
            };
            Some((
                rewritten,
                vec![KeysWriteOverlay {
                    target: target_steps,
                    value,
                    tree,
                    explicit_flow,
                }],
            ))
        }
        Expr::Assign { path, value: rhs } => {
            let target_steps = static_target_steps(path)?;
            let raw_exists = target_write_status(root, &target_steps)?;
            let target_exists = raw_exists
                && !prior_modified
                    .iter()
                    .any(|p| paths_overlap(p, &target_steps));
            let (value, tree, explicit_flow) =
                keys_rhs_pair(rhs, root, &[], &target_steps, target_exists, prior_modified)?;
            let rewritten = Expr::Assign {
                path: path.clone(),
                value: Box::new(Expr::tracked_value(value.clone())),
            };
            Some((
                rewritten,
                vec![KeysWriteOverlay {
                    target: target_steps,
                    value,
                    tree,
                    explicit_flow,
                }],
            ))
        }
        _ => None,
    }
}

/// Resolve `keys` writes (`.c |= keys`, `. |= keys`, `.c = (.c | keys)`, `.d = (.c | keys)`,
/// `del(.b) | .c |= keys`, etc.) directly against the live YAML cursor `root` (#5469), so that:
/// 1. `<<` merge keys and non-string YAML keys stay intact instead of being expanded or
///    stringified by the owned-value write bridge, and
/// 2. each key keeps its node presentation (anchor `&k`, alias `*a`, tag `!!str`/`!foo`,
///    quoting, `!!merge` on plain `<<`) when written back into the document tree.
pub(super) fn resolve_keys_writes<C: DocumentCursor>(
    expr: &Expr,
    root: &C,
    has_aliases: bool,
) -> Option<(Expr, Vec<KeysWriteOverlay>)> {
    if !succinctly::jq::walk::contains_builtin(expr, |b| {
        matches!(b, Builtin::Keys | Builtin::KeysUnsorted)
    }) {
        return None;
    }
    match expr {
        Expr::Paren(inner) => resolve_keys_writes(inner, root, has_aliases),
        Expr::Pipe(stages) => {
            let mut prior_modified: Vec<Vec<super::MetaPathStep>> = Vec::new();
            let mut out_stages: Vec<Expr> = Vec::with_capacity(stages.len());
            let mut overlays: Vec<KeysWriteOverlay> = Vec::new();
            let mut any_rewritten = false;
            let mut track_prior = true;
            for stage in stages {
                if track_prior {
                    if let Some((rewritten, stage_overlays)) =
                        resolve_single_keys_write(stage, root, has_aliases, &prior_modified)
                    {
                        for ov in &stage_overlays {
                            overlays.retain(|earlier| !paths_overlap(&earlier.target, &ov.target));
                            prior_modified.push(ov.target.clone());
                        }
                        if has_aliases {
                            // After a write on an aliased document, do not resolve further
                            // `keys` stages against the pristine cursor.
                            track_prior = false;
                        }
                        out_stages.push(rewritten);
                        overlays.extend(stage_overlays);
                        any_rewritten = true;
                        continue;
                    }
                    match prior_stage_modifications(stage, has_aliases) {
                        Some(paths) => prior_modified.extend(paths),
                        None => track_prior = false,
                    }
                }
                invalidate_overlays_for_stage(stage, has_aliases, &mut overlays);
                out_stages.push(stage.clone());
            }
            any_rewritten.then(|| (Expr::Pipe(out_stages.into()), overlays))
        }
        _ => resolve_single_keys_write(expr, root, has_aliases, &[]),
    }
}

fn key_list<F: DocumentFields>(
    fields: &F,
    collapse: bool,
) -> Option<(Vec<OwnedValue>, Vec<CommentTree>)> {
    let mut values = Vec::new();
    let mut trees = Vec::new();
    let mut cursors = DistinctKeyCursors::new(fields, collapse);
    for (key, cursor) in cursors.by_ref() {
        let (key_value, tree) = node_pair_as(&cursor, true).ok()?;
        let text = key.as_str();
        let merge = tree.meta().tag().is_none()
            && !cursor.canonicalize_numbers()
            && cursor.style().is_empty()
            && cursor.alias().is_none()
            && text.as_deref() == Some("<<");
        let mut meta = tree.meta().clone();
        if merge {
            meta = meta.with_tag(Some("!!merge".to_string()));
        }
        // yq drops the non-specific `!` (`! z` is `- z`).
        if meta.tag() == Some("!") {
            meta = meta.with_tag(None);
        }
        // A plain key that decodes to a line break (`? !!str a` / `` / `  b`) cannot be written
        // as it was spelled, so the writer quotes it instead.
        if text
            .as_deref()
            .is_some_and(|t| t.contains(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}']))
        {
            meta = meta.with_spelling(None);
        }
        // The key's node value: a key that is not a string (`1:`, `true:`) lists as its scalar,
        // as yq lists it. The caller checks the result against the evaluated one.
        values.push(key_value);
        trees.push(CommentTree::leaf(meta));
    }
    if cursors.is_malformed() || !cursors.trailing_gap_ok(b'}') {
        return None;
    }
    Some((values, trees))
}

/// The sequence a `LazySeq` stands for, each element with the presentation of the node it still
/// is (#5429); a value an earlier stage computed has none.
pub(super) fn sequence_of_nodes<C: DocumentCursor>(
    items: Vec<LazyElem<impl DocumentValue<Cursor = C>>>,
) -> Result<ResultWithComments, EvalError> {
    sequence_of_nodes_with(items, |_| None)
}

/// [`sequence_of_nodes`], with `owned_tree` giving the tree of an element the evaluator built
/// (ADR-0030 P2, #5429: the presentation its handles resolve to), `None` for the empty tree.
pub(super) fn sequence_of_nodes_with<C: DocumentCursor>(
    items: Vec<LazyElem<impl DocumentValue<Cursor = C>>>,
    owned_tree: impl Fn(&OwnedValue) -> Option<CommentTree>,
) -> Result<ResultWithComments, EvalError> {
    let mut values = Vec::with_capacity(items.len());
    let mut trees = Vec::with_capacity(items.len());
    for item in items {
        let (value, tree) = match item {
            LazyElem::Cursor(node) => node_pair(&node)?,
            LazyElem::Owned(value) => {
                let tree = owned_tree(&value).unwrap_or_else(CommentTree::empty);
                (value, tree)
            }
        };
        values.push(value);
        trees.push(tree);
    }
    Ok((
        OwnedValue::array_from(values),
        CommentTree::array(NodeMeta::empty(), trees),
    ))
}

/// Replay a construction for which [`navigation_construction`] holds, from the nodes it reads
/// (#865): the value and the presentation of each entry, as [`trace`] builds them from a tree of
/// the whole document, at the cost of the nodes the construction names.
pub(super) fn trace_navigation_construction<C: DocumentCursor>(
    expr: &Expr,
    root: &C,
) -> Option<ResultWithComments> {
    trace_navigation_construction_at_depth(expr, root, 0)
}

fn trace_navigation_construction_at_depth<C: DocumentCursor>(
    expr: &Expr,
    root: &C,
    depth: usize,
) -> Option<ResultWithComments> {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return None;
    }
    if let Some((prefix, tail)) = split_staged_navigation_construction(expr) {
        let mut pair = trace_navigation_construction_at_depth(&prefix, root, depth + 1)?;
        for stage in tail {
            pair = trace_at_depth(stage, &pair, &[], depth + 1)?;
        }
        return Some(pair);
    }
    match expr {
        Expr::Paren(inner) => trace_navigation_construction_at_depth(inner, root, depth + 1),
        Expr::Pipe(parts) => {
            if static_or_slice_path(expr, false) == Some(true) {
                return land_sliced_pair(expr, root).map(|(pair, _)| pair);
            }
            let (last, path) = parts.split_last()?;
            let at = land(
                &Expr::Pipe(path.to_vec().into()),
                Landed {
                    node: Some(*root),
                    element: false,
                },
            )?;
            // An absent node is for the plain route to answer.
            // `.c | keys + [.b]`: an entry of any kind, read from the node.
            entry_pair(last, &at.node?, depth + 1)
        }
        Expr::Arithmetic { .. } => entry_pair(expr, root, depth),
        _ => construct(expr, root, depth),
    }
}

/// One entry of a navigation construction, with the presentation it brings.
fn entry_pair<C: DocumentCursor>(e: &Expr, root: &C, depth: usize) -> Option<ResultWithComments> {
    entry_pair_opt(e, root, depth).map(|(pair, _)| pair)
}

/// `l OP r` over two operands that are both there, with the presentation yq computes it with.
fn arithmetic_pair(
    op: &ArithOp,
    l: &ResultWithComments,
    r: &ResultWithComments,
    depth: usize,
) -> Option<ResultWithComments> {
    let sum = Expr::arithmetic(
        *op,
        Expr::tracked_value(l.0.clone()),
        Expr::tracked_value(r.0.clone()),
    );
    let result = evaluated(&sum, &OwnedValue::Null)?;
    let null_left = op.yq_null_left_copies_right() && l.0.is_null();
    let mut tree = if null_left {
        // `null + x` and `null - x` are `x`, node and all; `null * x` is the left node.
        r.1.clone()
    } else if is_scalar(&l.0) && is_scalar(&r.0) {
        CommentTree::leaf(arithmetic_scalar_meta(op, l, r))
    } else if matches!(op, ArithOp::Add | ArithOp::Mul(_)) {
        merge_tree(
            l,
            r,
            &result,
            matches!(op, ArithOp::Mul(_)),
            merge_flags(op),
            depth + 1,
        )?
    } else if *op == ArithOp::Sub {
        subtracted_tree(l, r, &result).unwrap_or_else(CommentTree::empty)
    } else if matches!(result, OwnedValue::Array(_) | OwnedValue::Object(_)) {
        CommentTree::empty()
    } else {
        // A number computed from a node keeps the node's comment and style.
        CommentTree::leaf(l.1.meta().clone())
    };
    if !null_left && is_scalar(&l.0) && is_scalar(&result) {
        let tag = arithmetic_tag(op, l.1.meta(), r.1.meta(), &l.0, &result);
        *tree.meta_mut() = tree.meta().with_tag(tag);
    }
    Some((result, tree))
}

/// [`entry_pair`], also reporting whether the entry read an absent mapping key (an empty operand
/// under yq's read-only arithmetic context, so `+` returns the other operand untouched:
/// `[.m + .z]` is `- {x: 1}`, #7070).
fn entry_pair_opt<C: DocumentCursor>(
    e: &Expr,
    root: &C,
    depth: usize,
) -> Option<(ResultWithComments, bool)> {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return None;
    }
    let start = || Landed {
        node: Some(*root),
        element: false,
    };
    match e {
        Expr::Paren(inner) => entry_pair_opt(inner, root, depth + 1),
        Expr::Arithmetic {
            op, left, right, ..
        } if plain_op(op) => {
            let (l, l_absent) = entry_pair_opt(left, root, depth + 1)?;
            let (r, r_absent) = entry_pair_opt(right, root, depth + 1)?;
            match (l_absent, r_absent) {
                (false, false) => {}
                (true, true) if *op == ArithOp::Add => {
                    return Some(((OwnedValue::Null, CommentTree::empty()), true));
                }
                (false, true) if *op == ArithOp::Add => return Some((l, false)),
                (true, false) if *op == ArithOp::Add => return Some((r, false)),
                _ => return None,
            }
            Some((arithmetic_pair(op, &l, &r, depth)?, false))
        }
        Expr::Pipe(parts) => {
            if matches!(parts.last(), Some(Expr::Builtin(Builtin::Length))) {
                let path = Expr::Pipe(parts[..parts.len() - 1].to_vec().into());
                let at = land(&path, start())?;
                let length = match &at.node {
                    None => 0,
                    Some(node) => node_length(node)?,
                };
                Some(((OwnedValue::Int(length), CommentTree::empty()), false))
            } else if let Some((path, flow)) = keys_pipe_parts(e) {
                // `[.c | keys]`, `{x: (.c | keys)}`, `[keys | . style="flow"]`: each key is its
                // node, as a bare `.c | keys` prints it (#5469, #4913). An absent node and a
                // scalar are the plain route's.
                let node = if path.is_empty() {
                    *root
                } else {
                    let path = Expr::Pipe(path.into_iter().cloned().collect());
                    land(&path, start())?.node?
                };
                let (value, mut tree) = node_keys_pair(&node)?;
                if flow {
                    tree.meta_mut().style = "flow";
                }
                Some(((value, tree), false))
            } else if let Some((path, tail)) = entries_pipe_parts(e) {
                // `{x: (.c | to_entries)}`, `[to_entries | reverse]` (#9240).
                let node = if path.is_empty() {
                    *root
                } else {
                    let path = Expr::Pipe(path.into_iter().cloned().collect());
                    land(&path, start())?.node?
                };
                Some((node_entries_pair(&node, &tail, depth)?, false))
            } else if static_path(e) {
                let at = land(e, start())?;
                let absent = at.node.is_none() && !at.element;
                Some((landed_pair(&at)?, absent))
            } else if static_or_slice_path(e, false).is_some() {
                land_sliced_pair(e, root)
            } else if navigation_construction(e) {
                Some((
                    trace_navigation_construction_at_depth(e, root, depth + 1)?,
                    false,
                ))
            } else if let [first, rest @ ..] = &parts[..] {
                // Scalar arithmetic carried on by `. OP literal` stages (`.k + .f | . + 1`, #9037).
                let mut acc = match unwrap_paren_expr(first) {
                    arith @ Expr::Arithmetic { .. } => entry_pair_opt(arith, root, depth + 1)?.0,
                    _ => return None,
                };
                for stage in rest {
                    let Expr::Arithmetic {
                        op, left, right, ..
                    } = unwrap_paren_expr(stage)
                    else {
                        return None;
                    };
                    if !matches!(**left, Expr::Identity) {
                        return None;
                    }
                    let right = closed_literal_pair(right)?;
                    acc = match scalar_arithmetic_pair(op, &acc, &right) {
                        Some(pair) => pair,
                        // A value computed from no node (`null + 1`) prints bare.
                        None => {
                            let (l, r) = (Expr::tracked_value(acc.0), Expr::tracked_value(right.0));
                            let value = evaluated(&Expr::arithmetic(*op, l, r), &OwnedValue::Null)?;
                            (value, CommentTree::empty())
                        }
                    };
                }
                Some((acc, false))
            } else {
                None
            }
        }
        Expr::Builtin(Builtin::KeysUnsorted) => Some((node_keys_pair(root)?, false)),
        Expr::Builtin(Builtin::ToEntries) => Some((node_entries_pair(root, &[], depth)?, false)),
        _ if is_closed_literal(e) => Some((closed_literal_pair(e)?, false)),
        _ if static_path(e) => {
            let mut from = start();
            // `.a[] | . + 1`: the node itself, whose standalone comments are its own when it is an
            // element of a sequence.
            from.element = matches!(e, Expr::Identity)
                && root
                    .document_parent()
                    .is_some_and(|parent| parent.value().as_array().is_some());
            let at = land(e, from)?;
            let absent = at.node.is_none() && !at.element;
            Some((landed_pair(&at)?, absent))
        }
        _ => Some((construct(e, root, depth + 1)?, false)),
    }
}

/// `length` of a node, counted from the node without building it; `None` for a kind this does not
/// count (the plain route decides those).
fn node_length<C: DocumentCursor>(node: &C) -> Option<i64> {
    let value = node.value();
    if let Some(elements) = value.as_array() {
        return i64::try_from(elements.len()).ok();
    }
    // The entries the mapping spells, a merge key's included, as yq's `length` counts them.
    if let Some(fields) = value.as_object_listed() {
        return i64::try_from(fields.len()).ok();
    }
    let text = value.as_str()?;
    i64::try_from(text.chars().count()).ok()
}

fn construct<C: DocumentCursor>(expr: &Expr, root: &C, depth: usize) -> Option<ResultWithComments> {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return None;
    }
    let entry = |e: &Expr| entry_pair(e, root, depth + 1);
    match expr {
        Expr::Object(entries) => {
            let mut values = IndexMap::new();
            let mut notes = KeyNotes::new();
            let mut trees = IndexMap::new();
            let mut keys = IndexMap::new();
            for (position, e) in entries.iter().enumerate() {
                let ObjectKey::Literal(key) = &e.key else {
                    return None;
                };
                if values.contains_key(key.as_str()) {
                    continue; // Merged into the first entry of its key, below.
                }
                let repeated = entries[position + 1..]
                    .iter()
                    .any(|o| matches!(&o.key, ObjectKey::Literal(k) if k == key));
                let (v, mut t) = if repeated {
                    repeated_key_pair(&entries[position..], &e.key, root)?
                } else {
                    entry(&e.value)?
                };
                as_mapping_entry(position, &v, &mut t);
                values.insert(key.clone(), v);
                trees.insert(key.clone(), t);
                notes.push(key, string_key_note(key));
                mark_string_key(&mut keys, key);
            }
            let mut values: ObjectMap = values.into();
            values.set_key_notes(notes);
            Some((
                OwnedValue::Object(values),
                CommentTree::object(NodeMeta::empty(), trees, keys),
            ))
        }
        Expr::Slice { start, end, .. } => {
            // One walk of the sequence: `get_cursor` per kept element walks it again each time.
            let cursors = root.value().as_array()?.collect_cursors();
            let range = succinctly::jq::literal_slice_range(*start, *end, cursors.len());
            let mut values = Vec::with_capacity(range.len());
            let mut trees = Vec::with_capacity(range.len());
            for node in &cursors[range] {
                let (v, t) = node_pair_as(node, true).ok()?;
                values.push(v);
                trees.push(t);
            }
            Some((
                OwnedValue::Array(values.into_iter().collect()),
                CommentTree::array(NodeMeta::empty(), trees),
            ))
        }
        Expr::Array(inner) => {
            let mut values = Vec::new();
            let mut trees = Vec::new();
            for operand in array_operands(inner) {
                if let Some(branches) = comma_arith_branches(operand) {
                    for branch in &branches {
                        let (v, t) = entry(branch)?;
                        values.push(v);
                        trees.push(t);
                    }
                } else if iterated_arithmetic(operand, &|_| true) {
                    for (v, t) in iterated_pairs(operand, root, depth + 1)? {
                        values.push(v);
                        trees.push(t);
                    }
                } else {
                    let (v, t) = entry(operand)?;
                    values.push(v);
                    trees.push(t);
                }
            }
            Some((
                OwnedValue::Array(values.into_iter().collect()),
                CommentTree::array(NodeMeta::empty(), trees),
            ))
        }
        _ => None,
    }
}

/// The one entry of a constructed mapping that writes `key` more than once (#9171), as yq v4.53.3
/// assigns each later node onto the first: the value and anchor are the last one's, the line
/// comment the last non-empty one, and a quoted style or explicit `!!str` tag stays across strings
/// until a non-string or custom-tagged value. `None` unless every value is a plain read of a scalar
/// (or absent `null`) with no alias, block style, head/foot comment, or earlier custom tag.
#[cold]
#[inline(never)]
fn repeated_key_pair<C: DocumentCursor>(
    entries: &[ObjectEntry],
    key: &ObjectKey,
    root: &C,
) -> Option<ResultWithComments> {
    let mut value = OwnedValue::Null;
    let mut meta = NodeMeta::empty();
    let mut has_prev = false;
    for entry in entries.iter().filter(|e| e.key == *key) {
        if !static_path(&entry.value) {
            return None;
        }
        let at = land(
            &entry.value,
            Landed {
                node: Some(*root),
                element: false,
            },
        )?;
        let (next, tree) = landed_pair(&at)?;
        let next_meta = tree.meta();
        if !is_scalar(&next)
            || !matches!(next_meta.style, "" | "double" | "single")
            || tree.alias_name().is_some()
            || !next_meta.head_comment().is_empty()
            || !next_meta.foot_comment().is_empty()
            || !next_meta.value_head().is_empty()
            || !next_meta.value_foot().is_empty()
        {
            return None;
        }
        if has_prev && meta.tag().is_some_and(is_custom_tag) {
            return None;
        }
        if let OwnedValue::String(text) = &next {
            let text: &str = text.as_ref();
            // `<<` and a plain untagged `2020-01-01` are not `!!str` to go-yaml.
            if text == "<<"
                || text.chars().any(char::is_control)
                || (next_meta.style.is_empty()
                    && next_meta.tag().is_none()
                    && go_yaml_resolved_tag(text) != "!!str")
            {
                return None;
            }
        }
        let has_mark = !meta.style.is_empty() || meta.tag().is_some();
        let next_custom = next_meta.tag().is_some_and(is_custom_tag);
        let next_is_str = matches!(
            &next,
            OwnedValue::String(text) if !next_custom || go_yaml_resolved_tag(text) == "!!str"
        );
        let same_str =
            has_prev && has_mark && matches!(&value, OwnedValue::String(_)) && next_is_str;
        let style = if same_str {
            meta.style
        } else {
            next_meta.style
        };
        let tag = if next_custom {
            next_meta.tag()
        } else if has_prev && has_mark && core_tag_of(&value) == core_tag_of(&next) {
            meta.tag()
        } else {
            next_meta.tag()
        }
        .map(str::to_string);
        let comment = next_meta.comment.clone().or_else(|| meta.comment.take());
        meta = next_meta.with_tag(tag);
        meta.style = style;
        meta.comment = comment;
        value = next;
        has_prev = true;
    }
    Some((value, CommentTree::leaf(meta)))
}

fn computed_key_value_ok(expr: &Expr) -> bool {
    match unwrap_paren_expr(expr) {
        Expr::Arithmetic {
            op, left, right, ..
        } => plain_op(op) && computed_key_value_ok(left) && computed_key_value_ok(right),
        other => static_path(other) || is_closed_literal(other),
    }
}

/// Whether `expr` builds a mapping of static reads with a key read from the document,
/// `{(.s): .n}` (#9171).
pub(super) fn computed_key_construction(expr: &Expr) -> bool {
    let Expr::Object(entries) = unwrap_paren_expr(expr) else {
        return false;
    };
    entries.iter().any(|e| matches!(e.key, ObjectKey::Expr(_)))
        && entries.iter().all(|e| {
            computed_key_value_ok(&e.value)
                && match &e.key {
                    ObjectKey::Literal(_) => true,
                    ObjectKey::Expr(key) => static_path(key),
                    ObjectKey::Bare => false,
                }
        })
}

/// Replay a mapping for which [`computed_key_construction`] holds (#9171). A key read from a node
/// keeps that node's quoting, tag, and anchor, and places its line comment on a block collection's
/// key line or an uncommented scalar value; values keep their presentation. `None` for a
/// non-string, alias, block-scalar, or head/foot-commented key, or a repeated or merge key.
#[cold]
#[inline(never)]
pub(super) fn trace_computed_key_construction<C: DocumentCursor>(
    expr: &Expr,
    root: &C,
) -> Option<ResultWithComments> {
    let Expr::Object(entries) = unwrap_paren_expr(expr) else {
        return None; // patchcov: coverage tolerate-line reason="unreachable: computed_key_construction admits only an object (#9171)"
    };
    let land_at = |p: &Expr| {
        land(
            p,
            Landed {
                node: Some(*root),
                element: false,
            },
        )
    };
    let mut values = IndexMap::new();
    let mut notes = KeyNotes::new();
    let mut trees = IndexMap::new();
    let mut keys = IndexMap::new();
    for (position, entry) in entries.iter().enumerate() {
        let (value, mut tree) = entry_pair(&entry.value, root, 1)?;
        as_mapping_entry(position, &value, &mut tree);
        let (key, key_meta) = match &entry.key {
            ObjectKey::Literal(key) => (key.clone(), KeyMeta::new(None, false, KEY_STYLE_STRING)),
            ObjectKey::Expr(path) => {
                let at_key = land_at(path)?;
                at_key.node?;
                let (key, key_tree) = landed_pair(&at_key)?;
                computed_key_entry(&key, &key_tree)?
            }
            ObjectKey::Bare => return None, // patchcov: coverage tolerate-line reason="unreachable: computed_key_construction rejects a bare entry (#9171)"
        };
        if key == "<<" || values.contains_key(key.as_str()) {
            return None;
        }
        notes.push(&key, computed_key_note_of(&key, key_meta.as_ref()));
        if let Some(meta) = key_meta {
            keys.insert(key.clone(), meta);
        }
        values.insert(key.clone(), value);
        trees.insert(key, tree);
    }
    let mut values: ObjectMap = values.into();
    values.set_key_notes(notes);
    Some((
        OwnedValue::Object(values),
        CommentTree::object(NodeMeta::empty(), trees, keys),
    ))
}

/// The tree of a node's copy, `value`, made the value of entry `position` of a constructed
/// mapping, as yq prints it there. The copied node's own head and foot comments become the entry's
/// `value_head` and `value_foot` (not the synthetic key's), so YAML, props and KYAML emit them in
/// go-yaml's order (#5429, #7089), and a flow mapping that is not the first entry is printed as a
/// block ([`unflow_mappings`]). Shared by the traced route and the handles of a built mapping
/// (ADR-0030 P2, #5429), so the two print a mapping entry alike.
pub(super) fn as_mapping_entry(position: usize, value: &OwnedValue, tree: &mut CommentTree) {
    let meta = tree.meta();
    if !meta.head_comment().is_empty() || !meta.foot_comment().is_empty() {
        let mut next = meta.with_head_foot(Vec::new(), Vec::new());
        if !meta.head_comment().is_empty() {
            next = next.with_value_head(meta.head_comment().to_vec());
        }
        if !meta.foot_comment().is_empty() {
            next = next.with_value_foot(meta.foot_comment().to_vec());
        }
        *tree.meta_mut() = next;
    }
    if position > 0 {
        unflow_mappings(value, tree);
    }
}

/// Whether every `omit` in `expr` runs on the document itself: the whole filter, or the first stage
/// of its pipe (#6906). The replay hands `omit` the tree of its input, and for a node below the root
/// that tree carries the document's trailing comment, which yq does not print there
/// (`.b | omit(["x"])` over a document with a foot comment); the plain route is right for those.
/// A write below the root in front answers the document still (`.a = 2 | omit(["a"])`, #10127).
fn omit_is_rooted(expr: &Expr) -> bool {
    let holds_omit = |e: &Expr| {
        succinctly::jq::walk::any_subexpr(e, &mut |e| matches!(e, Expr::Builtin(Builtin::Omit(_))))
    };
    match expr {
        Expr::Builtin(Builtin::Omit(_)) => true,
        Expr::Paren(inner) => omit_is_rooted(inner),
        Expr::Pipe(parts) => {
            let mut stages = parts
                .iter()
                .skip_while(|&stage| writes_below_root(stage) && !holds_omit(stage));
            stages.next().is_none_or(omit_is_rooted) && !stages.any(holds_omit)
        }
        other => !holds_omit(other),
    }
}

/// `group_by(f)` over an array's value and tree (#9480): groups by input index via
/// [`succinctly::jq::yq_group_by_indices`] so duplicate values never misattribute a member's
/// comments, style, anchor or tag.
fn group_by_pair(f: &Expr, input: &ResultWithComments) -> Option<ResultWithComments> {
    let (OwnedValue::Array(items), tree) = input else {
        return None;
    };
    let groups = succinctly::jq::yq_group_by_indices(f, items)?;
    let mut out_values = Vec::with_capacity(groups.len());
    let mut out_trees = Vec::with_capacity(groups.len());
    for group in groups {
        let mut g_vals = Vec::with_capacity(group.len());
        let mut g_trees = Vec::with_capacity(group.len());
        for idx in group {
            g_vals.push(items.get(idx)?.clone());
            g_trees.push(tree.at_index(idx).clone());
        }
        out_values.push(OwnedValue::Array(g_vals.into()));
        out_trees.push(CommentTree::array(NodeMeta::empty(), g_trees));
    }
    Some((
        OwnedValue::Array(out_values.into()),
        CommentTree::array(NodeMeta::empty(), out_trees),
    ))
}

fn is_group_by(expr: &Expr) -> bool {
    matches!(unwrap_paren_expr(expr), Expr::Builtin(Builtin::GroupBy(_)))
}

fn is_pick(expr: &Expr) -> bool {
    matches!(unwrap_paren_expr(expr), Expr::Builtin(Builtin::Pick(_)))
}

fn is_with_entries(expr: &Expr) -> bool {
    matches!(
        unwrap_paren_expr(expr),
        Expr::Builtin(Builtin::WithEntries(_))
    )
}

/// Target container metadata for `|= group_by`/`pick`/sequence `with_entries`/`map` (#9171, #7018).
fn updated_container_meta(
    old_meta: &NodeMeta,
    filter: &Expr,
    old_val: &OwnedValue,
    val: &OwnedValue,
) -> NodeMeta {
    let empty = matches!(val, OwnedValue::Object(m) if m.is_empty());
    let mapped_nonempty = matches!(old_val, OwnedValue::Array(a) if !a.is_empty())
        || matches!(old_val, OwnedValue::Object(m) if !m.is_empty());
    if is_with_entries(filter) && !empty && old_meta.style == "flow" {
        let mut meta = old_meta.with_style("");
        meta.comment = None;
        meta
    } else if is_map(filter) && mapped_nonempty {
        if matches!(old_meta.anchor, Some(AnchorMark::Aliases(_))) {
            NodeMeta::empty().with_head_foot(
                old_meta.head_comment().to_vec(),
                old_meta.foot_comment().to_vec(),
            )
        } else if old_meta.tag().is_some_and(|t| !is_custom_tag(t)) {
            old_meta.clone().with_tag(Some("!!seq".to_string()))
        } else {
            old_meta.clone()
        }
    } else {
        old_meta.clone()
    }
}

fn is_map(expr: &Expr) -> bool {
    matches!(unwrap_paren_expr(expr), Expr::Builtin(Builtin::Map(_)))
}

fn is_container_update(expr: &Expr) -> bool {
    is_group_by(expr) || is_pick(expr) || is_with_entries(expr) || is_map(expr)
}

fn is_write_stage(expr: &Expr) -> bool {
    matches!(
        unwrap_paren_expr(expr),
        Expr::Assign { .. }
            | Expr::Update { .. }
            | Expr::CompoundAssign { .. }
            | Expr::MetaAssign { .. }
    )
}

/// Whether `stage` is a write to a static path below the root.
fn writes_below_root(stage: &Expr) -> bool {
    match unwrap_paren_expr(stage) {
        Expr::Assign { path, .. }
        | Expr::Update { path, .. }
        | Expr::CompoundAssign { path, .. } => static_path(path) && steps_below_root(path),
        _ => false,
    }
}

/// Whether `path` is a `sort_keys` target replayed here: `.` or `..` (#9171).
fn sort_keys_path_ok(path: &Expr) -> bool {
    matches!(
        unwrap_paren_expr(path),
        Expr::Identity | Expr::RecursiveDescent
    )
}

/// Whether `path` is a non-root static `del` target or comma of them (#9171).
fn static_del_path(path: &Expr) -> bool {
    fn comma_key(expr: &Expr) -> bool {
        match unwrap_paren_expr(expr) {
            Expr::Comma(parts) => !parts.is_empty() && parts.iter().all(comma_key),
            other => super::static_comma_key_step(other).is_some(),
        }
    }
    match unwrap_paren_expr(path) {
        Expr::Comma(parts) => !parts.is_empty() && parts.iter().all(static_del_path),
        Expr::Identity => false,
        Expr::IndexExpr { target, key } => static_path(target) && comma_key(key),
        other => static_path(other),
    }
}

/// If `expr` iterates a static path (`.[]`, `.a[]`, `.a.b[]`), return the iterated target (#9171).
fn iterated_static_target(expr: &Expr) -> Option<Expr> {
    let mut stages = Vec::new();
    flatten_pipe(expr, &mut stages);
    if !matches!(stages.pop(), Some(Expr::Iterate)) {
        return None;
    }
    if !stages.iter().copied().all(static_path) {
        return None;
    }
    Some(match stages.as_slice() {
        [] => Expr::Identity,
        [single] => (*single).clone(),
        _ => Expr::pipe(stages.into_iter().cloned().collect()),
    })
}

/// Whether `key` is a literal, closed-literal, or static-path computed mapping key (#9171).
fn object_entry_key_supported(key: &ObjectKey) -> bool {
    match key {
        ObjectKey::Literal(_) => true,
        ObjectKey::Expr(k) => is_closed_literal(k) || static_path(k),
        ObjectKey::Bare => false,
    }
}

/// Whether `expr` constructs any mapping with a non-literal computed key read from input (#9171).
fn has_computed_key(expr: &Expr) -> bool {
    match unwrap_paren_expr(expr) {
        Expr::Object(entries) => entries.iter().any(|entry| {
            matches!(&entry.key, ObjectKey::Expr(k) if !is_closed_literal(k))
                || has_computed_key(&entry.value)
        }),
        Expr::Array(body) => array_operands(body).into_iter().any(has_computed_key),
        _ => false,
    }
}

/// Whether `expr` constructs a mapping or sequence from supported keys and replayable values,
/// without hijacking `{...} | to_entries` from `source_presentation` (#9171, #9299).
fn built_collection_head(expr: &Expr) -> bool {
    let inner = unwrap_paren_expr(expr);
    if is_closed_literal(inner) {
        return false;
    }
    match inner {
        Expr::Object(entries) => entries.iter().all(|entry| {
            object_entry_key_supported(&entry.key)
                && (supported(&entry.value) || built_collection_head(&entry.value))
        }),
        Expr::Array(body) => array_operands(body).into_iter().all(|operand| {
            supported(operand)
                || built_collection_head(operand)
                || iterated_static_target(operand).is_some()
        }),
        _ => false,
    }
}

/// A static path or comma of static paths (`(.a, .b)`) (#9171).
fn is_comma_static_path(expr: &Expr) -> bool {
    match unwrap_paren_expr(expr) {
        Expr::Comma(branches) => !branches.is_empty() && branches.iter().all(is_comma_static_path),
        other => static_path(other),
    }
}

/// A static path, `.[]` iteration over a static path, or comma of them — the multi-target shapes
/// `collect_write_targets` resolves for closed-literal writes (#9171).
fn multi_write_path(expr: &Expr) -> bool {
    fn each_path(expr: &Expr) -> bool {
        match unwrap_paren_expr(expr) {
            Expr::Iterate => true,
            Expr::Pipe(parts) => !parts.is_empty() && parts.iter().all(each_path),
            other => static_path(other),
        }
    }
    match unwrap_paren_expr(expr) {
        Expr::Comma(branches) => !branches.is_empty() && branches.iter().all(multi_write_path),
        other => each_path(other),
    }
}

/// Whether `expr` is a write or key reorder stage following a built collection (#9171).
fn is_collection_write_stage(expr: &Expr) -> bool {
    match unwrap_paren_expr(expr) {
        Expr::Builtin(Builtin::SortKeys(Some(path))) => sort_keys_path_ok(path),
        Expr::Builtin(Builtin::Del(path)) => static_del_path(path),
        Expr::Assign { path, value } => {
            (static_path(path) && (supported(value) || built_collection_head(value)))
                || (multi_write_path(path) && is_closed_literal(value))
        }
        Expr::Update { path, filter } => {
            static_path(path)
                && (supported(filter) || super::is_self_deleting_update_filter(filter))
        }
        Expr::CompoundAssign { path, op, value } => {
            if matches!(unwrap_paren_expr(path), Expr::Identity) {
                compound_as_arithmetic(op).is_some_and(|op| plain_op(&op))
                    && (supported(value) || built_collection_head(value))
            } else {
                (static_path(path) && (supported(value) || built_collection_head(value)))
                    || (matches!(op, AssignOp::Add)
                        && is_comma_static_path(path)
                        && matches!(unwrap_paren_expr(value), Expr::Literal(Literal::String(_))))
            }
        }
        _ => false,
    }
}

fn built_collection_write_pipe(parts: &[Expr]) -> bool {
    if parts.len() < 2 {
        return false;
    }
    let has_arith = |e: &Expr| {
        succinctly::jq::walk::any_subexpr(e, &mut |x| matches!(x, Expr::Arithmetic { .. }))
    };
    let tail_stage = |e: &Expr| match unwrap_paren_expr(e) {
        Expr::Arithmetic {
            op, left, right, ..
        } => {
            plain_op(op)
                && (supported(left) || built_collection_head(left))
                && (supported(right) || built_collection_head(right))
        }
        Expr::Slice { .. } => true,
        other => {
            is_collection_write_stage(other) || built_collection_head(other) || supported(other)
        }
    };
    if built_collection_head(&parts[0]) {
        return parts[1..].iter().all(is_collection_write_stage)
            || ((has_computed_key(&parts[0]) || parts[1..].iter().any(has_arith))
                && parts[1..].iter().all(tail_stage));
    }
    let (mut in_slice, mut seen_slice, mut split) = (false, false, 0);
    while let Some(next) = parts
        .get(split)
        .and_then(|p| static_or_slice_path(p, in_slice))
    {
        in_slice = next;
        seen_slice |= next;
        split += 1;
    }
    if !seen_slice || split >= parts.len() {
        return false;
    }
    let tail = &parts[split..];
    tail.iter().enumerate().all(|(j, stage)| {
        tail_stage(stage) || (entry_selection(stage) && after_entry_list(parts, split + j))
    }) && tail.iter().any(|s| {
        has_arith(s)
            || matches!(
                unwrap_paren_expr(s),
                Expr::Builtin(Builtin::ToEntries | Builtin::WithEntries(_))
            )
    })
}

/// Whether an `Expr::Update` filter edits inside a container (`with(.a; del(.[0]))`,
/// `with(.a; .x = 9 | .y = 8)`, `with(.a; sort_keys(.))`) rather than replacing the target itself
/// (#9171).
fn is_nested_update_filter(expr: &Expr) -> bool {
    if super::is_self_deleting_update_filter(expr) {
        return false;
    }
    match unwrap_paren_expr(expr) {
        Expr::Builtin(Builtin::Del(_) | Builtin::SortKeys(_)) => true,
        Expr::Assign { path, .. }
        | Expr::Update { path, .. }
        | Expr::CompoundAssign { path, .. } => !matches!(unwrap_paren_expr(path), Expr::Identity),
        Expr::Pipe(parts) => {
            parts.iter().any(is_nested_update_filter)
                && parts.iter().all(|part| {
                    matches!(unwrap_paren_expr(part), Expr::Identity)
                        || is_nested_update_filter(part)
                })
        }
        _ => false,
    }
}

fn has_reshape(expr: &Expr) -> bool {
    match expr {
        // Read-only `group_by` carries per-element handles via `source_presentation` (#9480);
        // only writes combined with `group_by` need whole-tree replay here.
        // Bare `del`/`sort_keys` already reconcile directly without replay (#9171).
        Expr::Builtin(Builtin::GroupBy(_) | Builtin::Del(_) | Builtin::SortKeys(_)) => false,
        Expr::Builtin(_)
        | Expr::Arithmetic { .. }
        | Expr::MetaAssign {
            slot: MetaSlot::KeyName,
            ..
        } => true,
        Expr::Pipe(parts) => {
            parts.iter().any(has_reshape)
                || built_collection_write_pipe(parts)
                || (parts.iter().any(is_group_by) && parts.iter().any(is_write_stage))
        }
        Expr::Paren(inner) => has_reshape(inner),
        // #5439: `. *= load("f")` writes the merge back, and `.a = load("f")` the loaded node.
        Expr::CompoundAssign { op, path, value } => {
            is_load(value)
                || matches!(op, AssignOp::Mul(f) if f.clobber_tags && matches!(unwrap_paren_expr(path), Expr::Identity))
        }
        Expr::Assign { value, .. } => is_load(value),
        // #8009: `.a |= env(X)` writes the decoded node, whatever `.a` was.
        // #9480: `.a |= group_by(f)` keeps each member's presentation without value matching.
        // #5003: `.a |= pick(keys)` keeps each kept member's presentation (including reordered indices).
        Expr::Update { filter, .. } => is_env(filter) || is_container_update(filter),
        Expr::Array(_) => key_array_nav_parts(expr).is_some(),
        _ => false,
    }
}

/// Skip ordinary navigation and writes, whose existing paths already carry
/// metadata. A supported full expression must contain an actual reshape.
pub(super) fn needed(expr: &Expr) -> bool {
    supported(expr)
        && types_read_off_the_document(expr)
        && omit_is_rooted(expr)
        && env_replayable(expr)
        && (has_reshape(expr) || writes_loaded_nodes(expr))
}

/// Like [`needed`] for JSON output when a document may hold `<<` keys (#8740): `-o=json`
/// prints no YAML comments, so unrooted `omit` (`.n | omit(["c"])`, #8262) can replay safely
/// to keep alias marks on quoted `"<<"` entries.
pub(super) fn needed_for_merge_tree(expr: &Expr) -> bool {
    supported(expr) && !selects_by_type(expr) && env_replayable(expr) && has_reshape(expr)
}

/// Whether `expr` ends in `from_yaml` (e.g. `"\"z\"" | from_yaml`) (#9297).
fn is_from_yaml(expr: &Expr) -> bool {
    match unwrap_paren_expr(expr) {
        Expr::Builtin(Builtin::FromYaml) => true,
        Expr::Pipe(parts) => parts.last().is_some_and(is_from_yaml),
        _ => false,
    }
}

/// Whether `expr` is a `load(..)`, `env(NAME)` or `from_yaml` (in parentheses or not): a node
/// decoded from text, with the presentation it was written with.
fn is_load(expr: &Expr) -> bool {
    match expr {
        Expr::Builtin(Builtin::Load(..) | Builtin::EnvObject(_)) => true,
        Expr::Paren(inner) => is_load(inner),
        other => is_from_yaml(other),
    }
}

/// The file and the steps of a static read into a loaded document (`load("f.yaml").a[0]`, #10138).
/// `None` for the whole document and for a file name that is no literal.
fn loaded_navigation(expr: &Expr) -> Option<(&str, Vec<&Expr>)> {
    let mut stages = Vec::new();
    flatten_pipe(expr, &mut stages);
    let (&file, steps) = stages.split_first()?;
    let name = literal_load_document_name(file)?;
    let steps: Vec<&Expr> = steps
        .iter()
        .copied()
        .filter(|step| !matches!(step, Expr::Identity))
        .collect();
    (!steps.is_empty() && steps.iter().all(|step| static_path(step))).then_some((name, steps))
}

/// Whether `expr` reads a `load` of a literal name, whole or a static path into it: nothing of its
/// input, so `|=` writes what `=` writes (#10246).
fn reads_literal_load(expr: &Expr) -> bool {
    literal_load_document_name(expr).is_some() || loaded_navigation(expr).is_some()
}

/// Whether `expr` is a `PATH = load("f.yaml").a` ([`loaded_navigation`]), a `PATH |=` of either
/// [literal load](reads_literal_load), or a pipe of nothing else. Beside another stage such a write
/// alone does not ask for the replay: the plain route carries more of what the other stage copies
/// (`.z = .w | .x = load("f.yaml").a`). A `|=` that is not followed takes the plain route.
fn writes_loaded_nodes(expr: &Expr) -> bool {
    match expr {
        Expr::Assign { value, .. } => loaded_navigation(value).is_some(),
        Expr::Update { filter, .. } => reads_literal_load(filter),
        Expr::Pipe(parts) => !parts.is_empty() && parts.iter().all(writes_loaded_nodes),
        _ => false,
    }
}

/// [`writes_loaded_nodes`] for a program that may write whole documents too (`PATH = load("f.yaml")`,
/// #10153). Nothing reads the written node afterwards: the comments around its key are the entry's,
/// which a later `.x` or `map(.)` would take for the node's.
fn writes_loaded_documents(expr: &Expr) -> bool {
    match expr {
        Expr::Assign { value, .. } | Expr::Update { filter: value, .. } => {
            reads_literal_load(value)
        }
        Expr::Pipe(parts) => !parts.is_empty() && parts.iter().all(writes_loaded_documents),
        _ => false,
    }
}

/// Replay a program that [`writes_loaded_documents`]. `None` where any of its writes is not followed.
#[cold]
#[inline(never)]
fn trace_loaded_writes(expr: &Expr, input: &ResultWithComments) -> Option<ResultWithComments> {
    match expr {
        Expr::Pipe(parts) => parts
            .iter()
            .try_fold(input.clone(), |at, part| trace_loaded_writes(part, &at)),
        _ => trace_navigated_write(expr, input, 0),
    }
}

/// Whether comment lines stand above or below the node of `meta`.
fn has_comments_around(meta: &NodeMeta) -> bool {
    [
        meta.head_comment(),
        meta.foot_comment(),
        meta.value_head(),
        meta.value_foot(),
    ]
    .iter()
    .any(|lines| !lines.is_empty())
}

/// Whether `node`, which reads as `value`, is a block collection with a line comment.
fn is_commented_block(value: &OwnedValue, node: &CommentTree) -> bool {
    matches!(value, OwnedValue::Object(_) | OwnedValue::Array(_))
        && node.style() != "flow"
        && node.meta().comment.is_some()
}

/// The document a `load("f.yaml")` reads, or the node a [`loaded_navigation`] does, as it stands in
/// the file but for what is said of its key: the comments above and below the entry (yq keeps those
/// on the key node, which is not read). `None` for an absent node, for a document or a sequence item
/// with comments around it, which yq prints elsewhere, and for a block collection with a line comment.
fn navigated_node(read: &Expr, depth: usize) -> Option<ResultWithComments> {
    if let Some(name) = literal_load_document_name(read) {
        let (value, node) = super::load_document_pair(name)?;
        return (!has_comments_around(node.meta()) && !is_commented_block(&value, &node))
            .then_some((value, node));
    }
    let (name, steps) = loaded_navigation(read)?;
    let (&last, before) = steps.split_last()?;
    let mut at = super::load_document_pair(name)?;
    for step in before {
        at = trace_at_depth(step, &at, &[], depth + 1)?;
    }
    let (value, node) = if let Expr::Field(key) = last {
        let OwnedValue::Object(fields) = &at.0 else {
            return None;
        };
        let value = fields.get(key.as_str())?.clone();
        let mut node = at.1.field(key).clone();
        *node.meta_mut() = node.meta().with_head_foot(Vec::new(), Vec::new());
        (value, node)
    } else {
        let (value, node) = trace_at_depth(last, &at, &[], depth + 1)?;
        if value.is_null() || has_comments_around(node.meta()) {
            return None;
        }
        (value, node)
    };
    (!is_commented_block(&value, &node)).then_some((value, node))
}

/// Replay `PATH = load("f.yaml").a` (#10138) or `PATH = load("f.yaml")` (#10153), and the same
/// writes with `|=` (#10246): the node read keeps its presentation where it is written. `None` for any other write, and where [`navigated_written`]
/// does not follow yq. Nor is a document with a merge key followed, or a path below its root in one
/// with an alias: the write may reach a node that `PATH` does not name.
fn trace_navigated_write(
    expr: &Expr,
    input: &ResultWithComments,
    depth: usize,
) -> Option<ResultWithComments> {
    let (Expr::Assign { path, value: read } | Expr::Update { path, filter: read }) = expr else {
        return None;
    };
    if !reads_literal_load(read) {
        return None;
    }
    let names = field_chain(path)?;
    let (value, tree) = input;
    if super::holds_merge_record(tree) || (names.len() > 1 && super::holds_alias_mark(tree)) {
        return None;
    }
    let (loaded_value, loaded) = navigated_node(read, depth)?;
    let result = evaluated(expr, value)?;
    // The node written is the one the replay read: not a file that changed between the reads.
    let written = names.iter().try_fold(&result, |at, name| match at {
        OwnedValue::Object(fields) => fields.get(name.as_str()),
        _ => None,
    })?;
    if *written != loaded_value {
        return None;
    }
    let old = names
        .iter()
        .try_fold((value, tree), |(at, at_tree), name| match at {
            OwnedValue::Object(fields) => fields
                .get(name.as_str())
                .map(|child| (child, at_tree.field(name))),
            _ => None,
        });
    let loaded = navigated_written(old, &loaded_value, loaded)?;
    let base = if value.is_null() {
        // A null input has no mapping to write into: the write makes one.
        empty_object()
    } else {
        let targets = collect_write_targets(expr, Some(value))?;
        reconcile_presentation(value, tree, &result, &targets)
    };
    Some((result, with_node_at(&base, &names, loaded)?))
}

/// `node`, which reads as `new`, as `=` writes it over `old`. yq's write leaves the comments around
/// the old entry, and the old line comment where `node` has none (a block collection hands it on to a
/// later line, see `defer_held_line_comments`), and drops the anchor of `node`.
///
/// `None`, the plain route, for an alias and where yq keeps more of the old node than that: its
/// anchor, its tag, the comments inside it, or its style, which stays when the two nodes are of one
/// kind and type and the old one is not an empty collection. yq then also drops a core tag of `node`
/// (`!!map {a: 1}` over `{b: 1}` is `{a: 1}`), so that is the plain route's even for equal styles.
fn navigated_written(
    old: Option<(&OwnedValue, &CommentTree)>,
    new: &OwnedValue,
    mut node: CommentTree,
) -> Option<CommentTree> {
    /// The type of a scalar read from a file: a plain date is a `!!timestamp`.
    fn scalar_type(value: &OwnedValue, style: &str) -> &'static str {
        match value {
            OwnedValue::String(text) if style.is_empty() => go_yaml_resolved_tag(text),
            _ => core_tag_of(value),
        }
    }
    if node.alias_name().is_some() {
        return None;
    }
    node.meta_mut().anchor = None;
    let Some((old_value, old_tree)) = old else {
        return Some(node);
    };
    let own = old_tree.meta();
    if own.anchor.is_some()
        || own.tag().is_some()
        || !own.value_head().is_empty()
        || !own.value_foot().is_empty()
    {
        return None;
    }
    let style = node.style();
    let core_tagged = node.meta().tag().is_some_and(|tag| !is_custom_tag(tag));
    if !own.style.is_empty() && (own.style != style || core_tagged) {
        let keeps_own = match (old_value, new) {
            (OwnedValue::Object(fields), OwnedValue::Object(_)) => !fields.is_empty(),
            (OwnedValue::Array(items), OwnedValue::Array(_)) => !items.is_empty(),
            (OwnedValue::Object(_) | OwnedValue::Array(_), _)
            | (_, OwnedValue::Object(_) | OwnedValue::Array(_)) => false,
            _ => {
                node.meta().tag().is_some()
                    || scalar_type(old_value, own.style) == scalar_type(new, style)
            }
        };
        if keeps_own {
            return None;
        }
    }
    let mut meta = node.meta().with_head_foot_of(
        own.head_comment().to_vec(),
        own.foot_comment().to_vec(),
        own,
    );
    if meta.comment.is_none() {
        meta.comment.clone_from(&own.comment);
    }
    *node.meta_mut() = meta;
    Some(node)
}

/// Whether `expr` is an `env(NAME)` (in parentheses or not), which reads nothing of its input (#8009).
fn is_env(expr: &Expr) -> bool {
    match expr {
        Expr::Builtin(Builtin::EnvObject(_)) => true,
        Expr::Paren(inner) => is_env(inner),
        _ => false,
    }
}

/// Whether `expr` mentions an `env(NAME)` anywhere.
fn mentions_env(expr: &Expr) -> bool {
    succinctly::jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::EnvObject(_)))
}

/// Whether the replay may follow `expr` as far as its `env(NAME)` reads go (#8009): one with none, or one
/// whose every `env(NAME)` is [placed](env_placed) where yq keeps the node's presentation and that adds,
/// merges or loads nothing. yq's `+` and `*` build a new node, which prints in block style however the
/// decoded one was written (`env(X) | . + {"z": 1}` with `X='{}'` is `z: 1`), and a `load` beside an
/// `env(NAME)` is not followed.
fn env_replayable(expr: &Expr) -> bool {
    !mentions_env(expr)
        || (env_placed(expr)
            && !succinctly::jq::walk::any_subexpr(expr, &mut |e| {
                matches!(
                    e,
                    Expr::Arithmetic { .. }
                        | Expr::CompoundAssign { .. }
                        | Expr::Builtin(Builtin::Load(..))
                )
            }))
}

/// Whether every `env(NAME)` in `expr` stands where yq is known to print the node it decodes with
/// that node's presentation (#8009): the whole result, a stage of a pipe, or the right side of `=`
/// or `|=` on a path. Inside a construction, an operator or a function body the replay does not
/// follow it.
fn env_placed(expr: &Expr) -> bool {
    match expr {
        Expr::Builtin(Builtin::EnvObject(_)) => true,
        Expr::Paren(inner) => env_placed(inner),
        Expr::Pipe(parts) => parts.iter().all(env_placed),
        Expr::Assign { path, value }
        | Expr::Update {
            path,
            filter: value,
        } => !mentions_env(path) && env_placed(value),
        other => !mentions_env(other),
    }
}

/// The tree of the node `env(NAME)` decoded as `=` or `|=` writes it over `old`, the node at the
/// path before the write (#8009), or `None` where yq's write is not followed. yq copies the decoded
/// node's content, kind, tag, line comment and foot comment onto the node at the path (its
/// `UpdateAttributesFrom`), not its head comment (a decoded anchor is never replayed, see
/// `env_document_pair`), and the node keeps a style of its own:
/// so a path that held a styled node (`[1]`, `"x"`), a tag over a node of the same kind and a foot
/// comment are left to the plain route, as is a path whose node had comments, an anchor or a tag.
/// A plain date over an untagged string changes the node's type, so it is written plain (#10051).
fn env_written(
    old: Option<(&OwnedValue, &CommentTree)>,
    new: &OwnedValue,
    mut node: CommentTree,
) -> Option<CommentTree> {
    // A mapping, a sequence or a scalar: yq's node kinds.
    fn kind(value: &OwnedValue) -> u8 {
        match value {
            OwnedValue::Object(_) => 0,
            OwnedValue::Array(_) => 1,
            _ => 2,
        }
    }
    let meta = node.meta().clone();
    if !meta.foot_comment().is_empty() {
        return None;
    }
    if let Some((old_value, old_tree)) = old {
        // What the old node keeps of its own: its style, its comments where the decoded node has
        // none, and (as far as this follows) its anchor and tag.
        let own = old_tree.meta();
        let retyped = matches!(
            (old_value, new),
            (OwnedValue::String(_), OwnedValue::String(_))
        ) && untagged_scalar_type(new, meta.style) != "!!str";
        if (!own.style.is_empty() && !retyped)
            || own.comment.is_some()
            || own.anchor.is_some()
            || own.tag().is_some()
            || !own.head_comment().is_empty()
            || !own.foot_comment().is_empty()
            || (meta.tag().is_some() && kind(old_value) == kind(new))
        {
            return None;
        }
    }
    *node.meta_mut() = meta.with_head_foot_of(Vec::new(), Vec::new(), &meta);
    Some(node)
}

/// `node`, what `load` read, with the line comment of `old`, the node `=` writes it over, where
/// `node` has none of its own (yq keeps it: `x: 1 # k` becomes `x: {"a": 1} # k`, #9194). Only for a
/// node that ends on its line: yq moves the comment of a node written as a block elsewhere, which
/// this does not follow. `None`, the plain route, where `old` has an anchor or a tag, or is a block
/// scalar that a scalar is written over: yq keeps those and the replay would drop them.
fn keeping_line_comment(
    old: Option<(&OwnedValue, &CommentTree)>,
    new: &OwnedValue,
    mut node: CommentTree,
) -> Option<CommentTree> {
    let Some((_, old)) = old else {
        return Some(node);
    };
    let own = old.meta();
    // A loaded node with its own comment replays as it is.
    if node.meta().comment.is_some() {
        return Some(node);
    }
    let scalar = !matches!(new, OwnedValue::Object(_) | OwnedValue::Array(_));
    if own.anchor.is_some()
        || own.tag().is_some()
        || (scalar && matches!(own.style, "literal" | "folded"))
    {
        return None;
    }
    let on_one_line = match new {
        OwnedValue::Object(fields) => fields.is_empty() || node.meta().style == "flow",
        OwnedValue::Array(items) => items.is_empty() || node.meta().style == "flow",
        _ => !matches!(node.meta().style, "literal" | "folded"),
    };
    if on_one_line {
        node.meta_mut().comment.clone_from(&own.comment);
    }
    Some(node)
}

/// A mapping with nothing to say, which a write into a null or an absent step makes.
fn empty_object() -> CommentTree {
    CommentTree::Object(MetaBox::default(), Box::default(), KeyMap::default())
}

/// The names of a chain of plain fields (`.a.b`), or `None` for any other path.
fn field_chain(path: &Expr) -> Option<Vec<String>> {
    match path {
        Expr::Field(key) => Some(vec![key.clone()]),
        Expr::Pipe(parts) => parts
            .iter()
            .map(|part| match part {
                Expr::Field(key) => Some(key.clone()),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

/// Whether `expr` is a write to fields below the root, or a pipe of them (`.a = env(X) | .b = 1`):
/// the document's node stays the root, with the comments around it (#10295).
pub(super) fn writes_field_paths(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => writes_field_paths(inner),
        Expr::Pipe(stages) => stages.iter().all(writes_field_paths),
        Expr::Assign { path, .. } | Expr::Update { path, .. } => field_chain(path).is_some(),
        _ => false,
    }
}

/// Whether `expr` is a mapping the filter builds, or a `+` or `*` of them (#10295). yq's arithmetic
/// folds from the right, so the right side of `. * {..} * {..}` is the merge of the two mappings.
fn builds_mappings(expr: &Expr) -> bool {
    match unwrap_paren_expr(expr) {
        Expr::Object(_) => true,
        Expr::Arithmetic {
            op: ArithOp::Add | ArithOp::Mul(_),
            left,
            right,
            ..
        } => builds_mappings(left) && builds_mappings(right),
        _ => false,
    }
}

/// Whether `expr` merges mappings the filter builds into the document (`. * {"a": env(X)}`, with any
/// merge flags), with nothing but [writes below the root](writes_field_paths) after it (#10295).
pub(super) fn merges_into_document(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => merges_into_document(inner),
        Expr::Arithmetic {
            op: ArithOp::Mul(_),
            left,
            right,
            ..
        } => {
            builds_mappings(right)
                && (matches!(unwrap_paren_expr(left), Expr::Identity) || merges_into_document(left))
        }
        Expr::Pipe(stages) => stages.split_first().is_some_and(|(first, rest)| {
            merges_into_document(first) && rest.iter().all(writes_field_paths)
        }),
        _ => false,
    }
}

/// `tree` with the node at the field chain `names` replaced by `node` (the entry is added when the
/// mapping lacks it), the rest of the tree as it was.
fn with_node_at(tree: &CommentTree, names: &[String], node: CommentTree) -> Option<CommentTree> {
    let (first, rest) = names.split_first()?;
    let CommentTree::Object(meta, fields, keys) = tree else {
        return None;
    };
    let mut fields: IndexMap<String, CommentTree> = (**fields).clone();
    let child = if rest.is_empty() {
        node
    } else {
        // A step the mapping lacks is made by the write, as an empty mapping.
        let existing = fields.get(first).cloned().unwrap_or_else(empty_object);
        with_node_at(&existing, rest, node)?
    };
    fields.insert(first.clone(), child);
    Some(CommentTree::Object(
        meta.clone(),
        Box::new(fields),
        keys.clone(),
    ))
}

fn evaluated(expr: &Expr, value: &OwnedValue) -> Option<OwnedValue> {
    use succinctly::jq::{self, JqSemantics, QueryResult, YqSemantics};
    // Never report speculative failures: the authoritative evaluation owns
    // diagnostics. In particular, a bad merge must produce one error, not two.
    let doc = std::rc::Rc::new(value.reindexed_without_provenance::<JqSemantics>().ok()?);
    match jq::eval_reindexed_document::<YqSemantics>(expr, &doc) {
        QueryResult::Owned(v) => Some(v),
        QueryResult::One(v) => jq::eval_generic::to_owned::<YqSemantics, _>(&v).ok(),
        QueryResult::OneCursor(c) => jq::eval_generic::to_owned_cursor::<YqSemantics, _>(&c).ok(),
        _ => None,
    }
}

/// `tree` without the line comment of a flow collection (`d: [1, 2] # list`): once the flow style is
/// dropped the comment would print inside the block it becomes, not where it was written (#4380).
pub(super) fn without_flow_collection_comments(tree: CommentTree) -> CommentTree {
    fn quiet(meta: &NodeMeta, collection_is_flow: bool) -> NodeMeta {
        let mut meta = meta.clone();
        if collection_is_flow && meta.style == "flow" {
            meta.comment = None;
        }
        meta
    }
    match tree {
        CommentTree::Array(meta, items) => CommentTree::array(
            quiet(&meta, !items.is_empty()),
            items
                .into_iter()
                .map(without_flow_collection_comments)
                .collect(),
        ),
        CommentTree::Object(meta, fields, keys) => {
            let own = quiet(&meta, !fields.is_empty());
            let fields: IndexMap<String, CommentTree> = (*fields)
                .into_iter()
                .map(|(key, child)| (key, without_flow_collection_comments(child)))
                .collect();
            CommentTree::Object(own.into(), Box::new(fields), keys)
        }
        other => other,
    }
}

/// The comments above the first node of a document after the first file's belong to that node's head,
/// whether or not a blank line follows them (yq sets only the first file's aside as a header, #4380).
pub(super) fn header_to_first_key(value: &OwnedValue, tree: CommentTree) -> Option<CommentTree> {
    let (CommentTree::Object(meta, fields, keys), OwnedValue::Object(_)) = (&tree, value) else {
        // A header over a sequence or a scalar is its first node's head too, which is not modelled.
        return tree.meta().head_comment().is_empty().then_some(tree);
    };
    // A block that a blank line separates from the node is the document's head comment, not the node's: not
    // modelled, and told by the caller (`None`).
    let head: Vec<String> = meta.head_comment().to_vec();
    if head.iter().any(String::is_empty) {
        return None;
    }
    if head.is_empty() {
        return Some(tree);
    }
    let mut fields: IndexMap<String, CommentTree> = (**fields).clone();
    let Some(first) = fields.values_mut().next() else {
        return Some(tree);
    };
    let mut own_head = head;
    own_head.extend(first.meta().head_comment().iter().cloned());
    let first_meta = first
        .meta()
        .with_head_foot(own_head, first.meta().foot_comment().to_vec());
    *first.meta_mut() = first_meta;
    let own = meta.with_head_foot(Vec::new(), meta.foot_comment().to_vec());
    Some(CommentTree::Object(
        own.into(),
        Box::new(fields),
        keys.clone(),
    ))
}

/// One document of an `--eval-all` run: the file it came from and what it holds, with its presentation.
pub(super) struct EaDocument {
    pub file: usize,
    pub pair: ResultWithComments,
}

/// Whether `expr` has the shape of a merge idiom [`trace_eval_all_merge`] follows, which the caller asks
/// before it reads the documents a second time.
pub(super) fn merge_idiom(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => merge_idiom(inner),
        Expr::Pipe(parts) if parts.len() == 1 => merge_idiom(&parts[0]),
        Expr::Arithmetic { left, right, .. } => merge_idiom(left) && merge_idiom(right),
        Expr::Builtin(Builtin::Select(_)) | Expr::Reduce { .. } => true,
        _ => false,
    }
}

/// `--eval-all`'s merge idioms with the presentation of every document they merge (#4380): `. as $x
/// ireduce (INIT; . * $x)` (also `+`, and the merge flags) and `select(fi == 0) * select(fi == 1)`,
/// which merge documents the way `.a * .b` merges two nodes of one. The caller checks the value
/// against the authoritative evaluation before it uses the tree, as it does for every replay here.
pub(super) fn trace_eval_all_merge(expr: &Expr, docs: &[EaDocument]) -> Option<ResultWithComments> {
    eval_all_pair(expr, docs, 0)
}

fn eval_all_pair(expr: &Expr, docs: &[EaDocument], depth: usize) -> Option<ResultWithComments> {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return None;
    }
    match expr {
        Expr::Paren(inner) => eval_all_pair(inner, docs, depth + 1),
        Expr::Pipe(parts) if parts.len() == 1 => eval_all_pair(&parts[0], docs, depth + 1),
        Expr::Arithmetic {
            op, left, right, ..
        } if matches!(op, ArithOp::Add | ArithOp::Mul(_)) && plain_op(op) => {
            let l = eval_all_pair(left, docs, depth + 1)?;
            let r = eval_all_pair(right, docs, depth + 1)?;
            merge_pair(op, l, &r)
        }
        // The one document of file N.
        Expr::Builtin(Builtin::Select(condition)) => {
            let index = file_index_test(condition)?;
            let mut of_file = docs.iter().filter(|doc| doc.file == index);
            let only = of_file.next()?;
            of_file.next().is_none().then(|| only.pair.clone())
        }
        Expr::Reduce {
            input,
            patterns,
            init,
            update,
        } if matches!(**input, Expr::Identity) && is_closed_literal(init) => {
            let [succinctly::jq::Pattern::Var(name)] = patterns.as_slice() else {
                return None;
            };
            let Expr::Arithmetic {
                op, left, right, ..
            } = &**update
            else {
                return None;
            };
            if !matches!(op, ArithOp::Add | ArithOp::Mul(_))
                || !plain_op(op)
                || !matches!(**left, Expr::Identity)
                || !matches!(&**right, Expr::Var(var) if var == name)
            {
                return None;
            }
            let mut acc = closed_literal_pair(init)?;
            // A `null` document gives the merge none of its comments (#8127: the first file's
            // header over one is gone in yq's result).
            let null = (OwnedValue::Null, CommentTree::empty());
            for doc in docs {
                let pair = match doc.pair.0 {
                    owned_null!() => &null,
                    _ => &doc.pair,
                };
                acc = merge_pair(op, acc, pair)?;
            }
            Some(acc)
        }
        _ => None,
    }
}

/// `left OP right` over two nodes: the value the evaluator gives, and the tree `merge_tree` makes.
pub(super) fn merge_pair(
    op: &ArithOp,
    left: ResultWithComments,
    right: &ResultWithComments,
) -> Option<ResultWithComments> {
    let sum = Expr::arithmetic(
        *op,
        Expr::tracked_value(left.0.clone()),
        Expr::tracked_value(right.0.clone()),
    );
    let result = evaluated(&sum, &OwnedValue::Null)?;
    let tree = if left.0 == OwnedValue::Null {
        // `null + x` is `x`, node and all.
        right.1.clone()
    } else if matches!(op, ArithOp::Mul(flags) if !flags.only_new) && !right.0.is_null() {
        merged_root(
            merge_tree(
                &left,
                right,
                &result,
                matches!(op, ArithOp::Mul(_)),
                merge_flags(op),
                1,
            )?,
            left.1.meta(),
            right.1.meta(),
        )
    } else {
        merge_tree(
            &left,
            right,
            &result,
            matches!(op, ArithOp::Mul(_)),
            merge_flags(op),
            1,
        )?
    };
    Some((result, tree))
}

/// The `N` of a `fi == N` (or `file_index == N`) condition.
fn file_index_test(condition: &Expr) -> Option<usize> {
    let Expr::Compare {
        op: succinctly::jq::CompareOp::Eq,
        left,
        right,
    } = condition
    else {
        return None;
    };
    if !matches!(**left, Expr::Builtin(Builtin::FileIndex)) {
        return None;
    }
    match &**right {
        Expr::Literal(succinctly::jq::Literal::NumberLiteral(_, text)) => {
            text.parse::<usize>().ok()
        }
        Expr::Literal(succinctly::jq::Literal::Int(n)) => usize::try_from(*n).ok(),
        _ => None,
    }
}

pub(super) fn trace(expr: &Expr, input: &ResultWithComments) -> Option<ResultWithComments> {
    trace_at_depth(expr, input, &[], 0)
}

/// [`trace`] of a whole program with the outer document's alias groups, so key renames and writes
/// through aliases or slice aliases keep comments, quoting, and alias marks (#8139).
pub(super) fn trace_with_aliases(
    expr: &Expr,
    input: &ResultWithComments,
    groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) -> Option<ResultWithComments> {
    if writes_loaded_nodes(expr) {
        return trace_loaded_writes(expr, input);
    }
    // #10153: a whole document that is not followed still has the replay of any other write below.
    if writes_loaded_documents(expr) {
        if let Some(pair) = trace_loaded_writes(expr, input) {
            return Some(pair);
        }
    }
    trace_at_depth(expr, input, groups, 0)
}

/// Whether a replayed `keys` or `to_entries` list is `authoritative`'s, where the replay lists a
/// mapping key as its text and the authoritative route types it (`1: 5` is the key `1`, not `"1"`,
/// #2785): the replay reads an owned copy whose keys are strings, so a mapping with a number,
/// bool or null key would otherwise lose every comment (#9236). Only the key of a list entry, or
/// of a `{key, value}` entry, may differ, and only where its text is the scalar's own.
///
/// `tree` is the replay's: it looks a key's tag and anchor up by text, so a typed key that shares
/// its text with another entry (`!!str 1: a` beside `1: b`) may carry the other's, and `!!str 1`
/// on the number key would print it as a string. Such a list is not accepted where one of those
/// entries' keys has a tag or an anchor.
pub(super) fn matches_listed_keys(
    authoritative: &OwnedValue,
    replayed: &OwnedValue,
    tree: &CommentTree,
) -> bool {
    matches_listed_keys_at_depth(authoritative, replayed, tree, 0)
}

fn matches_listed_keys_at_depth(
    authoritative: &OwnedValue,
    replayed: &OwnedValue,
    tree: &CommentTree,
    depth: usize,
) -> bool {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return false; // patchcov: coverage tolerate-line reason="defensive: OwnedValue nesting is bounded by MAX_VALUE_TREE_DEPTH (#9258)"
    }
    match (authoritative, replayed) {
        (OwnedValue::Array(wanted), OwnedValue::Array(got)) => {
            if wanted.len() != got.len() || typed_key_shares_a_marked_text(wanted, got, tree) {
                return false;
            }
            wanted
                .iter()
                .zip(got.iter())
                .enumerate()
                .all(|(i, (w, g))| {
                    let child = tree.at_index(i);
                    match (w, g) {
                        (OwnedValue::Object(wo), OwnedValue::Object(go))
                            if wo.len() == 2
                                && go.len() == 2
                                && wo.contains_key("key")
                                && wo.contains_key("value") =>
                        {
                            wo.get("key")
                                .zip(go.get("key"))
                                .is_some_and(|(wk, gk)| same_listed_key(wk, gk))
                                && wo.get("value") == go.get("value")
                        }
                        (OwnedValue::Array(_) | OwnedValue::Object(_), _) => {
                            matches_listed_keys_at_depth(w, g, child, depth + 1)
                        }
                        _ => same_listed_key(w, g),
                    }
                })
        }
        (OwnedValue::Object(wanted), OwnedValue::Object(got)) => {
            wanted.len() == got.len()
                && wanted.iter().all(|(name, w)| {
                    got.get(name).is_some_and(|g| {
                        matches_listed_keys_at_depth(w, g, tree.field(name), depth + 1)
                    })
                })
        }
        _ => authoritative == replayed,
    }
}

fn same_listed_key(wanted: &OwnedValue, got: &OwnedValue) -> bool {
    wanted == got
        || matches!(got, OwnedValue::String(text)
            if !matches!(wanted, OwnedValue::String(_) | OwnedValue::Array(_) | OwnedValue::Object(_))
                && succinctly::jq::yq_node_scalar_text(wanted) == text.as_ref())
}

/// Whether an entry `got` lists as text where `wanted` types it shares that text with another
/// entry, one of whose key nodes in `tree` has a tag or an anchor (see [`matches_listed_keys`]).
fn typed_key_shares_a_marked_text(
    wanted: &[OwnedValue],
    got: &[OwnedValue],
    tree: &CommentTree,
) -> bool {
    fn listed(item: &OwnedValue) -> Option<&str> {
        let key = match item {
            OwnedValue::Object(entry) => entry.get("key")?,
            other => other,
        };
        match key {
            OwnedValue::String(text) => Some(text.as_ref()),
            _ => None,
        }
    }
    // Per text: the entries listing it, and whether one of their key nodes is marked.
    let mut texts: IndexMap<&str, (usize, bool)> = IndexMap::new();
    for (at, item) in got.iter().enumerate() {
        let Some(text) = listed(item) else { continue };
        let node = tree.at_index(at);
        let node = match node {
            CommentTree::Object(..) => node.field("key"),
            _ => node,
        };
        let meta = node.meta();
        let seen = texts.entry(text).or_default();
        seen.0 += 1;
        seen.1 |= meta.tag().is_some() || meta.anchor.is_some();
    }
    wanted.iter().zip(got).any(|(wanted, got)| {
        listed(wanted).is_none()
            && listed(got)
                .and_then(|text| texts.get(text))
                .is_some_and(|&(count, marked)| count > 1 && marked)
    })
}

/// Literal file name of a `load("f.yaml")` stage (unwrapping parentheses), for replaying writes
/// with the loaded file's alias identity (#8281).
fn literal_load_document_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Paren(inner) => literal_load_document_name(inner),
        Expr::Builtin(Builtin::Load(file, LoadKind::Document)) => match &**file {
            Expr::Literal(Literal::String(name)) => Some(name.as_ref()),
            _ => None,
        },
        _ => None,
    }
}

fn unwrap_paren_expr(mut expr: &Expr) -> &Expr {
    while let Expr::Paren(inner) = expr {
        expr = inner;
    }
    expr
}

/// Whether `expr` is an entries operator applied to the whole document: `from_entries`,
/// `with_entries(f)`, or `to_entries` followed by nothing but stages that edit its list in place
/// (`reverse`, `sort_by`, `del`) and at most a `from_entries` (#7081, #9240). yq builds the result
/// of each entries operator with `CreateReplacementWithComments`, which gives it what the document
/// had before its first node: the comments above it and an explicit `---` (its leading content),
/// and the head comment of its root. A `map` or a slice builds a new sequence and drops them
/// (#6674), and a step into the document first (`.a | to_entries`) makes it the node's, which has
/// no leading content.
pub(super) fn carries_document_leading(expr: &Expr) -> bool {
    // The stages of the query, looking through parentheses and pipes, and past the identity (`. | to_entries`,
    // `to_entries | .`), which is the same document.
    fn stages<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match expr {
            Expr::Paren(inner) => stages(inner, out),
            Expr::Pipe(parts) => parts.iter().for_each(|part| stages(part, out)),
            Expr::Identity => {}
            other => out.push(other),
        }
    }
    let mut parts = Vec::new();
    stages(expr, &mut parts);
    match parts.as_slice() {
        [Expr::Builtin(Builtin::FromEntries | Builtin::WithEntries(_))] => true,
        [Expr::Builtin(Builtin::ToEntries), rest @ ..] => {
            let edits = match rest {
                [edits @ .., Expr::Builtin(Builtin::FromEntries)] => edits,
                _ => rest,
            };
            edits.iter().copied().all(edits_entries_in_place)
        }
        _ => false,
    }
}

/// Whether the result of `expr` keeps the document's own foot comment in yq (#5053): the entries
/// operators ([`carries_document_leading`]), whose result copies the node's comments, and a `sort`,
/// `sort_by`, `reverse`, `unique`, `unique_by` or `flatten` of the document itself, which edits the
/// node in place. So does a pipe of them ([`pipes_the_document_node`]).
pub(super) fn keeps_document_foot(expr: &Expr, container_root: bool) -> bool {
    pipes_the_document_node(expr, container_root) || carries_document_leading(expr)
}

/// Whether every stage of `expr` answers the document's own node, with the comments above and below
/// it (#5053): an entries operator, whose result copies them, a reorder or a `flatten`, a
/// `sort_keys`, a `select`, a write or a `del` (`.z = 1 | with_entries(.)`, `reverse | reverse`),
/// and `+`, `-` or `*` with the document on the left (`. + ["x"] | unique`). At least one stage
/// builds its result anew: a filter of writes alone is reconciled with the document. Not one that
/// writes a head or foot comment, which the document's own would replace.
///
/// `container_root` says the document is a mapping or a sequence: yq answers the right operand of
/// a `+` or `-` whose left one is null, without the document's comments. So a write that may have
/// put a null at the root (`. = null | . + [1]`, `.. |= null | . + [1]`) ends what is known of it.
pub(super) fn pipes_the_document_node(expr: &Expr, container_root: bool) -> bool {
    let (mut container, mut rebuilds) = (container_root, false);
    answers_the_node(expr, &mut container, &mut rebuilds)
        && rebuilds
        && !super::writes_head_foot_or_comments(expr)
}

/// Whether `expr` hands the document's own node, a mapping or a sequence, to a `map` (#5053): yq's
/// `map` builds a new sequence, which takes the comments of the items and not the document's.
pub(super) fn maps_the_document_node(expr: &Expr) -> bool {
    let mut parts = Vec::new();
    flatten_pipe(expr, &mut parts);
    let (mut container, mut rebuilds) = (true, false);
    parts
        .iter()
        .position(|stage| matches!(stage, Expr::Builtin(Builtin::Map(_))))
        .is_some_and(|at| {
            parts[..at]
                .iter()
                .all(|stage| answers_the_node(stage, &mut container, &mut rebuilds))
        })
}

/// Drops the comments above and below the document from `tree`, its root's. A head that is not the
/// header of the first document, or that yq did not read apart from it (`read_apart`), belongs to
/// the first item, and stays.
pub(super) fn drop_document_comments(tree: &mut CommentTree, read_apart: bool) {
    let head = if read_apart && tree.meta().head_is_header() {
        Vec::new()
    } else {
        tree.meta().head_comment().to_vec()
    };
    let kept = tree.meta().with_head_foot(head, Vec::new());
    tree.set_meta(kept);
}

/// The stages of [`pipes_the_document_node`]; `rebuilds` is set by one that builds its result anew,
/// and `container` is cleared by one after which the node may be no mapping or sequence.
fn answers_the_node(expr: &Expr, container: &mut bool, rebuilds: &mut bool) -> bool {
    let mut parts = Vec::new();
    flatten_pipe(expr, &mut parts);
    parts.iter().all(|stage| match stage {
        Expr::Builtin(
            Builtin::ToEntries
            | Builtin::FromEntries
            | Builtin::WithEntries(_)
            | Builtin::Flatten
            | Builtin::FlattenDepth(_)
            | Builtin::Shuffle,
        ) => {
            *rebuilds = true;
            true
        }
        Expr::Builtin(Builtin::Omit(_)) => {
            *rebuilds |= *container;
            *container
        }
        Expr::Arithmetic {
            op: ArithOp::Add | ArithOp::Sub | ArithOp::Mul(_),
            left,
            right,
            ..
        } => {
            // The left side first: a write in it comes before the operator.
            let answers = (builds_a_value(right) || steps_below_root(right))
                && answers_the_node(left, container, rebuilds)
                && *container;
            *rebuilds |= answers;
            answers
        }
        Expr::Identity
        | Expr::Builtin(
            Builtin::SortKeys(_) | Builtin::Select(_) | Builtin::Pick(_) | Builtin::MapValues(_),
        )
        | Expr::MetaAssign {
            slot: MetaSlot::Explode,
            ..
        } => true,
        // The bound value is read by the body, whose input is the document still.
        Expr::As { body, .. } => answers_the_node(body, container, rebuilds),
        // `. += null` leaves a mapping or a sequence as it is.
        Expr::CompoundAssign { path, value, .. } => {
            *container &= !descends(path);
            steps_below_root(path) || (is_the_root(path) && builds_a_value(value))
        }
        Expr::Assign { path, value } => {
            *container &= !(is_the_root(path) || descends(path));
            steps_below_root(path) || (is_the_root(path) && builds_a_value(value))
        }
        Expr::Update { path, filter } => {
            let answers = steps_below_root(path)
                || (is_the_root(path)
                    && (builds_a_value(filter) || answers_the_node(filter, container, &mut false)));
            *container &= !(is_the_root(path) || descends(path));
            answers
        }
        Expr::AlternativeAssign { path, .. } | Expr::Builtin(Builtin::Del(path)) => {
            steps_below_root(path)
        }
        other => {
            let reorders = super::reorders_a_sequence(other);
            *rebuilds |= reorders;
            reorders
        }
    })
}

/// Whether `expr` is a literal or a construction: a new node, with no comment above or below it.
fn builds_a_value(expr: &Expr) -> bool {
    matches!(
        unwrap_paren_expr(expr),
        Expr::Literal(_) | Expr::Array(_) | Expr::Object(_)
    )
}

fn is_the_root(path: &Expr) -> bool {
    matches!(unwrap_paren_expr(path), Expr::Identity)
}

/// Whether `path` holds a `..`, whose nodes include the one it starts at.
fn descends(path: &Expr) -> bool {
    succinctly::jq::walk::any_subexpr(path, &mut |e| {
        matches!(e, Expr::RecursiveDescent | Expr::RecursiveDescentWithKeys)
    })
}

/// Whether every node the path `path` names is a member of the document, seen from its text alone.
fn steps_below_root(path: &Expr) -> bool {
    let mut steps = Vec::new();
    flatten_pipe(path, &mut steps);
    steps.retain(|step| !matches!(step, Expr::Identity));
    !steps.is_empty()
        && steps.iter().enumerate().all(|(at, step)| match step {
            // The root is among the nodes of a descent, and a write to it keeps its comments.
            Expr::Field(_)
            | Expr::Index { .. }
            | Expr::Iterate
            | Expr::RecursiveDescent
            | Expr::RecursiveDescentWithKeys => true,
            Expr::Builtin(Builtin::Select(_)) => at > 0,
            Expr::Comma(branches) => branches.iter().all(steps_below_root),
            _ => false,
        })
}

/// Whether `expr` is `map(f)` (whatever its body), `map_values(f)` or `omit(keys)` applied to the whole document, which
/// over a scalar or null document yq answers with the document's own leading content too (#7099):
/// the comments above it, an explicit `---` and its head comment come with the result, a scalar
/// itself (`# c` / `---` / `5` stays `5` under all three) or the `[]` a null becomes. A mapping or a
/// sequence is already handled by the replay.
pub(super) fn carries_scalar_document_leading(expr: &Expr) -> bool {
    fn stages<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match expr {
            Expr::Paren(inner) => stages(inner, out),
            Expr::Pipe(parts) => parts.iter().for_each(|part| stages(part, out)),
            Expr::Identity => {}
            other => out.push(other),
        }
    }
    let mut parts = Vec::new();
    stages(expr, &mut parts);
    match parts.as_slice() {
        [Expr::Builtin(Builtin::Map(_) | Builtin::MapValues(_) | Builtin::Omit(_))] => true,
        // A `map` whose body only reads (`map(.)`, `map(.a)`, `map(select(.))`) is parsed as the
        // members' list followed by `map(.)` ([`succinctly::jq::is_yq_map_over_the_list`]).
        [head, last] => succinctly::jq::is_yq_map_over_the_list(head, last),
        _ => false,
    }
}

/// Whether `expr` is `map_values(f)` or `omit(keys)` on the whole document (#7099).
pub(super) fn carries_map_values_or_omit_leading(expr: &Expr) -> bool {
    let mut parts = Vec::new();
    flatten_pipe(expr, &mut parts);
    parts.retain(|p| !matches!(p, Expr::Identity));
    matches!(
        parts.as_slice(),
        [Expr::Builtin(Builtin::MapValues(_) | Builtin::Omit(_))]
    )
}

/// Classification of a literal construction placing the document root at its leading position (#7099).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RootConstructionKind {
    Roundtrip,
    ShadowedFirstKey,
}

/// Classify a literal construction that round-trips or shadows the document root (#7099).
pub(super) fn root_construction_leading(expr: &Expr) -> Option<RootConstructionKind> {
    fn flatten<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
        match expr {
            Expr::Paren(inner) => flatten(inner, out),
            Expr::Pipe(parts) => parts.iter().for_each(|p| flatten(p, out)),
            Expr::Identity => {}
            other => out.push(other),
        }
    }
    fn matches_root(head: &Expr, rest: &[&Expr], shadowed: bool) -> Option<RootConstructionKind> {
        match (unwrap_paren_expr(head), rest) {
            (Expr::Identity, []) => Some(if shadowed {
                RootConstructionKind::ShadowedFirstKey
            } else {
                RootConstructionKind::Roundtrip
            }),
            (Expr::Object(entries), [Expr::Field(want), tail @ ..]) => {
                let (first, others) = entries.split_first()?;
                if !matches!(&first.key, ObjectKey::Literal(key) if key == want) {
                    return None;
                }
                let dup = others
                    .iter()
                    .any(|e| matches!(&e.key, ObjectKey::Literal(k) if k == want));
                matches_root(&first.value, tail, shadowed || dup)
            }
            (Expr::Array(inner), [Expr::Index { idx: 0, key: None }, tail @ ..]) => {
                array_operands(inner)
                    .first()
                    .and_then(|first| matches_root(first, tail, shadowed))
            }
            _ => None,
        }
    }
    let mut parts = Vec::new();
    flatten(expr, &mut parts);
    let (head, tail) = parts.split_first()?;
    matches!(head, Expr::Object(_) | Expr::Array(_))
        .then(|| matches_root(head, tail, false))
        .flatten()
}

/// Puts the head comment of the document `root` and the marker and comments before it on `rebuilt`,
/// the root of an entries operator's result (#7081).
pub(super) fn carry_document_leading(rebuilt: &mut CommentTree, root: &CommentTree) {
    // The result's own foot stays: a replay may have placed one on it.
    let foot = rebuilt.meta().foot_comment().to_vec();
    *rebuilt.meta_mut() = rebuilt
        .meta()
        .with_head_foot_of(root.meta().head_comment().to_vec(), foot, root.meta())
        .with_preamble(root.meta().preamble().map(str::to_string));
}

/// Guards `map(select(c))` / `with_entries(select(c))` against cursor-metadata hazards when `c`
/// uses `length`/`keys`/`has`/`contains` (bit 1), `tostring` (bit 2), or `tonumber` (bit 4) (#6674).
#[cold]
#[inline(never)]
fn select_input_safe(cond: &Expr, has_tail: bool, value: &OwnedValue, tree: &CommentTree) -> bool {
    let mut mask = 0u8;
    succinctly::jq::walk::any_subexpr(cond, &mut |e| {
        if let Expr::Builtin(b) = e {
            mask |= match b {
                Builtin::Length
                | Builtin::Keys
                | Builtin::KeysUnsorted
                | Builtin::Has(_)
                | Builtin::Contains(_) => 1,
                Builtin::ToString => 2,
                Builtin::ToNumber => 4,
                _ => 0,
            };
        }
        false
    });
    if mask == 0 {
        return true;
    }
    fn hazard(item: &OwnedValue, tree: &CommentTree, mask: u8, depth: usize) -> bool {
        if depth >= MAX_VALUE_TREE_DEPTH {
            return true; // patchcov: coverage tolerate-line reason="defensive: OwnedValue nesting is bounded by MAX_VALUE_TREE_DEPTH (#6674)"
        }
        let tag = tree.meta().tag();
        if tree.alias_name().is_some() || (mask & 6 != 0 && tag.is_some()) {
            return true;
        }
        match item {
            OwnedValue::Array(es) => {
                mask & 2 != 0
                    || (mask & 1 != 0 && tag == Some("!!null"))
                    || es
                        .iter()
                        .enumerate()
                        .any(|(i, e)| hazard(e, tree.at_index(i), mask, depth + 1))
            }
            OwnedValue::Object(m) => {
                mask & 2 != 0
                    || (mask & 1 != 0
                        && (tag == Some("!!null")
                            || m.has_copied_merge()
                            || m.has_shadows()
                            || tree.meta().has_validated_merge()
                            || m.keys().any(|k| {
                                tree.key_style(k) == KEY_STYLE_PLAIN_MERGE
                                    || !matches!(
                                        m.key_note(k),
                                        None | Some(KeyNote::Str | KeyNote::Text)
                                    )
                            })))
                    || m.iter()
                        .any(|(k, v)| hazard(v, tree.field(k), mask, depth + 1))
            }
            _ => false,
        }
    }
    let pairs: Vec<_> = match value {
        OwnedValue::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (v, tree.at_index(i)))
            .collect(),
        OwnedValue::Object(fields) => fields.iter().map(|(k, v)| (v, tree.field(k))).collect(),
        _ => return true,
    };
    fn key_text(v: &OwnedValue) -> Option<Cow<'_, str>> {
        match v {
            OwnedValue::Object(m) if m.len() == 2 => m.get("key").and_then(listed_key_text),
            _ => None,
        }
    }
    !pairs.iter().any(|(v, t)| hazard(v, t, mask, 0))
        || (!has_tail
            && pairs.len() <= 64
            && pairs.iter().enumerate().all(|(i, (l, _))| {
                !pairs[i + 1..].iter().any(|(r, _)| {
                    l == r || key_text(l).zip(key_text(r)).is_some_and(|(x, y)| x == y)
                })
            }))
}

/// Whether `select_expr` (`Expr::Builtin(Builtin::Select(cond))`) keeps `item` under yq's own
/// `select` semantics (#6674, #6130): `Some(true)` if it emits once, `Some(false)` if it emits
/// nothing (including a field read on a scalar, which is empty in yq), and `None` on error or
/// multiple outputs so the caller falls back to the authoritative evaluator.
#[cold]
#[inline(never)]
fn select_keeps(select_expr: &Expr, item: &OwnedValue) -> Option<bool> {
    use succinctly::jq::{self, QueryResult};
    let doc = std::rc::Rc::new(item.reindexed_without_provenance::<YqSemantics>().ok()?);
    match jq::eval_reindexed_document::<YqSemantics>(select_expr, &doc) {
        QueryResult::None => Some(false),
        QueryResult::Owned(_) | QueryResult::One(_) | QueryResult::OneCursor(_) => Some(true),
        QueryResult::Many(vs) if vs.len() == 1 => Some(true),
        QueryResult::ManyOwned(vs) if vs.len() == 1 => Some(true),
        _ => None,
    }
}

/// [`select_keeps`] of an entry with the presentation `tree`, which answers the types that
/// `select_expr` reads (#10166).
fn select_keeps_entry(select_expr: &Expr, item: &OwnedValue, tree: &CommentTree) -> Option<bool> {
    if !reads_type(select_expr) {
        return select_keeps(select_expr, item);
    }
    let entry = Place::Entry(Some((item, tree)));
    select_keeps(&with_types_answered(select_expr, Some(entry))?, item)
}

/// Replays `map(f)` (and sequence `map_values(f)`, keeping its own tag/comment/anchor) (#7018).
fn trace_map_seq(
    f: &Expr,
    input: &ResultWithComments,
    depth: usize,
    is_map: bool,
) -> Option<ResultWithComments> {
    let (value, tree) = input;
    let next = |e: &Expr, pair: &ResultWithComments| trace_at_depth(e, pair, &[], depth + 1);
    let (mut values, mut trees, mut first_dropped) = (Vec::new(), Vec::new(), false);
    // #5450: a list or mapping may be built from each member the `select` keeps.
    let select = select_prefix_before(f, |stage| {
        supported(stage) || build_over_entry(stage).is_some()
    })
    .map(|(cond, tail)| {
        (
            cond,
            Expr::Builtin(Builtin::Select(Box::new(cond.clone()))),
            tail,
        )
    });
    if let Some((cond, _, tail)) = &select {
        if !select_input_safe(cond, tail.is_some(), value, tree) {
            return None;
        }
    }
    let select = select.map(|(_, sel, tail)| (sel, tail));
    let bool_body = select.is_none() && pure_condition(f) && super::builds_bool(f);
    let eval_item = |item: &OwnedValue, t: CommentTree| {
        if bool_body {
            Some((evaluated(f, item)?, CommentTree::empty()))
        } else {
            next(f, &(item.clone(), t))
        }
    };
    let input_empty = match value {
        OwnedValue::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                if let Some((sel, tail)) = &select {
                    if !select_keeps_entry(sel, item, tree.at_index(i))? {
                        first_dropped |= i == 0;
                        continue;
                    }
                    let (v, t) = match tail {
                        Some(tail) => next(tail, &(item.clone(), tree.at_index(i).clone()))?,
                        None => (item.clone(), tree.at_index(i).clone()),
                    };
                    values.push(v);
                    trees.push(t);
                    continue;
                }
                let (v, t) = eval_item(item, tree.at_index(i).clone())?;
                values.push(v);
                trees.push(t);
            }
            items.is_empty()
        }
        OwnedValue::Object(fields) if is_map && !fields.is_empty() => {
            for (i, (key, item)) in fields.iter().enumerate() {
                let (v, t) = match &select {
                    Some((sel, _)) if !select_keeps_entry(sel, item, tree.field(key))? => {
                        first_dropped |= i == 0;
                        continue;
                    }
                    Some((_, Some(tail))) => next(tail, &(item.clone(), tree.field(key).clone()))?,
                    Some((_, None)) => (item.clone(), tree.field(key).clone()),
                    None => eval_item(item, tree.field(key).clone())?,
                };
                values.push(v);
                trees.push(t);
            }
            false
        }
        _ => return None,
    };
    let mut meta = if first_dropped {
        tree.meta()
            .with_head_foot(Vec::new(), tree.meta().foot_comment().to_vec())
    } else {
        tree.meta().clone()
    };
    if is_map && !input_empty {
        meta.comment = None;
        meta.clear_alias_mark();
        meta = meta.with_preamble(None);
        if meta.tag().is_some() {
            meta = meta.with_tag(Some("!!seq".to_string()));
        }
    }
    Some((
        OwnedValue::Array(values.into_iter().collect()),
        CommentTree::array(meta, trees),
    ))
}

/// Whether `expr` is a static read landing on an absent mapping key in `value` (#9171).
fn absent_static_read(expr: &Expr, value: &OwnedValue) -> bool {
    enum Step<'a> {
        At(&'a OwnedValue),
        Absent,
    }
    fn walk<'a>(expr: &Expr, cur: Step<'a>) -> Option<Step<'a>> {
        match unwrap_paren_expr(expr) {
            Expr::Identity => Some(cur),
            Expr::Field(k) => match cur {
                Step::At(OwnedValue::Object(m)) => {
                    Some(m.get(k.as_str()).map_or(Step::Absent, Step::At))
                }
                Step::At(v) if !v.is_null() => None,
                _ => Some(Step::Absent),
            },
            Expr::Index { idx, .. } => match cur {
                Step::At(OwnedValue::Array(a)) => {
                    let i = usize::try_from(if *idx < 0 { a.len() as i64 + idx } else { *idx });
                    Some(Step::At(i.ok().and_then(|i| a.get(i))?))
                }
                _ => None,
            },
            Expr::Pipe(ps) => ps.iter().try_fold(cur, |at, p| walk(p, at)),
            _ => None,
        }
    }
    matches!(walk(expr, Step::At(value)), Some(Step::Absent))
}

fn trace_at_depth(
    expr: &Expr,
    input: &ResultWithComments,
    mut active_groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    depth: usize,
) -> Option<ResultWithComments> {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return None;
    }
    let (value, tree) = input;
    let next = |e: &Expr, pair: &ResultWithComments| trace_at_depth(e, pair, &[], depth + 1);
    match expr {
        Expr::Identity => Some(input.clone()),
        Expr::Paren(inner) => trace_at_depth(inner, input, active_groups, depth + 1),
        Expr::Field(key) => Some((evaluated(expr, value)?, field_value_tree(tree, key))),
        Expr::Index { idx, .. } => {
            let OwnedValue::Array(items) = value else {
                return None;
            };
            let index = if *idx < 0 {
                items.len() as i64 + idx
            } else {
                *idx
            };
            let meta = usize::try_from(index)
                .ok()
                .map_or_else(CommentTree::empty, |i| tree.at_index(i).clone());
            Some((evaluated(expr, value)?, meta))
        }
        // #7999/#4136: a literal bracket key is a field; a spelled integer key is the field of
        // its text on a mapping, the index of its value on a sequence.
        Expr::IndexExpr { .. } => {
            if let Some((target, text)) = expr.literal_bracket_key() {
                let at = next(target, input)?;
                return next(&Expr::Field(text.to_string()), &at);
            }
            let (target, idx, text) = expr.spelled_int_bracket()?;
            let at = next(target, input)?;
            let step = match &at.0 {
                OwnedValue::Object(_) => Expr::Field(text.to_string()),
                _ => Expr::index(idx),
            };
            next(&step, &at)
        }
        Expr::Pipe(parts) => {
            let mut pair = input.clone();
            let mut alias_guard: Option<succinctly::jq::alias_identity::Guard> = None;
            let mut loaded_groups = None;
            for (i, part) in parts.iter().enumerate() {
                let has_more = i + 1 < parts.len();
                if has_more {
                    if let Some(name) = literal_load_document_name(part) {
                        let (loaded_pair, alias_info) =
                            super::load_document_pair_with_aliases(name, true)?;
                        pair = loaded_pair;
                        // Drop any prior guard before installing the new one so drop order
                        // restores the outer state rather than clobbering the newly entered table.
                        drop(alias_guard.take());
                        match alias_info {
                            Some(info) => {
                                loaded_groups = Some(info.groups);
                                alias_guard =
                                    Some(succinctly::jq::alias_identity::enter(info.table));
                            }
                            None => {
                                loaded_groups = None;
                                alias_guard = Some(succinctly::jq::alias_identity::enter_cleared());
                            }
                        }
                        continue;
                    }
                }
                // #10127: a write through an alias or a `<<` may reach a node its path does not name.
                if literal_fan_out(part).is_some()
                    && !built_collection_write_pipe(parts)
                    && (super::holds_alias_mark(&pair.1) || super::holds_merge_record(&pair.1))
                {
                    return None;
                }
                let groups = loaded_groups.as_deref().unwrap_or(active_groups);
                // Not every such stage still reads a list (`to_entries | from_entries |
                // sort_by(.)` sorts the mapping): the ordinary replay answers those.
                let listed = after_entry_list(parts, i);
                let selected = if descended_write(part) && parts.iter().any(split_rename) {
                    // #10119: each node the write reaches is written where it stands.
                    let result = evaluated(part, &pair.0)?;
                    let tree = reconcile_presentation(&pair.0, &pair.1, &result, &[]);
                    Some((result, tree))
                } else if listed && entry_selection(part) {
                    // `sort_by` over a list of key strings finds no entry's `key` to place.
                    selected_entries(part, &pair).or_else(|| reorder_listed_keys(part, &pair))
                } else if after_key_listing(parts, i) {
                    reorder_or_dedup_key_seq(part, &pair)
                } else if listed {
                    reorder_listed_keys(part, &pair)
                } else {
                    None
                };
                pair = match selected {
                    Some(selected) => selected,
                    None => trace_at_depth(part, &pair, groups, depth + 1)?,
                };
                if has_more
                    && !matches!(
                        unwrap_paren_expr(part),
                        Expr::Identity
                            | Expr::Assign { .. }
                            | Expr::Update { .. }
                            | Expr::CompoundAssign { .. }
                            | Expr::MetaAssign {
                                slot: MetaSlot::KeyName,
                                ..
                            }
                            | Expr::Builtin(Builtin::SortKeys(_))
                    )
                {
                    loaded_groups = None;
                    active_groups = &[];
                    drop(alias_guard.take());
                    alias_guard = Some(succinctly::jq::alias_identity::enter_cleared());
                }
            }
            drop(alias_guard);
            // #6674: yq keeps a mapping's head comment across `to_entries | from_entries` with
            // nothing between the two but stages that edit the entry list in place, where a `map`
            // or a slice builds a new sequence and drops it.
            if matches!(
                parts.as_slice(),
                [Expr::Builtin(Builtin::ToEntries), between @ .., Expr::Builtin(Builtin::FromEntries)]
                    if between.iter().all(edits_entries_in_place)
            ) && matches!(value, OwnedValue::Object(_) | OwnedValue::Array(_))
            {
                restore_head(&mut pair.1, tree);
            }
            Some(pair)
        }
        Expr::Builtin(Builtin::Keys | Builtin::KeysUnsorted | Builtin::ToEntries) => {
            let result = evaluated(expr, value)?;
            let OwnedValue::Array(outputs) = &result else {
                return None;
            };
            let mut children = Vec::new();
            // #6335: `to_entries` lists a repeated key once per entry, and the by-key tree holds
            // the live one's presentation. `totals` counts the entries of each key and `earlier`
            // those listed so far, so an entry before the last is a shadow, found by its position
            // among them, as the writer finds it (`KeyCounts`). Counted once, and only for a
            // mapping with a repeated key.
            // An earlier entry of a tree that kept no shadow has nothing of its own, and is
            // printed plain rather than with the live entry's presentation (#5429).
            // `keys` lists the earlier entries too, each with its own key's record (#9254).
            let has_shadows = matches!(value, OwnedValue::Object(o) if o.has_shadows());
            let texts: Vec<Option<Cow<'_, str>>> = outputs
                .iter()
                .map(|output| match output {
                    OwnedValue::Object(entry) => listed_key_text(entry.get("key")?),
                    key => listed_key_text(key),
                })
                .collect();
            let mut totals = KeyCounts::default();
            if has_shadows {
                for key in texts.iter().flatten() {
                    totals.bump(key);
                }
            }
            let mut earlier = KeyCounts::default();
            for (i, output) in outputs.iter().enumerate() {
                let is_entries = matches!(expr, Expr::Builtin(Builtin::ToEntries));
                let listed = if is_entries {
                    let OwnedValue::Object(entry) = output else {
                        return None;
                    };
                    entry.get("key")?
                } else {
                    output
                };
                let (key_tree, value_tree) = match value {
                    OwnedValue::Object(members) => {
                        let key = texts[i].as_deref()?;
                        // A number key is listed as a number only where it has no tag, so a tag
                        // found by its text is that of another key spelled alike (`!!str 1`
                        // beside `1`).
                        let typed = !matches!(listed, OwnedValue::String(_));
                        if typed && !members.contains_key(key) {
                            return None;
                        }
                        // An entry before its key's last is a shadow, found by its position
                        // among them, as the writer finds it. A tree that kept another number
                        // of shadows than the mapping holds cannot be aligned by position.
                        let shadow = has_shadows.then(|| {
                            let ordinal = earlier.bump(key);
                            (ordinal, totals.of(key))
                        });
                        let shadow = shadow.filter(|(ordinal, total)| ordinal + 1 < *total);
                        let aligned = shadow.filter(|(_, total)| {
                            tree.key_meta(key).map_or(0, KeyMeta::shadow_count) == total - 1
                        });
                        let own_key = match (shadow, aligned) {
                            (None, _) => tree,
                            (Some(_), Some((ordinal, _))) => tree.shadow_key(key, ordinal),
                            (Some(_), None) => CommentTree::shared_empty(),
                        };
                        // The key node is reused as the entry's `key` string, so
                        // its `&anchor` rides along (`key: &k key`, #2598), and so
                        // does an alias used as the key (`key: *a`, #5469).
                        // And its explicit tag (`!foo q`, #5469), as the `keys` writers give it.
                        let mut key_meta = key_node_meta(own_key, key, typed);
                        let mut value_tree = match (shadow, aligned) {
                            (None, _) => tree.field(key).clone(),
                            (Some(_), Some((ordinal, _))) => {
                                tree.shadow_field(key, ordinal).clone()
                            }
                            (Some(_), None) => CommentTree::empty(),
                        };
                        // #9489, #9258: yq reuses the original key node for `keys` and as the
                        // `key` entry's value in `to_entries`, so its head, foot and line comments
                        // ride on the key node (as `value_head` inside `to_entries`, and as
                        // `head_comment` in a `keys` list).
                        let key_head = value_tree.meta().head_comment().to_vec();
                        let key_foot = value_tree.meta().foot_comment().to_vec();
                        if !key_head.is_empty() || !key_foot.is_empty() {
                            if is_entries {
                                key_meta = key_meta
                                    .with_head_foot(Vec::new(), key_foot)
                                    .with_value_head(key_head);
                                let meta = value_tree.meta().with_head_foot(Vec::new(), Vec::new());
                                *value_tree.meta_mut() = meta;
                            } else {
                                key_meta = key_meta.with_head_foot(key_head, key_foot);
                            }
                        }
                        (CommentTree::leaf(key_meta), value_tree)
                    }
                    OwnedValue::Array(_) => {
                        let mut value_tree = tree.at_index(i).clone();
                        if is_entries && !value_tree.meta().head_comment().is_empty() {
                            // #9489: a sequence item's head comment becomes `value`'s value head
                            // comment, not the synthetic `"value"` key's head comment.
                            let item_head = value_tree.meta().head_comment().to_vec();
                            let item_foot = value_tree.meta().foot_comment().to_vec();
                            let meta = value_tree
                                .meta()
                                .with_head_foot(Vec::new(), item_foot)
                                .with_value_head(item_head);
                            *value_tree.meta_mut() = meta;
                        }
                        (CommentTree::empty(), value_tree)
                    }
                    _ => return None,
                };
                children.push(if is_entries {
                    CommentTree::object(
                        NodeMeta::empty(),
                        IndexMap::from([
                            ("key".to_string(), key_tree),
                            ("value".to_string(), value_tree),
                        ]),
                        IndexMap::new(),
                    )
                } else {
                    key_tree
                });
            }
            Some((result, CommentTree::array(NodeMeta::empty(), children)))
        }
        Expr::Builtin(Builtin::FromEntries) => {
            let result = evaluated(expr, value)?;
            let (OwnedValue::Array(entries), OwnedValue::Object(built)) = (value, &result) else {
                return None;
            };
            let mut fields = IndexMap::new();
            let mut keys: IndexMap<String, KeyMeta> = IndexMap::new();
            // #6335: an entry a later one of the same key replaces is a shadow of it.
            let mut shadow_leaves: IndexMap<String, Vec<CommentTree>> = IndexMap::new();
            let mut shadow_keys: IndexMap<String, Vec<CommentTree>> = IndexMap::new();
            for (i, entry) in entries.iter().enumerate() {
                let OwnedValue::Object(entry) = entry else {
                    return None;
                };
                // yq reads exactly a `key` and a `value` (#4399): `evaluated` above already
                // refused any entry that lacks either.
                let key_field = "key";
                let key = listed_key_text(entry.get(key_field)?)?;
                let key = &*key;
                if !built.contains_key(key) {
                    return None;
                }
                let value_field = "value";
                let entry_tree = tree.at_index(i);
                let key_tree = entry_tree.field(key_field);
                let mut field_tree = entry_tree.field(value_field).clone();
                // #9489: the entry's key node carries the rebuilt mapping key's head, foot and
                // line comments; any head comment on the synthetic `"value"` key is dropped.
                let key_head = key_tree.meta().value_head().to_vec();
                let key_foot = key_tree.meta().foot_comment().to_vec();
                if !key_head.is_empty()
                    || !key_foot.is_empty()
                    || !field_tree.meta().head_comment().is_empty()
                {
                    let foot = if key_foot.is_empty() {
                        field_tree.meta().foot_comment().to_vec()
                    } else {
                        key_foot
                    };
                    let meta = field_tree.meta().with_head_foot(key_head, foot);
                    *field_tree.meta_mut() = meta;
                }
                // Last occurrence wins, including an unstyled key. Never
                // leave the earlier occurrence's style behind on collision.
                let earlier_key = keys.swap_remove(key);
                if let Some(earlier) = fields.insert(key.to_string(), field_tree) {
                    shadow_leaves
                        .entry(key.to_string())
                        .or_default()
                        .push(KeyMeta::shadow_leaf(earlier));
                    // #9254, #9263: and it keeps its own key's record (including its anchor).
                    shadow_keys
                        .entry(key.to_string())
                        .or_default()
                        .push(KeyMeta::shadow_key_leaf(key, earlier_key));
                }
                if let Some(meta) = KeyMeta::with_alias(
                    key_tree.meta().comment.clone(),
                    false,
                    key_tree.style(),
                    key_tree.declared_anchor().map(str::to_string),
                    // #9262: the key node's explicit tag, or `!!str 1` reads back as an integer.
                    key_tree.meta().tag().map(str::to_string),
                    key_tree.alias_name().map(str::to_string),
                ) {
                    keys.insert(key.to_string(), meta);
                }
            }
            KeyMeta::record_shadows(&mut keys, shadow_leaves);
            KeyMeta::record_shadow_keys(&mut keys, shadow_keys);
            Some((result, CommentTree::object(NodeMeta::empty(), fields, keys)))
        }
        // #4386: a sorted mapping is the same entries in another order, each keeping the comments,
        // style, anchor and tag of its own node and its key. A sorted array already keeps its
        // items' (the value alignment of #870), so only a mapping is replayed here.
        Expr::Builtin(Builtin::Sort | Builtin::SortBy(_)) => {
            let OwnedValue::Object(_) = value else {
                return None;
            };
            let result = evaluated(expr, value)?;
            let OwnedValue::Object(sorted) = &result else {
                return None;
            };
            // #10069: several collection keys share the text `""`, which is all the tree knows a
            // key by, so their presentation could change places; none is replayed.
            if sorted.has_shadows() {
                return None;
            }
            let mut fields = IndexMap::new();
            let mut keys = IndexMap::new();
            for key in sorted.keys() {
                fields.insert(key.to_owned(), tree.field(key).clone());
                let meta = KeyMeta::with_shadows(
                    None,
                    false,
                    tree.key_style(key),
                    tree.key_anchor(key).map(str::to_string),
                    tree.key_tag(key).map(str::to_string),
                    tree.key_alias(key).map(str::to_string),
                    // #6335
                    tree.key_meta(key)
                        .map_or_else(Vec::new, |meta| meta.shadows().to_vec()),
                );
                if let Some(meta) = KeyMeta::carrying_shadow_keys(meta, tree.key_meta(key)) {
                    keys.insert(key.to_owned(), meta);
                }
            }
            Some((
                result,
                CommentTree::object(tree.meta().clone(), fields, keys),
            ))
        }
        // #9480: `group_by(f)` groups by input index so duplicate values keep their own member
        // presentation (comments, flow style, anchors, tags) without value matching.
        Expr::Builtin(Builtin::GroupBy(f)) => group_by_pair(f, input),
        // #9171: `sort_keys(.)` and `sort_keys(..)` reorder each mapping's entries while keeping
        // each entry's key metadata and value tree; duplicate-key mappings decline.
        Expr::Builtin(Builtin::SortKeys(Some(path))) if sort_keys_path_ok(path) => {
            let mut result = evaluated(expr, value)?;
            let recursive = matches!(unwrap_paren_expr(path), Expr::RecursiveDescent);
            let tree = sort_keys_mapping(value, &mut result, tree, recursive, depth + 1)?;
            Some((result, tree))
        }
        // #5003: a picked entry is the document's own node, key and all: its comments, style,
        // anchor and tag come with it, as do the document's head comment and the key's.
        Expr::Builtin(Builtin::Pick(keys)) => pick_pair(keys, input),
        // #6906: what `omit` keeps is the document's own nodes too, the complement of a pick.
        Expr::Builtin(Builtin::Omit(keys)) => omit_pair(keys, input),
        Expr::Builtin(Builtin::WithEntries(f)) => {
            let entries = next(&Expr::Builtin(Builtin::ToEntries), input)?;
            let mapped = next(&Expr::Builtin(Builtin::Map(f.clone())), &entries)?;
            let (result, mut rebuilt) = next(&Expr::Builtin(Builtin::FromEntries), &mapped)?;
            // #6674: yq's `with_entries` keeps the document's head comment even when its filter
            // drops the first entry, where the same steps written out (`to_entries | map(...) |
            // from_entries`) drop it with that entry.
            if matches!(value, OwnedValue::Object(_) | OwnedValue::Array(_)) {
                restore_head(&mut rebuilt, tree);
            }
            Some((result, rebuilt))
        }
        // `map_values(f)` keeps each key, its comments and its position (#5429); on a sequence it
        // is `map(f)`.
        Expr::Builtin(Builtin::MapValues(f)) => match value {
            OwnedValue::Object(members) => {
                let mut values = IndexMap::new();
                let mut fields = IndexMap::new();
                let mut keys = IndexMap::new();
                let mut merge_preserved = false;
                for (key, item) in members {
                    let (v, mut t) = next(f, &(item.clone(), tree.field(key).clone()))?;
                    let is_copied_merge = key == "<<" && members.has_copied_merge();
                    let merge_replaced = is_copied_merge && !f.is_pure_identity();
                    if is_copied_merge && !merge_replaced {
                        merge_preserved = true;
                    }
                    if merge_replaced && matches!(t.meta().anchor, Some(AnchorMark::Aliases(_))) {
                        t.meta_mut().clear_alias_mark();
                    }
                    values.insert(key.to_owned(), v);
                    fields.insert(key.to_owned(), t);
                    if let Some(meta) = tree.key_meta(key) {
                        let kept = if merge_replaced {
                            meta.without_plain_merge()
                        } else {
                            Some(meta.clone())
                        };
                        if let Some(kept) = kept {
                            keys.insert(key.to_owned(), kept);
                        }
                    }
                }
                let mut out: ObjectMap = values.into();
                keep_key_notes(&mut out, members);
                if merge_preserved && out.contains_key("<<") {
                    out.set_copied_merge(true);
                }
                Some((
                    OwnedValue::Object(out),
                    CommentTree::object(tree.meta().clone(), fields, keys),
                ))
            }
            _ => trace_map_seq(f, input, depth, false),
        },
        // `flatten` keeps every leaf's own node (#5429). The value is built here too, and the caller
        // compares it with the authoritative one, so a depth this reads differently is the plain
        // route's.
        Expr::Builtin(Builtin::Flatten | Builtin::FlattenDepth(_)) => {
            let depth = match expr {
                Expr::Builtin(Builtin::FlattenDepth(depth)) => {
                    match evaluated(depth, &OwnedValue::Null)? {
                        OwnedValue::NumberLiteral(NumberRepr::Int(n), _) => {
                            usize::try_from(n).ok()?
                        }
                        _ => return None,
                    }
                }
                _ => usize::MAX,
            };
            let mut values = Vec::new();
            let mut trees = Vec::new();
            flatten_pairs(value, tree, depth, &mut values, &mut trees)?;
            // A trailing comment of the sequence is not carried: yq drops it, as it does the
            // comment above a sequence that `flatten` dissolves. The document's own foot, which yq
            // keeps, comes back with `carry_document_foot` (#5053).
            let meta = tree
                .meta()
                .with_head_foot(tree.meta().head_comment().to_vec(), Vec::new());
            Some((
                OwnedValue::Array(values.into_iter().collect()),
                CommentTree::array(meta, trees),
            ))
        }
        // #6102: `pivot` moves each cell into a new sequence or mapping, with its comment, style,
        // anchor and tag, and pads a short row with an empty node, which yq prints as nothing.
        Expr::Builtin(Builtin::Pivot) => pivot_pair(expr, input),
        Expr::Builtin(Builtin::Map(f)) if is_key_expr(f) => key_nodes_pair(input, true),
        Expr::Builtin(Builtin::Map(f)) if builds_around_key(f) => key_builds_pair(f, input, depth),
        Expr::Builtin(Builtin::Map(f)) => trace_map_seq(f, input, depth, true),
        Expr::Slice { start, end, .. } if tree.alias_name().is_none() => {
            let OwnedValue::Array(items) = value else {
                return None;
            };
            let r = succinctly::jq::literal_slice_range(*start, *end, items.len());
            Some((
                OwnedValue::Array(items.get(r.clone())?.to_vec().into()),
                CommentTree::array(
                    NodeMeta::empty(),
                    r.map(|i| tree.at_index(i).clone()).collect(),
                ),
            ))
        }
        Expr::Arithmetic {
            op, left, right, ..
        } => {
            let l_absent = *op == ArithOp::Add && absent_static_read(left, value);
            let r_absent = *op == ArithOp::Add && absent_static_read(right, value);
            if l_absent && !r_absent {
                return next(right, input);
            }
            if !l_absent && r_absent {
                return next(left, input);
            }
            let l = next(left, input)?;
            let r = next(right, input)?;
            let result = evaluated(expr, value)?;
            let meta = if op.yq_null_left_copies_right() && l.0.is_null() {
                r.1.clone()
            } else if is_scalar(&l.0) && is_scalar(&r.0) && !l.0.is_null() {
                // #9027: a scalar is computed on a copy of the left node, as in `entry_pair_opt`.
                let tag = arithmetic_tag(op, l.1.meta(), r.1.meta(), &l.0, &result);
                CommentTree::leaf(arithmetic_scalar_meta(op, &l, &r).with_tag(tag))
            } else if matches!(op, ArithOp::Add | ArithOp::Mul(_)) {
                let merged = merge_tree(
                    &l,
                    &r,
                    &result,
                    matches!(op, ArithOp::Mul(_)),
                    merge_flags(op),
                    depth + 1,
                )?;
                // #7240: `{} * .` keeps the header of the side that has one, as the `--eval-all`
                // merge does; a `null` right operand leaves the left node untouched, dropping the
                // `null` node's comments (#7089).
                if matches!(op, ArithOp::Mul(_)) && !r.0.is_null() {
                    merged_root(merged, l.1.meta(), r.1.meta())
                } else {
                    merged
                }
            } else if *op == ArithOp::Sub {
                subtracted_tree(&l, &r, &result).unwrap_or_else(CommentTree::empty)
            } else {
                CommentTree::empty()
            };
            Some((result, meta))
        }
        // #5439: the loaded document is a node with its own comments, style and header.
        Expr::Builtin(Builtin::Load(file, LoadKind::Document)) => {
            let Expr::Literal(Literal::String(name)) = &**file else {
                return None;
            };
            super::load_document_pair(name.as_ref())
        }
        // #8009: the node `env(NAME)` decoded, with its comments and style.
        Expr::Builtin(Builtin::EnvObject(name)) => super::env_document_pair(name),
        // #9297: the node `from_yaml` decoded, with its comments and style.
        Expr::Builtin(Builtin::FromYaml) => value.as_str().and_then(super::from_yaml_document_pair),
        // `. *= X` at the root: the merge `. * X` is what is written back.
        Expr::CompoundAssign {
            op,
            path,
            value: rhs,
        } if matches!(unwrap_paren_expr(path), Expr::Identity) => {
            let op = compound_as_arithmetic(op)?;
            let merged = Expr::arithmetic(op, Expr::Identity, (**rhs).clone());
            let (result, tree) = next(&merged, input)?;
            (evaluated(expr, value)? == result).then_some((result, tree))
        }
        Expr::CompoundAssign { path, .. }
            if !matches!(unwrap_paren_expr(path), Expr::Identity) && is_comma_static_path(path) =>
        {
            reconcile_write_pair(expr, input, active_groups)
        }
        Expr::Builtin(Builtin::Del(path)) if static_del_path(path) => {
            reconcile_write_pair(expr, input, active_groups)
        }
        // #5439: the node `load` read keeps its presentation where it is written. #8009: so does the
        // node `env(NAME)` decoded, which `|=` writes as `=` does, since it reads nothing of `.a`.
        Expr::Assign { path, value: rhs } | Expr::Update { path, filter: rhs }
            if is_load(rhs) && (matches!(expr, Expr::Assign { .. }) || is_env(rhs)) =>
        {
            let result = evaluated(expr, value)?;
            let (loaded_value, loaded) = next(rhs, input)?;
            let names = field_chain(path)?;
            // The node written is the one the replay read: not a file that changed between the reads.
            let written = names.iter().try_fold(&result, |at, name| match at {
                OwnedValue::Object(fields) => fields.get(name.as_str()),
                _ => None,
            })?;
            if *written != loaded_value {
                return None;
            }
            // The node at the path before the write, if there was one.
            let old = names
                .iter()
                .try_fold((value, tree), |(at, at_tree), name| match at {
                    OwnedValue::Object(fields) => fields
                        .get(name.as_str())
                        .map(|child| (child, at_tree.field(name))),
                    _ => None,
                });
            let loaded = if is_env(rhs) || is_from_yaml(rhs) {
                env_written(old, &loaded_value, loaded)?
            } else {
                keeping_line_comment(old, &loaded_value, loaded)?
            };
            let targets = collect_write_targets(expr, Some(value))?;
            let base = if value.is_null() {
                // A null input has no mapping to write into: the write makes one.
                empty_object()
            } else {
                reconcile_presentation(value, tree, &result, &targets)
            };
            Some((result, with_node_at(&base, &names, loaded)?))
        }
        // #8140: a write past a slice lands on yq's copy of the slice: where it changed nothing,
        // every node keeps its presentation. One that created the steps before the slice is left
        // to the plain route.
        Expr::Assign { path, .. } | Expr::Update { path, .. } if sliced_path(path) => {
            let result = evaluated(expr, value)?;
            if result == *value {
                return Some((result, tree.clone()));
            }
            // The steps before the slice were created: the write is theirs, `PREFIX |= .`.
            let created = next(
                &Expr::Update {
                    path: Box::new(before_slice(path)?),
                    filter: Box::new(Expr::Identity),
                },
                input,
            )?;
            (created.0 == result).then_some(created)
        }
        // #9480, #5003, #9171: `. |= group_by(f)` / `pick(keys)` / sequence `with_entries(f)` and
        // `.a.b |= ...` preserve member presentation and target metadata (unflowing flow sequences).
        Expr::Update { path, filter } if is_container_update(filter) => {
            let is_entries = is_with_entries(filter);
            if matches!(unwrap_paren_expr(path), Expr::Identity) {
                if is_entries && !matches!(value, OwnedValue::Array(_)) {
                    return reconcile_write_pair(expr, input, active_groups);
                }
                let (grouped_val, mut grouped_tree) = next(filter, input)?;
                *grouped_tree.meta_mut() =
                    updated_container_meta(tree.meta(), filter, value, &grouped_val);
                return Some((grouped_val, grouped_tree));
            }
            let names = field_chain(path)?;
            let (old_val, old_tree) =
                names
                    .iter()
                    .try_fold((value, tree), |(at, at_tree), name| match at {
                        OwnedValue::Object(fields) => fields
                            .get(name.as_str())
                            .map(|child| (child, at_tree.field(name))),
                        _ => None,
                    })?;
            if is_entries && !matches!(old_val, OwnedValue::Array(_)) {
                return reconcile_write_pair(expr, input, active_groups);
            }
            let (grouped_val, mut grouped_tree) =
                next(filter, &(old_val.clone(), old_tree.clone()))?;
            *grouped_tree.meta_mut() =
                updated_container_meta(old_tree.meta(), filter, old_val, &grouped_val);
            let result = evaluated(expr, value)?;
            let written = names.iter().try_fold(&result, |at, name| match at {
                OwnedValue::Object(fields) => fields.get(name.as_str()),
                _ => None,
            })?;
            if *written != grouped_val {
                return None;
            }
            let targets = if active_groups.is_empty() {
                collect_write_targets(expr, Some(value))?
            } else {
                super::collect_write_targets_with_aliases(expr, Some(value), active_groups)?
            };
            let base = reconcile_presentation(value, tree, &result, &targets);
            Some((result, with_node_at(&base, &names, grouped_tree)?))
        }
        Expr::Update { path, filter } if is_nested_update_filter(filter) => {
            trace_nested_update(expr, path, filter, input, active_groups, depth).or_else(|| {
                // Non-shifting updates on an alias (`load("map.yaml") | .c |= (.d = 2)`, #8281)
                // reconcile in place; shifting deletes/reorders under aliases decline soundly.
                let shifts = succinctly::jq::walk::any_subexpr(filter, &mut |e| {
                    matches!(
                        e,
                        Expr::Builtin(
                            Builtin::Del(_) | Builtin::DelPaths(_) | Builtin::SortKeys(_)
                        )
                    )
                });
                if shifts {
                    None
                } else {
                    reconcile_write_pair(expr, input, active_groups)
                }
            })
        }
        // #10138: beside a stage that is replayed anyway, `.x = load("f.yaml").a` is followed here.
        Expr::Assign { .. } | Expr::Update { .. } => trace_navigated_write(expr, input, depth)
            .or_else(|| reconcile_write_pair(expr, input, active_groups)),
        // #6089: a renamed key keeps its node: its quoting, anchor and comments move to the new name,
        // and the value under it is untouched.
        Expr::MetaAssign {
            slot: MetaSlot::KeyName,
            ..
        } => {
            let result = evaluated(expr, value)?;
            let tree = renamed_tree(value, &result, tree, depth + 1)?;
            Some((result, tree))
        }
        Expr::Object(entries) if !is_closed_literal(expr) => trace_object(entries, input, depth),
        Expr::Array(inner) if !is_closed_literal(expr) => {
            if let Some(nav) = key_array_nav_parts(expr) {
                let mut target = input.clone();
                for step in nav {
                    target = next(step, &target)?;
                }
                key_nodes_pair(&target, false)
            } else {
                trace_array(inner, input, depth)
            }
        }
        _ if is_closed_literal(expr) => closed_literal_pair(expr),
        _ => None,
    }
}

/// Reorder one mapping (or recursively under `..`) to match `result` while keeping each key's
/// metadata, `copied_merge`, `key_notes`, and value presentation; duplicate-key mappings decline
/// (#9171).
#[cold]
#[inline(never)]
fn sort_keys_mapping(
    value: &OwnedValue,
    result: &mut OwnedValue,
    tree: &CommentTree,
    recursive: bool,
    depth: usize,
) -> Option<CommentTree> {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return None; // patchcov: coverage tolerate-line reason="defensive: OwnedValue nesting is bounded by MAX_VALUE_TREE_DEPTH (#9171)"
    }
    match (value, result) {
        (OwnedValue::Object(before), OwnedValue::Object(sorted)) => {
            if before.has_shadows() || sorted.has_shadows() || before.len() != sorted.len() {
                return None;
            }
            if before.has_copied_merge() && sorted.contains_key("<<") {
                sorted.set_copied_merge(true);
            }
            keep_key_notes(sorted, before);
            let mut fields = IndexMap::with_capacity(sorted.len());
            let mut keys = IndexMap::new();
            for (key, new_v) in sorted.iter_mut() {
                let old_v = before.get(key)?;
                let child = if recursive {
                    sort_keys_mapping(old_v, new_v, tree.field(key), true, depth + 1)?
                } else {
                    tree.field(key).clone()
                };
                fields.insert(key.to_owned(), child);
                if let Some(meta) = tree.key_meta(key) {
                    keys.insert(key.to_owned(), meta.clone());
                }
            }
            Some(CommentTree::object(tree.meta().clone(), fields, keys))
        }
        (OwnedValue::Array(before), OwnedValue::Array(sorted)) if recursive => {
            let mut items = Vec::with_capacity(sorted.len());
            for (i, (old_v, new_v)) in before.iter().zip(sorted.make_vec().iter_mut()).enumerate() {
                items.push(sort_keys_mapping(
                    old_v,
                    new_v,
                    tree.at_index(i),
                    true,
                    depth + 1,
                )?);
            }
            Some(CommentTree::array(tree.meta().clone(), items))
        }
        _ => Some(tree.clone()),
    }
}

/// The nodes a [`literal_fan_out`] through a `select` writes, which [`collect_write_targets`] does
/// not read (#10127).
#[cold]
#[inline(never)]
fn selected_targets(
    expr: &Expr,
    (value, tree): &ResultWithComments,
) -> Option<Vec<super::WriteTarget>> {
    let (path, literal) = literal_fan_out(expr)?;
    let paths = super::expand_iterated_targets(path, value, Some(tree), false)?;
    let literal_keys = super::LiteralKeys::of(literal, super::KeyWrite::Replace);
    Some(
        paths
            .into_iter()
            .map(|path| super::WriteTarget {
                path,
                kind: super::WriteKind::Set,
                fresh: true,
                copies: false,
                stage: 0,
                array_shape: super::ArrayWriteShape::None,
                literal_keys: literal_keys.clone(),
                spelled_keys: Vec::new(),
            })
            .collect(),
    )
}

/// Replay a write (`=`, `|=`, `del`, or field compound assignment) via `reconcile_presentation`,
/// followed by copied-node, appended-copy, alias-mark, and spelling propagation so non-literal RHS
/// reads keep source presentation without misattributing anchors or mutated values (#9171).
#[cold]
#[inline(never)]
fn reconcile_write_pair(
    expr: &Expr,
    input: &ResultWithComments,
    active_groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
) -> Option<ResultWithComments> {
    let (value, tree) = input;
    let mut result = evaluated(expr, value)?;
    if matches!(unwrap_paren_expr(expr), Expr::Builtin(Builtin::Del(_))) {
        if let (OwnedValue::Object(before), OwnedValue::Object(after)) = (value, &mut result) {
            if before.has_copied_merge() && after.contains_key("<<") {
                after.set_copied_merge(true);
            }
        }
    }
    let targets = if active_groups.is_empty() {
        collect_write_targets(expr, Some(value))
    } else {
        super::collect_write_targets_with_aliases(expr, Some(value), active_groups)
    }
    .or_else(|| selected_targets(expr, input))?;
    let mut meta = reconcile_presentation(value, tree, &result, &targets);
    if !matches!(unwrap_paren_expr(expr), Expr::Builtin(Builtin::Del(_))) {
        super::propagate_assign_copied_presentation(expr, &result, value, tree, &mut meta);
        super::propagate_appended_copy_presentation(expr, &result, value, tree, &mut meta);
        super::propagate_assign_alias_marks(
            expr,
            &result,
            Some((value, tree)),
            active_groups,
            &mut meta,
        );
        super::propagate_assign_spellings(expr, expr, &result, value, tree, &mut meta);
    }
    // #10127: a string key the literal spells is quoted in each node it is written to.
    if literal_fan_out(expr).is_some() {
        super::mark_string_keys(value, &result, &mut meta, &targets, || {
            super::holds_alias_mark(tree) || super::holds_merge_record(tree)
        });
    }
    Some((result, meta))
}

/// Replay a nested container update (`with(.a; del(.[0]))`, `with(.a; .x = 9 | .y = 8)`,
/// `with(.[0]; .x = 9)`) by tracing `filter` on the addressed child and splicing it into the
/// reconciled parent tree (#9171).
#[cold]
#[inline(never)]
fn trace_nested_update(
    expr: &Expr,
    path: &Expr,
    filter: &Expr,
    input: &ResultWithComments,
    active_groups: &[(Vec<OwnedValue>, Vec<Vec<OwnedValue>>)],
    depth: usize,
) -> Option<ResultWithComments> {
    let (value, tree) = input;
    if matches!(unwrap_paren_expr(path), Expr::Identity) {
        return trace_at_depth(filter, input, active_groups, depth + 1);
    }
    let steps = static_target_steps(path)?;
    let tree_steps = super::meta_path_to_tree_steps(&steps);
    let old_val = super::owned_value_at(value, &steps)?;
    let mut old_tree = tree;
    for step in &tree_steps {
        if old_tree.alias_name().is_some() || matches!(step, super::TreeStep::Key("<<")) {
            return None;
        }
        old_tree = match (old_tree, step) {
            (CommentTree::Object(_, fields, _), super::TreeStep::Key(k)) => fields.get(*k)?,
            (CommentTree::Array(_, items), super::TreeStep::Index(i)) => items.get(*i)?,
            _ => return None,
        };
    }
    if old_tree.alias_name().is_some() {
        return None;
    }
    let (child_val, child_tree) =
        trace_at_depth(filter, &(old_val.clone(), old_tree.clone()), &[], depth + 1)?;
    let result = evaluated(expr, value)?;
    if super::owned_value_at(&result, &steps) != Some(&child_val) {
        return None;
    }
    let targets = if active_groups.is_empty() {
        collect_write_targets(expr, Some(value))?
    } else {
        super::collect_write_targets_with_aliases(expr, Some(value), active_groups)?
    };
    let mut base = reconcile_presentation(value, tree, &result, &targets);
    let slot = super::comment_tree_at_path_mut(&mut base, &tree_steps)?;
    *slot = child_tree;
    Some((result, base))
}

/// Drop a document-level leading header or `---` preamble carried by a traced node before placing
/// it inside a constructed array or mapping (`.c = [pick(["a"])]`, `.c = {"k": pick(["a"])}`, #5003).
pub(super) fn strip_document_leading(tree: &mut CommentTree) {
    if tree.meta().head_is_header() {
        drop_head_comment(tree);
    }
    if tree.meta().preamble().is_some() {
        let cleared = tree.meta().with_preamble(None);
        tree.set_meta(cleared);
    }
}

/// Extract a mapping field's value tree, dropping the key's own `head_comment` and promoting any
/// `value_head`/`value_foot` onto the extracted value (#9171, #6334).
fn field_value_tree(tree: &CommentTree, key: &str) -> CommentTree {
    let mut field = tree.field(key).clone();
    let value_head = field.meta().value_head().to_vec();
    let value_foot = field.meta().value_foot().to_vec();
    if !value_head.is_empty() || !value_foot.is_empty() || !field.meta().head_comment().is_empty() {
        let foot = if value_foot.is_empty() {
            field.meta().foot_comment().to_vec()
        } else {
            value_foot
        };
        let meta = field
            .meta()
            .with_head_foot(value_head, foot)
            .with_value_head(Vec::new())
            .with_value_foot(Vec::new());
        *field.meta_mut() = meta;
    }
    field
}

/// Replay an array construction (`[to_entries]`, `[.a[0], .a[1]]`, `[.a[]]`) (#9258, #5003, #9171).
#[cold]
#[inline(never)]
fn trace_array(
    inner: &Expr,
    input: &ResultWithComments,
    depth: usize,
) -> Option<ResultWithComments> {
    let operands = array_operands(inner);
    let mut values = Vec::with_capacity(operands.len());
    let mut trees = Vec::with_capacity(operands.len());
    for operand in operands {
        if let Some(target) = iterated_static_target(operand) {
            let (target_val, target_tree) = trace_at_depth(&target, input, &[], depth + 1)?;
            match target_val {
                OwnedValue::Array(items) => {
                    for (idx, item) in items.iter().enumerate() {
                        let mut item_tree = target_tree.at_index(idx).clone();
                        strip_document_leading(&mut item_tree);
                        values.push(item.clone());
                        trees.push(item_tree);
                    }
                }
                OwnedValue::Object(map) => {
                    if map.has_shadows() {
                        return None;
                    }
                    for (key, item) in &map {
                        let mut item_tree = field_value_tree(&target_tree, key);
                        strip_document_leading(&mut item_tree);
                        values.push(item.clone());
                        trees.push(item_tree);
                    }
                }
                _ => return None,
            }
        } else {
            let (val, mut item_tree) = trace_at_depth(operand, input, &[], depth + 1)?;
            strip_document_leading(&mut item_tree);
            values.push(val);
            trees.push(item_tree);
        }
    }
    Some((
        OwnedValue::Array(values.into_iter().collect()),
        CommentTree::array(NodeMeta::empty(), trees),
    ))
}

/// Key text and [`KeyMeta`] of a computed mapping key read from a node (#9171). Keeps quoting,
/// explicit tag, declared anchor, and line comment (placed or deferred by
/// `defer_held_line_comments` and the emitter across scalars, block scalars, collections, and
/// later stages). Declines non-strings, `"<<"`, aliases, block-scalar keys, and head/foot comments.
#[cold]
#[inline(never)]
fn computed_key_entry(
    key_val: &OwnedValue,
    key_tree: &CommentTree,
) -> Option<(String, Option<KeyMeta>)> {
    let OwnedValue::String(text) = key_val else {
        return None;
    };
    let text = text.as_ref();
    let meta = key_tree.meta();
    if text == "<<"
        || key_tree.alias_name().is_some()
        || !meta.head_comment().is_empty()
        || !meta.foot_comment().is_empty()
        || !meta.value_head().is_empty()
        || !meta.value_foot().is_empty()
    {
        return None;
    }
    let style = match meta.style {
        // Plain stays plain: go-yaml may not call it `!!str` (`2020-01-01`, `0b11`).
        "" => "",
        quoted @ ("double" | "single") => quoted,
        _ => return None,
    };
    let key_meta = KeyMeta::with_properties(
        meta.comment.clone(),
        false,
        style,
        key_tree.declared_anchor().map(str::to_string),
        meta.tag().map(str::to_string),
    );
    Some((text.to_owned(), key_meta))
}

/// Note for a key traced by [`computed_key_entry`]: only a quoted or `!!str`-tagged node is a
/// string; a plain YAML scalar (like `2020-01-01` or `0b11`) stays unnoted so it stays plain
/// (#4136).
fn computed_key_note_of(key: &str, meta: Option<&KeyMeta>) -> Option<KeyNote> {
    if meta.is_some_and(|m| m.is_quoted() || m.is_str_tagged()) {
        string_key_note(key)
    } else {
        None
    }
}

/// Replay an object construction (`{"a": .b}`, `{"1": .a.k}`, `{1: .a.k}`, `{(.s): .n}`)
/// (#9299, #9171).
#[cold]
#[inline(never)]
fn trace_object(
    entries: &[ObjectEntry],
    input: &ResultWithComments,
    depth: usize,
) -> Option<ResultWithComments> {
    let mut values = IndexMap::new();
    let mut notes = KeyNotes::new();
    let mut trees = IndexMap::new();
    let mut keys = IndexMap::new();
    for (position, entry) in entries.iter().enumerate() {
        let (key_text, note, key_meta) = match &entry.key {
            ObjectKey::Literal(k) => (
                k.clone(),
                string_key_note(k),
                KeyMeta::new(None, false, KEY_STYLE_STRING),
            ),
            ObjectKey::Expr(k_expr) if is_closed_literal(k_expr) => {
                let alone = Expr::Object(vec![ObjectEntry {
                    key: ObjectKey::Expr(k_expr.clone()),
                    value: Expr::Literal(Literal::Null),
                }]);
                let OwnedValue::Object(map) = evaluated(&alone, &OwnedValue::Null)? else {
                    return None; // patchcov: coverage tolerate-line reason="unreachable: Expr::Object evaluates to an Object (#9299)"
                };
                let (k, _) = map.iter().next()?;
                let note = map.key_note(k).cloned();
                let meta = if matches!(note, Some(KeyNote::Str)) {
                    KeyMeta::new(None, false, KEY_STYLE_STRING)
                } else {
                    None
                };
                (k.to_owned(), note, meta)
            }
            ObjectKey::Expr(k_expr) => {
                let (kv, kt) = trace_at_depth(k_expr, input, &[], depth + 1)?;
                let (key, meta) = computed_key_entry(&kv, &kt)?;
                let note = computed_key_note_of(&key, meta.as_ref());
                (key, note, meta)
            }
            ObjectKey::Bare => return None, // patchcov: coverage tolerate-line reason="unreachable: supported() rejects ObjectKey::Bare (#9299)"
        };
        if values.contains_key(key_text.as_str()) {
            return None;
        }
        let (v, mut t) = trace_at_depth(&entry.value, input, &[], depth + 1)?;
        strip_document_leading(&mut t);
        as_mapping_entry(position, &v, &mut t);
        if let Some(meta) = key_meta {
            keys.insert(key_text.clone(), meta);
        }
        notes.push(&key_text, note);
        values.insert(key_text.clone(), v);
        trees.insert(key_text, t);
    }
    let mut values: ObjectMap = values.into();
    values.set_key_notes(notes);
    Some((
        OwnedValue::Object(values),
        CommentTree::object(NodeMeta::empty(), trees, keys),
    ))
}

/// The tree of a node `pivot` creates to pad a short row (#6102): a `null` with an empty spelling,
/// which yq prints as nothing (`-` with no value, `key:` bare) and `-o=json` as `null`.
fn pivot_padding() -> CommentTree {
    CommentTree::leaf(NodeMeta::empty().with_spelling(Some(String::new())))
}

/// `pivot` replayed from the cells' own nodes (#6102): every cell keeps its comment, style, anchor
/// and tag, the sequences and mapping it builds are new block nodes, and a cell the row lacks is
/// [`pivot_padding`]. The value is built by the authoritative evaluation, which the caller
/// compares with the traced one.
fn pivot_pair(expr: &Expr, input: &ResultWithComments) -> Option<ResultWithComments> {
    let (value, tree) = input;
    let OwnedValue::Array(rows) = value else {
        return None;
    };
    let result = evaluated(expr, value)?;
    // A cell of the row at `row` and position `at`, from the row's own tree.
    let cell = |row: usize, at: &dyn Fn(&CommentTree) -> CommentTree, present: bool| {
        if present {
            at(tree.at_index(row))
        } else {
            pivot_padding()
        }
    };
    let column = |cells: Vec<CommentTree>| CommentTree::array(NodeMeta::empty(), cells);
    match &result {
        OwnedValue::Array(columns) => {
            let mut trees = Vec::with_capacity(columns.len());
            for col in 0..columns.len() {
                let cells = rows
                    .iter()
                    .enumerate()
                    .map(|(row, item)| {
                        let present = matches!(item, OwnedValue::Array(r) if col < r.len());
                        cell(row, &|t| t.at_index(col).clone(), present)
                    })
                    .collect();
                trees.push(column(cells));
            }
            Some((result, CommentTree::array(NodeMeta::empty(), trees)))
        }
        OwnedValue::Object(columns) => {
            let mut fields = IndexMap::new();
            let mut keys = IndexMap::new();
            for key in columns.keys() {
                // The key is a new string node, so one that reads as another type stays quoted.
                if let Some(meta) = KeyMeta::new(None, false, KEY_STYLE_STRING) {
                    keys.insert(key.to_owned(), meta);
                }
                let cells = rows
                    .iter()
                    .enumerate()
                    .map(|(row, item)| {
                        let present = matches!(item, OwnedValue::Object(o) if o.contains_key(key));
                        cell(row, &|t| t.field(key).clone(), present)
                    })
                    .collect();
                fields.insert(key.to_owned(), column(cells));
            }
            Some((result, CommentTree::object(NodeMeta::empty(), fields, keys)))
        }
        _ => None,
    }
}

/// Whether a key rename gave the member `key` of `renamed` a string for a name, which decides
/// whether a plain key that reads as another type is quoted (`= "1"` is `"1":`, `= 1` is `1:`). A
/// rename notes a name that is any other scalar as [`KeyNote::Plain`] (#6547).
fn named_by_a_string(renamed: &ObjectMap, key: &str) -> bool {
    renamed.key_note(key) != Some(&KeyNote::Plain)
}

/// The tree of `new`, the document `old` became when a key rename gave some of its mapping members
/// new names (#6089): the same tree with each renamed member's field and key entry moved to the new
/// name, in the same position. `None` where the two differ in anything but the names (a member added
/// by the write, say), which the caller's plain route answers.
fn renamed_tree(
    old: &OwnedValue,
    new: &OwnedValue,
    tree: &CommentTree,
    depth: usize,
) -> Option<CommentTree> {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return None;
    }
    match (old, new) {
        (OwnedValue::Object(before), OwnedValue::Object(after)) => {
            if after.len() < before.len()
                || after
                    .iter()
                    .skip(before.len())
                    .any(|(k, v)| before.contains_key(k) || !matches!(v, OwnedValue::Null))
            {
                return None;
            }
            let mut fields = IndexMap::new();
            let mut keys = IndexMap::new();
            for ((old_key, old_value), (new_key, new_value)) in before.iter().zip(after.iter()) {
                let child = renamed_tree(old_value, new_value, tree.field(old_key), depth + 1)?;
                fields.insert(new_key.to_owned(), child);
                let meta = if old_key == new_key {
                    tree.key_meta(old_key).cloned()
                } else {
                    // A quoted key stays quoted; a plain one is a string key when it was given a
                    // string, so that it is quoted if it reads as another type.
                    let style = if !named_by_a_string(after, new_key) {
                        ""
                    } else if tree
                        .key_meta(old_key)
                        .is_some_and(|meta| meta.is_quoted() || meta.is_block())
                    {
                        tree.key_style(old_key)
                    } else {
                        KEY_STYLE_STRING
                    };
                    KeyMeta::with_alias(
                        tree.key_comment(old_key).map(str::to_string),
                        false,
                        style,
                        tree.key_anchor(old_key).map(str::to_string),
                        tree.key_tag(old_key).map(str::to_string),
                        tree.key_alias(old_key).map(str::to_string),
                    )
                };
                if let Some(meta) = meta {
                    keys.insert(new_key.to_owned(), meta);
                }
            }
            for (new_key, _) in after.iter().skip(before.len()) {
                fields.insert(new_key.to_owned(), CommentTree::empty());
                if named_by_a_string(after, new_key) {
                    mark_string_key(&mut keys, new_key);
                }
            }
            let meta = if before.is_empty() && !after.is_empty() && tree.style() == "flow" {
                tree.meta().with_style("")
            } else {
                tree.meta().clone()
            };
            Some(CommentTree::object(meta, fields, keys))
        }
        (OwnedValue::Array(before), OwnedValue::Array(after)) => {
            if before.len() != after.len() {
                return None;
            }
            let mut items = Vec::with_capacity(before.len());
            for (i, (old_item, new_item)) in before.iter().zip(after.iter()).enumerate() {
                items.push(renamed_tree(
                    old_item,
                    new_item,
                    tree.at_index(i),
                    depth + 1,
                )?);
            }
            Some(CommentTree::array(tree.meta().clone(), items))
        }
        (old, new) => (old == new).then(|| tree.clone()),
    }
}

/// The trees `--eval-all` prints the results of a lone key rename with (#8212): for each document,
/// a tree that marks as a string each key the rename gave a string name that reads as another type
/// once plain (`(.t | key) = "123"` is `"123": 2`, as yq prints it), or `None` where there is none
/// to mark. The owned-value route `--eval-all` takes keeps no tree, so such a key printed bare
/// (`123: 2`), an integer key where the filter wrote a string.
///
/// Only a filter that is one rename and nothing else, of a target [`rename_target`] takes, whose
/// new name is known without the document list: `=` of a closed literal, or `|=` of a filter the
/// replay may run ([`supported`]) on the key's own text, which is `.` there. A key is a renamed one
/// when the names of mapping members are the only difference between a document and its result,
/// position for position; a result that differs in anything else marks nothing. A key whose text
/// the rename kept, or that it gave a name that is not a string (`= 123`), is not marked: yq
/// prints both bare.
///
/// `docs` lists the documents the filter was evaluated over; it is called only for such a filter.
pub(super) fn eval_all_rename_trees(
    expr: &Expr,
    docs: impl FnOnce() -> Option<Vec<OwnedValue>>,
    results: &[OwnedValue],
) -> Option<Vec<Option<CommentTree>>> {
    let Expr::MetaAssign {
        target,
        slot: MetaSlot::KeyName,
        value: rhs,
        is_update,
    } = super::strip_parens(expr)
    else {
        return None;
    };
    let name_known = if *is_update {
        new_name_supported(rhs) && !mentions_env(rhs)
    } else {
        is_closed_literal(rhs)
    };
    if !name_known
        || !target
            .key_node_prefix()
            .is_some_and(|prefix| rename_target(&prefix))
    {
        return None;
    }
    let docs = docs().filter(|docs| docs.len() == results.len())?;
    Some(
        docs.iter()
            .zip(results)
            .map(|(doc, result)| {
                let mut tree = CommentTree::empty();
                mark_renamed_keys(doc, result, &mut tree, 0)?.then_some(tree)
            })
            .collect(),
    )
}

/// Mark in `tree` each key of `new` that a rename gave a string name that reads as another type
/// once plain, where `old` is the node before the rename (#8212), answering whether it marked any.
/// `None` where the two differ in anything but the names of mapping members, position for position.
fn mark_renamed_keys(
    old: &OwnedValue,
    new: &OwnedValue,
    tree: &mut CommentTree,
    depth: usize,
) -> Option<bool> {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return None; // patchcov: coverage tolerate-line reason="defensive: the owned-value bridge refuses a document nested deeper than MAX_NESTING_DEPTH (256), under this bound of 384, before the rename runs (#8212)"
    }
    let mut marked = false;
    match (old, new) {
        (OwnedValue::Object(before), OwnedValue::Object(after)) => {
            if before.len() != after.len() {
                return None;
            }
            for ((old_key, old_value), (new_key, new_value)) in before.iter().zip(after.iter()) {
                if old_key != new_key
                    && super::key_reads_as_non_string(new_key)
                    && named_by_a_string(after, new_key)
                {
                    tree.mark_key_as_string(new_key);
                    marked = true;
                }
                let mut child = CommentTree::empty();
                if mark_renamed_keys(old_value, new_value, &mut child, depth + 1)? {
                    *tree.field_mut_or_insert(new_key)? = child;
                    marked = true;
                }
            }
        }
        (OwnedValue::Array(before), OwnedValue::Array(after)) => {
            if before.len() != after.len() {
                return None;
            }
            for (i, (old_item, new_item)) in before.iter().zip(after.iter()).enumerate() {
                let mut child = CommentTree::empty();
                if mark_renamed_keys(old_item, new_item, &mut child, depth + 1)? {
                    *tree.item_mut_or_fill(i, after.len())? = child;
                    marked = true;
                }
            }
        }
        (old, new) => {
            if old != new {
                return None;
            }
        }
    }
    Some(marked)
}

/// The elements `flatten` keeps, with their trees, in order: those of the nested sequences' own
/// elements down to `depth` levels, and every other element as it stands (#5429).
fn flatten_pairs(
    value: &OwnedValue,
    tree: &CommentTree,
    depth: usize,
    values: &mut Vec<OwnedValue>,
    trees: &mut Vec<CommentTree>,
) -> Option<()> {
    // patchcov: coverage tolerate reason="unreachable: the first call holds a sequence (`flatten` of anything else raised in the authoritative evaluation, which decides before this tree is used) and a recursive call is made on one (#5429)"
    let OwnedValue::Array(items) = value else {
        return None;
    };
    // patchcov: coverage end
    for (i, item) in items.iter().enumerate() {
        match item {
            OwnedValue::Array(_) if depth > 0 => {
                flatten_pairs(item, tree.at_index(i), depth - 1, values, trees)?;
            }
            _ => {
                values.push(item.clone());
                trees.push(tree.at_index(i).clone());
            }
        }
    }
    Some(())
}

/// `pick(keys)` replayed from the document's own tree (#5003): the keys it lists that the mapping
/// holds (a key node matching a listed scalar by tag and text, #8262), or the elements at the indices it lists, in the listed order, each with the presentation
/// of its own node and, for a mapping, of its own key. The value is built here too, so the caller's
/// comparison with the authoritative result decides whether the tree is used (a repeated key, which
/// yq prints twice and a mapping cannot hold, is the plain route's).
fn pick_pair(keys: &Expr, input: &ResultWithComments) -> Option<ResultWithComments> {
    let (value, tree) = input;
    let lowered = yq_lower_omit_keys_meta(keys);
    let keys_owned = evaluated(&lowered, value)?;
    let map_keys: Vec<OwnedValue>;
    let keys: &[OwnedValue] = match &keys_owned {
        OwnedValue::Array(arr) => &arr[..],
        OwnedValue::Object(map) => {
            let mut flat = Vec::with_capacity(map.len() * 2);
            for (k, v) in map {
                flat.push(OwnedValue::String(k.into()));
                flat.push(v.clone());
            }
            map_keys = flat;
            &map_keys
        }
        _ => &[],
    };
    match value {
        OwnedValue::Object(members) => {
            let (mut out, tree) = if members.has_shadows() {
                pick_object_with_shadows(keys, members, tree)?
            } else {
                let mut picked = IndexMap::new();
                let mut fields = IndexMap::new();
                let mut key_metas = IndexMap::new();
                for key in keys {
                    // The first member whose key node matches the listed one (#8262).
                    let Some(wanted) = YqScalarNode::of_owned(key) else {
                        continue;
                    };
                    let Some((key, member)) = members.iter().find(|(name, _)| {
                        tree_key_node(tree, name).is_some_and(|k| k.matches(&wanted))
                    }) else {
                        continue;
                    };
                    // A member picked twice is printed twice, which a mapping cannot hold.
                    if picked.insert(key.to_owned(), member.clone()).is_some() {
                        return None;
                    }
                    fields.insert(key.to_owned(), tree.field(key).clone());
                    if let Some(meta) = tree.key_meta(key) {
                        key_metas.insert(key.to_owned(), meta.clone());
                    }
                }
                let mut out: ObjectMap = picked.into();
                keep_key_notes(&mut out, members);
                (
                    out,
                    CommentTree::object(tree.meta().clone(), fields, key_metas),
                )
            };
            if members.has_copied_merge() && out.contains_key("<<") {
                out.set_copied_merge(true);
            }
            Some((OwnedValue::Object(out), tree))
        }
        OwnedValue::Array(items) => {
            let mut picked = Vec::new();
            let mut children = Vec::new();
            for index in keys {
                let (OwnedValue::Int(index) | OwnedValue::NumberLiteral(NumberRepr::Int(index), _)) =
                    index
                else {
                    return None;
                };
                let index = usize::try_from(*index).ok()?;
                let Some(item) = items.get(index) else {
                    continue;
                };
                picked.push(item.clone());
                children.push(tree.at_index(index).clone());
            }
            Some((
                OwnedValue::Array(picked.into_iter().collect()),
                CommentTree::array(tree.meta().clone(), children),
            ))
        }
        _ => None,
    }
}

/// [`pick_pair`] for a mapping with repeated keys (#6674): walk every occurrence in document
/// order so the first matching entry keeps its own value, key node and presentation without
/// carrying shadows from unpicked occurrences.
#[cold]
#[inline(never)]
fn pick_object_with_shadows(
    keys: &[OwnedValue],
    members: &ObjectMap,
    tree: &CommentTree,
) -> Option<(ObjectMap, CommentTree)> {
    let mut totals = KeyCounts::default();
    for (name, _) in members.occurrences() {
        totals.bump(name);
    }
    let notes = members.occurrence_notes();
    let mut picked = IndexMap::new();
    let mut fields = IndexMap::new();
    let mut key_metas = IndexMap::new();
    let mut picked_notes = KeyNotes::new();
    for key in keys {
        let Some(wanted) = YqScalarNode::of_owned(key) else {
            continue;
        };
        let mut seen = KeyCounts::default();
        for (idx, (name, member)) in members.occurrences().enumerate() {
            let ordinal = seen.bump(name);
            let total = totals.of(name);
            let (own_key_tree, val_tree) = if ordinal + 1 < total {
                if tree.key_meta(name).map_or(0, KeyMeta::shadow_count) == total - 1 {
                    (
                        tree.shadow_key(name, ordinal),
                        tree.shadow_field(name, ordinal),
                    )
                } else {
                    (CommentTree::shared_empty(), CommentTree::shared_empty())
                }
            } else {
                (tree, tree.field(name))
            };
            if matches!(
                notes.get(idx).copied().flatten(),
                Some(KeyNote::Alias | KeyNote::Collection(_))
            ) {
                continue;
            }
            if !tree_key_node(own_key_tree, name).is_some_and(|k| k.matches(&wanted)) {
                continue;
            }
            // A member picked twice is printed twice, which a mapping cannot hold.
            if picked.insert(name.to_owned(), member.clone()).is_some() {
                return None;
            }
            fields.insert(name.to_owned(), val_tree.clone());
            // Strip shadows so the picked single occurrence never inherits unpicked siblings.
            if let Some(meta) = KeyMeta::with_alias(
                own_key_tree.key_comment(name).map(str::to_string),
                own_key_tree.key_comment_if_value_absent(name).is_some(),
                own_key_tree.key_style(name),
                own_key_tree.key_anchor(name).map(str::to_string),
                own_key_tree.key_tag(name).map(str::to_string),
                own_key_tree.key_alias(name).map(str::to_string),
            ) {
                key_metas.insert(name.to_owned(), meta);
            }
            if !notes.is_empty() {
                picked_notes.push(name, notes[idx].cloned());
            }
            break;
        }
    }
    let mut out: ObjectMap = picked.into();
    if !notes.is_empty() {
        out.set_key_notes(picked_notes);
    }
    Some((
        out,
        CommentTree::object(tree.meta().clone(), fields, key_metas),
    ))
}

/// The node of the mapping key `key` as yq's `omit`/`pick` compare it (#8262): the key's text under
/// its explicit tag, or as quoted (a string) or plain (what the text resolves to). `None` for a key
/// that is an alias, which no listed scalar matches.
fn tree_key_node<'a>(tree: &CommentTree, key: &'a str) -> Option<YqScalarNode<'a>> {
    if tree.key_alias(key).is_some() {
        return None;
    }
    Some(YqScalarNode::of_document(
        key,
        tree.key_tag(key),
        matches!(tree.key_style(key), "" | KEY_STYLE_PLAIN_MERGE),
    ))
}

/// Whether `expr` is a pure `omit(keys)` argument that [`omit_pair`] can evaluate against the
/// input value without variables, side effects, or node-context reads (#8266).
fn omit_keys_supported(expr: &Expr) -> bool {
    if is_closed_literal(expr) {
        return true;
    }
    match expr {
        Expr::Identity | Expr::Builtin(Builtin::Length) => true,
        Expr::Array(inner) => {
            matches!(inner.as_ref(), Expr::Builtin(Builtin::Empty)) || omit_keys_supported(inner)
        }
        Expr::Paren(inner) | Expr::Negate(inner) => omit_keys_supported(inner),
        Expr::Comma(parts) => parts.iter().all(omit_keys_supported),
        Expr::Arithmetic { left, right, .. } => {
            omit_keys_supported(left) && omit_keys_supported(right)
        }
        Expr::Pipe(stages) => stages.iter().all(omit_keys_supported),
        Expr::MetaAssign {
            target,
            slot,
            value,
            ..
        } if !matches!(slot, MetaSlot::KeyName | MetaSlot::Tag) => {
            matches!(target.as_ref(), Expr::Identity) && omit_keys_supported(value)
        }
        _ => false,
    }
}

/// `omit(KEYS)` over `input`: every member whose key is not listed, or every item of a sequence
/// whose index is not (#6906). What stays is the document's own node, key and all, as for
/// [`pick_pair`]: its comments, style, anchor and tag come with it, and so do the document's head
/// comment and the keys'. A key is listed when a listed scalar matches its node by tag and text, as
/// yq's `omitMap` compares them (#8262, [`tree_key_node`]). A value that differs from the
/// authoritative result is the plain route's, which the caller checks.
fn omit_pair(keys: &Expr, input: &ResultWithComments) -> Option<ResultWithComments> {
    let (value, tree) = input;
    let lowered = yq_lower_omit_keys_meta(keys);
    let keys_owned = evaluated(&lowered, value)?;
    let map_keys: Vec<OwnedValue>;
    let keys: &[OwnedValue] = match &keys_owned {
        OwnedValue::Array(arr) => &arr[..],
        OwnedValue::Object(map) => {
            let mut flat = Vec::with_capacity(map.len() * 2);
            for (k, v) in map {
                flat.push(OwnedValue::String(k.into()));
                flat.push(v.clone());
            }
            map_keys = flat;
            &map_keys
        }
        _ => &[],
    };
    match value {
        OwnedValue::Object(members) => {
            // A member goes when its key node matches a listed one, by tag and text (#8262).
            let listed: Vec<_> = keys.iter().filter_map(YqScalarNode::of_owned).collect();
            let mut kept = IndexMap::new();
            let mut fields = IndexMap::new();
            let mut key_metas = IndexMap::new();
            for (key, member) in members {
                if tree_key_node(tree, key).is_some_and(|k| listed.iter().any(|l| l.matches(&k))) {
                    continue;
                }
                kept.insert(key.to_owned(), member.clone());
                fields.insert(key.to_owned(), tree.field(key).clone());
                if let Some(meta) = tree.key_meta(key) {
                    key_metas.insert(key.to_owned(), meta.clone());
                }
            }
            let mut out: ObjectMap = kept.into();
            if members.has_copied_merge() && out.contains_key("<<") {
                out.set_copied_merge(true);
            }
            Some((
                OwnedValue::Object(out),
                CommentTree::object(tree.meta().clone(), fields, key_metas),
            ))
        }
        OwnedValue::Array(items) => {
            let mut listed = std::collections::BTreeSet::new();
            // Only a non-negative integer spelled in plain decimal removes anything (#4257, #8013).
            listed.extend(keys.iter().filter_map(yq_omit_sequence_index));
            let mut kept = Vec::new();
            let mut children = Vec::new();
            for (index, item) in items.iter().enumerate() {
                if listed.contains(&index) {
                    continue;
                }
                kept.push(item.clone());
                children.push(tree.at_index(index).clone());
            }
            Some((
                OwnedValue::Array(kept.into_iter().collect()),
                CommentTree::array(tree.meta().clone(), children),
            ))
        }
        _ => None,
    }
}

/// yq's `UpdateAttributesFrom` on the comments of a node a `*` assigns onto (#4380): the head, foot
/// and line comment of `right` replace those of `left` when it has them. A mapping entry's head and
/// foot comments are its key's, so this is the key's attribute assignment too.
pub(super) fn assigned_comments(left: &NodeMeta, right: &NodeMeta) -> NodeMeta {
    let head_from = if right.head_comment().is_empty() {
        left
    } else {
        right
    };
    let foot = if right.foot_comment().is_empty() {
        left.foot_comment().to_vec()
    } else {
        right.foot_comment().to_vec()
    };
    let mut meta = left.with_head_foot_of(head_from.head_comment().to_vec(), foot, head_from);
    if right.comment.as_deref().is_some_and(|c| !c.is_empty()) {
        meta.comment.clone_from(&right.comment);
    }
    meta
}

/// `tree` with the comments of its own node assigned from `right` over `left` (yq's
/// `UpdateAttributesFrom`, #4380): its head, foot and line comment are the right node's where it has
/// them and the left's where not.
fn with_assigned_comments(mut tree: CommentTree, left: &NodeMeta, right: &NodeMeta) -> CommentTree {
    let assigned = assigned_comments(left, right);
    let meta = tree.meta().with_head_foot_of(
        assigned.head_comment().to_vec(),
        assigned.foot_comment().to_vec(),
        &assigned,
    );
    let mut meta = meta;
    meta.comment.clone_from(&assigned.comment);
    *tree.meta_mut() = meta;
    tree
}

/// What a scalar `*` assigns onto: the left node, its comments overridden by the right's, and the
/// right's style where the left has none (yq: `if n.Style == 0 { n.Style = other.Style }`).
fn assigned_scalar(left: &NodeMeta, right: &NodeMeta) -> NodeMeta {
    let meta = assigned_comments(left, right);
    if left.style.is_empty() && !right.style.is_empty() {
        meta.with_style(right.style)
    } else {
        meta
    }
}

/// yq's `getComments` (#4380): the merged document's head comment and leading block are the left
/// one's when it has either, the right one's when not, and its foot comment likewise.
fn merged_root(mut tree: CommentTree, left: &NodeMeta, right: &NodeMeta) -> CommentTree {
    let head_from = if left.head_comment().is_empty() && left.preamble().is_none() {
        right
    } else {
        left
    };
    let foot = if left.foot_comment().is_empty() {
        right.foot_comment().to_vec()
    } else {
        left.foot_comment().to_vec()
    };
    let meta = tree
        .meta()
        .with_head_foot_of(head_from.head_comment().to_vec(), foot, head_from)
        .with_preamble(head_from.preamble().map(str::to_string));
    *tree.meta_mut() = meta;
    tree
}

/// Gives each key of `out`, whose members come from `members`, the note it has there (#6547).
fn keep_key_notes(out: &mut ObjectMap, members: &ObjectMap) {
    if members.key_notes().is_some() {
        let mut notes = KeyNotes::new();
        for key in out.keys() {
            notes.push(key, members.key_note(key).cloned());
        }
        out.set_key_notes(notes);
    }
}

/// One entry of a sum `left + right`: the entry of the left mapping it stands at, and the entry of
/// the right one whose value it has. Each is counted among the entries of its key on that side.
struct AddedEntry {
    left: Option<usize>,
    right: Option<usize>,
}

/// The entries of `l + r` for each key that has more than one and that `r` wrote to (#5429, #6547).
/// The evaluator's own `+` finds them, over copies whose values are the numbers of their entries.
fn added_entries(l: &ObjectMap, r: &ObjectMap) -> Option<IndexMap<String, Vec<AddedEntry>>> {
    let held = l.occurrence_len();
    let mut ordinals = Vec::with_capacity(held + r.occurrence_len());
    let mut numbered = |map: &ObjectMap| {
        let mut copy = ObjectMap::with_capacity(map.len());
        let mut seen = KeyCounts::default();
        for (key, _) in map.occurrences() {
            copy.push_occurrence(key.to_string(), OwnedValue::Int(ordinals.len() as i64));
            ordinals.push(seen.bump(key));
        }
        copy.set_key_notes(map.key_notes().cloned().unwrap_or_default());
        Expr::tracked_value(OwnedValue::Object(copy))
    };
    let (left, right) = (numbered(l), numbered(r));
    let sum = Expr::arithmetic(ArithOp::Add, left, right);
    let OwnedValue::Object(sum) = evaluated(&sum, &OwnedValue::Null)? else {
        return None;
    };
    let mut added: IndexMap<String, Vec<AddedEntry>> = IndexMap::new();
    for (at, (key, from)) in sum.occurrences().enumerate() {
        let OwnedValue::Int(from) = from else {
            return None;
        };
        let from = usize::try_from(*from).ok()?;
        added.entry(key.to_string()).or_default().push(AddedEntry {
            left: (at < held).then(|| ordinals[at]),
            right: (from >= held).then(|| ordinals[from]),
        });
    }
    added.retain(|_, entries| entries.len() > 1 && entries.iter().any(|e| e.right.is_some()));
    Some(added)
}

/// One side of a sum: its tree, and the notes of each key's entries.
struct AddedSide<'a> {
    tree: &'a CommentTree,
    notes: HashMap<&'a str, Vec<Option<&'a KeyNote>>>,
}

impl<'a> AddedSide<'a> {
    fn new(map: &'a ObjectMap, tree: &'a CommentTree) -> Self {
        let held = map.occurrence_notes();
        let mut notes: HashMap<&str, Vec<_>> = HashMap::new();
        for (at, (key, _)) in map.occurrences().enumerate() {
            let note = held.get(at).copied().flatten();
            notes.entry(key).or_default().push(note);
        }
        Self { tree, notes }
    }

    /// The trees the entry `ordinal` of `key` is read from, as the writer does: its value's, and
    /// the one that holds its key's record.
    fn entry(&self, key: &str, ordinal: usize) -> (&'a CommentTree, &'a CommentTree) {
        let notes = self.notes.get(key).map_or(&[][..], Vec::as_slice);
        if record_wearer(self.tree, key, notes) == Some(ordinal) {
            return (self.tree.field(key), self.tree);
        }
        // A tree that kept another number of earlier entries says nothing of one.
        let kept = self.tree.key_meta(key).map_or(0, KeyMeta::shadow_count);
        let at = if kept + 1 == notes.len() {
            ordinal
        } else {
            usize::MAX
        };
        (
            self.tree.shadow_field(key, at),
            self.tree.shadow_key(key, at),
        )
    }
}

/// The tree of `key`'s value and the key's record in a sum that has the `entries` for it, each with
/// what its own side wrote. `None` where an earlier entry's key is an alias, whose mark only the
/// record of the last entry can hold: the left side's record stays then, and the writer gives it to
/// the entry it is of.
fn added_entries_tree(
    key: &str,
    entries: &[AddedEntry],
    left: &AddedSide<'_>,
    right: &AddedSide<'_>,
    noted: bool,
) -> Option<(CommentTree, IndexMap<String, KeyMeta>)> {
    let trees = |entry: &AddedEntry| {
        (
            entry.left.map(|at| left.entry(key, at)),
            entry.right.map(|at| right.entry(key, at)),
        )
    };
    let key_holder = |entry: &AddedEntry| match trees(entry) {
        (Some((_, holder)), _) | (None, Some((_, holder))) => holder,
        (None, None) => left.tree,
    };
    let (last, earlier) = entries.split_last()?;
    if earlier
        .iter()
        .any(|e| key_holder(e).key_alias(key).is_some())
    {
        return None;
    }
    let value_tree = |entry: &AddedEntry| match trees(entry) {
        // The right value is the entry, under the left key's comments (#5429).
        (Some((left, _)), Some((right, _))) => {
            let mut child = right.clone();
            let left = left.meta();
            *child.meta_mut() = child.meta().with_head_foot_of(
                left.head_comment().to_vec(),
                left.foot_comment().to_vec(),
                left,
            );
            child
        }
        (Some((value, _)), None) | (None, Some((value, _))) => value.clone(),
        (None, None) => CommentTree::empty(),
    };
    let mut shadows: Vec<CommentTree> = earlier
        .iter()
        .map(|entry| KeyMeta::shadow_leaf(value_tree(entry)))
        .collect();
    // Where the keys' types tell the entries apart, the writer has to see that each has its record.
    if !noted && shadows.iter().all(CommentTree::says_nothing) {
        shadows.clear();
    }
    let holder = key_holder(last);
    let own = KeyMeta::with_shadows(
        holder.key_comment(key).map(str::to_string),
        false,
        holder.key_style(key),
        holder.key_anchor(key).map(str::to_string),
        holder.key_tag(key).map(str::to_string),
        holder.key_alias(key).map(str::to_string),
        shadows,
    );
    let mut record: IndexMap<String, KeyMeta> =
        own.into_iter().map(|own| (key.to_string(), own)).collect();
    let shadow_keys = earlier
        .iter()
        .map(|entry| KeyMeta::shadow_key_leaf(key, key_holder(entry).key_meta(key).cloned()))
        .collect();
    KeyMeta::record_shadow_keys(
        &mut record,
        IndexMap::from([(key.to_string(), shadow_keys)]),
    );
    Some((value_tree(last), record))
}

/// The style, explicit tag and anchor of a mapping key after `*` merges two mappings that both
/// have it: yq copies the right key node over the left one, as [`copied_scalar_presentation`] does
/// for a value (#9282). The anchor is the right key's, so `&p k` merged with `k` is `k`.
///
/// `None` keeps the left key as it is, for a `<<` merge key or an alias key, and for a string key
/// under a `KeyNote::Text` right key (`with_entries(.key = "true")`, #2802). Document and literal
/// plain keys carry `KeyNote::Plain`, so `1:` over `"1":` and `&l1 null` over `'null'` copy the
/// right key (#9299).
fn copied_key<'a>(
    key: &str,
    left: &'a CommentTree,
    left_note: Option<&KeyNote>,
    right: &'a CommentTree,
    right_note: Option<&KeyNote>,
    clobber_tags: bool,
) -> Option<(&'static str, Option<String>, Option<String>)> {
    let special = |tree: &CommentTree| {
        tree.key_style(key) == KEY_STYLE_PLAIN_MERGE
            || tree.key_alias(key).is_some()
            || matches!(
                tree.key_tag(key),
                Some("!!merge" | "tag:yaml.org,2002:merge")
            )
    };
    if special(left) || special(right) {
        return None;
    }
    // A key's style: `Leaf` has no tree of its own (`Plain` => bare, else string); a plain key
    // noted `Str` (`with_entries(.key = "1")`) is likewise a built string (#6547, #9299).
    let style_of = |tree: &CommentTree, note: Option<&KeyNote>| match tree {
        CommentTree::Leaf(_) if note == Some(&KeyNote::Plain) => "",
        CommentTree::Leaf(_) => KEY_STYLE_STRING,
        _ => match (tree.key_style(key), note) {
            ("", Some(KeyNote::Str)) if tree.key_tag(key).is_none() => KEY_STYLE_STRING,
            (style, _) => style,
        },
    };
    // A key's type is its tag's, else `!!str` when quoted and what its text reads as when plain; a
    // custom tag does not count, so it is the text's.
    let type_of = |tree: &'a CommentTree, note: Option<&KeyNote>| -> &'a str {
        match tree.key_tag(key) {
            Some(tag) if !is_custom_tag(tag) => tag,
            None if matches!(
                style_of(tree, note),
                "single" | "double" | "literal" | "folded" | KEY_STYLE_STRING
            ) =>
            {
                "!!str"
            }
            _ => go_yaml_resolved_tag(key),
        }
    };
    let right_type = type_of(right, right_note);
    if matches!(right_note, Some(KeyNote::Text))
        && style_of(right, right_note).is_empty()
        && right.key_tag(key).is_none()
        && right_type != "!!str"
        && type_of(left, left_note) == "!!str"
    {
        return None;
    }
    let plain =
        matches!(style_of(left, left_note), "" | KEY_STYLE_STRING) && left.key_tag(key).is_none();
    let takes_style = copy_takes_style(plain, type_of(left, left_note), right_type);
    let style = if takes_style {
        style_of(right, right_note)
    } else {
        style_of(left, left_note)
    };
    let tag = copied_tag_with_clobber(
        left.key_tag(key).filter(|tag| is_custom_tag(tag)),
        right.key_tag(key),
        left.key_tag(key),
        takes_style,
        clobber_tags,
        right_type,
    );
    // A custom tag already says how the key reads, so a built string under one is written bare.
    let style = if style == KEY_STYLE_STRING && tag.is_some_and(is_custom_tag) {
        ""
    } else {
        style
    };
    Some((
        style,
        tag.map(str::to_string),
        right.key_anchor(key).map(str::to_string),
    ))
}

fn merged_container_tag(
    left: Option<&str>,
    right: Option<&str>,
    clobber_tags: bool,
    default_tag: Option<&str>,
) -> Option<String> {
    let left_custom = left.is_some_and(is_custom_tag);
    if clobber_tags && left_custom {
        right.or(default_tag).map(str::to_string)
    } else if !left_custom && right.is_some_and(is_custom_tag) {
        right.map(str::to_string)
    } else {
        left.map(str::to_string)
    }
}

/// The tree of the sequence `left - right` (#6933): yq takes the items out of a copy of the left
/// node, so that node keeps its anchor, tag, flow style and comments and each item left keeps its
/// own. `None` where the operands are not two sequences.
fn subtracted_tree(
    left: &ResultWithComments,
    right: &ResultWithComments,
    result: &OwnedValue,
) -> Option<CommentTree> {
    let items = left.0.as_array()?;
    let kept = yq_array_sub_indices(items, right.0.as_array()?);
    let mut meta = left.1.meta().clone();
    if kept.is_empty() && meta.style != "flow" {
        // A block sequence left with no item prints as `[]`, without the comment of its key's line.
        meta.style = "flow";
        meta.comment = None;
    }
    (result.as_array()?.len() == kept.len()).then(|| {
        let children = kept.iter().map(|&i| left.1.at_index(i).clone());
        CommentTree::array(meta, children.collect())
    })
}

fn merge_tree(
    left: &ResultWithComments,
    right: &ResultWithComments,
    result: &OwnedValue,
    deep: bool,
    flags: MergeFlags,
    depth: usize,
) -> Option<CommentTree> {
    if depth >= MAX_VALUE_TREE_DEPTH {
        return None;
    }
    let (lv, lt) = left;
    let (rv, rt) = right;
    // #7070: a null right operand (`.a + null`, `.a + .absent`, `.a * null`) leaves the left node as it
    // is, and yq answers that node itself, so it keeps its flow style and comments (`['dog']`, not a
    // block sequence). A scalar has no collection style to lose, and is the plain case below.
    if rv.is_null() && matches!(lv, OwnedValue::Array(_) | OwnedValue::Object(_)) && result == lv {
        return Some(lt.clone());
    }
    if let (OwnedValue::Array(l), OwnedValue::Array(r)) = (lv, rv) {
        // An empty left array is no node to keep: `*`, `*+` and `*d` answer the right one as it is
        // (`[]` merged with `[1]` prints a block sequence in yq, not the `[]`'s flow style).
        if deep
            && l.is_empty()
            && !flags.only_new
            && !flags.only_existing
            && !flags.deep_merge_arrays
            && (!flags.append_arrays || !lt.meta().tag().is_some_and(is_custom_tag))
        {
            return (result == rv).then(|| {
                let mut out = rt.clone();
                if !flags.clobber_tags && lt.meta().tag().is_some_and(is_custom_tag) {
                    out.set_meta(out.meta().with_tag(lt.meta().tag().map(str::to_string)));
                }
                out
            });
        }
        // `n` keeps an existing array when `+` disables `d` (`*n`, `*+n`, `*+dn`, `*+n?`, `*+dn?`).
        if deep && flags.only_new && (!flags.deep_merge_arrays || flags.append_arrays) {
            return (result == lv).then(|| lt.clone());
        }
        if !deep || flags.append_arrays {
            // `+`, and `*+` (#6900): the result is the left items and then the right ones. They append
            // to the left node, which keeps its `&anchor`; a merge that replaces or rebuilds one does not.
            let OwnedValue::Array(out) = result else {
                return None;
            };
            if out.len() != l.len() + r.len() {
                return None;
            }
            let children = (0..l.len())
                .map(|i| lt.at_index(i).clone())
                .chain((0..r.len()).map(|i| rt.at_index(i).clone()))
                .collect();
            // #7070: an empty flow sequence `[]` that `+` fills becomes a block sequence in yq
            // (`a: []` with `.a + ["z"]` is `- z`), keeping any anchor (`&anc\n- z`).
            let mut meta = lt.meta().clone();
            if l.is_empty() && !out.is_empty() && meta.style == "flow" {
                meta.style = "";
                meta.comment = None;
            }
            return Some(CommentTree::array(meta, children));
        }
        if flags.deep_merge_arrays {
            // `*d` (#6900): the arrays merge by index, an element on both sides merging as the
            // values do and an element on one side keeping its own presentation.
            let OwnedValue::Array(out) = result else {
                return None;
            };
            if out.len() != l.len().max(r.len()) {
                return None;
            }
            let mut children = Vec::with_capacity(out.len());
            for (i, value) in out.iter().enumerate() {
                children.push(match (l.get(i), r.get(i)) {
                    (Some(lvalue), Some(rvalue)) => merge_tree(
                        &(lvalue.clone(), lt.at_index(i).clone()),
                        &(rvalue.clone(), rt.at_index(i).clone()),
                        value,
                        true,
                        flags,
                        depth + 1,
                    )?,
                    (Some(_), None) => lt.at_index(i).clone(),
                    (None, Some(rvalue)) if flags.only_existing && value != rvalue => {
                        CommentTree::empty()
                    }
                    (None, Some(_)) => rt.at_index(i).clone(),
                    (None, None) => return None,
                });
            }
            let mut meta = if flags.only_new {
                lt.meta().clone()
            } else {
                let tag = merged_container_tag(
                    lt.meta().tag(),
                    rt.meta().tag(),
                    flags.clobber_tags,
                    Some("!!seq"),
                );
                lt.meta().without_declared_anchor().with_tag(tag)
            };
            if l.is_empty() && !out.is_empty() && meta.style == "flow" {
                meta.style = "";
                meta.comment = None;
                if meta.tag().is_some_and(|t| !is_custom_tag(t)) {
                    meta = meta.with_tag(None);
                }
            }
            return Some(CommentTree::array(meta, children));
        }
        // An array the merge replaces keeps the left node's own presentation (a flow style, a
        // comment) around the right items, whose presentation they bring along.
        if result == rv {
            let children = (0..r.len()).map(|i| rt.at_index(i).clone()).collect();
            let tag =
                merged_container_tag(lt.meta().tag(), rt.meta().tag(), flags.clobber_tags, None);
            return Some(CommentTree::array(
                assigned_comments(&lt.meta().without_declared_anchor(), rt.meta()).with_tag(tag),
                children,
            ));
        }
        // A `*?` result that is not the right array is not modelled; a plain `*` keeps the right
        // tree below, as it did before the flags were followed.
        if flags.only_existing {
            return None;
        }
    }
    // #7070: a scalar appended to a sequence (`.a + "z"`, `.a += 5`) takes the style of the
    // sequence's first element, as yq copies that node's `Style` onto the new one: `['x']` and `"z"`
    // is `['x', 'z']`, `[x, 'y']` and `"z"` is `[x, 'y', z]`, and a literal or folded block copies
    // its block style (`|-` / `>-`). yq also quotes a number or a boolean this way (`['x', '5']`),
    // which the leaf renderer does not do for a non-string value: recorded in the limitations page.
    if let (OwnedValue::Array(l), OwnedValue::Array(out)) = (lv, result) {
        if !deep
            && out.len() == l.len() + 1
            && !matches!(
                rv,
                OwnedValue::Array(_) | OwnedValue::Object(_) | OwnedValue::Null
            )
        {
            if l.is_empty() {
                // `[] + scalar` becomes a block sequence (`a: []` with `.a + "z"` is `- z`,
                // `a: []\nb: 'q'` with `.a + .b` is `- 'q'`), keeping any anchor on `a`.
                let mut meta = lt.meta().clone();
                if meta.style == "flow" {
                    meta.style = "";
                    meta.comment = None;
                }
                return Some(CommentTree::array(meta, vec![rt.clone()]));
            }
            let style = lt.at_index(0).style();
            // The scalar keeps what it carries (an anchor, a comment) and takes the style; the
            // copied `Style` overwrites yq's tagged-style bit too, so an explicit tag is not kept.
            let appended = if matches!(
                style,
                "" | "flow" | "single" | "double" | "literal" | "folded"
            ) {
                // A flow style means nothing to a scalar, which is then plain.
                let style = if style == "flow" { "" } else { style };
                CommentTree::leaf(rt.meta().with_style(style).with_tag(None))
            } else {
                rt.clone()
            };
            let children = (0..l.len())
                .map(|i| lt.at_index(i).clone())
                .chain(core::iter::once(appended))
                .collect();
            return Some(CommentTree::array(lt.meta().clone(), children));
        }
    }
    if let (OwnedValue::Object(l), OwnedValue::Object(r), OwnedValue::Object(out)) =
        (lv, rv, result)
    {
        let mut fields = IndexMap::new();
        let mut keys = IndexMap::new();
        let added = (!deep && out.has_shadows())
            .then(|| added_entries(l, r))
            .flatten()
            .unwrap_or_default();
        let sides = (!added.is_empty()).then(|| (AddedSide::new(l, lt), AddedSide::new(r, rt)));
        for (key, value) in out {
            let lvalue = l.get(key);
            let rvalue = r.get(key);
            // #8766: when `+` or `*` overwrites or deep-merges a copied YAML merge `"<<"` with
            // a non-merge literal (`!out.has_copied_merge()`), drop the stale plain-merge key
            // style/tag and alias mark so YAML output quotes `"<<":` instead of splicing it.
            let merge_dropped = key == "<<"
                && !out.has_copied_merge()
                && (l.has_copied_merge() || r.has_copied_merge());
            // `+` leaves a key with several entries, each written by one of the sides.
            let entries = added.get(key);
            let written = entries.zip(sides.as_ref());
            if let Some((mut child, record)) = written.and_then(|(entries, (left, right))| {
                added_entries_tree(key, entries, left, right, out.key_notes().is_some())
            }) {
                if merge_dropped && matches!(child.meta().anchor, Some(AnchorMark::Aliases(_))) {
                    child.meta_mut().clear_alias_mark();
                }
                fields.insert(key.to_owned(), child);
                for (key, record) in record {
                    let kept = if merge_dropped {
                        record.without_plain_merge()
                    } else {
                        Some(record)
                    };
                    keys.extend(kept.map(|kept| (key, kept)));
                }
                continue;
            }
            let mut child = match (lvalue, rvalue) {
                (Some(lvalue), Some(rvalue)) if deep => merge_tree(
                    &(lvalue.clone(), lt.field(key).clone()),
                    &(rvalue.clone(), rt.field(key).clone()),
                    value,
                    true,
                    flags,
                    depth + 1,
                )?,
                // An alias key beside the right side's key of that text.
                (Some(_), Some(_)) if entries.is_some() => lt.field(key).clone(),
                // `+` of two mappings: the right value is the entry, under the left key's comments.
                (Some(_), Some(_)) => {
                    let mut child = rt.field(key).clone();
                    let left = lt.field(key).meta();
                    let meta = child.meta().with_head_foot_of(
                        left.head_comment().to_vec(),
                        left.foot_comment().to_vec(),
                        left,
                    );
                    *child.meta_mut() = meta;
                    child
                }
                (_, Some(_)) => rt.field(key).clone(),
                (Some(_), None) => lt.field(key).clone(),
                _ => return None,
            };
            // A right value that replaces the left one, or a merge of the two, leaves the left key's
            // head and foot comments and the value's line comment where the right ones are empty.
            let mut child = match (deep && !flags.only_new, lvalue, rvalue) {
                (true, Some(_), Some(_))
                    if matches!(value, OwnedValue::Array(a) if !a.is_empty())
                        && child.style() != "flow" =>
                {
                    let assigned = assigned_comments(lt.field(key).meta(), rt.field(key).meta());
                    let meta = child.meta().with_head_foot_of(
                        assigned.head_comment().to_vec(),
                        assigned.foot_comment().to_vec(),
                        &assigned,
                    );
                    *child.meta_mut() = meta;
                    child
                }
                (true, Some(_), Some(_)) => {
                    with_assigned_comments(child, lt.field(key).meta(), rt.field(key).meta())
                }
                _ => child,
            };
            if merge_dropped && matches!(child.meta().anchor, Some(AnchorMark::Aliases(_))) {
                child.meta_mut().clear_alias_mark();
            }
            fields.insert(key.to_owned(), child);
            let key_tree = if lvalue.is_some() { lt } else { rt };
            // #9282: a `*` over a key both sides have copies the right key node over the left's.
            let copies_key =
                deep && !flags.only_new && !merge_dropped && lvalue.is_some() && rvalue.is_some();
            let copied_key = if copies_key {
                copied_key(
                    key,
                    lt,
                    l.key_note(key),
                    rt,
                    r.key_note(key),
                    flags.clobber_tags,
                )
            } else {
                None
            };
            // The key's own line comment: the right one's replaces the left's in a `*`, and the left
            // key stays in a `+`.
            let key_comment = match (deep && !flags.only_new, lvalue.is_some()) {
                (true, true) => rt.key_comment(key).or_else(|| lt.key_comment(key)),
                (false, true) => lt.key_comment(key),
                _ => key_tree.key_comment(key),
            };
            let key_style = if merge_dropped && key_tree.key_style(key) == KEY_STYLE_PLAIN_MERGE {
                ""
            } else {
                key_tree.key_style(key)
            };
            let key_tag = key_tree
                .key_tag(key)
                .filter(|tag| {
                    !(merge_dropped && (*tag == "!!merge" || *tag == "tag:yaml.org,2002:merge"))
                })
                .map(str::to_string);
            let (key_style, key_tag, key_anchor) = match copied_key {
                Some(copied) => copied,
                None => (
                    key_style,
                    key_tag,
                    key_tree.key_anchor(key).map(str::to_string),
                ),
            };
            let value_absent = value.is_null()
                && if rvalue.is_some()
                    && (!flags.only_new || lvalue.is_some_and(OwnedValue::is_null))
                {
                    rt.key_comment_if_value_absent(key).is_some()
                } else {
                    key_tree.key_comment_if_value_absent(key).is_some()
                };
            let meta = KeyMeta::with_shadows(
                key_comment.map(str::to_string),
                value_absent,
                key_style,
                key_anchor,
                key_tag,
                key_tree.key_alias(key).map(str::to_string),
                // #6335: the key's earlier entries are the ones the merge left where they were.
                key_tree
                    .key_meta(key)
                    .map_or_else(Vec::new, |meta| meta.shadows().to_vec()),
            );
            if let Some(meta) = KeyMeta::carrying_shadow_keys(meta, key_tree.key_meta(key)) {
                keys.insert(key.to_owned(), meta);
            }
        }
        let mut own = if deep && !flags.only_new {
            let tag = merged_container_tag(
                lt.meta().tag(),
                rt.meta().tag(),
                flags.clobber_tags,
                Some("!!map"),
            );
            assigned_comments(&lt.meta().without_declared_anchor(), rt.meta()).with_tag(tag)
        } else {
            lt.meta().without_declared_anchor()
        };
        // #7070: an empty flow mapping `{}` that `+` or `*` fills becomes a block mapping in yq
        // (`a: {}` with `.a + {"k": 1}` or `.a * .b` is `k: 1`).
        if l.is_empty() && !out.is_empty() && own.style == "flow" {
            own.style = "";
            own.comment = None;
            if own.tag().is_some_and(|t| !is_custom_tag(t)) {
                own = own.with_tag(None);
            }
        }
        Some(CommentTree::object(own, fields, keys))
    } else if !matches!(lv, OwnedValue::Array(_) | OwnedValue::Object(_))
        && !matches!(rv, OwnedValue::Array(_) | OwnedValue::Object(_))
    {
        // #9239: the scalar a merge writes is the right node's, so it is spelled as that node was:
        // the left one's spelling (`~`) also names the plain `null` that replaced it.
        let right_spelling = || rt.meta().spelling().map(str::to_string);
        Some(CommentTree::leaf(
            if flags.only_new && (!lv.is_null() || result != rv) {
                lt.meta().clone()
            } else if deep && result == rv {
                // #9025: a `*` merge that replaces a scalar sets the left node from the right one as a
                // plain assignment's copy does (go-yaml's `Set`): a value of another type brings its own
                // style and tag, so `!!int 1` merged with `x` is `x`, not `!!int x`, and a custom tag on
                // the left stays.
                copied_scalar_presentation(
                    assigned_comments(lt.meta(), rt.meta()),
                    rt,
                    rv,
                    Some((lt, lv)),
                    flags.clobber_tags,
                )
                .with_spelling(right_spelling())
            } else {
                assigned_scalar(lt.meta(), rt.meta())
            },
        ))
    } else if flags.only_new && !lv.is_null() {
        // `*n` (#6900): a left value that is there stays, whatever the right one is.
        Some(lt.clone())
    } else if let (false, OwnedValue::Array(l), OwnedValue::Array(out), OwnedValue::Object(_)) =
        (deep, lv, result, rv)
    {
        // #8629: a mapping appended to a sequence (`[9] + .`) is one more item of the left node. It
        // is not the document, whose header (the `---` and the comments above it) and head comment stay
        // with the document: yq prints the sequence with none.
        if out.len() != l.len() + 1 {
            return None;
        }
        let mut appended = rt.clone();
        *appended.meta_mut() = rt.meta().with_preamble(None).with_head_foot_of(
            Vec::new(),
            rt.meta().foot_comment().to_vec(),
            rt.meta(),
        );
        let children = (0..l.len())
            .map(|i| lt.at_index(i).clone())
            .chain(core::iter::once(appended))
            .collect();
        // #7070: an empty flow sequence `[]` that `+` fills with a mapping becomes a block
        // sequence in yq (`a: []` with `.a + {"k": 1}` is `- k: 1`), keeping any anchor.
        let mut meta = lt.meta().clone();
        if l.is_empty() && meta.style == "flow" {
            meta.style = "";
            meta.comment = None;
        }
        Some(CommentTree::array(meta, children))
    } else if deep && flags.only_existing && result != rv {
        let mut meta = assigned_comments(lt.meta(), rt.meta())
            .without_declared_anchor()
            .with_style("")
            .with_tag(None)
            .with_spelling(None);
        Some(match result {
            OwnedValue::Object(_) => CommentTree::object(meta, IndexMap::new(), IndexMap::new()),
            _ => {
                meta.comment = None;
                CommentTree::array(meta, Vec::new())
            }
        })
    } else {
        // Replaced arrays take the RHS children, unlike recursive mapping
        // merges. Kind changes likewise have no left child provenance.
        Some(rt.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reshape_presentation_rejects_effects_and_context_reads() {
        for filter in [
            "with_entries(.value = env(HOME))",
            "with_entries(.value = key)",
            "with_entries(.value = now)",
            "to_entries | map(.value = env(HOME))",
            "to_entries | map(error(\"stop\"))",
        ] {
            let expr =
                succinctly::jq::parse_with_mode(filter, succinctly::jq::ParserMode::Yq).unwrap();
            assert!(!needed(&expr), "must not replay {filter}");
        }
    }

    #[test]
    fn reshape_presentation_depth_limit_falls_back() {
        let input = (OwnedValue::Null, CommentTree::empty());
        assert!(trace_at_depth(&Expr::Identity, &input, &[], MAX_VALUE_TREE_DEPTH).is_none());
    }

    #[test]
    fn reshape_presentation_last_entry_clears_previous_key_style() {
        let entry = |v| {
            OwnedValue::Object(
                IndexMap::from([
                    ("key".to_string(), OwnedValue::string("a")),
                    ("value".to_string(), OwnedValue::Int(v)),
                ])
                .into(),
            )
        };
        let styled = CommentTree::object(
            NodeMeta::empty(),
            IndexMap::from([(
                "key".to_string(),
                CommentTree::leaf(NodeMeta::from_comment_and_style(None, "single")),
            )]),
            IndexMap::new(),
        );
        let input = (
            OwnedValue::Array([entry(1), entry(2)].into_iter().collect()),
            CommentTree::array(NodeMeta::empty(), vec![styled, CommentTree::empty()]),
        );
        let (value, tree) = trace(&Expr::Builtin(Builtin::FromEntries), &input).unwrap();
        assert_eq!(
            value,
            OwnedValue::Object(IndexMap::from([("a".to_string(), OwnedValue::Int(2))]).into())
        );
        assert_eq!(tree.key_style("a"), "");
    }

    #[test]
    fn field_value_tree_promotes_value_foot_and_preserves_foot() {
        let with_vf = CommentTree::leaf(
            NodeMeta::empty()
                .with_head_foot(vec!["# h".to_string()], vec!["# f".to_string()])
                .with_value_foot(vec!["# vf".to_string()]),
        );
        let without_vf = CommentTree::leaf(
            NodeMeta::empty().with_head_foot(vec!["# h".to_string()], vec!["# f".to_string()]),
        );
        let obj = CommentTree::object(
            NodeMeta::empty(),
            IndexMap::from([("a".to_string(), with_vf), ("b".to_string(), without_vf)]),
            IndexMap::new(),
        );
        let empty: &[String] = &[];
        let extracted_a = field_value_tree(&obj, "a");
        assert_eq!(extracted_a.meta().head_comment(), empty);
        assert_eq!(extracted_a.meta().foot_comment(), &["# vf".to_string()]);
        assert_eq!(extracted_a.meta().value_foot(), empty);

        let extracted_b = field_value_tree(&obj, "b");
        assert_eq!(extracted_b.meta().head_comment(), empty);
        assert_eq!(extracted_b.meta().foot_comment(), &["# f".to_string()]);
        assert_eq!(extracted_b.meta().value_foot(), empty);
    }
}
