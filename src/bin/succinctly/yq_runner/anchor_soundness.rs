//! Keeping only the anchors, aliases and merge keys that the output can read back.

use super::*;

/// One step of a path into a paired `OwnedValue`/[`CommentTree`] tree, used
/// by [`enforce_anchor_soundness`] to revisit a node it decided to strip.
///
/// Borrows its key straight out of the `OwnedValue` being scanned rather
/// than owning it: the scan pushes a step for every object field it walks,
/// so an owned `String` here would be one allocation per field on every DOM
/// emit. The borrow is sound because the value tree and the `CommentTree`
/// the second pass mutates are two distinct objects (see
/// [`enforce_anchor_soundness`]'s two parameters).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TreeStep<'a> {
    Key(&'a str),
    Index(usize),
}

/// Like [`OwnedValue::identical`], while treating a plain `Int(n)` and a canonical decimal
/// `NumberLiteral(Int(n), "n")` as identical (#8742): YAML reads canonical integers as `Int`,
/// whereas the JSON re-index bridge between pipe stages re-parses them as `NumberLiteral`, so a
/// variable bound before a pipe stage can hold `Int(1)` while the anchor in the result holds
/// `NumberLiteral(Int(1), "1")` even though both render as `1`.
pub(super) fn values_render_identically(a: &OwnedValue, b: &OwnedValue) -> bool {
    fn at_depth(a: &OwnedValue, b: &OwnedValue, depth: usize) -> bool {
        assert_value_tree_depth(depth);
        match (a, b) {
            (OwnedValue::Int(n), OwnedValue::NumberLiteral(NumberRepr::Int(m), text))
            | (OwnedValue::NumberLiteral(NumberRepr::Int(m), text), OwnedValue::Int(n)) => {
                n == m && text.as_bytes() == n.to_string().as_bytes()
            }
            (OwnedValue::Array(a), OwnedValue::Array(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b.iter())
                        .all(|(x, y)| at_depth(x, y, depth + 1))
            }
            (OwnedValue::Object(a), OwnedValue::Object(b)) => {
                a.occurrence_len() == b.occurrence_len()
                    && a.occurrences()
                        .zip(b.occurrences())
                        .all(|((ka, va), (kb, vb))| ka == kb && at_depth(va, vb, depth + 1))
            }
            (OwnedValue::Array(_) | OwnedValue::Object(_), _)
            | (_, OwnedValue::Array(_) | OwnedValue::Object(_)) => false,
            _ => a.identical(b),
        }
    }
    at_depth(a, b, 0)
}

/// What an anchor name stands for in [`scan_anchor_soundness`]: a value node,
/// or (#2598, #9263) a mapping key (its text and whether it reads as a string).
#[derive(Clone, Copy)]
pub(super) enum Declared<'v> {
    Node(&'v OwnedValue),
    Key(&'v str, bool),
}

/// Whether mapping key `key` in `kc` reads back as a string rather than a non-string scalar (#9263).
pub(super) fn key_reads_as_string(kc: &CommentTree, key: &str) -> bool {
    if let Some(tag) = kc.key_tag(key) {
        if let Some(resolved) = succinctly::yaml::resolve_tagged(key, tag) {
            return matches!(resolved, ResolvedScalar::Str);
        }
    }
    is_quoted_string_style(kc.key_style(key))
        || matches!(kc.key_style(key), "literal" | "folded")
        || matches!(resolve_plain_yq(key), ResolvedScalar::Str)
}

impl Declared<'_> {
    /// Whether an alias at `value` would read back as this declaration.
    pub(super) fn identical(&self, value: &OwnedValue) -> bool {
        match self {
            Self::Node(node) => values_render_identically(node, value),
            // An alias to a key reads back as the key node's own scalar, so
            // `&k 1: x` / `b: *k` is the integer `1` and `&k "1": x` / `b: *k`
            // is the string `"1"` — never the other (#2598, #9263).
            Self::Key(text, as_string) => match value {
                OwnedValue::String(s) => *as_string && s.as_ref() == *text,
                _ if *as_string => false,
                OwnedValue::Array(_) | OwnedValue::Object(_) => false,
                OwnedValue::SpelledScalar(_, spelled) => **spelled == **text,
                scalar => scalar.to_json() == *text,
            },
        }
    }

    /// Whether an alias used as mapping key `key` (`*a : 1`, #5469) would read back as `key`:
    /// the declaration is a scalar whose text is the key's. A container never is, since a
    /// mapping key here is always text. A key holds the anchor's source spelling, so a
    /// non-string scalar is compared as that spelling resolves (`0x10`, `~`, `True`), not as
    /// it prints.
    fn reads_as_key(&self, key: &str) -> bool {
        match self {
            Self::Node(OwnedValue::String(s)) => s.as_ref() == key,
            Self::Node(OwnedValue::Array(_) | OwnedValue::Object(_)) => false,
            // A key is its source text, which a spelled null carries too (ADR-0028).
            Self::Node(OwnedValue::SpelledScalar(_, text)) => **text == *key,
            Self::Node(scalar) => {
                scalar.to_json() == key
                    || values_render_identically(
                        &resolve_plain_yq(key).to_owned_value(std::borrow::Cow::Borrowed(key)),
                        scalar,
                    )
            }
            Self::Key(text, _) => *text == key,
        }
    }
}

/// Drop every `*alias` mark this document cannot actually resolve, so the
/// YAML written out always re-reads as the same values succinctly would
/// have printed without any anchor syntax at all (#763).
///
/// A mark survives only when all three hold, checked in the emitter's own
/// traversal order:
///
/// 1. some node declares that anchor name in the output;
/// 2. it is emitted **before** this one — a `*x` above its `&x` is a
///    forward reference, which YAML forbids;
/// 3. the value there equals the value here — otherwise writing `*x` would
///    silently replace this node's real value with the anchor's.
///
/// This is deliberately a *divergence* from real `yq`, which fails all
/// three in practice: `yq 'del(.a)'` on `a: &x 1\nb: *x` prints `b: *x`
/// with no anchor left anywhere, and `yq` then rejects its own output with
/// `unknown anchor 'x' referenced` (verified against the pinned binary).
/// The rules are also the backstop for the alias *value* model: since #1351
/// a write *through* an alias (`.b.p = 9`) is redirected onto the anchor's
/// node (`jq::alias_identity`) and every alias slot follows, so the two
/// sides agree and `b: *x` survives. Wherever that redirect declines, one of
/// the rules drops the mark instead of letting `*x` discard the write: a
/// position rebound and then written through no longer equals its anchor
/// (rule 3), and an anchor deleted earlier in the pipe leaves no declaration
/// at all (rule 1) — printing `b: {p: 9}` (the value succinctly computed)
/// either way.
///
/// Anchor *declarations* are never dropped: an unreferenced `&x` is valid
/// YAML and real `yq` keeps it (`yq 'del(.b)'` still prints `a: &x 1`).
///
/// An alias used as a mapping key (`*a : 1`, #5469) is held to the same three rules, its value
/// being the key's text; one that fails them is written as that text.
///
/// Returns the path of each mapping whose `<<` lost a mark, for [`splice_unresolved_merges`].
pub(super) fn enforce_anchor_soundness(
    value: &OwnedValue,
    comments: &mut CommentTree,
    sort_keys: bool,
) -> Vec<Vec<MetaPathStep>> {
    enforce_anchor_soundness_from(value, comments, sort_keys, None)
}

/// [`enforce_anchor_soundness_from`] for a result printed as a YAML document, where a `<<` whose
/// alias is dropped is also written as the members it named (#8502).
pub(super) fn enforce_anchor_soundness_printed(
    value: &mut OwnedValue,
    comments: &mut CommentTree,
    sort_keys: bool,
    origin: Option<&ReplayOrigin>,
) {
    let merges = enforce_anchor_soundness_aliases(value, comments, sort_keys, origin);
    let spliced_unresolved = !merges.is_empty();
    if spliced_unresolved {
        splice_unresolved_merges(value, comments, &merges);
    }
    // #8766: a write or reshape after a navigation (`.a[0] | .z = 9`, `.a[0] | del(.z)`,
    // `.a[0] | sort_keys(.)`) returns an `OwnedValue` whose `CommentTree` is empty, so
    // `enforce_anchor_soundness_aliases` saw no alias mark on `<<` to drop; splice any copied
    // source `<<` marked on `ObjectMap` that has no surviving `*alias` mark here.
    let spliced_copied =
        has_unspliced_copied_merge(value, comments) && splice_copied_merges(value, comments);
    if spliced_unresolved || spliced_copied {
        // The splice moves members, so an alias inside one may now come before its anchor.
        enforce_anchor_soundness_aliases(value, comments, sort_keys, origin);
    }
    // #8721: validate recorded `<<: *anchor` merges AFTER any `#8502` merge splicing so a mapping
    // whose copied `"<<"` key just got spliced into its members keeps its merge record and folds
    // against its surviving source anchor (e.g. `del(.base)` on `base -> mid -> a`).
    let shadowed_merges = validate_merge_records(value, comments, sort_keys);
    if !shadowed_merges.is_empty() {
        // #8503: a declined nested merge that still carries a copied aliased `"<<"` after a
        // shadowed local key (slot order or `--sort-keys`) would still clobber that key on
        // read-back; splice the copied `"<<"` out and re-settle soundness.
        splice_shadowed_copied_merges(value, comments, &shadowed_merges);
        enforce_anchor_soundness_aliases(value, comments, sort_keys, origin);
        let _ = validate_merge_records(value, comments, sort_keys);
    }
    // #8900/#8901: a mapping that does not fold can still write a copied `"<<"` entry as an alias,
    // which a reader merges again, over the keys written before it in yq's order. Where that reads
    // back other values, splice the copy into the mapping's keys, deepest first, and settle again.
    let mut settled: Vec<Vec<MetaPathStep>> = Vec::new();
    loop {
        let mut copied = copied_merge_paths(value, comments);
        copied.retain(|path| !settled.contains(path));
        if copied.is_empty() {
            break;
        }
        // #9137: found on the value itself, since reading the document back cannot show it.
        let mut mismatched: Vec<_> = copied
            .iter()
            .filter(|path| {
                copied_merge_overrides_key(
                    owned_value_at(value, path),
                    comment_tree_at_meta_path(comments, path),
                    sort_keys,
                )
            })
            .cloned()
            .collect();
        if mismatched.is_empty() {
            mismatched = merges_not_reading_back(value, comments, sort_keys, &copied);
        }
        if mismatched.is_empty() {
            break;
        }
        crate::util::sort::sort_slice_by_key(&mut mismatched, |path| {
            core::cmp::Reverse(path.len())
        });
        splice_shadowed_copied_merges(value, comments, &mismatched);
        settled.extend(mismatched);
        enforce_anchor_soundness_aliases(value, comments, sort_keys, origin);
        let _ = validate_merge_records(value, comments, sort_keys);
    }
}

/// Whether a lookup into the written mapping would answer another value for a key it holds before
/// its copied `"<<"` entry (#9137).
///
/// In yq's merge order a `<<` replaces the keys written before it, the source's own `<<` included,
/// and the last-listed source of a sequence wins. A reader's rendering of the mapping lists such a
/// nested `<<` as data instead ([`merges_resolved`] keeps the held key), so
/// [`merges_not_reading_back`] cannot see the override. The spec order keeps the held key.
fn copied_merge_overrides_key(
    value: Option<&OwnedValue>,
    tree: &CommentTree,
    sort_keys: bool,
) -> bool {
    if succinctly::yaml::merge_anchor_to_spec() {
        return false;
    }
    let Some(OwnedValue::Object(map)) = value else {
        return false;
    };
    let Some(merge) = map.get("<<") else {
        return false;
    };
    let mut merged = IndexMap::new();
    merged_lookups(merge, tree.field("<<"), &mut merged, 0);
    // `--sort-keys` writes a block mapping's keys in byte order and leaves a flow mapping's as they
    // are, so either order can put the key first.
    let merge_position = map.keys().position(|key| key == "<<");
    map.iter().enumerate().any(|(position, (key, held))| {
        let written_before =
            merge_position.is_some_and(|merge| position < merge) || (sort_keys && key < "<<");
        written_before
            && merged.get(key).is_some_and(|(value, value_tree)| {
                merges_resolved(value, value_tree, 0) != merges_resolved(held, tree.field(key), 0)
            })
    })
}

/// Add to `out` what a yq-order lookup finds in the merge source `value` (a mapping, or a sequence
/// of them): each member in order, a later one replacing an earlier one.
fn merged_lookups<'v>(
    value: &'v OwnedValue,
    tree: &'v CommentTree,
    out: &mut IndexMap<&'v str, (&'v OwnedValue, &'v CommentTree)>,
    depth: usize,
) {
    assert_value_tree_depth(depth);
    match value {
        OwnedValue::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                merged_lookups(item, tree.at_index(i), out, depth + 1);
            }
        }
        OwnedValue::Object(map) => {
            for (key, member) in map {
                if key == "<<" && is_tree_merge_key(tree) {
                    merged_lookups(member, tree.field("<<"), out, depth + 1);
                } else {
                    out.insert(key, (member, tree.field(key)));
                }
            }
        }
        _ => {}
    }
}

/// Drop alias mark(s) on each declined mapping's copied `"<<"` entry and splice its members into
/// the mapping (iterating for 3+ level nested sources whose own `"<<"` is aliased), so a
/// pre-merge local key cannot be clobbered by a leftover `<<: *anchor` on read-back (#8503).
fn splice_shadowed_copied_merges(
    value: &mut OwnedValue,
    comments: &mut CommentTree,
    paths: &[Vec<MetaPathStep>],
) {
    for path in paths {
        let steps: Vec<TreeStep<'_>> = path
            .iter()
            .map(|step| match step {
                MetaPathStep::Key(key) => TreeStep::Key(key),
                MetaPathStep::Index(i) => TreeStep::Index(*i),
            })
            .collect();
        let Some(tree) = comment_tree_at_path_mut(comments, &steps) else {
            continue;
        };
        let Some(OwnedValue::Object(map)) = owned_value_at_mut(value, path) else {
            continue;
        };
        for _ in 0..succinctly::jq::MAX_VALUE_TREE_DEPTH {
            let Some(shape) = copied_merge_shape(map, tree) else {
                break;
            };
            match shape {
                CopiedMerge::Single => {
                    if let Some(m) = comment_tree_at_path_mut(tree, &[TreeStep::Key("<<")]) {
                        m.meta_mut().drop_alias(false);
                    }
                }
                CopiedMerge::Sequence(len) => {
                    for i in 0..len {
                        if tree.field("<<").at_index(i).alias_name().is_none() {
                            continue;
                        }
                        if let Some(m) = comment_tree_at_path_mut(
                            tree,
                            &[TreeStep::Key("<<"), TreeStep::Index(i)],
                        ) {
                            m.meta_mut().drop_alias(false);
                        }
                    }
                }
            }
            splice_merge(map, tree);
        }
    }
}

