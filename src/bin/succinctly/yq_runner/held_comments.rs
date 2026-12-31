//! Placing held line comments and `tostring` styles, and stripping styles for `-P`.

use super::*;

/// Where yq writes the trailing comment of a collection written in block style, which has no line
/// of its own to end in (#4377, #7230). go-yaml's serializer gives a collection's line comment to
/// its *end* event, and its emitter holds a comment it cannot write yet in two slots
/// ([`HeldComments`]) until a later line takes it. That is the comment of a flow collection `-P`
/// turns into block style (#4377), and the comment of a scalar a write replaced with a block
/// collection, which the node keeps (#7230):
///
/// ```text
/// a: [1, 2] # ec           a:                  - 5 # own                  - a: 1
/// b: [3]    # fc    -P ->     - 1             - 6     .[0] = {"a": 1} ->  - 6 # own
/// c: 4      # gc              - 2
///                           b: # ec
///                             - 3
///                           c: 4 # gc
/// ```
///
/// A block sequence item writes the pending comment on its own line: a scalar or an alias at its
/// end (and one with a comment of its own replaces it), a block collection on its dash, carried
/// in `value_head` for the YAML writer (#4231, #6334). A block mapping key moves the pending
/// comment aside,
/// and it waits beside the mapping's entries until a value takes it: a scalar with no comment of
/// its own at its end, a block collection on its key's line. A key with a comment of its own
/// (`k: # note`) replaces both. Whatever is held when the document ends is lost. The walk follows
/// the value's order, which is the order the document is written in.
///
/// `pretty` is `-P`, which writes every non-empty collection in block style. Without it a
/// collection written in flow keeps its comment beside its closing bracket, and the walk does not
/// look inside it: its elements are written on its lines.
///
/// Where yq writes the comment on a dash or key line and a collection written in flow (an empty one
/// included) on the next line, at the sequence's indentation (`- # c` / `[1]`, `b: # c` / `{}`),
/// which it cannot read back, succinctly writes the comment beside the collection
/// (docs/compliance/yq/limitations.md).
pub(super) fn defer_held_line_comments(value: &OwnedValue, tree: &mut CommentTree, pretty: bool) {
    let mut held = HeldComments::default();
    defer_held_line_comments_at(value, tree, pretty, &mut held, 0, false);
}

/// The slots go-yaml's emitter holds a line comment (and a block sequence element's collection
/// foot comment, #6334) in until a line takes it, for [`defer_held_line_comments`].
#[derive(Default)]
struct HeldComments {
    /// `emitter.LineComment`: the next line that ends writes it, and a node that brings a comment
    /// of its own replaces it.
    pending: Option<String>,
    /// `emitter.key_line_comment`: the pending comment a block mapping key moved aside, for the
    /// next mapping value that can take it. The next key that finds a pending comment replaces it.
    key: Option<String>,
    /// `emitter.foot_comment`: a foot comment from a non-empty block collection element of a block
    /// sequence (or a mapping value's own `value_foot`), carried to the next sequence item or
    /// mapping entry line (#6334).
    foot: Option<Vec<String>>,
}

/// Whether `value` is a collection with members, the only kind a line comment is held after.
pub(super) fn is_non_empty_collection(value: &OwnedValue) -> bool {
    match value {
        OwnedValue::Object(members) => !members.is_empty(),
        OwnedValue::Array(items) => !items.is_empty(),
        _ => false,
    }
}

/// Whether `value`, with `tree` for its presentation, is written as a block collection: lines of
/// its own below the line it opens on. An alias is one line, and an empty collection is written
/// `{}` / `[]`.
pub(super) fn is_written_as_block(value: &OwnedValue, tree: &CommentTree, pretty: bool) -> bool {
    tree.alias_name().is_none()
        && is_non_empty_collection(value)
        && (pretty || tree.style() != "flow")
}

/// Give a collection whose tree has no member trees (a `Leaf`, which a write that changed the
/// node's kind leaves, or a [`CommentTree::Silent`] one, #6880) the childless tree of its kind, with
/// its own metadata, so a held comment can be placed on a member. A member's tree is added only
/// where one is placed; an absent one reads as the empty tree, as every member of either does.
pub(super) fn unfold_members(tree: &mut CommentTree, value: &OwnedValue) {
    let unfolded = match (&*tree, value) {
        (CommentTree::Leaf(_) | CommentTree::Silent(SilentKind::Array), OwnedValue::Array(_)) => {
            CommentTree::array(tree.meta().clone(), Vec::new())
        }
        (CommentTree::Leaf(_) | CommentTree::Silent(SilentKind::Object), OwnedValue::Object(_)) => {
            CommentTree::object(tree.meta().clone(), IndexMap::new(), IndexMap::new())
        }
        _ => return,
    };
    *tree = unfolded;
}

/// Apply `"double"` style to strings (values and mapping keys) produced by yq's `tostring` of a
/// non-string value (#9492). Runs before explicit metadata writes (`style = ...`), bare-scalar
/// unwrapping, and `-P` style stripping so each overrides or clears `"double"` as yq does.
pub(super) fn apply_tostring_styles(
    value: &OwnedValue,
    pristine: Option<&OwnedValue>,
    comments: &mut CommentTree,
) {
    if !jq::tostring_style::has_marks() {
        return;
    }
    apply_tostring_styles_at_depth(value, pristine, comments, 0);
}

#[cold]
#[inline(never)]
fn apply_tostring_styles_at_depth(
    value: &OwnedValue,
    pristine: Option<&OwnedValue>,
    comments: &mut CommentTree,
    depth: usize,
) {
    if depth >= succinctly::jq::MAX_VALUE_TREE_DEPTH {
        return;
    }
    match value {
        OwnedValue::String(s) => {
            if jq::tostring_style::is_marked(s)
                && match comments.meta().tag() {
                    None => comments.meta().style.is_empty(),
                    Some(tag) if is_custom_tag(tag) => !matches!(
                        pristine,
                        Some(OwnedValue::String(text)) if go_yaml_resolved_tag(text) == "!!str"
                    ),
                    Some(_) => false,
                }
            {
                comments.meta_mut().style = "double";
            }
        }
        OwnedValue::Array(items) => {
            if !jq::tostring_style::carried_by(value) {
                return;
            }
            let len = items.len();
            if let CommentTree::Array(_, children) = comments {
                if children.len() < len {
                    children.resize_with(len, CommentTree::empty);
                }
            }
            for (i, item) in items.iter().enumerate() {
                if !jq::tostring_style::carried_by(item) {
                    continue;
                }
                let p_item = match pristine {
                    Some(OwnedValue::Array(p)) => p.get(i),
                    _ => None,
                };
                if let Some(child) = comments.item_mut_or_fill(i, len) {
                    apply_tostring_styles_at_depth(item, p_item, child, depth + 1);
                }
            }
        }
        OwnedValue::Object(map) => {
            if !jq::tostring_style::carried_by(value) {
                return;
            }
            for (key, item) in map.iter_stored() {
                if jq::tostring_style::is_marked(key) {
                    comments.mark_key_double_quoted(key.as_str());
                }
                if jq::tostring_style::carried_by(item) {
                    let p_item = match pristine {
                        Some(OwnedValue::Object(p)) => p.get(key.as_str()),
                        _ => None,
                    };
                    if let Some(child) = comments.field_mut_or_insert(key.as_str()) {
                        apply_tostring_styles_at_depth(item, p_item, child, depth + 1);
                    }
                }
            }
        }
        _ => {}
    }
}