/// Whether `map` holds a copied `"<<"` merge entry that is written as an alias and that
/// [`splice_merge`] can write out as keys once its alias marks are dropped: one aliased mapping,
/// or a sequence of mappings at least one of which is aliased (`<<: [*a, {k: 1}]` too, #8900).
///
/// An ordinary quoted (`"<<"`, `'<<'`), block-scalar, `!!str <<`, or computed `"<<"` key is not
/// a merge key and returns `None` (#8740). The one definition [`splice_shadowed_copied_merges`]
/// and [`copied_merge_paths`] share, so a mapping the read-back check flags is one the splice
/// handles.
fn copied_merge_shape(map: &ObjectMap, tree: &CommentTree) -> Option<CopiedMerge> {
    if !is_tree_merge_key(tree) {
        return None;
    }
    let merge = tree.field("<<");
    match map.get("<<") {
        Some(OwnedValue::Object(_)) if merge.alias_name().is_some() => Some(CopiedMerge::Single),
        Some(OwnedValue::Array(items))
            if items.iter().all(|i| matches!(i, OwnedValue::Object(_)))
                && (0..items.len()).any(|i| merge.at_index(i).alias_name().is_some()) =>
        {
            Some(CopiedMerge::Sequence(items.len()))
        }
        _ => None,
    }
}

/// The shape of a copied `"<<"` entry [`copied_merge_shape`] finds.
enum CopiedMerge {
    /// `<<: *name`.
    Single,
    /// A sequence of this many mappings.
    Sequence(usize),
}

/// Replace the `<<` entry of each mapping in `merges` by the members it names (#8502).
///
/// Such an entry is a merged source's own `<<`, copied into the mapping as data. Written as the
/// node its alias named (`<<: {p: 1}`) it merges nothing when read back, by yq or here, so every
/// member would be gone from the text. Its members are added under the keys the mapping does not
/// already hold, so every other key reads as before, and of a sequence of sources the
/// earlier-listed wins: the same rule as `YamlFields::with_source_merges_resolved` on the streamed
/// route.
///
/// `merges` is ordered deepest first, so a source's own `<<` is resolved before the mapping that
/// copies it, and no earlier splice moves a later path.
fn splice_unresolved_merges(
    value: &mut OwnedValue,
    comments: &mut CommentTree,
    merges: &[Vec<MetaPathStep>],
) {
    for path in merges {
        let steps: Vec<TreeStep<'_>> = path
            .iter()
            .map(|step| match step {
                MetaPathStep::Key(key) => TreeStep::Key(key),
                MetaPathStep::Index(i) => TreeStep::Index(*i),
            })
            .collect();
        let Some(tree) = comment_tree_at_path_mut(comments, &steps) else {
            continue;
        };
        if let Some(OwnedValue::Object(map)) = owned_value_at_mut(value, path) {
            splice_merge(map, tree);
        }
    }
}

/// Whether `tree`'s `"<<"` entry is an actual YAML merge key (`!!merge`), as opposed to an
/// ordinary quoted (`"<<"`, `'<<'`), block-scalar, `!!str <<`, or computed `"<<"` key (#8740).
pub(super) fn is_tree_merge_key(tree: &CommentTree) -> bool {
    tree.key_style("<<") == KEY_STYLE_PLAIN_MERGE
        || tree
            .key_tag("<<")
            .is_some_and(succinctly::yaml::is_merge_tag)
}

/// Declared anchor metadata collected from the root `CommentTree` before any `explode` clears
/// anchor declarations (#8740): `style` and `tag` let `owned_merge_source_tag` report the target's
/// actual YAML tag (`!!str`, `!foo`, etc.) when refusing a non-mapping alias under `"<<"`, and
/// `has_merge` tracks whether the anchor itself holds a `<<` merge (#8503).
pub(super) struct DeclaredAnchorInfo {
    pub(super) style: &'static str,
    pub(super) tag: Option<String>,
    pub(super) has_merge: bool,
}

pub(super) type DeclaredAnchorMeta = IndexMap<String, DeclaredAnchorInfo>;

pub(super) fn collect_declared_anchors(
    value: Option<&OwnedValue>,
    tree: &CommentTree,
    out: &mut DeclaredAnchorMeta,
) {
    if let Some(name) = tree.declared_anchor() {
        out.entry(name.to_string())
            .or_insert_with(|| DeclaredAnchorInfo {
                style: tree.style(),
                tag: tree.meta().tag().map(str::to_string),
                has_merge: tree.meta().merge_record().is_some()
                    || is_tree_merge_key(tree)
                    || matches!(value, Some(OwnedValue::Object(m)) if m.json_merge_view().is_some()),
            });
    }
    match tree {
        CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
        CommentTree::Array(_, items) => {
            for (i, item) in items.iter().enumerate() {
                let v = value.and_then(|v| v.as_array().and_then(|a| a.get(i)));
                collect_declared_anchors(v, item, out);
            }
        }
        CommentTree::Object(_, fields, keys) => {
            for (k, child) in fields.iter() {
                let v = value.and_then(|v| v.as_object().and_then(|m| m.get(k.as_str())));
                collect_declared_anchors(v, child, out);
            }
            for km in keys.values() {
                for shadow in km.shadows() {
                    collect_declared_anchors(None, shadow, out);
                }
            }
        }
    }
}

fn owned_merge_source_tag(
    value: &OwnedValue,
    tree: &CommentTree,
    anchors: &DeclaredAnchorMeta,
) -> String {
    let target = tree.alias_name().and_then(|name| anchors.get(name));
    if let Some(tag) = tree
        .meta()
        .tag()
        .or_else(|| target.and_then(|info| info.tag.as_deref()))
    {
        return succinctly::yaml::reported_tag(tag);
    }
    let style = if !tree.style().is_empty() {
        tree.style()
    } else {
        target.map_or("", |info| info.style)
    };
    match value.canonical().as_ref() {
        OwnedValue::Null | OwnedValue::SpelledScalar(_, _) => "!!null".to_string(),
        OwnedValue::Bool(_) => "!!bool".to_string(),
        OwnedValue::Int(_) | OwnedValue::NumberLiteral(NumberRepr::Int(_), _) => {
            "!!int".to_string()
        }
        OwnedValue::Float(_) | OwnedValue::NumberLiteral(NumberRepr::Float(_), _) => {
            "!!float".to_string()
        }
        OwnedValue::String(s) => {
            if style.is_empty() {
                go_yaml_resolved_tag(s).to_string()
            } else {
                "!!str".to_string()
            }
        }
        OwnedValue::Array(_) => "!!seq".to_string(),
        OwnedValue::Object(_) => "!!map".to_string(),
    }
}

fn refuse_owned_merge_source(
    value: &OwnedValue,
    tree: &CommentTree,
    anchors: &DeclaredAnchorMeta,
) -> EvalError {
    let tag = owned_merge_source_tag(value, tree, anchors);
    EvalError::decode_failure(format!(
        "can only use merge anchors with maps (!!map) or sequences (!!seq) of maps, \
         but got sequence containing {tag}"
    ))
}

/// The aliased mapping sources of a `"<<"` entry in yq's default JSON/`explode` reverse fold
/// order (last listed first, matching `MergeView::JsonRendering`), refusing any alias that names
/// a non-mapping (#8510, #8740). Non-alias values contribute no sources.
fn collect_default_merge_sources<'a>(
    merge_val: &'a OwnedValue,
    merge_tree: &'a CommentTree,
    anchors: &DeclaredAnchorMeta,
) -> Result<Vec<(&'a ObjectMap, &'a CommentTree)>, EvalError> {
    if merge_tree.alias_name().is_some() {
        return match merge_val {
            OwnedValue::Object(src) => Ok(vec![(src, merge_tree)]),
            other => Err(refuse_owned_merge_source(other, merge_tree, anchors)),
        };
    }
    if let OwnedValue::Array(items) = merge_val {
        let mut sources = Vec::new();
        for (i, item) in items.iter().enumerate().rev() {
            let item_tree = merge_tree.at_index(i);
            if item_tree.alias_name().is_some() {
                match item {
                    OwnedValue::Object(src) => sources.push((src, item_tree)),
                    other => return Err(refuse_owned_merge_source(other, item_tree, anchors)),
                }
            }
        }
        return Ok(sources);
    }
    Ok(Vec::new())
}

fn clear_anchors_recursive(tree: &mut CommentTree) {
    tree.clear_anchor_marks();
}

/// Expand or drop a non-`!!merge` `"<<"` entry in `map` during `explode(...)` in default mode,
/// matching yq v4.53.3's `explodeNode` which checks key text `"<<"` (#8740).
pub(super) fn explode_default_merge_at_node(
    map: &mut ObjectMap,
    tree: &mut CommentTree,
    anchors: &DeclaredAnchorMeta,
) -> Result<(), EvalError> {
    if !map.contains_key("<<") || is_tree_merge_key(tree) {
        return Ok(());
    }
    if !matches!(tree, CommentTree::Object(..)) {
        return Ok(());
    }
    let Some(merge_val) = map.get("<<") else {
        return Ok(());
    };
    let merge_tree = tree.field("<<");
    let sources = collect_default_merge_sources(merge_val, merge_tree, anchors)?;
    let meta = tree.meta().clone();
    let entries: Vec<(&str, &OwnedValue)> = map.occurrences().collect();
    let Some(merge_idx) = entries.iter().rposition(|(k, _)| *k == "<<") else {
        return Ok(());
    };
    let mut last_idx: IndexMap<&str, usize> = IndexMap::new();
    for (idx, &(k, _)) in entries.iter().enumerate() {
        last_idx.insert(k, idx);
    }
    let later_own: std::collections::BTreeSet<&str> =
        entries[merge_idx + 1..].iter().map(|(k, _)| *k).collect();
    let mut new_map = ObjectMap::with_capacity(map.len());
    let mut new_fields: IndexMap<String, CommentTree> = IndexMap::new();
    let mut new_keys: IndexMap<String, succinctly::jq::eval_generic::KeyMeta> = IndexMap::new();
    let mut put = |k: &str,
                   v: &OwnedValue,
                   field_tree: CommentTree,
                   from_tree: &CommentTree,
                   strip_key_anchors: bool| {
        new_map.insert_shared(succinctly::jq::SharableString::from(k), v.clone());
        new_fields.insert(k.to_owned(), field_tree);
        new_keys.shift_remove(k);
        if let Some(km) = from_tree.key_meta(k) {
            let kept = if strip_key_anchors {
                km.without_anchor_and_alias()
            } else {
                Some(km.clone())
            };
            if let Some(kept) = kept {
                new_keys.insert(k.to_owned(), kept);
            }
        }
    };
    for (idx, &(k, v)) in entries[..merge_idx].iter().enumerate() {
        if k != "<<" && last_idx.get(k) == Some(&idx) {
            put(k, v, tree.field(k).clone(), tree, false);
        }
    }
    let source_count = sources.len();
    for (src_idx, &(src_map, src_tree)) in sources.iter().enumerate() {
        let is_last = src_idx + 1 == source_count;
        for (sk, sv) in src_map {
            if is_last && later_own.contains(sk) {
                continue;
            }
            let mut copied_tree = src_tree.field(sk).clone();
            clear_anchors_recursive(&mut copied_tree);
            put(sk, sv, copied_tree, src_tree, true);
        }
    }
    for (offset, &(k, v)) in entries[merge_idx + 1..].iter().enumerate() {
        let idx = merge_idx + 1 + offset;
        if last_idx.get(k) == Some(&idx) {
            put(k, v, tree.field(k).clone(), tree, false);
        }
    }
    *map = new_map;
    *tree = CommentTree::object(meta, new_fields, new_keys);
    Ok(())
}

/// Whether any mapping in `(value, tree)` holds a `"<<"` key that yq's default JSON encoder may
/// expand or drop (#8740, #8503). Fast-path gate so documents without such keys avoid cloning.
pub(super) fn has_non_merge_double_lt(value: &OwnedValue, tree: &CommentTree) -> bool {
    match value {
        OwnedValue::Object(map) => {
            if matches!(tree, CommentTree::Object(..)) && map.contains_key("<<") {
                return true;
            }
            map.iter()
                .any(|(k, v)| has_non_merge_double_lt(v, tree.field(k)))
        }
        OwnedValue::Array(items) => items
            .iter()
            .enumerate()
            .any(|(i, item)| has_non_merge_double_lt(item, tree.at_index(i))),
        _ => false,
    }
}

/// Whether `merge_tree` (the `"<<"` child of a mapping's `CommentTree`) is this mapping's own
/// `!!merge <<` entry rather than one copied in from a merged source anchor (#9354).
fn own_merge_entry_matches(entry: &MergeEntryRecord, merge_tree: &CommentTree) -> bool {
    if entry.is_sequence {
        matches!(
            merge_tree,
            CommentTree::Array(_, items)
                if items.len() == entry.anchors.len()
                    && items
                        .iter()
                        .zip(&entry.anchors)
                        .all(|(item, name)| item.alias_name() == Some(name.as_str()))
        )
    } else {
        entry
            .anchors
            .first()
            .is_some_and(|name| merge_tree.alias_name() == Some(name.as_str()))
    }
}

/// Whether `tree`'s `"<<"` entry should be expanded or dropped in owned default-mode `-o=json`:
/// - Any non-`!!merge` `"<<"` key (`"<<": ...`, `'<<': ...`, `!!str <<: ...`) expands or drops by
///   key text (#8740).
/// - A `!!merge <<` entry copied from a merged source anchor that is itself declared in the same
///   output document (e.g. `mid: &mid {<<: *base, r: 3}` then `a[0]: {<<: *mid, z: 9}`, #8503)
///   also expands, matching yq's in-place explosion of `&mid` before `a[0]` merges it.
/// - A mapping's own `!!merge <<` entry kept by `MergeView::Rendering` only because its merge
///   source(s) are empty (`base: &b {}` / `m: {<<: *b, z: 3}`, #9354) drops in JSON rendering.
fn should_expand_double_lt_for_json(
    map: &ObjectMap,
    tree: &CommentTree,
    anchors: &DeclaredAnchorMeta,
    expanded: &std::collections::BTreeSet<String>,
) -> bool {
    if !matches!(tree, CommentTree::Object(..)) {
        return false;
    }
    if !is_tree_merge_key(tree) || tree.alias_name().is_some_and(|a| expanded.contains(a)) {
        return true;
    }
    let merge_tree = tree.field("<<");
    if tree.meta().merge_record().is_none() {
        // #8193: own inline `!!merge <<` kept by `MergeView::Rendering` drops in JSON rendering;
        // a copied nested `<<` (`has_copied_merge`) stays visible per #9015 / #9121.
        let own_or_declared = match tree.alias_name() {
            Some(a) => anchors.contains_key(a),
            None => true,
        };
        return !map.has_copied_merge() && own_or_declared && merge_tree.alias_name().is_none();
    }
    tree.meta().merge_record().is_some_and(|record| {
        record.slots.iter().any(|slot| match slot {
            MergeSlotRecord::Merge(entry) => {
                entry.anchors.iter().any(|a| expanded.contains(a))
                    || own_merge_entry_matches(entry, merge_tree)
            }
            MergeSlotRecord::Local(_) => false,
        })
    })
}