/// A fresh [`CommentTree`] carrying only `tostring`-produced `"double"` styles (or stripped for
/// `-P`), for routes without a reconciled document tree (`--slurp`, `--raw-input`).
pub(super) fn tree_with_tostring_styles(value: &OwnedValue, strip_style: bool) -> CommentTree {
    if !jq::tostring_style::carried_by(value) {
        return CommentTree::empty();
    }
    let mut tree = CommentTree::empty();
    apply_tostring_styles(value, None, &mut tree);
    if strip_style {
        tree = strip_presentation_style(value, &tree);
    }
    tree
}

/// Whether a mapping value takes the comment its key moved aside when it is no block collection
/// (which takes it on the key's line): a scalar with no comment of its own, and an empty collection
/// written in block style. yq writes the comment on the key's line there and the `{}` / `[]` on
/// the next, which it cannot read back; this build writes it beside the `{}` / `[]`, and drops it
/// when the collection has a comment of its own. An alias, a scalar with a comment of its own and
/// a collection written in flow leave it waiting.
fn takes_key_comment(value: &OwnedValue, tree: &CommentTree, pretty: bool) -> bool {
    if tree.alias_name().is_some() {
        return false;
    }
    match value {
        OwnedValue::Object(_) | OwnedValue::Array(_) => pretty || tree.style() != "flow",
        _ => tree.own().is_none(),
    }
}

fn defer_held_line_comments_at(
    value: &OwnedValue,
    tree: &mut CommentTree,
    pretty: bool,
    held: &mut HeldComments,
    depth: usize,
    has_next: bool,
) {
    assert_value_tree_depth(depth);
    if !is_written_as_block(value, tree, pretty) {
        // A node that ends its own line: it writes the pending comment there, unless it brings one
        // of its own, which replaces it. Only a sequence item meets a pending comment here, since
        // a mapping key moves it aside first; one written in flow takes it beside its closing
        // bracket (see [`defer_held_line_comments`]).
        if tree.own().is_some() {
            held.pending = None;
        } else if let Some(comment) = held.pending.take() {
            tree.meta_mut().comment = Some(comment);
        }
        return;
    }
    // The comment of a block collection goes with its end event, after its last line. (Read before
    // it is taken: a collapsed collection, which says nothing, stays collapsed.)
    let own = if tree.own().is_some() {
        tree.meta_mut().comment.take()
    } else {
        None
    };
    if held.key.is_some() {
        // A comment a key moved aside can reach a member of a collection that has no tree of its
        // own for them.
        unfold_members(tree, value);
    }
    match (value, &mut *tree) {
        (OwnedValue::Object(members), CommentTree::Object(..)) => {
            let last_idx = members.len().saturating_sub(1);
            for (idx, (key, child)) in members.iter().enumerate() {
                let own_key_comment = tree.key_comment(key).map(str::to_owned);
                if own_key_comment.is_some() {
                    // The key's own comment replaces both held ones.
                    held.pending = None;
                    held.key = None;
                } else if let Some(comment) = held.pending.take() {
                    held.key = Some(comment);
                }
                let CommentTree::Object(_, fields, _) = &mut *tree else {
                    break; // patchcov: coverage tolerate-line reason="unreachable: the match arm above proved the tree is an Object and nothing in the loop changes its variant"
                };
                // A member the tree never saw (one the write added) has nothing to move, but can
                // still take a held comment.
                if held.key.is_some() && !fields.contains_key(key) {
                    fields.insert(key.to_owned(), CommentTree::empty());
                }
                let Some(slot) = fields.get_mut(key) else {
                    continue;
                };
                // A block collection is written on the lines below its key, so the held comment
                // ends the key's line, before any of the collection's own lines. A key's own
                // comment sits in the same `emitter.key_line_comment` slot: a flow collection,
                // alias or commented scalar does not take it, so it moves to `held.key` for a
                // later mapping entry (#8999).
                let is_block = is_written_as_block(child, slot, pretty);
                let mut clear_key = false;
                let on_key = if is_block { held.key.take() } else { None };
                if let Some(comment) = own_key_comment {
                    if !is_block && !takes_key_comment(child, slot, pretty) {
                        held.key = Some(comment);
                        clear_key = true;
                    }
                } else if on_key.is_none() && takes_key_comment(child, slot, pretty) {
                    // A scalar ends its line with the key's held comment, unless it has one of its
                    // own; an empty block collection takes it beside its `{}` / `[]`.
                    if let Some(comment) = held.key.take() {
                        if slot.own().is_none() {
                            slot.meta_mut().comment = Some(comment);
                        }
                    }
                }
                defer_held_line_comments_at(
                    child,
                    slot,
                    pretty,
                    held,
                    depth + 1,
                    has_next || idx < last_idx,
                );
                if idx < last_idx {
                    if let Some(foot) = held.foot.take() {
                        if slot.meta().value_foot().is_empty() {
                            *slot.meta_mut() = slot.meta().with_value_foot(foot);
                        }
                    }
                } else if has_next && is_block && !slot.meta().value_foot().is_empty() {
                    let foot = slot.meta().value_foot().to_vec();
                    *slot.meta_mut() = slot.meta().with_value_foot(Vec::new());
                    held.foot = Some(foot);
                }
                if clear_key {
                    tree.clear_key_comment(key);
                } else if let Some(comment) = on_key {
                    tree.set_key_comment(key, comment);
                }
            }
        }
        (OwnedValue::Array(items), CommentTree::Array(..)) => {
            let last_idx = items.len().saturating_sub(1);
            for (i, child) in items.iter().enumerate() {
                let CommentTree::Array(_, slots) = &mut *tree else {
                    break; // patchcov: coverage tolerate-line reason="unreachable: the match arm above proved the tree is an Array and nothing in the loop changes its variant"
                };
                if i >= slots.len() {
                    // An item the tree never saw (one the write added) has nothing to move, but
                    // can still take a held comment.
                    if held.pending.is_none() && held.key.is_none() && held.foot.is_none() {
                        continue;
                    }
                    slots.resize_with(i + 1, CommentTree::empty);
                }
                let is_block = is_written_as_block(child, &slots[i], pretty);
                let carried_foot = held.foot.take();
                if is_block {
                    // A collection item opens on its dash, and the writer places any held line
                    // comment (`value_head`) and carried foot comment (`value_foot`) on/below
                    // that dash line (#4231, #6334).
                    let dash_comment = held.pending.take();
                    if dash_comment.is_some() || carried_foot.is_some() {
                        let mut meta = slots[i].meta().clone();
                        if let Some(comment) = dash_comment {
                            meta = meta.with_value_head(vec![comment]);
                        }
                        if let Some(foot) = carried_foot {
                            meta = meta.with_value_foot(foot);
                        }
                        *slots[i].meta_mut() = meta;
                    }
                } else if let Some(foot) = carried_foot {
                    // A scalar, alias, empty collection, or flow item writes its own foot right
                    // after it (replacing any carried foot), or takes the carried foot if it has
                    // none of its own.
                    if slots[i].meta().foot_comment().is_empty() {
                        let head = slots[i].meta().head_comment().to_vec();
                        *slots[i].meta_mut() = slots[i].meta().with_head_foot(head, foot);
                    }
                }
                let has_next_after_item = i < last_idx || has_next;
                defer_held_line_comments_at(
                    child,
                    &mut slots[i],
                    pretty,
                    held,
                    depth + 1,
                    has_next_after_item,
                );
                // #6334: go-yaml holds the foot of a block-collection sequence element and writes
                // it after the next sequence item's dash/scalar line or the next mapping entry
                // line (replacing any inner carried foot).
                if has_next_after_item && is_block && !slots[i].meta().foot_comment().is_empty() {
                    let head = slots[i].meta().head_comment().to_vec();
                    let foot = slots[i].meta().foot_comment().to_vec();
                    *slots[i].meta_mut() = slots[i].meta().with_head_foot(head, Vec::new());
                    held.foot = Some(foot);
                }
            }
        }
        _ => {}
    }
    if let Some(comment) = own {
        // One slot: a comment held after a nested collection is replaced by the next one that is
        // held, the parent's (`{x: [1] # xi` / `} # ec` writes `ec`, #4377).
        held.pending = Some(comment);
    }
}