struct JsonExplode<'a> {
    anchors: &'a DeclaredAnchorMeta,
    expanded: std::collections::BTreeSet<String>,
}

/// Apply yq's default-mode JSON merge expansion to every mapping in `value` holding an expandable
/// `"<<"` key (#8740, #8503, #6838), mirroring `MergeView::JsonRendering` for owned results.
pub(super) fn explode_default_merges_for_json(
    value: &mut OwnedValue,
    tree: &CommentTree,
    anchors: &DeclaredAnchorMeta,
) -> Result<(), EvalError> {
    let mut ctx = JsonExplode {
        anchors,
        expanded: std::collections::BTreeSet::new(),
    };
    explode_json_at(value, tree, &mut ctx, 0)
}

fn explode_json_at(
    value: &mut OwnedValue,
    tree: &CommentTree,
    ctx: &mut JsonExplode<'_>,
    depth: usize,
) -> Result<(), EvalError> {
    if depth >= succinctly::jq::MAX_VALUE_TREE_DEPTH {
        return Ok(());
    }
    match value {
        OwnedValue::Object(map) => {
            if should_expand_double_lt_for_json(map, tree, ctx.anchors, &ctx.expanded) {
                if let Some(merge_val) = map.get("<<") {
                    let merge_tree = tree.field("<<");
                    let sources =
                        collect_default_merge_sources(merge_val, merge_tree, ctx.anchors)?;
                    let entries: Vec<(&str, &OwnedValue)> = map.occurrences().collect();
                    if let Some(merge_idx) = entries.iter().rposition(|(k, _)| *k == "<<") {
                        let mut last_idx: IndexMap<&str, usize> = IndexMap::new();
                        for (idx, &(k, _)) in entries.iter().enumerate() {
                            last_idx.insert(k, idx);
                        }
                        let later_own: std::collections::BTreeSet<&str> =
                            entries[merge_idx + 1..].iter().map(|(k, _)| *k).collect();
                        let mut new_map = ObjectMap::with_capacity(map.len());
                        for (idx, &(k, v)) in entries[..merge_idx].iter().enumerate() {
                            if k != "<<" && last_idx.get(k) == Some(&idx) {
                                let mut cloned = v.clone();
                                explode_json_at(&mut cloned, tree.field(k), ctx, depth + 1)?;
                                new_map
                                    .insert_shared(succinctly::jq::SharableString::from(k), cloned);
                            }
                        }
                        let source_count = sources.len();
                        for (src_idx, &(src_map, src_tree)) in sources.iter().enumerate() {
                            let is_last = src_idx + 1 == source_count;
                            if src_map.contains_key("<<")
                                && should_expand_double_lt_for_json(
                                    src_map,
                                    src_tree,
                                    ctx.anchors,
                                    &ctx.expanded,
                                )
                            {
                                let mut sub = OwnedValue::Object(src_map.clone());
                                explode_json_at(&mut sub, src_tree, ctx, depth + 1)?;
                                if let OwnedValue::Object(sub_map) = sub {
                                    for (sk, sv) in sub_map.into_shared_iter() {
                                        if is_last && later_own.contains(sk.as_str()) {
                                            continue;
                                        }
                                        new_map.insert_shared(sk, sv);
                                    }
                                }
                                continue;
                            }
                            for (sk, sv) in src_map {
                                if is_last && later_own.contains(sk) {
                                    continue;
                                }
                                let mut cloned = sv.clone();
                                explode_json_at(&mut cloned, src_tree.field(sk), ctx, depth + 1)?;
                                new_map.insert_shared(
                                    succinctly::jq::SharableString::from(sk),
                                    cloned,
                                );
                            }
                        }
                        for (offset, &(k, v)) in entries[merge_idx + 1..].iter().enumerate() {
                            let idx = merge_idx + 1 + offset;
                            if last_idx.get(k) == Some(&idx) {
                                let mut cloned = v.clone();
                                explode_json_at(&mut cloned, tree.field(k), ctx, depth + 1)?;
                                new_map
                                    .insert_shared(succinctly::jq::SharableString::from(k), cloned);
                            }
                        }
                        *map = new_map;
                        if let Some(name) = tree.declared_anchor() {
                            ctx.expanded.insert(name.to_string());
                        }
                        return Ok(());
                    }
                }
            }
            for (k, v) in map.iter_mut() {
                explode_json_at(v, tree.field(k), ctx, depth + 1)?;
            }
            if !map.contains_key("<<") {
                if let Some(name) = tree
                    .declared_anchor()
                    .filter(|&n| ctx.anchors.get(n).is_some_and(|i| i.has_merge))
                {
                    ctx.expanded.insert(name.to_string());
                }
            }
            Ok(())
        }
        OwnedValue::Array(items) => {
            for (i, item) in items.iter_mut().enumerate() {
                explode_json_at(item, tree.at_index(i), ctx, depth + 1)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// [`splice_unresolved_merges`] for one mapping and its presentation. A mapping with repeated keys,
/// a `<<` that is not a mapping or a sequence of them, and one with a source still written `*name`
/// are left as they are: that source merges, and by yq's rules replaces keys written before it.
fn splice_merge(map: &mut ObjectMap, tree: &mut CommentTree) {
    if map.has_shadows() || !is_tree_merge_key(tree) {
        return;
    }
    let Some(merge) = map.get("<<").cloned() else {
        return;
    };
    let CommentTree::Object(meta, ..) = &*tree else {
        return;
    };
    let meta = (**meta).clone();
    let merge_tree = tree.field("<<");
    let aliased = |tree: &CommentTree| tree.alias_name().is_some();
    if aliased(merge_tree)
        || matches!(&merge, OwnedValue::Array(items)
            if (0..items.len()).any(|i| aliased(merge_tree.at_index(i))))
    {
        return;
    }
    let sources: Vec<(&ObjectMap, &CommentTree)> = match &merge {
        OwnedValue::Object(source) => vec![(source, merge_tree)],
        OwnedValue::Array(items) => {
            let sources: Option<Vec<_>> = items
                .iter()
                .enumerate()
                .rev()
                .map(|(i, item)| match item {
                    OwnedValue::Object(source) => Some((source, merge_tree.at_index(i))),
                    _ => None,
                })
                .collect();
            let Some(sources) = sources else {
                return;
            };
            sources
        }
        _ => return,
    };
    let mut spliced = ObjectMap::with_capacity(map.len());
    let mut spliced_fields = IndexMap::new();
    let mut spliced_keys = IndexMap::new();
    let mut put = |key: &str, value: &OwnedValue, from: &CommentTree| {
        spliced.insert(key.to_owned(), value.clone());
        spliced_fields.insert(key.to_owned(), from.field(key).clone());
        spliced_keys.shift_remove(key);
        if let CommentTree::Object(_, _, from_keys) = from {
            if let Some(key_meta) = from_keys.get(key) {
                spliced_keys.insert(key.to_owned(), key_meta.clone());
            }
        }
    };
    for (key, value) in map.iter() {
        if key != "<<" {
            put(key, value, tree);
            continue;
        }
        for (source, source_tree) in &sources {
            for (key, value) in *source {
                // A key the mapping holds beside the `<<` keeps its value.
                if key == "<<" || !map.contains_key(key) {
                    put(key, value, source_tree);
                }
            }
        }
    }
    let rebuilt = CommentTree::object(meta, spliced_fields, spliced_keys);
    *map = spliced;
    *tree = rebuilt;
}

/// Whether `tree`'s `"<<"` entry (or any element of a sequence `"<<"`) still holds a surviving
/// `*alias` mark, in which case `<<` is emitted as that alias rather than spliced (#8502, #8766).
fn copied_merge_has_surviving_alias(map: &ObjectMap, tree: &CommentTree) -> bool {
    let merge_tree = tree.field("<<");
    if merge_tree.alias_name().is_some() {
        return true;
    }
    matches!(map.get("<<"), Some(OwnedValue::Array(items))
        if (0..items.len()).any(|i| merge_tree.at_index(i).alias_name().is_some()))
}

/// Whether `(value, comments)` contains any mapping carrying a copied source `<<` merge entry
/// (`ObjectMap::has_copied_merge`) that has no surviving `*alias` mark and can be spliced (#8766).
pub(super) fn has_unspliced_copied_merge(value: &OwnedValue, comments: &CommentTree) -> bool {
    has_unspliced_copied_merge_at_depth(value, comments, 0)
}

fn has_unspliced_copied_merge_at_depth(
    value: &OwnedValue,
    comments: &CommentTree,
    depth: usize,
) -> bool {
    if depth >= succinctly::jq::MAX_VALUE_TREE_DEPTH || comments.alias_name().is_some() {
        return false;
    }
    match value {
        OwnedValue::Array(items) => items.iter().enumerate().any(|(i, item)| {
            has_unspliced_copied_merge_at_depth(item, comments.at_index(i), depth + 1)
        }),
        OwnedValue::Object(map) => {
            if map.has_copied_merge()
                && !map.has_shadows()
                && !copied_merge_has_surviving_alias(map, comments)
                && match map.get("<<") {
                    Some(OwnedValue::Object(_)) => true,
                    Some(OwnedValue::Array(items)) => items
                        .iter()
                        .all(|item| matches!(item, OwnedValue::Object(_))),
                    _ => false,
                }
            {
                return true;
            }
            let skip_merge_field =
                map.has_copied_merge() && copied_merge_has_surviving_alias(map, comments);
            map.iter().any(|(k, v)| {
                !(skip_merge_field && k == "<<")
                    && has_unspliced_copied_merge_at_depth(v, comments.field(k), depth + 1)
            })
        }
        _ => false,
    }
}

/// Splice every mapping in `(value, comments)` whose `"<<"` entry came from a merged source's own
/// aliased `<<` (`ObjectMap::has_copied_merge`) and has no surviving `*alias` mark (#8766).
///
/// Walks deepest-first so multi-level nested sources expand before the enclosing mapping splices
/// them, and never descends into a node printed as `*alias`.
pub(super) fn splice_copied_merges(value: &mut OwnedValue, comments: &mut CommentTree) -> bool {
    splice_copied_merges_at_depth(value, comments, 0)
}

fn splice_copied_merges_at_depth(
    value: &mut OwnedValue,
    comments: &mut CommentTree,
    depth: usize,
) -> bool {
    if depth >= succinctly::jq::MAX_VALUE_TREE_DEPTH || comments.alias_name().is_some() {
        return false;
    }
    match value {
        OwnedValue::Array(items) => {
            let has_child = items.iter().enumerate().any(|(i, item)| {
                has_unspliced_copied_merge_at_depth(item, comments.at_index(i), depth + 1)
            });
            if !has_child {
                return false;
            }
            let mut spliced = false;
            if let CommentTree::Array(_, child_trees) = comments {
                for (i, item) in items.iter_mut().enumerate() {
                    if let Some(child_tree) = child_trees.get_mut(i) {
                        spliced |= splice_copied_merges_at_depth(item, child_tree, depth + 1);
                    } else {
                        let mut empty = CommentTree::empty();
                        spliced |= splice_copied_merges_at_depth(item, &mut empty, depth + 1);
                    }
                }
            } else {
                let mut empty = CommentTree::empty();
                for item in items.iter_mut() {
                    spliced |= splice_copied_merges_at_depth(item, &mut empty, depth + 1);
                }
            }
            spliced
        }
        OwnedValue::Object(map) => {
            let skip_merge_field =
                map.has_copied_merge() && copied_merge_has_surviving_alias(map, comments);
            let has_child = map.iter().any(|(k, v)| {
                !(skip_merge_field && k == "<<")
                    && has_unspliced_copied_merge_at_depth(v, comments.field(k), depth + 1)
            });
            let mut spliced = false;
            if has_child {
                if let CommentTree::Object(_, child_fields, _) = comments {
                    for (k, v) in map.iter_mut() {
                        if skip_merge_field && k == "<<" {
                            continue;
                        }
                        if let Some(child_tree) = child_fields.get_mut(k) {
                            spliced |= splice_copied_merges_at_depth(v, child_tree, depth + 1);
                        } else {
                            let mut empty = CommentTree::empty();
                            spliced |= splice_copied_merges_at_depth(v, &mut empty, depth + 1);
                        }
                    }
                } else {
                    let mut empty = CommentTree::empty();
                    for (k, v) in map.iter_mut() {
                        if skip_merge_field && k == "<<" {
                            continue;
                        }
                        spliced |= splice_copied_merges_at_depth(v, &mut empty, depth + 1);
                    }
                }
            }
            if !map.has_copied_merge() || map.has_shadows() {
                return spliced;
            }
            if splice_copied_merge_one(map, comments) {
                spliced = true;
            }
            spliced
        }
        _ => false,
    }
}

/// [`splice_copied_merges`] for one mapping and its presentation (#8766), matching [`splice_merge`]
/// while also handling an empty or non-object `CommentTree`.
fn splice_copied_merge_one(map: &mut ObjectMap, tree: &mut CommentTree) -> bool {
    let Some(merge) = map.get("<<").cloned() else {
        map.clear_copied_merge();
        return false;
    };
    if copied_merge_has_surviving_alias(map, tree) {
        return false;
    }
    let merge_tree = tree.field("<<");
    let sources: Vec<(&ObjectMap, &CommentTree)> = match &merge {
        OwnedValue::Object(source) => vec![(source, merge_tree)],
        OwnedValue::Array(items) => {
            let sources: Option<Vec<_>> = items
                .iter()
                .enumerate()
                .rev()
                .map(|(i, item)| match item {
                    OwnedValue::Object(source) => Some((source, merge_tree.at_index(i))),
                    _ => None,
                })
                .collect();
            let Some(sources) = sources else {
                return false;
            };
            sources
        }
        _ => return false,
    };
    let mut spliced = ObjectMap::with_capacity(map.len());
    let rebuilt_meta = match &*tree {
        CommentTree::Object(meta, ..) => Some((**meta).clone()),
        _ => None,
    };
    let has_tree_obj = rebuilt_meta.is_some();
    let mut spliced_fields = IndexMap::new();
    let mut spliced_keys = IndexMap::new();
    let mut put = |key: &str, value: &OwnedValue, from: &CommentTree| {
        spliced.insert(key.to_owned(), value.clone());
        if has_tree_obj {
            spliced_fields.insert(key.to_owned(), from.field(key).clone());
            spliced_keys.shift_remove(key);
            if let CommentTree::Object(_, _, from_keys) = from {
                if let Some(key_meta) = from_keys.get(key) {
                    spliced_keys.insert(key.to_owned(), key_meta.clone());
                }
            }
        }
    };
    for (key, value) in map.iter() {
        if key != "<<" {
            put(key, value, tree);
            continue;
        }
        for (source, source_tree) in &sources {
            for (key, value) in *source {
                // A key the mapping holds beside the `<<` keeps its value.
                if key == "<<" || !map.contains_key(key) {
                    put(key, value, source_tree);
                }
            }
        }
    }
    if let Some(meta) = rebuilt_meta {
        *tree = CommentTree::object(meta, spliced_fields, spliced_keys);
    }
    *map = spliced;
    true
}

/// [`enforce_anchor_soundness`], where an alias of the trees in `origin` is held to what it stood
/// for when it was read (#8273): see [`ReplayOrigin`].
pub(super) fn enforce_anchor_soundness_from(
    value: &OwnedValue,
    comments: &mut CommentTree,
    sort_keys: bool,
    origin: Option<&ReplayOrigin>,
) -> Vec<Vec<MetaPathStep>> {
    let merges = enforce_anchor_soundness_aliases(value, comments, sort_keys, origin);
    // #8721: validate any recorded `<<: *anchor` merges against the surviving `&anchor`
    // declarations in exact emission order, marking sound ones for folding and clearing any that
    // fail order, both-directions value equality, or pre-merge shadow checks.
    let _ = validate_merge_records(value, comments, sort_keys);
    merges
}

#[cold]
#[inline(never)]
fn sanitize_alias_target_for_value(meta: &mut NodeMeta, value: Option<&OwnedValue>) {
    if let Some(value) = value {
        let is_c = matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_));
        let is_s = matches!(value, OwnedValue::String(_));
        let core = core_tag_of(value);
        *meta = core::mem::replace(meta, NodeMeta::empty()).map_alias_target(true, |ts, tt| {
            let keep = (is_c && ts == "flow") || (!is_c && is_s && ts != "flow");
            (
                if keep { ts } else { "" },
                tt.filter(|t| is_custom_tag(t) || t == core),
            )
        });
    }
}

/// Alias-mark soundness half of [`enforce_anchor_soundness_from`], run before
/// [`validate_merge_records`] (and before/after [`splice_unresolved_merges`] on the printed route).
pub(super) fn enforce_anchor_soundness_aliases(
    value: &OwnedValue,
    comments: &mut CommentTree,
    sort_keys: bool,
    origin: Option<&ReplayOrigin>,
) -> Vec<Vec<MetaPathStep>> {
    // Scoped so the scan's immutable borrow of `*comments` (and the anchor
    // names `declared` keys on, which live in it) has certainly ended
    // before the second pass takes a mutable one. The flagged paths borrow
    // only from `value`, which the second pass never touches.
    let (unresolvable, unresolvable_shadows, unresolvable_keys) = {
        let mut declared: IndexMap<&str, Declared<'_>> = IndexMap::new();
        let mut unresolvable = Unresolvable {
            origin,
            ..Unresolvable::default()
        };
        let mut path = Vec::new();
        scan_anchor_soundness(
            value,
            comments,
            sort_keys,
            &mut declared,
            &mut unresolvable,
            &mut path,
            0,
        );
        (
            unresolvable.nodes,
            unresolvable.shadow_nodes,
            unresolvable.keys,
        )
    };
    for steps in &unresolvable {
        if let Some(node) = comment_tree_at_path_mut(comments, steps) {
            let node_val = owned_value_at(value, &meta_path_of(steps));
            sanitize_alias_target_for_value(&mut node.meta_mut(), node_val);
            node.meta_mut().drop_alias(steps.is_empty());
        }
    }
    for steps in &unresolvable_shadows {
        if let Some(node) = comment_tree_at_soundness_path_mut(comments, steps) {
            let node_val = owned_value_at_soundness_path(value, steps);
            sanitize_alias_target_for_value(&mut node.meta_mut(), node_val);
            node.meta_mut().drop_alias(false);
        }
    }
    for (steps, key) in &unresolvable_keys {
        if let Some(node) = comment_tree_at_soundness_path_mut(comments, steps) {
            node.clear_key_alias(key);
        }
    }
    // #8502: the mappings whose `<<` (or an item of its sequence) lost its mark, deepest first.
    let mut merges: Vec<Vec<MetaPathStep>> = unresolvable
        .iter()
        .filter_map(|steps| match steps.as_slice() {
            [mapping @ .., TreeStep::Key("<<")]
            | [mapping @ .., TreeStep::Key("<<"), TreeStep::Index(_)] => {
                Some(meta_path_of(mapping))
            }
            _ => None,
        })
        .collect();
    crate::util::sort::sort_slice_by_key(&mut merges, |path| core::cmp::Reverse(path.len()));
    merges
}

/// Whether `y_parent` and `a_parent` carry identical key presentation for `key`, and `y_parent`
/// does not declare a `&key_anchor` of its own (#8721).
fn key_presentation_matches_anchor(
    y_parent: &CommentTree,
    a_parent: &CommentTree,
    key: &str,
) -> bool {
    y_parent.key_anchor(key).is_none()
        && y_parent.key_comment(key) == a_parent.key_comment(key)
        && y_parent.key_style(key) == a_parent.key_style(key)
        && y_parent.key_tag(key) == a_parent.key_tag(key)
        && y_parent.key_alias(key) == a_parent.key_alias(key)
}

/// Whether `y_node`'s own presentation matches `a_node`'s, ignoring any `&anchor` declared on
/// `a_node` (which `#2513` strips when copying merged members into `y`) while rejecting any
/// `&anchor` declared on `y_node` itself (#8721).
///
/// `val` is the node's value, already found identical on both sides: one that carries its own text
/// (`True`, `~`, `0x10`) was compared by it, and only the anchor's tree records it as a spelling.
///
/// `unrecorded_merge`: accept a copy with no merge record where the anchor's node has one (#10148).
/// A merged member below its source is never given one (`to_owned_with_comments`), and the values
/// are identical, so `<<: *anchor` still stands for what the copy holds.
fn node_presentation_matches_anchor(
    val: &OwnedValue,
    y_node: &CommentTree,
    a_node: &CommentTree,
    unrecorded_merge: bool,
) -> bool {
    let ym = y_node.meta();
    let am = a_node.meta();
    y_node.declared_anchor().is_none()
        && y_node.alias_name() == a_node.alias_name()
        && ym.comment == am.comment
        && ym.style == am.style
        && ym.head_comment() == am.head_comment()
        && ym.foot_comment() == am.foot_comment()
        && ym.tag() == am.tag()
        && (matches!(
            val,
            OwnedValue::SpelledScalar(..) | OwnedValue::NumberLiteral(..)
        ) || ym.spelling() == am.spelling())
        && (ym.merge_record() == am.merge_record()
            || (unrecorded_merge && ym.merge_record().is_none()))
}

/// Whether the entire subtree of merged field `key` in `y` matches the winning anchor's field
/// presentation (iterative, zero recursion stack, #8721).
///
/// Rejects folding whenever `y`'s field carries a `&anchor` declaration (value or key) or any
/// comment/style/tag/spelling/merge difference from the anchor (e.g. `.y.r line_comment = "hi"` or
/// `.y.r tag = "!custom"`), so folding never silently discards a metadata write (ADR-0018 Rule 4(b)).
/// `unrecorded_merge` is [`node_presentation_matches_anchor`]'s, for every node of the subtree.
pub(super) fn field_presentation_matches_anchor(
    val: &OwnedValue,
    y_parent: &CommentTree,
    a_parent: &CommentTree,
    key: &str,
    unrecorded_merge: bool,
) -> bool {
    if !key_presentation_matches_anchor(y_parent, a_parent, key) {
        return false;
    }
    let mut stack = vec![(val, y_parent.field(key), a_parent.field(key))];
    while let Some((v, yn, an)) = stack.pop() {
        if !node_presentation_matches_anchor(v, yn, an, unrecorded_merge) {
            return false;
        }
        if matches!(yn, CommentTree::Silent(_)) && matches!(an, CommentTree::Silent(_)) {
            continue;
        }
        match v {
            OwnedValue::Object(map) => {
                for (k, cv) in map {
                    if !key_presentation_matches_anchor(yn, an, k) {
                        return false;
                    }
                    stack.push((cv, yn.field(k), an.field(k)));
                }
            }
            OwnedValue::Array(items) => {
                for (i, cv) in items.iter().enumerate() {
                    stack.push((cv, yn.at_index(i), an.at_index(i)));
                }
            }
            _ => {}
        }
    }
    true
}

/// Collect every `&anchor` declared on `root` or any descendant (value or mapping key),
/// iteratively with zero recursion stack (#8721).
pub(super) fn collect_declared_anchors_in_tree<'c>(
    root: &'c CommentTree,
    out: &mut std::collections::BTreeSet<&'c str>,
) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if let Some(name) = node.declared_anchor() {
            out.insert(name);
        }
        match node {
            CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
            CommentTree::Array(_, items) => stack.extend(items.iter()),
            CommentTree::Object(_, fields, _) => {
                for (k, v) in fields.iter() {
                    if let Some(name) = node.key_anchor(k) {
                        out.insert(name);
                    }
                    if let Some(km) = node.key_meta(k) {
                        for leaf in km.shadow_keys() {
                            if let Some(name) = leaf.key_anchor(k) {
                                out.insert(name);
                            }
                        }
                        stack.extend(km.shadows().iter());
                    }
                    stack.push(v);
                }
            }
        }
    }
}

/// A previously emitted `&anchor` mapping, its presentation tree, and its validated folded-key
/// set (when the anchor itself folds a `<<` merge), tracked by [`scan_merge_records`] (#8721,
/// #8503).
#[derive(Clone)]
struct DeclaredMergeAnchor<'v, 'c> {
    value: &'v OwnedValue,
    comments: &'c CommentTree,
    folded_keys: Option<Vec<String>>,
}

/// Whether `actual_val` (`obj["<<"]`) and `y_parent`'s `"<<"` presentation are an unmodified copy
/// of a folded source anchor's `MergeEntryRecord` (#8503).
///
/// In default yq rendering (`!spec_mode`), merging `*mid` where `mid` itself folds `<<: *base`
/// (or `<<: [*b1, *b2]`) copies `mid`'s raw `"<<"` entry into `obj` as key `"<<"` with alias
/// mark(s) pointing to `base` (or `[b1, b2]`). Checking value identity, alias marks, and
/// presentation ensures folding declines if the user rewrote or annotated `obj["<<"]` (e.g.
/// `.a[0]."<<" = {"n": 1}`).
fn copied_merge_field_matches_entry<'c>(
    actual_val: &OwnedValue,
    y_parent: &CommentTree,
    entry: &MergeEntryRecord,
    declared: &IndexMap<&'c str, DeclaredMergeAnchor<'_, 'c>>,
) -> bool {
    if y_parent.key_anchor("<<").is_some()
        || y_parent.key_tag("<<").is_some()
        || y_parent.key_alias("<<").is_some()
        || !matches!(y_parent.key_style("<<"), "" | KEY_STYLE_PLAIN_MERGE)
        || y_parent.key_comment("<<") != entry.key_comment.as_deref()
    {
        return false;
    }
    let merge_tree = y_parent.field("<<");
    let meta = merge_tree.meta();
    if merge_tree.declared_anchor().is_some()
        || meta.tag().is_some()
        || meta.comment.as_deref() != entry.line_comment.as_deref()
        || meta.head_comment() != entry.head_comment.as_slice()
        || meta.foot_comment() != entry.foot_comment.as_slice()
    {
        return false;
    }
    if !entry.is_sequence {
        let [src_anchor] = entry.anchors.as_slice() else {
            return false;
        };
        let Some(src_decl) = declared.get(src_anchor.as_str()) else {
            return false;
        };
        meta.style.is_empty()
            && merge_tree.alias_name() == Some(src_anchor.as_str())
            && actual_val.identical(src_decl.value)
    } else {
        let expected_style = if entry.seq_is_flow { "flow" } else { "" };
        let OwnedValue::Array(items) = actual_val else {
            return false;
        };
        if meta.style != expected_style
            || merge_tree.alias_name().is_some()
            || items.len() != entry.anchors.len()
        {
            return false;
        }
        for (i, (src_anchor, item)) in entry.anchors.iter().zip(items).enumerate() {
            let Some(src_decl) = declared.get(src_anchor.as_str()) else {
                return false;
            };
            let elem_tree = merge_tree.at_index(i);
            let em = elem_tree.meta();
            if elem_tree.declared_anchor().is_some()
                || elem_tree.alias_name() != Some(src_anchor.as_str())
                || em.comment.is_some()
                || !em.head_comment().is_empty()
                || !em.foot_comment().is_empty()
                || em.tag().is_some()
                || !em.style.is_empty()
                || !item.identical(src_decl.value)
            {
                return false;
            }
        }
        true
    }
}

/// Whether `anchor_name` (or any earlier anchor transitively referenced by its folded `<<`
/// merge(s)) supplies `key` (#8503).
///
/// At 3+ levels of nested merges (e.g. `x0 -> x1 -> x2 -> y`), `x2`'s `OwnedValue` holds
/// `"<<": *x0` rather than `x0`'s own keys, so checking only `x2`'s immediate `ObjectMap` keys
/// would miss keys from `x0`. Walking `declared` iteratively with a visited set catches every
/// transitively supplied key without cycles or recursion depth growth.
fn anchor_supplies_key<'c>(
    anchor_name: &str,
    key: &str,
    declared: &IndexMap<&'c str, DeclaredMergeAnchor<'_, 'c>>,
) -> bool {
    let Some((&root_name, _)) = declared.get_key_value(anchor_name) else {
        return false;
    };
    let mut visited: std::collections::BTreeSet<&'c str> = std::collections::BTreeSet::new();
    let mut stack: Vec<&'c str> = vec![root_name];
    while let Some(name) = stack.pop() {
        if !visited.insert(name) {
            continue;
        }
        let Some(decl) = declared.get(name) else {
            continue;
        };
        if let OwnedValue::Object(anchor_obj) = decl.value {
            if anchor_obj.contains_key(key) {
                return true;
            }
        }
        if decl.folded_keys.is_some() {
            if let Some(record) = decl.comments.meta().merge_record() {
                for slot in &record.slots {
                    if let MergeSlotRecord::Merge(entry) = slot {
                        for src in &entry.anchors {
                            stack.push(src.as_str());
                        }
                    }
                }
            }
        }
    }
    false
}