/// Recursively clear every node's style (issue #705's `-P` gate) while
/// keeping its comments, anchor marks and tree shape untouched — see the
/// `strip_style` call in [`evaluate_yaml_cursor`].
///
/// Anchors deliberately survive `-P`: real `yq -P '.'` on
/// `a: &x 1\nb: *x\n` still prints `a: &x 1\nb: *x` (verified against the
/// pinned binary). `-P` is documented as `... style = ""`, and anchor/alias
/// syntax is identity, not style (#763).
pub(super) fn strip_presentation_style(value: &OwnedValue, tree: &CommentTree) -> CommentTree {
    strip_presentation_style_at_depth(value, tree, 0)
}

/// Whether yq's encoder keeps a *quoted* string quoted under `-P` (#3614): the YAML 1.1 bool
/// spellings, in any case (`y`, `Yes`, `ON`, `nO`, ...). `-P` strips every other quoted string to
/// plain unless plain would read back as another type; for these it writes the source's own
/// quote style back (`"yes"` stays double, `'on'` stays single), where a plain `off` stays
/// plain. Captured against yq v4.53.3 over 38 spellings in each source style.
pub(super) fn is_yaml_11_bool_word(text: &str) -> bool {
    ["y", "yes", "n", "no", "on", "off"]
        .iter()
        .any(|word| text.eq_ignore_ascii_case(word))
}

/// `-P` re-resolves a node's type instead of echoing a core tag that only restates it
/// (`!!str 1` is `"1"`, `!!int 5` is `5`, `!!map` is dropped), and keeps every other tag
/// (`!Ref`, `!!binary`, ...), as yq does (#4078). `!!float` goes the same way: a whole
/// float prints its own `!!float` when it needs one.
///
/// A scalar's tag only ever restates its type; a container's does only when it names its own
/// kind (`restates`: `!!seq` on a sequence, `!!map` on a mapping), so `!!str []` and `!!seq {}`
/// keep theirs (#4088). `!!null` is still dropped from a container, as before.
fn strip_core_tag(meta: NodeMeta, restates: Option<&str>) -> NodeMeta {
    let strip = match (meta.tag(), restates) {
        (Some("!!null"), _) => true,
        (Some(tag), Some(kind)) => tag == kind,
        (Some("!!str" | "!!int" | "!!float" | "!!bool" | "!!map" | "!!seq"), None) => true,
        _ => false,
    };
    if strip {
        meta.with_tag(None)
    } else {
        meta
    }
}

/// Panics past `succinctly::jq::MAX_VALUE_TREE_DEPTH` levels of nesting
/// (#1017) -- unlike its sibling [`reconcile_presentation`], which #1015
/// already guards, this walker over the same `CommentTree` shape had no
/// guard at all. Currently only fed an already-reconciled/bounded tree,
/// so this is defense-in-depth against that call chain changing, not a
/// currently-live independent crash path.
///
/// Walks `value` alongside `tree` (#3614): a node's quoting is kept when its string is a YAML 1.1
/// bool spelling ([`is_yaml_11_bool_word`]), which the tree alone cannot say. A `value` that does
/// not match the tree's shape contributes `null`, so the node's style is stripped as before.
/// Strip a leaf node's stored `AliasTarget` under `-P` out of line (ADR-0025 stack hygiene, #2651).
#[cold]
#[inline(never)]
fn strip_leaf_alias_target(meta: NodeMeta, value: &OwnedValue, depth: usize) -> NodeMeta {
    meta.map_alias_target(false, |ts, ttag| {
        // `probe` carries no `alias_target`, so reusing `depth` recurses at most once.
        let probe = CommentTree::leaf(NodeMeta::empty().with_style(ts).with_tag(ttag));
        let stripped = strip_presentation_style_at_depth(value, &probe, depth);
        (stripped.style(), stripped.meta().tag().map(str::to_string))
    })
}