/// Validation verdict for one mapping's `MappingMergeRecord` (#8721, #8503).
enum MergeVerdict {
    /// Sound to fold: omit these keys from local emission and emit `!!merge <<: ...`.
    Fold(Vec<String>),
    /// Decline folding and expand cleanly.
    Decline,
    /// Decline folding because a local key emitted before `<<` (in slot order or under
    /// `--sort-keys`) is shadowed by a merge source; on the printed route, any copied aliased
    /// `"<<"` entry is spliced so it cannot clobber that local key on read-back (#8503).
    DeclinePreMergeShadow,
}

/// Recorded validation decision for one mapping at `TreeStep` path (#8721).
type MergeDecision<'v> = (Vec<TreeStep<'v>>, MergeVerdict);

/// Checks every soundness condition for folding `record` back into `<<: *anchor` on `obj` (#8721).
///
/// Returns [`MergeVerdict::Fold`] with the keys supplied by `<<` (omitted from local emission)
/// when every soundness condition holds, or a decline verdict to expand cleanly.
/// Marked `#[inline(never)]` so its local collections never bloat [`scan_merge_records`]'s
/// recursive stack frame (`i3260_depth_capacity`).
#[inline(never)]
fn compute_validated_folded_keys<'v, 'c>(
    obj: &'v ObjectMap,
    comments: &'c CommentTree,
    record: &MappingMergeRecord,
    declared: &IndexMap<&'c str, DeclaredMergeAnchor<'v, 'c>>,
    earlier_slot_declared: &[IndexMap<&'c str, DeclaredMergeAnchor<'v, 'c>>],
    sort_keys: bool,
) -> MergeVerdict {
    let slot_declared = |merge_idx: usize| earlier_slot_declared.get(merge_idx).unwrap_or(declared);
    let has_local_double_lt = record
        .slots
        .iter()
        .any(|slot| matches!(slot, MergeSlotRecord::Local(k) if k == "<<"));
    if obj.has_shadows()
        || (record.spec_mode
            && obj.contains_key("<<")
            && (!has_local_double_lt || is_tree_merge_key(comments)))
    {
        return MergeVerdict::Decline;
    }

    // Order & anchor kind: every source anchor must have been emitted earlier as a mapping.
    let mut has_merge = false;
    let mut merge_idx = 0usize;
    for slot in &record.slots {
        if let MergeSlotRecord::Merge(entry) = slot {
            let slot_decl = slot_declared(merge_idx);
            merge_idx += 1;
            if entry.anchors.is_empty() && !entry.is_sequence {
                return MergeVerdict::Decline;
            }
            for anchor in &entry.anchors {
                if !matches!(
                    slot_decl.get(anchor.as_str()),
                    Some(DeclaredMergeAnchor {
                        value: OwnedValue::Object(_),
                        ..
                    })
                ) {
                    return MergeVerdict::Decline;
                }
            }
            has_merge = true;
        }
    }
    if !has_merge {
        return MergeVerdict::Decline;
    }

    // Collect surviving original local keys (in slot order, deduplicated).
    let mut slot_locals: Vec<&str> = Vec::new();
    let mut slot_local_set: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for slot in &record.slots {
        if let MergeSlotRecord::Local(k) = slot {
            if obj.contains_key(k.as_str()) && slot_local_set.insert(k.as_str()) {
                slot_locals.push(k.as_str());
            }
        }
    }

    // If not sorting keys, decline when surviving local keys were reordered relative to `slots`
    // (e.g. `sort_keys(..)` reordered local keys around `<<`). In default mode an override can
    // also read as moved where nothing was, which is settled once the folded keys are known.
    let locals_moved = !sort_keys
        && slot_locals.len() > 1
        && !obj
            .keys()
            .filter(|k| slot_local_set.contains(k))
            .eq(slot_locals.iter().copied());
    if locals_moved && record.spec_mode {
        return MergeVerdict::Decline;
    }

    // v1 pre-merge shadow check: in default mode, decline if any surviving local key written
    // BEFORE a `<<` is supplied (directly or transitively through folded anchors) by any anchor
    // referenced by that (or a later) `<<`.
    if !record.spec_mode {
        let mut locals_so_far: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        let mut merge_idx = 0usize;
        for slot in &record.slots {
            match slot {
                MergeSlotRecord::Local(k) => {
                    if obj.contains_key(k.as_str()) {
                        locals_so_far.insert(k.as_str());
                    }
                }
                MergeSlotRecord::Merge(entry) => {
                    let slot_decl = slot_declared(merge_idx);
                    merge_idx += 1;
                    if !locals_so_far.is_empty() {
                        for anchor in &entry.anchors {
                            if locals_so_far
                                .iter()
                                .any(|&k| anchor_supplies_key(anchor.as_str(), k, slot_decl))
                            {
                                return if locals_moved {
                                    MergeVerdict::Decline
                                } else {
                                    MergeVerdict::DeclinePreMergeShadow
                                };
                            }
                        }
                    }
                }
            }
        }
    }

    // Compute what value and presentation each key receives from the merge slots alone (earlier
    // source wins within a sequence; in default mode, a later `<<` slot overwrites an earlier
    // `<<` slot).
    let mut expected_merged: IndexMap<&'v str, (&'v OwnedValue, &'c CommentTree)> = IndexMap::new();
    let mut expected_merge_entry: Option<(&'c MergeEntryRecord, usize)> = None;
    let mut merge_idx = 0usize;
    if record.spec_mode {
        for slot in &record.slots {
            if let MergeSlotRecord::Merge(entry) = slot {
                let slot_decl = slot_declared(merge_idx);
                merge_idx += 1;
                for anchor in &entry.anchors {
                    if let Some(decl) = slot_decl.get(anchor.as_str()) {
                        if let OwnedValue::Object(anchor_obj) = decl.value {
                            for (ak, av) in anchor_obj {
                                expected_merged.entry(ak).or_insert((av, decl.comments));
                            }
                        }
                    }
                }
            }
        }
    } else {
        for slot in &record.slots {
            if let MergeSlotRecord::Merge(entry) = slot {
                let cur_merge_idx = merge_idx;
                let slot_decl = slot_declared(cur_merge_idx);
                merge_idx += 1;
                for anchor in entry.anchors.iter().rev() {
                    if let Some(decl) = slot_decl.get(anchor.as_str()) {
                        let OwnedValue::Object(anchor_obj) = decl.value else {
                            continue;
                        };
                        if let Some(anchor_folded) = decl.folded_keys.as_deref() {
                            // #8503: `anchor` itself folds its `<<` merge into emitted
                            // `!!merge <<: ...`. In default yq rendering, merging `*anchor`
                            // copies `anchor`'s raw entries: its `<<` merge entry plus its
                            // non-folded keys. Decline folding if `anchor` has multiple `<<`
                            // slots or a non-folded `"<<"` key.
                            let Some(anchor_record) = decl.comments.meta().merge_record() else {
                                return MergeVerdict::Decline;
                            };
                            let mut merge_slots =
                                anchor_record.slots.iter().filter_map(|s| match s {
                                    MergeSlotRecord::Merge(e) => Some(e),
                                    MergeSlotRecord::Local(_) => None,
                                });
                            let Some(anchor_merge_entry) = merge_slots.next() else {
                                return MergeVerdict::Decline;
                            };
                            if merge_slots.next().is_some() {
                                return MergeVerdict::Decline;
                            }
                            if expected_merged.contains_key("<<") {
                                return MergeVerdict::Decline;
                            }
                            expected_merge_entry = Some((anchor_merge_entry, cur_merge_idx));
                            for (ak, av) in anchor_obj {
                                if !anchor_folded.iter().any(|f| f == ak) {
                                    if ak == "<<" {
                                        return MergeVerdict::Decline;
                                    }
                                    expected_merged.insert(ak, (av, decl.comments));
                                }
                            }
                        } else {
                            // Decline if `anchor_obj` holds an un-folded `!!merge <<` key (or
                            // conflicts with an already-recorded `expected_merge_entry`); an
                            // ordinary quoted / `!!str` `"<<"` key on the anchor folds like any
                            // other member (#8740).
                            if anchor_obj.contains_key("<<")
                                && (is_tree_merge_key(decl.comments)
                                    || expected_merge_entry.is_some())
                            {
                                return MergeVerdict::Decline;
                            }
                            for (ak, av) in anchor_obj {
                                expected_merged.insert(ak, (av, decl.comments));
                            }
                        }
                    }
                }
            }
        }
    }

    // Both-directions soundness check:
    // - Every non-local anchor key MUST exist in `obj` (otherwise reading back `<<: *c` would
    //   silently resurrect a deleted key).
    // - If its value in `obj` is identical to the anchor's expected value AND its presentation
    //   (comments, style, tag, spelling, key/value anchors) matches the winning anchor, it folds
    //   into `<<`. If presentation diverged (e.g. `.y.r line_comment = "hi"` or `.y.r tag = "!x"`),
    //   decline folding so the metadata write is never silently discarded (ADR-0018 Rule 4(b)).
    // - If its value in `obj` diverged (e.g. `.y |= . + {r: 3}`), it is left out of `folded_keys`
    //   and emitted as a local override after `<<`.
    let mut folded_keys: Vec<String> = Vec::new();
    if let Some((anchor_merge_entry, entry_merge_idx)) = expected_merge_entry {
        if slot_local_set.contains("<<") {
            return MergeVerdict::Decline;
        }
        let Some(actual_merge_val) = obj.get("<<") else {
            return MergeVerdict::Decline;
        };
        if !copied_merge_field_matches_entry(
            actual_merge_val,
            comments,
            anchor_merge_entry,
            slot_declared(entry_merge_idx),
        ) {
            return MergeVerdict::Decline;
        }
        folded_keys.push("<<".to_string());
    } else if obj.contains_key("<<")
        && !expected_merged.contains_key("<<")
        && (!slot_local_set.contains("<<") || is_tree_merge_key(comments))
    {
        return MergeVerdict::Decline;
    }
    for (&ak, &(expected_val, anchor_tree)) in &expected_merged {
        if slot_local_set.contains(ak) {
            continue;
        }
        let Some(actual_val) = obj.get(ak) else {
            return MergeVerdict::Decline;
        };
        if actual_val.identical(expected_val) {
            if !field_presentation_matches_anchor(actual_val, comments, anchor_tree, ak, true) {
                return MergeVerdict::Decline;
            }
            folded_keys.push(ak.to_string());
        }
    }

    // Redeclaration soundness check (ADR-0018 Rule 4(a)): surviving `slot_local_set` keys emitted
    // before `<<` were already scanned into `slot_declared` (#9545). Under `--sort-keys`, also
    // guard non-slot local keys (newly added or diverged overrides) sorting `< "<<"` that could
    // redeclare a merge source anchor before `!!merge <<:`.
    if sort_keys {
        let mut redeclared_before_sorted_merge: std::collections::BTreeSet<&'c str> =
            std::collections::BTreeSet::new();
        for k in obj.keys() {
            if k < "<<" && !slot_local_set.contains(k) && !folded_keys.iter().any(|f| f == k) {
                if let Some(ka) = comments.key_anchor(k) {
                    redeclared_before_sorted_merge.insert(ka);
                }
                collect_declared_anchors_in_tree(
                    comments.field(k),
                    &mut redeclared_before_sorted_merge,
                );
            }
        }
        if !redeclared_before_sorted_merge.is_empty()
            && record.slots.iter().any(|slot| match slot {
                MergeSlotRecord::Merge(entry) => entry
                    .anchors
                    .iter()
                    .any(|a| redeclared_before_sorted_merge.contains(a.as_str())),
                MergeSlotRecord::Local(_) => false,
            })
        {
            return MergeVerdict::Decline;
        }
    }

    // Sorted pre-merge shadow check (ADR-0018 Rule 4(a)): under `--sort-keys` in default mode,
    // `collect_folded_emit_items` sorts `Merge` as `"<<"`, so any non-folded override key `< "<<"`
    // (e.g. `"1": 999`) supplied directly or transitively by a merge source would be emitted
    // before `!!merge <<: *c` and clobbered on read-back.
    if sort_keys && !record.spec_mode {
        for k in obj.keys() {
            if k < "<<"
                && !folded_keys.iter().any(|f| f == k)
                && (expected_merged.contains_key(k)
                    || record.slots.iter().any(|slot| match slot {
                        MergeSlotRecord::Merge(entry) => entry
                            .anchors
                            .iter()
                            .any(|a| anchor_supplies_key(a.as_str(), k, declared)),
                        MergeSlotRecord::Local(_) => false,
                    }))
            {
                return MergeVerdict::DeclinePreMergeShadow;
            }
        }
    }

    // #9151: under `--sort-keys` the written order of a merge and its local keys differs from the
    // input's, and yq then reads the merge back without a key of a source after the first
    // whenever a local key's scalar value is that key's name (`<<: [*a, *b]` and `t: name`, with
    // `name` in `*b`; seen with the local key before or after `<<`, and at source indices 1 and
    // 3), where the input's own order keeps it. Which written orders lose it is yq's, not
    // derived here: every local value naming a key of any later source declines the fold (by its
    // text or its source spelling, which is what yq compares), which costs nothing but the fold. Not under `--yaml-fix-merge-anchor-to-spec`. Expand the merge
    // instead of folding it.
    if sort_keys && !record.spec_mode {
        let later_sources_supply = |text: &str| {
            record.slots.iter().any(|slot| match slot {
                MergeSlotRecord::Merge(entry) => entry
                    .anchors
                    .iter()
                    .skip(1)
                    .any(|a| anchor_supplies_key(a.as_str(), text, declared)),
                MergeSlotRecord::Local(_) => false,
            })
        };
        for (k, v) in obj {
            if !folded_keys.iter().any(|f| f == k) {
                // yq compares the raw spelling of the value (`0x1F`, `~`, `True`) with the key's
                // text, so test the resolved text and the recorded source spelling both.
                let text = match v {
                    OwnedValue::String(t) => Some(t.to_string()),
                    other => plain_scalar_text(other),
                };
                let spelled = comments
                    .field(k)
                    .meta()
                    .spelling()
                    .filter(|t| !t.is_empty());
                if text
                    .as_deref()
                    .into_iter()
                    .chain(spelled)
                    .any(later_sources_supply)
                {
                    return MergeVerdict::Decline;
                }
            }
        }
    }

    let mut check_order = locals_moved;
    // Under `!sort_keys`, if `obj` was reordered (e.g. `sort_keys(.)`) so a folded key now
    // appears before a surviving local key that precedes the first `<<` slot, decline folding so
    // emitting that local key before `<<` does not undo the key order (#9545).
    if !sort_keys && !folded_keys.is_empty() {
        let mut pre: std::collections::BTreeSet<&str> = record
            .slots
            .iter()
            .map_while(|s| match s {
                MergeSlotRecord::Local(k) => Some(k.as_str()),
                MergeSlotRecord::Merge(_) => None,
            })
            .filter(|k| obj.contains_key(*k))
            .collect();
        for k in obj.keys() {
            if pre.is_empty() {
                break;
            }
            if !pre.remove(k) && folded_keys.iter().any(|f| f == k) {
                return MergeVerdict::Decline;
            }
        }
        // Default mode: verify order if a post-`<<` local precedes a folded key (#6838).
        if !record.spec_mode && !check_order {
            let i = record
                .slots
                .iter()
                .rposition(|s| matches!(s, MergeSlotRecord::Merge(_)))
                .unwrap_or(0);
            let mut seen_post = false;
            check_order = obj.keys().any(|k| {
                let p = record.slots[i + 1..]
                    .iter()
                    .any(|s| matches!(s, MergeSlotRecord::Local(l) if l.as_str() == k));
                seen_post |= p;
                !p && seen_post && folded_keys.iter().any(|f| f == k)
            });
        }
    }

    if check_order
        && !merge_reader_keeps_order(obj, record, &folded_keys, declared, earlier_slot_declared)
    {
        return MergeVerdict::Decline;
    }

    MergeVerdict::Fold(folded_keys)
}

/// Whether a reader of the folded text would list `obj`'s keys in the order it holds them, so a
/// local key that overrides a source listed after the first, and so sits at that source's
/// position, is no reorder (#8904). Default mode only; a source that itself folds a merge is not
/// answered for.
#[inline(never)]
fn merge_reader_keeps_order<'c>(
    obj: &ObjectMap,
    record: &MappingMergeRecord,
    folded_keys: &[String],
    declared: &IndexMap<&'c str, DeclaredMergeAnchor<'_, 'c>>,
    earlier_slot_declared: &[IndexMap<&'c str, DeclaredMergeAnchor<'_, 'c>>],
) -> bool {
    let items = folded_emit_items(obj, record, folded_keys, false);
    let local_at: std::collections::BTreeMap<&str, usize> = items
        .iter()
        .enumerate()
        .filter_map(|(at, item)| match item {
            MappedEmitItem::Local(k, _) => Some((*k, at)),
            MappedEmitItem::Merge(_) => None,
        })
        .collect();
    let mut order: IndexSet<&str> = IndexSet::new();
    let mut merge_idx = 0usize;
    for (at, item) in items.iter().enumerate() {
        match item {
            MappedEmitItem::Local(k, _) => {
                order.insert(*k);
            }
            MappedEmitItem::Merge(entry) => {
                let slot_decl = earlier_slot_declared.get(merge_idx).unwrap_or(declared);
                merge_idx += 1;
                // Sources are read from the last listed to the first, whose overridden keys
                // move to the override.
                for (n, anchor) in entry.anchors.iter().enumerate().rev() {
                    let Some(DeclaredMergeAnchor {
                        value: OwnedValue::Object(source),
                        folded_keys: None,
                        ..
                    }) = slot_decl.get(anchor.as_str())
                    else {
                        return false;
                    };
                    for key in source.keys() {
                        let moves = n == 0 && local_at.get(key).is_some_and(|&local| local > at);
                        if obj.contains_key(key) && !moves {
                            order.insert(key);
                        }
                    }
                }
            }
        }
    }
    obj.keys().eq(order.iter().copied())
}

/// Non-folded local keys of `obj` in their exact folded emission order (#8721).
#[inline(never)]
fn folded_emit_key_order<'v>(
    obj: &'v ObjectMap,
    record: &MappingMergeRecord,
    folded_keys: &[String],
    sort_keys: bool,
) -> Vec<&'v str> {
    if sort_keys {
        let mut order: Vec<&'v str> = obj
            .keys()
            .filter(|k| !folded_keys.iter().any(|f| f == k))
            .collect();
        order.sort_unstable();
        return order;
    }
    let mut order: Vec<&'v str> = Vec::with_capacity(obj.len());
    let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for slot in &record.slots {
        if let MergeSlotRecord::Local(k) = slot {
            if !folded_keys.iter().any(|f| f == k) {
                if let Some((ok, _)) = obj.get_key_value(k.as_str()) {
                    if seen.insert(ok) {
                        order.push(ok);
                    }
                }
            }
        }
    }
    for k in obj.keys() {
        if !folded_keys.iter().any(|f| f == k) && seen.insert(k) {
            order.push(k);
        }
    }
    order
}

/// Keys of `obj` in standard YAML emission order (sorted if `sort_keys`).
fn sorted_object_keys<'v>(obj: &'v ObjectMap, sort_keys: bool) -> Vec<&'v str> {
    let mut keys: Vec<&'v str> = obj.keys().collect();
    if sort_keys {
        keys.sort_unstable();
    }
    keys
}

/// Validates every `MappingMergeRecord` in `comments` in exact YAML emission order (#8721).
///
/// Split into an immutable scan pass (borrowing both `value` and `comments` so `declared` holds
/// `(&OwnedValue, &CommentTree)` with zero cloning) and a mutable apply pass, mirroring
/// [`enforce_anchor_soundness_from`]. Returns the deepest-first paths of mappings that declined
/// folding due to a pre-merge shadow while still carrying a copied `"<<"` key (#8503).
///
/// Every fold it accepts is then held to [`merges_not_reading_back`] (#8900): a mapping whose folded
/// text a reader would resolve to different values is expanded instead, and the rest re-validated
/// against that, until every remaining fold reads back.
fn validate_merge_records(
    value: &OwnedValue,
    comments: &mut CommentTree,
    sort_keys: bool,
) -> Vec<Vec<MetaPathStep>> {
    let mut folded = Vec::new();
    let mut shadowed_merges = validate_merge_records_once(value, comments, sort_keys, &mut folded);
    // Each round clears at least one record, so the folds run out before the bound does.
    for _ in 0..=folded.len() {
        if folded.is_empty() {
            break;
        }
        let mismatched = merges_not_reading_back(value, comments, sort_keys, &folded);
        if mismatched.is_empty() {
            break;
        }
        for path in &mismatched {
            let steps = tree_steps_of(path);
            let has_merge_key = comment_tree_at_path_mut(comments, &steps).is_some_and(|node| {
                node.meta_mut().clear_merge_record();
                is_tree_merge_key(node)
            });
            // An expanded mapping that still holds a copied aliased `"<<"` would merge it again on
            // read-back; the printed route splices it out as it does a pre-merge shadow (#8503).
            if has_merge_key
                && matches!(owned_value_at(value, path), Some(OwnedValue::Object(map)) if map.contains_key("<<"))
                && !shadowed_merges.contains(path)
            {
                shadowed_merges.push(path.clone());
            }
        }
        folded.clear();
        for path in validate_merge_records_once(value, comments, sort_keys, &mut folded) {
            if !shadowed_merges.contains(&path) {
                shadowed_merges.push(path);
            }
        }
    }
    crate::util::sort::sort_slice_by_key(&mut shadowed_merges, |path| {
        core::cmp::Reverse(path.len())
    });
    shadowed_merges
}

/// [`TreeStep`]s borrowing the keys of a [`MetaPathStep`] path.
pub(super) fn tree_steps_of(path: &[MetaPathStep]) -> Vec<TreeStep<'_>> {
    path.iter()
        .map(|step| match step {
            MetaPathStep::Key(key) => TreeStep::Key(key),
            MetaPathStep::Index(i) => TreeStep::Index(*i),
        })
        .collect()
}

/// The subtree of `tree` at `path`, falling back to [`CommentTree::shared_empty`] for any
/// unannotated step.
fn comment_tree_at_meta_path<'t>(tree: &'t CommentTree, path: &[MetaPathStep]) -> &'t CommentTree {
    let mut node = tree;
    for step in path {
        node = match step {
            MetaPathStep::Key(key) => node.field(key),
            MetaPathStep::Index(i) => node.at_index(*i),
        };
    }
    node
}

/// The paths among `paths` whose mapping, as `value` and `comments` write it, a reader would
/// resolve to a value other than the one in the pipeline (#8900, ADR-0018 rule 4(b)).
///
/// The document is written as YAML and read back by the same reader every input takes, under the
/// same merge order (yq's own by default, the spec's under `--yaml-fix-merge-anchor-to-spec`), so
/// each `<<` is resolved against the anchors as they are written, folds of their own included.
/// Both sides are compared with every `<<` merge entry they still hold resolved
/// ([`merges_resolved`]), leaving quoted or `!!str` `"<<"` keys intact (#8740). Text that does not
/// read back at all fails every path. Called only with a path to check, so a document with no `<<`
/// written never pays for it.
#[inline(never)]
pub(super) fn merges_not_reading_back(
    value: &OwnedValue,
    comments: &CommentTree,
    sort_keys: bool,
    paths: &[Vec<MetaPathStep>],
) -> Vec<Vec<MetaPathStep>> {
    let config = OutputConfig::read_back_probe(sort_keys);
    let text = emit_yaml_value(value, comments, &config, "", false);
    let Some((read, read_comments)) = read_back_yaml(text.as_bytes()) else {
        return paths.to_vec();
    };
    paths
        .iter()
        .filter(
            |path| match (owned_value_at(value, path), owned_value_at(&read, path)) {
                (Some(ours), Some(theirs)) => {
                    let ours_tree = comment_tree_at_meta_path(comments, path);
                    let theirs_tree = comment_tree_at_meta_path(&read_comments, path);
                    merges_resolved(ours, ours_tree, 0) != merges_resolved(theirs, theirs_tree, 0)
                }
                _ => true,
            },
        )
        .cloned()
        .collect()
}

/// `value` with each mapping's merge `<<` entry replaced by the members it names, under the keys
/// the mapping does not already hold, the earlier-listed source winning (#8900).
///
/// Matches what a lookup into the mapping answers and the rule [`splice_merge`] writes such an
/// entry out by. A mapping with repeated keys, a `<<` that is not a mapping or a sequence of them,
/// and a quoted, block-scalar, `!!str`, or computed `"<<"` key (`!is_tree_merge_key`, #8740) are
/// kept as they are.
fn merges_resolved(value: &OwnedValue, tree: &CommentTree, depth: usize) -> OwnedValue {
    assert_value_tree_depth(depth);
    match value {
        OwnedValue::Array(items) => OwnedValue::Array(
            items
                .iter()
                .enumerate()
                .map(|(i, item)| merges_resolved(item, tree.at_index(i), depth + 1))
                .collect::<Vec<_>>()
                .into(),
        ),
        OwnedValue::Object(map) if !map.has_shadows() => {
            let sources: Option<Vec<(&OwnedValue, &CommentTree)>> = if is_tree_merge_key(tree) {
                let merge_tree = tree.field("<<");
                match map.get("<<") {
                    None => Some(Vec::new()),
                    Some(source @ OwnedValue::Object(_)) => Some(vec![(source, merge_tree)]),
                    Some(OwnedValue::Array(items))
                        if items.iter().all(|i| matches!(i, OwnedValue::Object(_))) =>
                    {
                        Some(
                            items
                                .iter()
                                .enumerate()
                                .map(|(i, item)| (item, merge_tree.at_index(i)))
                                .collect(),
                        )
                    }
                    Some(_) => None,
                }
            } else {
                None
            };
            let mut out = ObjectMap::with_capacity(map.len());
            for (key, member) in map {
                if key != "<<" || sources.is_none() {
                    out.insert_shared(
                        succinctly::jq::SharableString::from(key),
                        merges_resolved(member, tree.field(key), depth + 1),
                    );
                }
            }
            for (source, source_tree) in sources.unwrap_or_default() {
                if let OwnedValue::Object(members) = merges_resolved(source, source_tree, depth + 1)
                {
                    for (key, member) in members.into_shared_iter() {
                        if !out.contains_key(key.as_str()) {
                            out.insert_shared(key, member);
                        }
                    }
                }
            }
            OwnedValue::Object(out)
        }
        _ => value.clone(),
    }
}