/// Apply `-P` style/tag stripping to any stored `AliasTarget` on a container node (#2651).
fn strip_container_alias_target(
    meta: NodeMeta,
    is_empty: bool,
    restates: &'static str,
) -> NodeMeta {
    meta.map_alias_target(false, |ts, ttag| {
        let style = if is_empty && ts == "flow" { "flow" } else { "" };
        let tag = ttag.filter(|t| t != "!!null" && t != restates);
        (style, tag)
    })
}

/// Whether the core tag of a non-string scalar is not the one its text resolves to
/// (`.a tag = "!!float"` over `1`). The tag is then what types the node, so yq writes it under `-P`
/// too: `!!float 1` (#10057).
#[inline(never)]
fn tag_retypes_scalar(meta: &NodeMeta, value: &OwnedValue) -> bool {
    match meta.tag() {
        Some(tag @ ("!!int" | "!!float" | "!!bool" | "!!null"))
            if !matches!(value, OwnedValue::String(_)) =>
        {
            typed_scalar_text(meta, value).is_some_and(|text| go_yaml_resolved_tag(&text) != tag)
        }
        _ => false,
    }
}

fn strip_presentation_style_at_depth(
    value: &OwnedValue,
    tree: &CommentTree,
    depth: usize,
) -> CommentTree {
    assert_value_tree_depth(depth);
    // A quoted string keeps its quoting when yq's encoder would (a YAML 1.1 bool spelling), and
    // is otherwise remembered as a string, so a spelling that reads back as a timestamp or a
    // number once plain is quoted rather than echoed bare (#3614).
    // A `-p props` string already carries the marker (#7031), and keeps it: yq's props transcode
    // prints a YAML 1.1 bool spelling plain, so no marked string is one.
    let kept_quote = |text: &str, style: &'static str| match style {
        "single" | "double" | "literal" | "folded" if is_yaml_11_bool_word(text) => style,
        s if is_quoted_string_style(s) || matches!(s, "literal" | "folded") => VALUE_STYLE_STRING,
        _ => "",
    };
    match tree {
        // Nothing in it has a style to strip or a tag to drop.
        CommentTree::Silent(kind) => CommentTree::Silent(*kind),
        CommentTree::Leaf(meta) => {
            let style = match value {
                OwnedValue::String(text) => kept_quote(text, tree.style()),
                // A kind-changed node is a `Leaf` even when it now holds an empty collection,
                // which keeps its one spelling and the comment beside it (#5258).
                OwnedValue::Object(members) if members.is_empty() && tree.style() == "flow" => {
                    "flow"
                }
                OwnedValue::Array(items) if items.is_empty() && tree.style() == "flow" => "flow",
                _ if tree.style() == VALUE_STYLE_UNWRAPPED_TAGGED => VALUE_STYLE_UNWRAPPED_TAGGED,
                _ => "",
            };
            let keeps_tagged_spelling = tagged_spelling(tree.meta(), value)
                .is_some_and(|spelling| !spelling_names_value(spelling, value));
            // #9279: a string's explicit tag is written when its text would not resolve to it,
            // and never beside quotes; a `!!str` one only for a YAML 1.1 bool spelling, and
            // otherwise leaves the node known to be a string.
            // #9286: `!!merge` is kept whatever its text, and an empty string writes the tag
            // alone, except `!!str ""`.
            let tagged_text = match (tree.meta().tag(), value) {
                (Some(tag), OwnedValue::String(text)) if tag != "!!str" || !text.is_empty() => {
                    Some((tag, &**text))
                }
                _ => None,
            };
            let (style, keeps_str_tag) = match tagged_text {
                Some(("!!str", text)) if is_yaml_11_bool_word(text) => (tree.style(), true),
                Some(("!!str", _)) => (VALUE_STYLE_STRING, false),
                Some(_) => ("", false),
                _ => (style, false),
            };
            let next = strip_leaf_alias_target(meta.with_style(style), value, depth);
            // `!!float 0X2A` is text yq cannot compute with, which without its tag would be
            // quoted as a string that reads back as a number (#8594). yq keeps the tag.
            let keeps_number_tag = matches!(
                (tree.meta().tag(), value),
                (Some("!!int" | "!!float"), OwnedValue::String(text))
                    if !matches!(resolve_plain_yq(text), ResolvedScalar::Str)
            );
            let keeps_tag = keeps_tagged_spelling
                || keeps_number_tag
                || keeps_str_tag
                || tag_retypes_scalar(tree.meta(), value);
            CommentTree::leaf(if keeps_tag {
                next
            } else {
                match tagged_text {
                    Some((tag, text)) if tag != "!!str" => {
                        if tag != "!!merge" && go_yaml_resolved_tag(text) == tag {
                            next.with_tag(None)
                        } else {
                            next
                        }
                    }
                    _ => strip_core_tag(next, None),
                }
            })
        }
        CommentTree::Array(meta, items) => {
            let elements = match value {
                OwnedValue::Array(elements) => Some(elements),
                _ => None,
            };
            let is_empty = elements.is_some_and(|e| e.is_empty());
            // An empty collection has only one spelling, `[]`, so `-P` leaves its flow style (and
            // with it the comment beside it) alone (#4377).
            let style = if is_empty && meta.style == "flow" {
                "flow"
            } else {
                ""
            };
            CommentTree::array(
                strip_core_tag(
                    strip_container_alias_target(meta.with_style(style), is_empty, "!!seq"),
                    Some("!!seq"),
                ),
                items
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let child = elements.and_then(|e| e.get(i)).unwrap_or(&OwnedValue::Null);
                        strip_presentation_style_at_depth(child, v, depth + 1)
                    })
                    .collect(),
            )
        }
        CommentTree::Object(meta, fields, key_comments) => {
            let members = match value {
                OwnedValue::Object(members) => Some(members),
                _ => None,
            };
            let is_empty = members.is_some_and(|m| m.is_empty());
            let style = if is_empty && meta.merge_record().is_none() && meta.style == "flow" {
                "flow"
            } else {
                ""
            };
            CommentTree::object(
                strip_core_tag(
                    strip_container_alias_target(
                        meta.with_style(style).with_merge_block_style(),
                        is_empty,
                        "!!map",
                    ),
                    Some("!!map"),
                ),
                fields
                    .iter()
                    .map(|(k, v)| {
                        let child = members.and_then(|m| m.get(k)).unwrap_or(&OwnedValue::Null);
                        (
                            k.clone(),
                            strip_presentation_style_at_depth(child, v, depth + 1),
                        )
                    })
                    .collect(),
                key_comments
                    .iter()
                    .map(|(k, key_meta)| {
                        // A quoted key spelled as a YAML 1.1 bool keeps its quoting too.
                        // `!!str yes: v` keeps its tag the same way (#4088). Under any other tag
                        // the quotes go (#9279).
                        let kept = (key_meta.is_str_tagged()
                            || ((key_meta.is_quoted() || key_meta.is_block())
                                && !key_meta.is_tagged()))
                            && is_yaml_11_bool_word(k);
                        (
                            k.clone(),
                            if kept {
                                key_meta.clone()
                            } else {
                                key_meta.with_style_stripped_for(k)
                            },
                        )
                    })
                    .collect(),
            )
        }
    }
}