/// Paths of the mappings that write a copied `<<` entry as an alias (`<<: *name`, or a sequence
/// of them), which a reader merges again (#8900): the copy a merge of an anchor that merges
/// another one leaves in the pipeline, written out when the mapping does not fold. A member that a
/// folded mapping leaves to its `<<` is not written, so nothing in it is either (#10148).
fn copied_merge_paths(value: &OwnedValue, comments: &CommentTree) -> Vec<Vec<MetaPathStep>> {
    fn walk<'v>(
        value: &'v OwnedValue,
        comments: &CommentTree,
        path: &mut Vec<TreeStep<'v>>,
        out: &mut Vec<Vec<MetaPathStep>>,
        depth: usize,
    ) {
        assert_value_tree_depth(depth);
        if matches!(comments.anchor_mark(), Some(AnchorMark::Aliases(_))) {
            return;
        }
        match value {
            OwnedValue::Object(map) => {
                if !comments.meta().has_validated_merge()
                    && copied_merge_shape(map, comments).is_some()
                {
                    out.push(meta_path_of(path));
                }
                let folded: std::collections::BTreeSet<&str> = comments
                    .meta()
                    .merge_record()
                    .and_then(|record| record.folded_keys.as_deref())
                    .unwrap_or_default()
                    .iter()
                    .map(String::as_str)
                    .collect();
                for (key, member) in map {
                    if folded.contains(key) {
                        continue;
                    }
                    path.push(TreeStep::Key(key));
                    walk(member, comments.field(key), path, out, depth + 1);
                    path.pop();
                }
            }
            OwnedValue::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    path.push(TreeStep::Index(i));
                    walk(item, comments.at_index(i), path, out, depth + 1);
                    path.pop();
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(value, comments, &mut Vec::new(), &mut out, 0);
    out
}

/// The value and presentation tree a reader takes from the first document of the YAML `bytes`,
/// merges resolved as the input of a run resolves them; `None` when it does not read.
fn read_back_yaml(bytes: &[u8]) -> Option<(OwnedValue, CommentTree)> {
    let mut index = build_yq_source(bytes, true).ok()?;
    index.render_merges_through_aliases_only();
    let root = index.root(bytes);
    let YamlValue::Sequence(docs) = root.value() else {
        return None;
    };
    let (cursor, _) = docs.uncons_cursor()?;
    to_owned_with_comments::<_, YqSemantics>(&cursor.value(), Some(&cursor)).ok()
}

/// One pass of [`validate_merge_records`], adding the path of each mapping it folds to `folded`.
fn validate_merge_records_once(
    value: &OwnedValue,
    comments: &mut CommentTree,
    sort_keys: bool,
    folded: &mut Vec<Vec<MetaPathStep>>,
) -> Vec<Vec<MetaPathStep>> {
    let decisions: Vec<MergeDecision<'_>> = {
        let mut declared: IndexMap<&str, DeclaredMergeAnchor<'_, '_>> = IndexMap::new();
        let mut decisions = Vec::new();
        let mut path = Vec::new();
        scan_merge_records(
            value,
            comments,
            sort_keys,
            &mut declared,
            &mut decisions,
            &mut path,
            0,
        );
        decisions
    };
    let mut shadowed_merges: Vec<Vec<MetaPathStep>> = Vec::new();
    for (steps, outcome) in decisions {
        let should_splice = matches!(outcome, MergeVerdict::DeclinePreMergeShadow);
        if let Some(node) = comment_tree_at_path_mut(comments, &steps) {
            match outcome {
                MergeVerdict::Fold(folded_keys) => {
                    if let Some(rec) = node.meta_mut().merge_record_mut() {
                        rec.folded_keys = Some(folded_keys);
                        folded.push(meta_path_of(&steps));
                    }
                }
                MergeVerdict::Decline | MergeVerdict::DeclinePreMergeShadow => {
                    node.meta_mut().clear_merge_record();
                }
            }
        }
        if should_splice {
            shadowed_merges.push(meta_path_of(&steps));
        }
    }
    shadowed_merges
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn scan_object_entry<'v, 'c>(
    obj: &'v ObjectMap,
    comments: &'c CommentTree,
    k: &'v str,
    sort_keys: bool,
    declared: &mut IndexMap<&'c str, DeclaredMergeAnchor<'v, 'c>>,
    decisions: &mut Vec<MergeDecision<'v>>,
    path: &mut Vec<TreeStep<'v>>,
    depth: usize,
) {
    if let Some(key_anc) = comments.key_anchor(k) {
        declared.shift_remove(key_anc);
    }
    if let Some(v) = obj.get(k) {
        path.push(TreeStep::Key(k));
        scan_merge_records(
            v,
            comments.field(k),
            sort_keys,
            declared,
            decisions,
            path,
            depth + 1,
        );
        path.pop();
    }
}

/// Validates and scans a mapping carrying a `MappingMergeRecord`, pre-scanning earlier sibling
/// entries that supply or shadow any merge anchor so `<<: *sibling` folds cleanly (#9545).
///
/// Marked `#[inline(never)]` so its local collections never bloat [`scan_merge_records`]'s
/// recursive stack frame for ordinary mappings (`i3260_depth_capacity`).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn scan_merge_record_object<'v, 'c>(
    obj: &'v ObjectMap,
    comments: &'c CommentTree,
    record: &MappingMergeRecord,
    sort_keys: bool,
    declared: &mut IndexMap<&'c str, DeclaredMergeAnchor<'v, 'c>>,
    decisions: &mut Vec<MergeDecision<'v>>,
    path: &mut Vec<TreeStep<'v>>,
    depth: usize,
) -> Option<Vec<String>> {
    let mut merge_anchors: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    let mut merge_count = 0usize;
    let mut last_merge = 0usize;
    for (idx, slot) in record.slots.iter().enumerate() {
        if let MergeSlotRecord::Merge(entry) = slot {
            merge_count += 1;
            last_merge = idx;
            merge_anchors.extend(entry.anchors.iter().map(String::as_str));
        }
    }
    let key_declares_merge_anchor = |k: &str| {
        if comments
            .key_anchor(k)
            .is_some_and(|ka| merge_anchors.contains(ka))
        {
            return true;
        }
        let mut declared_here: std::collections::BTreeSet<&'c str> =
            std::collections::BTreeSet::new();
        collect_declared_anchors_in_tree(comments.field(k), &mut declared_here);
        declared_here.iter().any(|a| merge_anchors.contains(a))
    };

    let mut pre_keys: Vec<&'v str> = Vec::new();
    let mut earlier_slot_declared: Vec<IndexMap<&'c str, DeclaredMergeAnchor<'v, 'c>>> = Vec::new();
    let mut saved: Option<(IndexMap<&'c str, DeclaredMergeAnchor<'v, 'c>>, usize)> = None;
    let slot_slice = if sort_keys {
        record.slots.as_slice()
    } else {
        &record.slots[..last_merge]
    };
    let needs_prescan = slot_slice.iter().any(|slot| match slot {
        MergeSlotRecord::Local(k) => {
            (!sort_keys || k.as_str() < "<<")
                && obj.contains_key(k.as_str())
                && key_declares_merge_anchor(k.as_str())
        }
        MergeSlotRecord::Merge(_) => false,
    });
    if needs_prescan {
        saved = Some((declared.clone(), decisions.len()));
        let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        if sort_keys {
            for k in record.slots.iter().filter_map(|s| match s {
                MergeSlotRecord::Local(k) if k.as_str() < "<<" => Some(k.as_str()),
                _ => None,
            }) {
                if let Some((ok, _)) = obj.get_key_value(k) {
                    if seen.insert(ok) {
                        pre_keys.push(ok);
                    }
                }
            }
            pre_keys.sort_unstable();
            for &k in &pre_keys {
                scan_object_entry(
                    obj, comments, k, sort_keys, declared, decisions, path, depth,
                );
            }
        } else {
            let mut seen_merges = 0usize;
            for slot in &record.slots {
                match slot {
                    MergeSlotRecord::Local(k) if seen_merges < merge_count => {
                        if let Some((ok, _)) = obj.get_key_value(k.as_str()) {
                            if seen.insert(ok) {
                                pre_keys.push(ok);
                                scan_object_entry(
                                    obj, comments, ok, sort_keys, declared, decisions, path, depth,
                                );
                            }
                        }
                    }
                    MergeSlotRecord::Merge(_) => {
                        seen_merges += 1;
                        if seen_merges < merge_count {
                            earlier_slot_declared.push(declared.clone());
                        }
                    }
                    MergeSlotRecord::Local(_) => {}
                }
            }
        }
    }

    let verdict = compute_validated_folded_keys(
        obj,
        comments,
        record,
        declared,
        &earlier_slot_declared,
        sort_keys,
    );
    let (own_folded_keys, final_verdict, keys) = match verdict {
        MergeVerdict::Fold(folded_keys) => {
            let order = folded_emit_key_order(obj, record, &folded_keys, sort_keys);
            let own = matches!(comments.anchor_mark(), Some(AnchorMark::Declares(_)))
                .then(|| folded_keys.clone());
            (own, MergeVerdict::Fold(folded_keys), order)
        }
        MergeVerdict::Decline => (
            None,
            MergeVerdict::Decline,
            sorted_object_keys(obj, sort_keys),
        ),
        MergeVerdict::DeclinePreMergeShadow => {
            let v = if obj.contains_key("<<") {
                MergeVerdict::DeclinePreMergeShadow
            } else {
                MergeVerdict::Decline
            };
            (None, v, sorted_object_keys(obj, sort_keys))
        }
    };

    let start_idx = if let Some((saved_declared, saved_decisions_len)) = saved {
        if keys.starts_with(&pre_keys) {
            pre_keys.len()
        } else {
            *declared = saved_declared;
            decisions.truncate(saved_decisions_len);
            0
        }
    } else {
        0
    };
    decisions.push((path.clone(), final_verdict));

    for &k in &keys[start_idx..] {
        scan_object_entry(
            obj, comments, k, sort_keys, declared, decisions, path, depth,
        );
    }
    own_folded_keys
}

fn scan_merge_records<'v, 'c>(
    value: &'v OwnedValue,
    comments: &'c CommentTree,
    sort_keys: bool,
    declared: &mut IndexMap<&'c str, DeclaredMergeAnchor<'v, 'c>>,
    decisions: &mut Vec<MergeDecision<'v>>,
    path: &mut Vec<TreeStep<'v>>,
    depth: usize,
) {
    assert_value_tree_depth(depth);
    // An alias node prints as `*name` without descending into its children or declaring anchors.
    if matches!(comments.anchor_mark(), Some(AnchorMark::Aliases(_))) {
        return;
    }
    let mut own_folded_keys: Option<Vec<String>> = None;
    match value {
        OwnedValue::Object(obj) if obj.has_shadows() => {
            if comments.meta().merge_record().is_some() {
                decisions.push((path.clone(), MergeVerdict::Decline));
            }
            scan_shadowed_object_merge_records(
                obj, comments, sort_keys, declared, decisions, path, depth,
            );
        }
        OwnedValue::Object(obj) => {
            if let Some(record) = comments.meta().merge_record() {
                own_folded_keys = scan_merge_record_object(
                    obj, comments, record, sort_keys, declared, decisions, path, depth,
                );
            } else {
                for k in sorted_object_keys(obj, sort_keys) {
                    scan_object_entry(
                        obj, comments, k, sort_keys, declared, decisions, path, depth,
                    );
                }
            }
        }
        OwnedValue::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                path.push(TreeStep::Index(i));
                scan_merge_records(
                    item,
                    comments.at_index(i),
                    sort_keys,
                    declared,
                    decisions,
                    path,
                    depth + 1,
                );
                path.pop();
            }
        }
        _ => {}
    }
    // Record `&anchor` on exit so a mapping can never fold an ancestor anchor, while every
    // subsequent sibling or later subtree sees it in exact emission order.
    if let Some(AnchorMark::Declares(name)) = comments.anchor_mark() {
        declared.insert(
            name.as_str(),
            DeclaredMergeAnchor {
                value,
                comments,
                folded_keys: own_folded_keys,
            },
        );
    }
}

/// Remove every `&anchor` declared on `root` or any descendant (value or key) from `declared`
/// (#5426), iteratively.
#[cold]
#[inline(never)]
fn shift_remove_declared_anchors_in_tree(
    root: &CommentTree,
    declared: &mut IndexMap<&str, DeclaredMergeAnchor<'_, '_>>,
) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if let Some(name) = node.declared_anchor() {
            declared.shift_remove(name);
        }
        if node.alias_name().is_some() {
            continue;
        }
        match node {
            CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
            CommentTree::Array(_, items) => stack.extend(items.iter()),
            CommentTree::Object(_, fields, keys) => {
                for (k, km) in keys.iter() {
                    if let Some(name) = node.key_anchor(k) {
                        declared.shift_remove(name);
                    }
                    stack.extend(km.shadows().iter());
                    stack.extend(km.shadow_keys().iter());
                }
                stack.extend(fields.values());
            }
        }
    }
}

/// Shadowed-mapping arm of [`scan_merge_records`], kept out of line so non-shadowed frames stay
/// small (`i3260_depth_capacity`, #9263). Walks entries in printed order so an earlier key's
/// `&anchor` shadows any preceding merge source of the same name.
#[cold]
#[inline(never)]
fn scan_shadowed_object_merge_records<'v, 'c>(
    obj: &'v ObjectMap,
    comments: &'c CommentTree,
    sort_keys: bool,
    declared: &mut IndexMap<&'c str, DeclaredMergeAnchor<'v, 'c>>,
    decisions: &mut Vec<MergeDecision<'v>>,
    path: &mut Vec<TreeStep<'v>>,
    depth: usize,
) {
    for (k, v, live, ordinal, _) in ObjectEntries::listed(obj, comments, sort_keys) {
        let kc = key_comments_of(comments, k, live, ordinal);
        if let Some(key_anc) = kc.key_anchor(k) {
            declared.shift_remove(key_anc);
        }
        if live {
            path.push(TreeStep::Key(k));
            scan_merge_records(
                v,
                comments.field(k),
                sort_keys,
                declared,
                decisions,
                path,
                depth + 1,
            );
            path.pop();
        } else if ordinal != usize::MAX {
            let shadow = comments.shadow_field(k, ordinal);
            if !shadow.says_nothing() {
                shift_remove_declared_anchors_in_tree(shadow, declared);
            }
        }
    }
}

/// Whether `expr` holds an arithmetic operator or an op-assignment anywhere (#8273): `+`, `-`, `*`
/// and its merge forms, `/`, `%`, `+=`, ...
pub(super) fn computes(expr: &Expr) -> bool {
    jq::walk::any_subexpr(expr, &mut |e| {
        matches!(e, Expr::Arithmetic { .. } | Expr::CompoundAssign { .. })
    })
}

/// The literal file names `expr` reads with `load` (#8273), whose documents a replay reads too.
pub(super) fn loaded_files(expr: &Expr) -> Vec<String> {
    let mut names = Vec::new();
    jq::walk::any_subexpr(expr, &mut |e| {
        if let Expr::Builtin(Builtin::Load(file, jq::LoadKind::Document)) = e {
            if let Expr::Literal(Literal::String(name)) = &**file {
                names.push(name.to_string());
            }
        }
        false
    });
    names
}

/// Whether what `expr` prints is a `load`ed file's own document: `load("f")`, with or without
/// `=`/`|=` writes below its root (#9005). Where the file is only part of the result
/// (`.x = load("f")`, `. * load("f")`, `load("f") | .d`), yq keeps a nested `<<` as an entry.
pub(super) fn prints_loaded_document(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner) => prints_loaded_document(inner),
        Expr::Builtin(Builtin::Load(file, jq::LoadKind::Document)) => {
            matches!(&**file, Expr::Literal(Literal::String(_)))
        }
        Expr::Pipe(parts) => {
            let mut stages = parts.iter().filter(|p| !matches!(p, Expr::Identity));
            stages.next().is_some_and(prints_loaded_document)
                && stages.all(|stage| match stage {
                    Expr::Assign { path, value }
                    | Expr::Update {
                        path,
                        filter: value,
                    } => !matches!(**path, Expr::Identity) && loaded_files(value).is_empty(),
                    _ => false,
                })
        }
        _ => false,
    }
}

/// Whether `node` or anything under it is an `*alias` reference, a mapping key included (#5469).
pub(super) fn holds_alias_mark(node: &CommentTree) -> bool {
    node.alias_name().is_some()
        || match node {
            CommentTree::Leaf(_) | CommentTree::Silent(_) => false,
            CommentTree::Array(_, items) => items.iter().any(holds_alias_mark),
            CommentTree::Object(_, fields, keys) => {
                fields
                    .iter()
                    .any(|(key, field)| node.key_alias(key).is_some() || holds_alias_mark(field))
                    || keys
                        .values()
                        .any(|km| km.shadows().iter().any(holds_alias_mark))
            }
        }
}

/// Whether `node` or anything under it carries a recorded `<<: *anchor` merge (#8721, #8281).
pub(super) fn holds_merge_record(node: &CommentTree) -> bool {
    node.meta().merge_record().is_some()
        || match node {
            CommentTree::Leaf(_) | CommentTree::Silent(_) => false,
            CommentTree::Array(_, items) => items.iter().any(holds_merge_record),
            CommentTree::Object(_, fields, _) => fields.values().any(holds_merge_record),
        }
}

/// One step along a [`scan_anchor_soundness`] path, extending [`TreeStep`] with earlier
/// repeated-key shadow entries without widening [`TreeStep`] across unrelated walkers (#5426).
#[derive(Clone, Copy)]
pub(super) enum SoundnessStep<'a> {
    Key(&'a str),
    Shadow(&'a str, usize),
    Index(usize),
}

fn soundness_as_tree_steps<'v>(path: &[SoundnessStep<'v>]) -> Option<Vec<TreeStep<'v>>> {
    path.iter()
        .map(|step| match *step {
            SoundnessStep::Key(k) => Some(TreeStep::Key(k)),
            SoundnessStep::Index(i) => Some(TreeStep::Index(i)),
            SoundnessStep::Shadow(..) => None,
        })
        .collect()
}

#[cold]
#[inline(never)]
pub(super) fn comment_tree_at_soundness_path_mut<'t>(
    mut node: &'t mut CommentTree,
    steps: &[SoundnessStep<'_>],
) -> Option<&'t mut CommentTree> {
    for step in steps {
        node = match (node, *step) {
            (CommentTree::Object(_, fields, _), SoundnessStep::Key(k)) => fields.get_mut(k)?,
            (CommentTree::Object(_, _, keys), SoundnessStep::Shadow(k, ord)) => {
                keys.get_mut(k)?.shadows_mut().get_mut(ord)?
            }
            (CommentTree::Array(_, items), SoundnessStep::Index(i)) => items.get_mut(i)?,
            _ => return None,
        };
    }
    Some(node)
}

#[cold]
#[inline(never)]
fn owned_value_at_soundness_path<'v>(
    mut node: &'v OwnedValue,
    steps: &[SoundnessStep<'_>],
) -> Option<&'v OwnedValue> {
    for step in steps {
        node = match (node, *step) {
            (OwnedValue::Object(map), SoundnessStep::Key(k)) => map.get(k)?,
            (OwnedValue::Object(map), SoundnessStep::Shadow(k, ord)) => {
                map.occurrences()
                    .flagged()
                    .filter(|(ok, _, live)| !live && *ok == k)
                    .nth(ord)?
                    .1
            }
            (OwnedValue::Array(items), SoundnessStep::Index(i)) => items.get(i)?,
            _ => return None,
        };
    }
    Some(node)
}

/// The aliases [`scan_anchor_soundness`] found unresolvable: the path of each node whose own
/// `*name` mark fails, and (#5469) the path of each mapping holding a key that is such an alias,
/// with that key.
#[derive(Default)]
struct Unresolvable<'v> {
    nodes: Vec<Vec<TreeStep<'v>>>,
    shadow_nodes: Vec<Vec<SoundnessStep<'v>>>,
    keys: Vec<(Vec<SoundnessStep<'v>>, &'v str)>,
    /// The trees a replay read, for [`ReplayOrigin::keeps`].
    origin: Option<&'v ReplayOrigin>,
}

impl<'v> Unresolvable<'v> {
    #[cold]
    #[inline(never)]
    fn push_node(&mut self, path: &[SoundnessStep<'v>]) {
        if let Some(tree_steps) = soundness_as_tree_steps(path) {
            self.nodes.push(tree_steps);
        } else {
            self.shadow_nodes.push(path.to_vec());
        }
    }
}

/// What the aliases of the trees a `reshape_presentation` replay read stood for when they were read
/// (#8273), so the soundness pass over a replayed tree judges an alias by its own node.
///
/// A loaded document is an owned copy, so a write to an anchor (`load("f") | .b = 2` over
/// `b: &a 1` / `c: *a`) does not reach its aliases, and the `c: *a` main prints there, as yq does,
/// is kept: the node the alias stands on still holds what it read as. An alias whose own node a
/// write changed (`.c = 2`, `.c.d = 2`) is dropped, and so is one with no declaration of its name
/// emitted before it (`-S` sorts it above its anchor, `pick`/`del` leave the anchor out or after it,
/// #8285). An alias of a name no alias of those trees used is judged by the three
/// rules of [`enforce_anchor_soundness`]. Where a name is declared twice, in those trees or in the
/// output, an alias need not stand for the anchor whose value it matches, and there is no origin.
pub(super) struct ReplayOrigin {
    /// Each alias name of the trees, with the values its aliases read as there.
    pub(super) was: HashMap<String, Vec<OwnedValue>>,
}

impl ReplayOrigin {
    /// The origin of `tree`, the replayed tree, read from `sources`, or `None` where an anchor name
    /// is declared more than once in them or in `tree`.
    pub(super) fn new(sources: &[ResultWithComments], tree: &CommentTree) -> Option<Self> {
        // Each tree in document order, with the anchors declared so far.
        fn note(
            value: &OwnedValue,
            tree: &CommentTree,
            declared: &mut HashMap<String, OwnedValue>,
            was: &mut HashMap<String, Vec<OwnedValue>>,
        ) {
            match tree.anchor_mark() {
                Some(AnchorMark::Declares(name)) => {
                    declared.insert(name.clone(), value.clone());
                }
                Some(AnchorMark::Aliases(name)) => {
                    if let Some(read) = declared.get(name) {
                        was.entry(name.clone()).or_default().push(read.clone());
                    }
                }
                None => {}
            }
            match value {
                OwnedValue::Object(fields) => {
                    for (key, field, live, ordinal, _) in ObjectEntries::of(fields, tree, false) {
                        let kc = key_comments_of(tree, key, live, ordinal);
                        if let Some(name) = kc.key_alias(key) {
                            if let Some(read) = declared.get(name) {
                                was.entry(name.to_string()).or_default().push(read.clone());
                            }
                        }
                        if let Some(name) = kc.key_anchor(key) {
                            declared.insert(name.to_string(), OwnedValue::string(key));
                        }
                        if live {
                            note(field, tree.field(key), declared, was);
                        } else if ordinal != usize::MAX {
                            note(field, tree.shadow_field(key, ordinal), declared, was);
                        }
                    }
                }
                OwnedValue::Array(items) => {
                    for (i, item) in items.iter().enumerate() {
                        note(item, tree.at_index(i), declared, was);
                    }
                }
                _ => {}
            }
        }
        // The anchor names `tree` declares, each with how many times.
        fn declarations(tree: &CommentTree, out: &mut HashMap<String, usize>) {
            if let Some(name) = tree.declared_anchor() {
                *out.entry(name.to_string()).or_default() += 1;
            }
            match tree {
                CommentTree::Leaf(_) | CommentTree::Silent(_) => {}
                CommentTree::Array(_, items) => {
                    for item in items {
                        declarations(item, out);
                    }
                }
                CommentTree::Object(_, fields, _) => {
                    for (key, field) in fields.iter() {
                        if let Some(name) = tree.key_anchor(key) {
                            *out.entry(name.to_string()).or_default() += 1;
                        }
                        if let Some(km) = tree.key_meta(key) {
                            for leaf in km.shadow_keys() {
                                if let Some(name) = leaf.key_anchor(key) {
                                    *out.entry(name.to_string()).or_default() += 1;
                                }
                            }
                            for leaf in km.shadows() {
                                declarations(leaf, out);
                            }
                        }
                        declarations(field, out);
                    }
                }
            }
        }
        let mut read = HashMap::new();
        let mut was = HashMap::new();
        for (value, tree) in sources {
            declarations(tree, &mut read);
            note(value, tree, &mut HashMap::new(), &mut was);
        }
        let mut emitted = HashMap::new();
        declarations(tree, &mut emitted);
        if read.values().chain(emitted.values()).any(|n| *n > 1) {
            return None;
        }
        Some(Self { was })
    }

    /// Whether the alias `*name` stays where it reads as `reads` (true for a value it read as when
    /// it was read), wherever its anchor is written; `None` where the three rules decide. The caller
    /// still drops it where no declaration of the name is emitted before it (#8285): main and yq
    /// keep such an alias, and print YAML that does not parse.
    pub(super) fn keeps(&self, name: &str, reads: impl Fn(&OwnedValue) -> bool) -> Option<bool> {
        Some(self.was.get(name)?.iter().any(reads))
    }
}

/// Pre-order half of [`enforce_anchor_soundness`]: record each declaration
/// as it is reached and flag every alias that fails the three rules.
///
/// Reads the tree immutably so the surviving declarations can borrow
/// straight out of `value` rather than cloning whole anchored subtrees; the
/// flagged paths are applied in a second pass. Panics past
/// `MAX_VALUE_TREE_DEPTH`, like every other walker over this pair.
fn scan_anchor_soundness<'v, 'c>(
    value: &'v OwnedValue,
    comments: &'c CommentTree,
    sort_keys: bool,
    declared: &mut IndexMap<&'c str, Declared<'v>>,
    unresolvable: &mut Unresolvable<'v>,
    path: &mut Vec<SoundnessStep<'v>>,
    depth: usize,
) {
    assert_value_tree_depth(depth);
    match comments.anchor_mark() {
        // A repeated name shadows the earlier one for every *later* alias,
        // matching YAML's own "most recent preceding anchor wins".
        Some(AnchorMark::Declares(name)) => {
            declared.insert(name.as_str(), Declared::Node(value));
        }
        // No such declaration yet (missing entirely, or emitted later than
        // this alias), or one whose value has since diverged from this one.
        // `identical`, not `==` (#1360): jq value equality says `NaN` differs
        // from itself, so an anchored `.nan` reported a divergence that never
        // happened and lost its alias mark. It is also too loose in the other
        // direction -- `Int(1) == Float(1.0)` -- and this gate is asking
        // "would these render the same", not "are these jq-equal".
        // #8281: loaded documents now keep live alias identity across writes, so
        // node aliases on replayed loaded trees obey the exact same soundness
        // check as outer documents (key aliases below still consult `origin`).
        Some(AnchorMark::Aliases(name)) if !matches!(declared.get(name.as_str()), Some(d) if d.identical(value)) =>
        {
            unresolvable.push_node(path);
        }
        Some(AnchorMark::Aliases(_)) => {}
        None => {}
    }
    match value {
        OwnedValue::Object(fields) if fields.has_shadows() => {
            scan_shadowed_object_soundness(
                fields,
                comments,
                sort_keys,
                declared,
                unresolvable,
                path,
                depth,
            );
        }
        OwnedValue::Object(fields) => {
            // Mirror the mapping arms' own ordering (block and flow both
            // sort under `-S`, #9145), so "emitted before" here means the
            // same thing it will at write time.
            let mut keys: Vec<&str> = fields.keys().collect();
            if sort_keys {
                keys.sort_unstable();
            }
            for k in keys {
                let Some(v) = fields.get(k) else { continue };
                // #5469: a key that is an alias is written before its value, so it must
                // resolve against what came before it.
                if let Some(name) = comments.key_alias(k) {
                    check_key_alias_soundness(k, name, declared, unresolvable, path);
                }
                // #2598: a key's `&name` is declared before its value is
                // reached, and stands for the key's own text.
                if let Some(name) = comments.key_anchor(k) {
                    declared.insert(name, Declared::Key(k, key_reads_as_string(comments, k)));
                }
                path.push(SoundnessStep::Key(k));
                scan_anchor_soundness(
                    v,
                    comments.field(k),
                    sort_keys,
                    declared,
                    unresolvable,
                    path,
                    depth + 1,
                );
                path.pop();
            }
        }
        OwnedValue::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                path.push(SoundnessStep::Index(i));
                scan_anchor_soundness(
                    v,
                    comments.at_index(i),
                    sort_keys,
                    declared,
                    unresolvable,
                    path,
                    depth + 1,
                );
                path.pop();
            }
        }
        _ => {}
    }
}

/// Check whether key alias `*name` on mapping key `k` resolves against `declared` (#5469, #8273).
fn check_key_alias_soundness<'v>(
    k: &'v str,
    name: &str,
    declared: &IndexMap<&str, Declared<'v>>,
    unresolvable: &mut Unresolvable<'v>,
    path: &[SoundnessStep<'v>],
) {
    // #8273: a key alias of a tree a replay read is judged as a node's.
    let keeps = unresolvable.origin.and_then(|origin| {
        let reads = |was: &OwnedValue| Declared::Node(was).reads_as_key(k);
        origin.keeps(name, reads)
    });
    // #8285: as for a node's alias, a kept one needs a declaration before it.
    let keeps = keeps.map(|kept| kept && declared.contains_key(name));
    if !keeps.unwrap_or_else(|| matches!(declared.get(name), Some(d) if d.reads_as_key(k))) {
        unresolvable.keys.push((path.to_vec(), k));
    }
}

/// Shadowed-mapping arm of [`scan_anchor_soundness`], kept out of line so non-shadowed frames
/// stay small (`i3260_depth_capacity`, #9263). Walks entries in printed order.
#[cold]
#[inline(never)]
fn scan_shadowed_object_soundness<'v, 'c>(
    fields: &'v ObjectMap,
    comments: &'c CommentTree,
    sort_keys: bool,
    declared: &mut IndexMap<&'c str, Declared<'v>>,
    unresolvable: &mut Unresolvable<'v>,
    path: &mut Vec<SoundnessStep<'v>>,
    depth: usize,
) {
    for (k, v, live, ordinal, _) in ObjectEntries::listed(fields, comments, sort_keys) {
        let kc = key_comments_of(comments, k, live, ordinal);
        if let Some(name) = kc.key_alias(k) {
            check_key_alias_soundness(k, name, declared, unresolvable, path);
        }
        if let Some(name) = kc.key_anchor(k) {
            declared.insert(name, Declared::Key(k, key_reads_as_string(kc, k)));
        }
        if live {
            path.push(SoundnessStep::Key(k));
            scan_anchor_soundness(
                v,
                comments.field(k),
                sort_keys,
                declared,
                unresolvable,
                path,
                depth + 1,
            );
            path.pop();
        } else if ordinal != usize::MAX {
            let shadow = comments.shadow_field(k, ordinal);
            if !shadow.says_nothing() {
                path.push(SoundnessStep::Shadow(k, ordinal));
                scan_anchor_soundness(
                    v,
                    shadow,
                    sort_keys,
                    declared,
                    unresolvable,
                    path,
                    depth + 1,
                );
                path.pop();
            }
        }
    }
}

/// [`comment_tree_at_path_mut`], read-only.
pub(super) fn comment_tree_at_path<'t>(
    tree: &'t CommentTree,
    steps: &[TreeStep<'_>],
) -> Option<&'t CommentTree> {
    let mut node = tree;
    for step in steps {
        node = match (node, step) {
            (CommentTree::Object(_, fields, _), TreeStep::Key(k)) => fields.get(*k)?,
            (CommentTree::Array(_, items), TreeStep::Index(i)) => items.get(*i)?,
            _ => return None,
        };
    }
    Some(node)
}

/// Mutable counterpart of [`CommentTree::field`]/[`CommentTree::at_index`],
/// following a whole path. `None` if any step is missing — which cannot
/// happen for a path [`scan_anchor_soundness`] just walked, but the
/// accessors have no infallible form.
pub(super) fn comment_tree_at_path_mut<'t>(
    tree: &'t mut CommentTree,
    steps: &[TreeStep<'_>],
) -> Option<&'t mut CommentTree> {
    let mut node = tree;
    for step in steps {
        node = match (node, step) {
            (CommentTree::Object(_, fields, _), TreeStep::Key(k)) => fields.get_mut(*k)?,
            (CommentTree::Array(_, items), TreeStep::Index(i)) => items.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(node)
}
